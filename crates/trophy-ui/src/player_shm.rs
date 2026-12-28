use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use anyhow::{bail, Context, Result};

use crate::player::VideoFrame;

pub const SHM_SLOT_COUNT: usize = 3;
const SHM_MAGIC: u32 = 0x5452_5059;
const SHM_VERSION: u32 = 1;
const HEADER_BYTES: usize = 128;

const SLOT_FREE: u32 = 0;
const SLOT_WRITING: u32 = 1;
const SLOT_READY: u32 = 2;
const SLOT_READING: u32 = 3;
const NO_SLOT: u32 = u32::MAX;

#[repr(C, align(64))]
struct ShmHeader {
    magic: u32,
    version: u32,
    width: u32,
    height: u32,
    slot_bytes: u64,
    slot_state: [AtomicU32; SHM_SLOT_COUNT],
    latest_slot: AtomicU32,
    frame_seq: AtomicU64,
    slot_seq: [AtomicU64; SHM_SLOT_COUNT],
}

pub fn shm_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        PathBuf::from(dir).join("trophy-player")
    } else {
        let uid = unsafe { libc::geteuid() };
        std::env::temp_dir().join(format!("trophy-player-{uid}"))
    }
}

pub fn shm_file_path(dir: &Path, pid: u32, generation: u64) -> PathBuf {
    dir.join(format!("trophy-{pid}-{generation}.shm"))
}

pub fn ensure_shm_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)
        .with_context(|| format!("failed to create shm directory {}", dir.display()))?;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    Ok(())
}

/// Removes orphaned `trophy-<pid>-<gen>.shm` files whose owning worker PID no longer exists.
pub fn sweep_stale_shm_files(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let my_pid = std::process::id();
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(pid) = parse_shm_owner_pid(name) else {
            continue;
        };
        if pid == my_pid || process_exists(pid) {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn parse_shm_owner_pid(file_name: &str) -> Option<u32> {
    let rest = file_name.strip_prefix("trophy-")?.strip_suffix(".shm")?;
    let (pid_str, gen_str) = rest.split_once('-')?;
    let pid = pid_str.parse::<u32>().ok()?;
    let _gen = gen_str.parse::<u64>().ok()?;
    (pid > 0).then_some(pid)
}

fn process_exists(pid: u32) -> bool {
    let Ok(pid_i32) = libc::pid_t::try_from(pid) else {
        return true;
    };
    let rc = unsafe { libc::kill(pid_i32, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

struct MmapRegion {
    ptr: NonNull<u8>,
    len: usize,
}

unsafe impl Send for MmapRegion {}
unsafe impl Sync for MmapRegion {}

impl MmapRegion {
    fn map_rw(fd: libc::c_int, len: usize) -> Result<Self> {
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error()).context("mmap failed for player shm");
        }
        let ptr = NonNull::new(raw.cast::<u8>()).context("mmap returned null pointer")?;
        Ok(Self { ptr, len })
    }

    fn header(&self) -> &ShmHeader {
        // SAFETY: `ShmHeader` fits within `HEADER_BYTES` and `ptr` is page-aligned from `mmap`.
        unsafe { &*self.ptr.as_ptr().cast::<ShmHeader>() }
    }

    unsafe fn slot_ptr_mut(&self, slot: usize, slot_bytes: usize) -> *mut u8 {
        let offset = HEADER_BYTES + slot * slot_bytes;
        self.ptr.as_ptr().add(offset)
    }

    unsafe fn slot_slice(&self, slot: usize, slot_bytes: usize) -> &[u8] {
        let offset = HEADER_BYTES + slot * slot_bytes;
        std::slice::from_raw_parts(self.ptr.as_ptr().add(offset), slot_bytes)
    }
}

impl Drop for MmapRegion {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::munmap(self.ptr.as_ptr().cast::<libc::c_void>(), self.len);
        }
    }
}

fn total_region_bytes(width: u32, height: u32) -> Result<(usize, usize)> {
    if width == 0 || height == 0 {
        bail!("shm frame dimensions must be non-zero, got {width}x{height}");
    }
    let slot_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .context("shm frame size overflow")?;
    let total = slot_bytes
        .checked_mul(SHM_SLOT_COUNT)
        .and_then(|b| b.checked_add(HEADER_BYTES))
        .context("shm region size overflow")?;
    Ok((slot_bytes, total))
}

pub struct ShmFrameWriter {
    path: PathBuf,
    region: MmapRegion,
    width: u32,
    height: u32,
    slot_bytes: usize,
}

impl ShmFrameWriter {
    pub fn create(path: &Path, width: u32, height: u32) -> Result<Self> {
        let (slot_bytes, total_bytes) = total_region_bytes(width, height)?;
        if let Some(parent) = path.parent() {
            ensure_shm_dir(parent)?;
        }

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("failed to create shm file {}", path.display()))?;
        file.set_len(total_bytes as u64)
            .with_context(|| format!("failed to size shm file {}", path.display()))?;

        let region = MmapRegion::map_rw(file.as_raw_fd(), total_bytes)?;
        let header = region.header();
        unsafe {
            let hdr_ptr = region.ptr.as_ptr().cast::<ShmHeader>();
            hdr_ptr.write(ShmHeader {
                magic: SHM_MAGIC,
                version: SHM_VERSION,
                width,
                height,
                slot_bytes: slot_bytes as u64,
                slot_state: [
                    AtomicU32::new(SLOT_FREE),
                    AtomicU32::new(SLOT_FREE),
                    AtomicU32::new(SLOT_FREE),
                ],
                latest_slot: AtomicU32::new(NO_SLOT),
                frame_seq: AtomicU64::new(0),
                slot_seq: [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)],
            });
        }
        let _ = header;

        Ok(Self {
            path: path.to_path_buf(),
            region,
            width,
            height,
            slot_bytes,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn slot_bytes(&self) -> usize {
        self.slot_bytes
    }

    /// Writes a BGRA frame into a free or non-reading ready slot, returning the new frame sequence.
    pub fn write_frame(&self, bgra: &[u8]) -> Option<u64> {
        if bgra.len() != self.slot_bytes {
            return None;
        }
        let header = self.region.header();
        let slot = self.acquire_write_slot(header)?;

        unsafe {
            let dst = self.region.slot_ptr_mut(slot, self.slot_bytes);
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), dst, self.slot_bytes);
        }

        let seq = header.frame_seq.fetch_add(1, Ordering::AcqRel) + 1;
        header.slot_seq[slot].store(seq, Ordering::Release);
        header.slot_state[slot].store(SLOT_READY, Ordering::Release);
        header.latest_slot.store(slot as u32, Ordering::Release);
        Some(seq)
    }

    fn acquire_write_slot(&self, header: &ShmHeader) -> Option<usize> {
        for (slot, state) in header.slot_state.iter().enumerate() {
            if state
                .compare_exchange(SLOT_FREE, SLOT_WRITING, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(slot);
            }
        }

        let latest = header.latest_slot.load(Ordering::Acquire) as usize;
        for (slot, state) in header.slot_state.iter().enumerate() {
            if slot == latest {
                continue;
            }
            if state
                .compare_exchange(SLOT_READY, SLOT_WRITING, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return Some(slot);
            }
        }

        if latest < SHM_SLOT_COUNT
            && header.slot_state[latest]
                .compare_exchange(SLOT_READY, SLOT_WRITING, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            return Some(latest);
        }

        None
    }
}

impl Drop for ShmFrameWriter {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_file(&self.path) {
            if err.kind() != ErrorKind::NotFound {
                eprintln!(
                    "trophy-player-worker: failed to unlink shm file {}: {err}",
                    self.path.display()
                );
            }
        }
    }
}

pub struct ShmFrameReader {
    path: PathBuf,
    region: MmapRegion,
    width: u32,
    height: u32,
    slot_bytes: usize,
    last_read_seq: u64,
}

impl ShmFrameReader {
    pub fn open(path: &Path, expected_width: u32, expected_height: u32) -> Result<Self> {
        let (slot_bytes, total_bytes) = total_region_bytes(expected_width, expected_height)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .with_context(|| format!("failed to open shm file {}", path.display()))?;
        let meta = file
            .metadata()
            .with_context(|| format!("failed to stat shm file {}", path.display()))?;
        if (meta.len() as usize) < total_bytes {
            bail!(
                "shm file {} too small: {} < {}",
                path.display(),
                meta.len(),
                total_bytes
            );
        }

        let region = MmapRegion::map_rw(file.as_raw_fd(), total_bytes)?;
        let header = region.header();
        if header.magic != SHM_MAGIC || header.version != SHM_VERSION {
            bail!(
                "shm file {} has invalid header magic/version ({:#x}/v{})",
                path.display(),
                header.magic,
                header.version
            );
        }
        if header.width != expected_width
            || header.height != expected_height
            || header.slot_bytes != slot_bytes as u64
        {
            bail!(
                "shm file {} dimension mismatch: header {}x{} ({}) vs expected {}x{} ({})",
                path.display(),
                header.width,
                header.height,
                header.slot_bytes,
                expected_width,
                expected_height,
                slot_bytes
            );
        }

        Ok(Self {
            path: path.to_path_buf(),
            region,
            width: expected_width,
            height: expected_height,
            slot_bytes,
            last_read_seq: 0,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the latest unread BGRA frame without blocking. Returns `None` if nothing newer exists.
    pub fn read_latest_frame(&mut self) -> Option<VideoFrame> {
        let header = self.region.header();
        let current_seq = header.frame_seq.load(Ordering::Acquire);
        if current_seq == 0 || current_seq == self.last_read_seq {
            return None;
        }

        let slot = header.latest_slot.load(Ordering::Acquire) as usize;
        if slot >= SHM_SLOT_COUNT {
            return None;
        }

        if header.slot_state[slot]
            .compare_exchange(SLOT_READY, SLOT_READING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }

        let slot_seq = header.slot_seq[slot].load(Ordering::Acquire);
        if slot_seq <= self.last_read_seq {
            header.slot_state[slot].store(SLOT_READY, Ordering::Release);
            return None;
        }

        let bgra = unsafe { self.region.slot_slice(slot, self.slot_bytes).to_vec() };
        header.slot_state[slot].store(SLOT_FREE, Ordering::Release);
        self.last_read_seq = slot_seq;

        Some(VideoFrame {
            width: self.width,
            height: self.height,
            bgra,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn header_fits_within_reserved_bytes() {
        assert!(std::mem::size_of::<ShmHeader>() <= HEADER_BYTES);
    }

    #[test]
    fn shm_write_read_round_trip_and_overwrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = shm_file_path(dir.path(), std::process::id(), 1);
        let writer = ShmFrameWriter::create(&path, 4, 2).expect("writer");
        let mut reader = ShmFrameReader::open(&path, 4, 2).expect("reader");

        assert!(reader.read_latest_frame().is_none());

        // Write 5 frames before reading: triple buffer must rotate without stalling.
        let mut last_bytes = Vec::new();
        for n in 1u8..=5 {
            last_bytes = vec![n; 4 * 2 * 4];
            assert!(writer.write_frame(&last_bytes).is_some());
        }

        let frame = reader.read_latest_frame().expect("should read latest frame");
        assert_eq!(frame.width, 4);
        assert_eq!(frame.height, 2);
        assert_eq!(frame.bgra, last_bytes);
        assert!(reader.read_latest_frame().is_none());

        drop(reader);
        drop(writer);
        assert!(!path.exists(), "writer drop should unlink shm file");
    }

    #[test]
    fn shm_concurrent_reader_writer_never_tears_frames() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = shm_file_path(dir.path(), std::process::id(), 2);
        let writer = Arc::new(ShmFrameWriter::create(&path, 64, 36).expect("writer"));
        let mut reader = ShmFrameReader::open(&path, 64, 36).expect("reader");

        let frame_len = 64 * 36 * 4;
        let writer_ref = Arc::clone(&writer);
        let producer = thread::spawn(move || {
            for i in 1u32..=2000 {
                let fill = ((i % 250) + 1) as u8;
                let buf = vec![fill; frame_len];
                let _ = writer_ref.write_frame(&buf);
            }
        });

        let mut reads = 0usize;
        while !producer.is_finished() || reads == 0 {
            if let Some(frame) = reader.read_latest_frame() {
                let first = frame.bgra[0];
                assert!(first > 0);
                assert!(
                    frame.bgra.iter().all(|&b| b == first),
                    "detected torn frame in shm ring buffer"
                );
                reads += 1;
            } else {
                thread::yield_now();
            }
        }
        producer.join().expect("producer join");
        assert!(reads >= 1);
    }

    #[test]
    fn parse_and_sweep_stale_shm_files() {
        assert_eq!(parse_shm_owner_pid("trophy-1234-7.shm"), Some(1234));
        assert_eq!(parse_shm_owner_pid("trophy-0-1.shm"), None);
        assert_eq!(parse_shm_owner_pid("other.shm"), None);

        let dir = tempfile::tempdir().expect("tempdir");
        // Use a very high PID that cannot exist on typical systems; skip if it does.
        let dead_pid = 999_991u32;
        if process_exists(dead_pid) {
            return;
        }
        let stale = shm_file_path(dir.path(), dead_pid, 1);
        let live = shm_file_path(dir.path(), std::process::id(), 1);
        fs::write(&stale, b"stale").expect("write stale");
        fs::write(&live, b"live").expect("write live");

        let removed = sweep_stale_shm_files(dir.path());
        assert_eq!(removed, 1);
        assert!(!stale.exists());
        assert!(live.exists());
    }
}
