use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{anyhow, Context, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use tokio::sync::Notify;

pub const MIN_VOLUME: f32 = 0.0;
pub const MAX_VOLUME: f32 = 1.5;

const MAX_AUDIO_TRACKS: usize = 2;
const BRANCH_QUEUE_MAX_TIME_NS: u64 = 3_000_000_000;
const BRANCH_QUEUE_MAX_BYTES: u32 = 8 * 1024 * 1024;
const VIDEOCONVERT_THREADS: u32 = 4;

static GST_INIT: OnceLock<Result<(), String>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerState {
    pub playing: bool,
    pub finished: bool,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub audio_track_count: u32,
    pub trim_start: Option<f64>,
    pub trim_end: Option<f64>,
    pub loop_playback: bool,
    pub track1_volume: f32,
    pub track1_muted: bool,
    pub track2_volume: f32,
    pub track2_muted: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackMixState {
    audio_track_count: u32,
    track1_volume: f32,
    track1_muted: bool,
    track2_volume: f32,
    track2_muted: bool,
}

impl TrackMixState {
    pub fn new(audio_track_count: u32) -> Self {
        let track1_enabled = audio_track_count >= 1;
        let track2_enabled = audio_track_count >= 2;
        Self {
            audio_track_count,
            track1_volume: if track1_enabled { 1.0 } else { 0.0 },
            track1_muted: !track1_enabled,
            track2_volume: if track2_enabled { 1.0 } else { 0.0 },
            track2_muted: !track2_enabled,
        }
    }

    pub fn set_volume(&mut self, track_index: usize, volume: f32) {
        let clamped = clamp_volume(volume);
        match track_index {
            0 if self.audio_track_count >= 1 => self.track1_volume = clamped,
            1 if self.track2_enabled() => self.track2_volume = clamped,
            _ => {}
        }
    }

    pub fn set_muted(&mut self, track_index: usize, muted: bool) {
        match track_index {
            0 if self.audio_track_count >= 1 => self.track1_muted = muted,
            1 if self.track2_enabled() => self.track2_muted = muted,
            _ => {}
        }
    }

    pub fn track_values(&self, track_index: usize) -> (f32, bool) {
        match track_index {
            0 => (self.track1_volume, self.track1_muted),
            1 => (self.track2_volume, self.track2_muted),
            _ => (0.0, true),
        }
    }

    pub fn track2_enabled(&self) -> bool {
        self.audio_track_count >= 2
    }
}

pub fn clamp_volume(volume: f32) -> f32 {
    if volume.is_nan() {
        MIN_VOLUME
    } else {
        volume.clamp(MIN_VOLUME, MAX_VOLUME)
    }
}

pub fn effective_loop_bounds(
    duration_secs: f64,
    trim_start: Option<f64>,
    trim_end: Option<f64>,
) -> (f64, f64) {
    let duration = if duration_secs.is_finite() && duration_secs > 0.0 {
        duration_secs
    } else {
        return (0.0, 0.0);
    };

    let start = trim_start
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, duration);
    let end = trim_end
        .filter(|value| value.is_finite())
        .unwrap_or(duration)
        .clamp(0.0, duration);

    if end <= start {
        (0.0, duration)
    } else {
        (start, end)
    }
}

/// Returns the target seek timestamp when pressing Play/clicking the viewport
/// should rewind (after EOS/end-of-clip, or outside loop trim bounds).
pub fn should_restart_on_play(
    finished: bool,
    loop_enabled: bool,
    position_secs: f64,
    duration_secs: f64,
    trim_start: Option<f64>,
    trim_end: Option<f64>,
) -> Option<f64> {
    if loop_enabled {
        let (start, end) = effective_loop_bounds(duration_secs, trim_start, trim_end);
        if end > start && (position_secs < start || position_secs >= end) {
            return Some(start);
        }
        return None;
    }

    if finished || (duration_secs > 0.0 && position_secs >= (duration_secs - 0.05).max(0.0)) {
        Some(0.0)
    } else {
        None
    }
}

fn ensure_gst_init() -> Result<()> {
    let init_result = GST_INIT.get_or_init(|| gst::init().map_err(|err| err.to_string()));
    match init_result {
        Ok(()) => Ok(()),
        Err(err) => Err(anyhow!("failed to initialize GStreamer: {err}")),
    }
}

fn make_element(factory: &str, name: &str) -> Result<gst::Element> {
    gst::ElementFactory::make(factory)
        .name(name)
        .build()
        .with_context(|| format!("failed to create GStreamer element '{factory}' ({name})"))
}

fn make_branch_queue(name: &str) -> Result<gst::Element> {
    gst::ElementFactory::make("queue")
        .name(name)
        .property("max-size-buffers", 0u32)
        .property("max-size-time", BRANCH_QUEUE_MAX_TIME_NS)
        .property("max-size-bytes", BRANCH_QUEUE_MAX_BYTES)
        .build()
        .with_context(|| format!("failed to create GStreamer element 'queue' ({name})"))
}

fn make_audio_sink() -> Result<gst::Element> {
    if gst::ElementFactory::find("autoaudiosink").is_some() {
        make_element("autoaudiosink", "audio_sink")
    } else {
        make_element("pipewiresink", "audio_pipewiresink")
    }
}

fn copy_bgra_rows(data: &[u8], width: u32, height: u32, stride: i32) -> Option<VideoFrame> {
    if width == 0 || height == 0 || stride < 0 {
        return None;
    }
    let width_usize = width as usize;
    let height_usize = height as usize;
    let row_bytes = width_usize.checked_mul(4)?;
    let stride_usize = stride as usize;
    if stride_usize < row_bytes {
        return None;
    }
    let required_bytes = stride_usize
        .checked_mul(height_usize - 1)?
        .checked_add(row_bytes)?;
    if data.len() < required_bytes {
        return None;
    }

    let bgra = if stride_usize == row_bytes {
        let total_bytes = row_bytes.checked_mul(height_usize)?;
        data[..total_bytes].to_vec()
    } else {
        let mut bgra = Vec::with_capacity(row_bytes.checked_mul(height_usize)?);
        for row in 0..height_usize {
            let start = row * stride_usize;
            bgra.extend_from_slice(&data[start..start + row_bytes]);
        }
        bgra
    };

    Some(VideoFrame {
        width,
        height,
        bgra,
    })
}

fn extract_bgra_frame(sample: &gst::Sample) -> Option<VideoFrame> {
    let caps = sample.caps()?;
    let info = gst_video::VideoInfo::from_caps(caps).ok()?;
    let buffer = sample.buffer()?;
    let map = buffer.map_readable().ok()?;
    let stride = info.stride().first().copied().unwrap_or(0);
    copy_bgra_rows(map.as_slice(), info.width(), info.height(), stride)
}

fn store_latest_frame(
    latest_frame: &Arc<Mutex<Option<VideoFrame>>>,
    frame_notify: &Arc<Notify>,
    sample: &gst::Sample,
) {
    if let Some(frame) = extract_bgra_frame(sample) {
        {
            let mut slot = latest_frame
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = Some(frame);
        }
        frame_notify.notify_one();
    }
}

fn configure_appsink_callbacks(
    appsink: &gst_app::AppSink,
    latest_frame: &Arc<Mutex<Option<VideoFrame>>>,
    frame_notify: &Arc<Notify>,
) {
    let latest_frame_sample = Arc::clone(latest_frame);
    let notify_sample = Arc::clone(frame_notify);
    let latest_frame_preroll = Arc::clone(latest_frame);
    let notify_preroll = Arc::clone(frame_notify);
    appsink.set_callbacks(
        gst_app::AppSinkCallbacks::builder()
            .new_sample(move |sink| {
                let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                store_latest_frame(&latest_frame_sample, &notify_sample, &sample);
                Ok(gst::FlowSuccess::Ok)
            })
            .new_preroll(move |sink| {
                let sample = sink.pull_preroll().map_err(|_| gst::FlowError::Eos)?;
                store_latest_frame(&latest_frame_preroll, &notify_preroll, &sample);
                Ok(gst::FlowSuccess::Ok)
            })
            .build(),
    );
}

struct SharedState {
    playing: bool,
    finished: bool,
    position_secs: f64,
    duration_secs: f64,
    mix: TrackMixState,
    trim_start: Option<f64>,
    trim_end: Option<f64>,
    loop_playback: bool,
    error: Option<String>,
    video_branch_attached: bool,
    next_audio_track: usize,
    audio_mixer: Option<gst::Element>,
    volume_elements: [Option<gst::Element>; MAX_AUDIO_TRACKS],
}

impl SharedState {
    fn new(audio_track_count: u32) -> Self {
        Self {
            playing: false,
            finished: false,
            position_secs: 0.0,
            duration_secs: 0.0,
            mix: TrackMixState::new(audio_track_count),
            trim_start: None,
            trim_end: None,
            loop_playback: false,
            error: None,
            video_branch_attached: false,
            next_audio_track: 0,
            audio_mixer: None,
            volume_elements: [None, None],
        }
    }

    fn snapshot(&self) -> PlayerState {
        PlayerState {
            playing: self.playing,
            finished: self.finished,
            position_secs: self.position_secs,
            duration_secs: self.duration_secs,
            audio_track_count: self.mix.audio_track_count,
            trim_start: self.trim_start,
            trim_end: self.trim_end,
            loop_playback: self.loop_playback,
            track1_volume: self.mix.track1_volume,
            track1_muted: self.mix.track1_muted,
            track2_volume: self.mix.track2_volume,
            track2_muted: self.mix.track2_muted,
            error: self.error.clone(),
        }
    }
}

fn lock_state(state: &Arc<Mutex<SharedState>>) -> std::sync::MutexGuard<'_, SharedState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn record_error(state: &Arc<Mutex<SharedState>>, message: impl Into<String>) {
    let mut guard = lock_state(state);
    guard.error = Some(message.into());
}

fn apply_volume_properties(element: &gst::Element, volume: f32, muted: bool) {
    element.set_property("volume", f64::from(clamp_volume(volume)));
    element.set_property("mute", muted);
}

fn handle_demux_pad_added(
    pipeline: &gst::Pipeline,
    src_pad: &gst::Pad,
    shared: &Arc<Mutex<SharedState>>,
    latest_frame: &Arc<Mutex<Option<VideoFrame>>>,
    frame_notify: &Arc<Notify>,
) -> Result<()> {
    let caps = src_pad
        .current_caps()
        .unwrap_or_else(|| src_pad.query_caps(None));
    let Some(structure) = caps.structure(0) else {
        return Ok(());
    };
    let media_name = structure.name().as_str();

    if media_name.starts_with("video/") {
        attach_video_branch(pipeline, src_pad, shared, latest_frame, frame_notify)
    } else if media_name.starts_with("audio/") {
        attach_audio_branch(pipeline, src_pad, shared)
    } else {
        Ok(())
    }
}

fn attach_video_branch(
    pipeline: &gst::Pipeline,
    src_pad: &gst::Pad,
    shared: &Arc<Mutex<SharedState>>,
    latest_frame: &Arc<Mutex<Option<VideoFrame>>>,
    frame_notify: &Arc<Notify>,
) -> Result<()> {
    {
        let mut guard = lock_state(shared);
        if guard.video_branch_attached {
            return Ok(());
        }
        guard.video_branch_attached = true;
    }

    let bgra_caps = gst_video::VideoCapsBuilder::new()
        .format(gst_video::VideoFormat::Bgra)
        .build();

    let queue = make_branch_queue("video_queue")?;
    let decodebin = make_element("decodebin", "video_decodebin")?;
    let videoconvert = make_element("videoconvert", "video_convert")?;
    videoconvert.set_property("n-threads", VIDEOCONVERT_THREADS);
    let capsfilter = gst::ElementFactory::make("capsfilter")
        .name("video_capsfilter")
        .property("caps", &bgra_caps)
        .build()
        .context("failed to create GStreamer element 'capsfilter' (video_capsfilter)")?;
    let appsink = gst_app::AppSink::builder()
        .name("video_appsink")
        .sync(true)
        .drop(true)
        .max_buffers(2)
        .caps(&bgra_caps)
        .build();

    configure_appsink_callbacks(&appsink, latest_frame, frame_notify);

    let appsink_elem: gst::Element = appsink.upcast();
    pipeline
        .add_many([&queue, &decodebin, &videoconvert, &capsfilter, &appsink_elem])
        .context("failed to add video branch elements to pipeline")?;
    queue
        .link(&decodebin)
        .context("failed to link video queue to decodebin")?;
    gst::Element::link_many([&videoconvert, &capsfilter, &appsink_elem])
        .context("failed to link video conversion chain to appsink")?;

    let convert_weak = videoconvert.downgrade();
    let shared_for_decode = Arc::clone(shared);
    decodebin.connect_pad_added(move |_dbin, decoded_pad| {
        let caps = decoded_pad
            .current_caps()
            .unwrap_or_else(|| decoded_pad.query_caps(None));
        let Some(structure) = caps.structure(0) else {
            return;
        };
        if !structure.name().starts_with("video/") {
            return;
        }
        let Some(convert) = convert_weak.upgrade() else {
            return;
        };
        let Some(sink_pad) = convert.static_pad("sink") else {
            record_error(&shared_for_decode, "videoconvert missing sink pad");
            return;
        };
        if sink_pad.is_linked() {
            return;
        }
        if let Err(err) = decoded_pad.link(&sink_pad) {
            record_error(
                &shared_for_decode,
                format!("failed to link video decodebin pad to videoconvert: {err}"),
            );
        }
    });

    for elem in [&appsink_elem, &capsfilter, &videoconvert, &decodebin, &queue] {
        elem.sync_state_with_parent()
            .with_context(|| format!("failed to sync '{}' state with pipeline", elem.name()))?;
    }

    let queue_sink = queue
        .static_pad("sink")
        .context("video queue missing sink pad")?;
    src_pad
        .link(&queue_sink)
        .context("failed to link matroskademux video pad to queue")?;

    Ok(())
}

fn ensure_audio_output_tail(
    pipeline: &gst::Pipeline,
    shared: &Arc<Mutex<SharedState>>,
) -> Result<gst::Element> {
    if let Some(existing) = lock_state(shared).audio_mixer.clone() {
        return Ok(existing);
    }

    let audiomixer = make_element("audiomixer", "audio_mixer")?;
    let audioconvert = make_element("audioconvert", "audio_out_convert")?;
    let audiosink = make_audio_sink()?;

    pipeline
        .add_many([&audiomixer, &audioconvert, &audiosink])
        .context("failed to add audio output elements to pipeline")?;
    gst::Element::link_many([&audiomixer, &audioconvert, &audiosink])
        .context("failed to link audiomixer -> audioconvert -> audio sink")?;

    for elem in [&audiosink, &audioconvert, &audiomixer] {
        elem.sync_state_with_parent()
            .with_context(|| format!("failed to sync '{}' state with pipeline", elem.name()))?;
    }

    let mut guard = lock_state(shared);
    guard.audio_mixer = Some(audiomixer.clone());
    Ok(audiomixer)
}

fn attach_audio_branch(
    pipeline: &gst::Pipeline,
    src_pad: &gst::Pad,
    shared: &Arc<Mutex<SharedState>>,
) -> Result<()> {
    let (track_index, initial_volume, initial_muted) = {
        let mut guard = lock_state(shared);
        let track_index = guard.next_audio_track;
        guard.next_audio_track += 1;

        let allowed_tracks = (guard.mix.audio_track_count as usize).min(MAX_AUDIO_TRACKS);
        if track_index >= allowed_tracks {
            return Ok(());
        }
        let (volume, muted) = guard.mix.track_values(track_index);
        (track_index, volume, muted)
    };

    let audiomixer = ensure_audio_output_tail(pipeline, shared)?;

    let queue = make_branch_queue(&format!("audio_queue_{track_index}"))?;
    let decodebin = make_element("decodebin", &format!("audio_decodebin_{track_index}"))?;
    let audioconvert = make_element("audioconvert", &format!("audio_convert_{track_index}"))?;
    let audioresample = make_element("audioresample", &format!("audio_resample_{track_index}"))?;
    let volume = make_element("volume", &format!("audio_volume_{track_index}"))?;
    apply_volume_properties(&volume, initial_volume, initial_muted);

    pipeline
        .add_many([&queue, &decodebin, &audioconvert, &audioresample, &volume])
        .with_context(|| format!("failed to add audio branch {track_index} elements"))?;
    queue
        .link(&decodebin)
        .with_context(|| format!("failed to link audio queue {track_index} to decodebin"))?;
    gst::Element::link_many([&audioconvert, &audioresample, &volume])
        .with_context(|| format!("failed to link audio branch {track_index}"))?;

    let volume_src = volume
        .static_pad("src")
        .with_context(|| format!("audio volume {track_index} missing src pad"))?;
    let mixer_sink = audiomixer
        .request_pad_simple("sink_%u")
        .context("audiomixer failed to provide a sink_%u pad")?;
    volume_src
        .link(&mixer_sink)
        .with_context(|| format!("failed to link audio track {track_index} into audiomixer"))?;

    {
        let mut guard = lock_state(shared);
        guard.volume_elements[track_index] = Some(volume.clone());
    }

    let convert_weak = audioconvert.downgrade();
    let shared_for_decode = Arc::clone(shared);
    decodebin.connect_pad_added(move |_dbin, decoded_pad| {
        let caps = decoded_pad
            .current_caps()
            .unwrap_or_else(|| decoded_pad.query_caps(None));
        let Some(structure) = caps.structure(0) else {
            return;
        };
        if !structure.name().starts_with("audio/") {
            return;
        }
        let Some(convert) = convert_weak.upgrade() else {
            return;
        };
        let Some(sink_pad) = convert.static_pad("sink") else {
            record_error(
                &shared_for_decode,
                format!("audioconvert for track {track_index} missing sink pad"),
            );
            return;
        };
        if sink_pad.is_linked() {
            return;
        }
        if let Err(err) = decoded_pad.link(&sink_pad) {
            record_error(
                &shared_for_decode,
                format!("failed to link audio decodebin {track_index} pad: {err}"),
            );
        }
    });

    for elem in [&volume, &audioresample, &audioconvert, &decodebin, &queue] {
        elem.sync_state_with_parent()
            .with_context(|| format!("failed to sync '{}' state with pipeline", elem.name()))?;
    }

    let queue_sink = queue
        .static_pad("sink")
        .with_context(|| format!("audio queue {track_index} missing sink pad"))?;
    src_pad
        .link(&queue_sink)
        .with_context(|| format!("failed to link matroskademux audio pad {track_index}"))?;

    Ok(())
}

pub struct GStreamerPlayer {
    pipeline: gst::Pipeline,
    state: Arc<Mutex<SharedState>>,
    latest_frame: Arc<Mutex<Option<VideoFrame>>>,
    frame_notify: Arc<Notify>,
    shutdown_started: AtomicBool,
}

impl GStreamerPlayer {
    pub fn open(path: &Path, audio_track_count: u32) -> Result<Self> {
        ensure_gst_init()?;
        if !path.exists() {
            return Err(anyhow!("clip file does not exist: {}", path.display()));
        }
        let path_str = path
            .to_str()
            .ok_or_else(|| anyhow!("clip path is not valid UTF-8: {}", path.display()))?;

        let pipeline = gst::Pipeline::new();
        let filesrc = make_element("filesrc", "clip_filesrc")?;
        filesrc.set_property("location", path_str);
        let demux = make_element("matroskademux", "clip_matroskademux")?;

        pipeline
            .add_many([&filesrc, &demux])
            .context("failed to add filesrc and matroskademux to pipeline")?;
        filesrc
            .link(&demux)
            .context("failed to link filesrc to matroskademux")?;

        let state = Arc::new(Mutex::new(SharedState::new(audio_track_count)));
        let latest_frame = Arc::new(Mutex::new(None));
        let frame_notify = Arc::new(Notify::new());

        let pipeline_weak = pipeline.downgrade();
        let state_for_demux = Arc::clone(&state);
        let frame_for_demux = Arc::clone(&latest_frame);
        let notify_for_demux = Arc::clone(&frame_notify);
        demux.connect_pad_added(move |_demux, src_pad| {
            let Some(pipeline) = pipeline_weak.upgrade() else {
                return;
            };
            if let Err(err) = handle_demux_pad_added(
                &pipeline,
                src_pad,
                &state_for_demux,
                &frame_for_demux,
                &notify_for_demux,
            ) {
                record_error(&state_for_demux, format!("{err:#}"));
            }
        });

        if let Err(err) = pipeline.set_state(gst::State::Paused) {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(anyhow!(
                "failed to transition GStreamer pipeline to Paused for {}: {err}",
                path.display()
            ));
        }

        let player = Self {
            pipeline,
            state,
            latest_frame,
            frame_notify,
            shutdown_started: AtomicBool::new(false),
        };
        player.poll_bus();
        player.refresh_timing();
        Ok(player)
    }

    pub fn frame_notify(&self) -> Arc<Notify> {
        Arc::clone(&self.frame_notify)
    }

    pub fn play(&self) {
        self.poll_bus();
        self.refresh_timing();
        let restart_target = {
            let guard = lock_state(&self.state);
            should_restart_on_play(
                guard.finished,
                guard.loop_playback,
                guard.position_secs,
                guard.duration_secs,
                guard.trim_start,
                guard.trim_end,
            )
        };

        if let Some(target) = restart_target {
            self.seek(target);
        }

        match self.pipeline.set_state(gst::State::Playing) {
            Ok(_) => {
                let mut guard = lock_state(&self.state);
                guard.playing = true;
                guard.finished = false;
            }
            Err(err) => {
                record_error(&self.state, format!("failed to start playback: {err}"));
            }
        }
    }

    pub fn pause(&self) {
        match self.pipeline.set_state(gst::State::Paused) {
            Ok(_) => {
                lock_state(&self.state).playing = false;
            }
            Err(err) => {
                record_error(&self.state, format!("failed to pause playback: {err}"));
            }
        }
    }

    pub fn toggle_play(&self) {
        self.poll_bus();
        let is_playing = lock_state(&self.state).playing;
        if is_playing {
            self.pause();
        } else {
            self.play();
        }
    }

    pub fn seek(&self, secs: f64) {
        if !secs.is_finite() {
            return;
        }
        let duration_secs = lock_state(&self.state).duration_secs;
        let target_secs = if duration_secs > 0.0 {
            secs.clamp(0.0, duration_secs)
        } else {
            secs.max(0.0)
        };

        let target_ns = (target_secs * 1_000_000_000.0).round() as u64;
        let target_time = gst::ClockTime::from_nseconds(target_ns);
        match self
            .pipeline
            .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE, target_time)
        {
            Ok(()) => {
                let mut guard = lock_state(&self.state);
                guard.position_secs = target_secs;
                if duration_secs <= 0.0 || target_secs < (duration_secs - 0.05).max(0.0) {
                    guard.finished = false;
                }
            }
            Err(err) => {
                record_error(
                    &self.state,
                    format!("failed to seek to {target_secs:.3}s: {err}"),
                );
            }
        }
    }

    pub fn step(&self, delta_secs: f64) {
        if !delta_secs.is_finite() {
            return;
        }
        let target = self.position_secs() + delta_secs;
        self.seek(target);
    }

    pub fn set_track_volume(&self, track_index: usize, volume: f32) {
        let (effective_volume, effective_muted, volume_elem) = {
            let mut guard = lock_state(&self.state);
            guard.mix.set_volume(track_index, volume);
            let (vol, muted) = guard.mix.track_values(track_index);
            let elem = guard.volume_elements.get(track_index).cloned().flatten();
            (vol, muted, elem)
        };

        if let Some(elem) = volume_elem {
            apply_volume_properties(&elem, effective_volume, effective_muted);
        }
    }

    pub fn set_track_muted(&self, track_index: usize, muted: bool) {
        let (effective_volume, effective_muted, volume_elem) = {
            let mut guard = lock_state(&self.state);
            guard.mix.set_muted(track_index, muted);
            let (vol, is_muted) = guard.mix.track_values(track_index);
            let elem = guard.volume_elements.get(track_index).cloned().flatten();
            (vol, is_muted, elem)
        };

        if let Some(elem) = volume_elem {
            apply_volume_properties(&elem, effective_volume, effective_muted);
        }
    }

    pub fn set_trim_loop(&mut self, start: Option<f64>, end: Option<f64>, enabled: bool) {
        let mut guard = lock_state(&self.state);
        guard.trim_start = start.filter(|value| value.is_finite()).map(|v| v.max(0.0));
        guard.trim_end = end.filter(|value| value.is_finite()).map(|v| v.max(0.0));
        guard.loop_playback = enabled;
    }

    pub fn take_latest_frame(&self) -> Option<VideoFrame> {
        self.poll_bus();
        self.refresh_timing();
        self.maybe_loop_playback();
        self.latest_frame
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    pub fn take_latest_frame_and_snapshot(&self) -> (Option<VideoFrame>, PlayerState) {
        self.poll_bus();
        self.refresh_timing();
        self.maybe_loop_playback();
        let frame = self
            .latest_frame
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let snapshot = lock_state(&self.state).snapshot();
        (frame, snapshot)
    }

    #[cfg(test)]
    fn shutdown_sync(&self) {
        if self.shutdown_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }

    pub fn position_secs(&self) -> f64 {
        self.poll_bus();
        self.refresh_timing()
    }

    pub fn snapshot(&self) -> PlayerState {
        self.poll_bus();
        self.refresh_timing();
        self.maybe_loop_playback();
        lock_state(&self.state).snapshot()
    }

    fn refresh_timing(&self) -> f64 {
        let queried_pos = self
            .pipeline
            .query_position::<gst::ClockTime>()
            .map(|t| t.nseconds() as f64 / 1_000_000_000.0);
        let queried_dur = self
            .pipeline
            .query_duration::<gst::ClockTime>()
            .map(|t| t.nseconds() as f64 / 1_000_000_000.0);

        let mut guard = lock_state(&self.state);
        if let Some(dur) = queried_dur {
            if dur.is_finite() && dur >= 0.0 {
                guard.duration_secs = dur;
            }
        }
        if let Some(pos) = queried_pos {
            if pos.is_finite() && pos >= 0.0 {
                guard.position_secs = pos;
            }
        }
        guard.position_secs
    }

    fn maybe_loop_playback(&self) {
        let (playing, loop_enabled, position_secs, duration_secs, trim_start, trim_end) = {
            let guard = lock_state(&self.state);
            (
                guard.playing,
                guard.loop_playback,
                guard.position_secs,
                guard.duration_secs,
                guard.trim_start,
                guard.trim_end,
            )
        };

        if !playing || !loop_enabled {
            return;
        }
        let (start, end) = effective_loop_bounds(duration_secs, trim_start, trim_end);
        if end > start && position_secs >= end {
            self.seek(start);
        }
    }

    fn poll_bus(&self) {
        let Some(bus) = self.pipeline.bus() else {
            return;
        };

        while let Some(msg) = bus.pop() {
            match msg.view() {
                gst::MessageView::Error(err) => {
                    let src = err
                        .src()
                        .map(|s| s.path_string().to_string())
                        .unwrap_or_else(|| "pipeline".to_string());
                    let detail = match err.debug() {
                        Some(debug) => format!("GStreamer error from {src}: {} ({debug})", err.error()),
                        None => format!("GStreamer error from {src}: {}", err.error()),
                    };
                    let mut guard = lock_state(&self.state);
                    guard.error = Some(detail);
                    guard.playing = false;
                }
                gst::MessageView::Eos(_) => {
                    let (loop_enabled, duration_secs, trim_start, trim_end) = {
                        let guard = lock_state(&self.state);
                        (
                            guard.loop_playback,
                            guard.duration_secs,
                            guard.trim_start,
                            guard.trim_end,
                        )
                    };
                    let (start, end) = effective_loop_bounds(duration_secs, trim_start, trim_end);
                    if loop_enabled && end > start {
                        lock_state(&self.state).finished = false;
                        self.seek(start);
                    } else {
                        self.pause();
                        let mut guard = lock_state(&self.state);
                        guard.finished = true;
                        if guard.duration_secs > 0.0 {
                            guard.position_secs = guard.duration_secs;
                        }
                    }
                }
                gst::MessageView::DurationChanged(_) => {
                    if let Some(dur) = self.pipeline.query_duration::<gst::ClockTime>() {
                        lock_state(&self.state).duration_secs =
                            dur.nseconds() as f64 / 1_000_000_000.0;
                    }
                }
                gst::MessageView::StateChanged(sc)
                    if sc.src() == Some(self.pipeline.upcast_ref())
                        && sc.pending() == gst::State::VoidPending =>
                {
                    let (state_res, current, pending) = self.pipeline.state(gst::ClockTime::ZERO);
                    if state_res.is_ok() && pending == gst::State::VoidPending {
                        lock_state(&self.state).playing = current == gst::State::Playing;
                    }
                }
                _ => {}
            }
        }
    }
}

impl Drop for GStreamerPlayer {
    fn drop(&mut self) {
        if self.shutdown_started.swap(true, Ordering::AcqRel) {
            return;
        }
        {
            let mut guard = lock_state(&self.state);
            guard.audio_mixer = None;
            guard.volume_elements = [None, None];
        }
        *self
            .latest_frame
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;

        let pipeline = self.pipeline.clone();
        if std::thread::Builder::new()
            .name("trophy-gst-teardown".to_string())
            .spawn(move || {
                let _ = pipeline.set_state(gst::State::Null);
            })
            .is_err()
        {
            let _ = self.pipeline.set_state(gst::State::Null);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn clamp_track_volume_and_mute_state() {
        assert_eq!(clamp_volume(-0.5), 0.0);
        assert_eq!(clamp_volume(0.0), 0.0);
        assert_eq!(clamp_volume(0.75), 0.75);
        assert_eq!(clamp_volume(1.5), 1.5);
        assert_eq!(clamp_volume(2.5), 1.5);
        assert_eq!(clamp_volume(f32::NAN), 0.0);

        // Dual-track: clamping and independent mute state.
        let mut dual = TrackMixState::new(2);
        assert!(dual.track2_enabled());
        assert_eq!(dual.track1_volume, 1.0);
        assert!(!dual.track1_muted);
        assert_eq!(dual.track2_volume, 1.0);
        assert!(!dual.track2_muted);

        dual.set_volume(0, 2.0);
        dual.set_volume(1, -0.2);
        assert_eq!(dual.track1_volume, 1.5);
        assert_eq!(dual.track2_volume, 0.0);

        dual.set_muted(0, true);
        assert!(dual.track1_muted);
        assert!(!dual.track2_muted);

        dual.set_muted(1, true);
        dual.set_muted(0, false);
        assert!(!dual.track1_muted);
        assert!(dual.track2_muted);

        // Single-track fallback: Track 2 is disabled gracefully.
        let mut single = TrackMixState::new(1);
        assert!(!single.track2_enabled());
        assert_eq!(single.track1_volume, 1.0);
        assert!(!single.track1_muted);
        assert_eq!(single.track2_volume, 0.0);
        assert!(single.track2_muted);

        single.set_volume(1, 1.2);
        single.set_muted(1, false);
        assert_eq!(single.track2_volume, 0.0);
        assert!(single.track2_muted);
    }

    #[test]
    fn effective_loop_bounds_respects_trim_and_defaults() {
        // Unset trim falls back to full duration.
        assert_eq!(effective_loop_bounds(30.0, None, None), (0.0, 30.0));

        // Explicit trim range returns exact start/end.
        assert_eq!(
            effective_loop_bounds(30.0, Some(5.0), Some(18.5)),
            (5.0, 18.5)
        );

        // Partial trim bounds fill the missing side.
        assert_eq!(effective_loop_bounds(30.0, Some(4.0), None), (4.0, 30.0));
        assert_eq!(effective_loop_bounds(30.0, None, Some(12.0)), (0.0, 12.0));

        // Out-of-range bounds clamp to 0.0..=duration.
        assert_eq!(
            effective_loop_bounds(30.0, Some(-3.0), Some(45.0)),
            (0.0, 30.0)
        );

        // Inverted or zero-width trim falls back to full duration.
        assert_eq!(
            effective_loop_bounds(30.0, Some(20.0), Some(10.0)),
            (0.0, 30.0)
        );
        assert_eq!(
            effective_loop_bounds(30.0, Some(15.0), Some(15.0)),
            (0.0, 30.0)
        );

        // Invalid/unknown duration yields (0.0, 0.0).
        assert_eq!(effective_loop_bounds(0.0, Some(2.0), Some(5.0)), (0.0, 0.0));
        assert_eq!(effective_loop_bounds(-1.0, None, None), (0.0, 0.0));
    }

    #[test]
    fn should_restart_on_play_rewinds_on_finished_and_end_of_clip() {
        // Finished clip rewinds to start when Loop is off.
        assert_eq!(
            should_restart_on_play(true, false, 15.0, 30.0, None, None),
            Some(0.0)
        );
        // Reaching the end of the clip (within 50ms tolerance) rewinds even if EOS flag wasn't set.
        assert_eq!(
            should_restart_on_play(false, false, 29.96, 30.0, None, None),
            Some(0.0)
        );
        // Mid-clip resume does not rewind.
        assert_eq!(
            should_restart_on_play(false, false, 10.0, 30.0, None, None),
            None
        );
        // Loop mode restarts at trim_start when outside [trim_start, trim_end).
        assert_eq!(
            should_restart_on_play(false, true, 2.0, 30.0, Some(4.0), Some(20.0)),
            Some(4.0)
        );
        assert_eq!(
            should_restart_on_play(false, true, 20.0, 30.0, Some(4.0), Some(20.0)),
            Some(4.0)
        );
        // Loop mode resumes in place when inside [trim_start, trim_end).
        assert_eq!(
            should_restart_on_play(false, true, 12.0, 30.0, Some(4.0), Some(20.0)),
            None
        );
    }

    #[test]
    fn copy_bgra_rows_strips_stride_padding_and_rejects_short_buffers() {
        // 2x2 BGRA image where each row has 8 bytes of pixels + 4 bytes of padding.
        let padded = [
            1, 2, 3, 255, 4, 5, 6, 255, 0, 0, 0, 0, // row 0 (stride 12)
            7, 8, 9, 255, 10, 11, 12, 255, // row 1 (no trailing padding required)
        ];
        let frame = copy_bgra_rows(&padded, 2, 2, 12).expect("valid padded frame");
        assert_eq!(frame.width, 2);
        assert_eq!(frame.height, 2);
        assert_eq!(
            frame.bgra,
            vec![1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]
        );

        let tight = [
            1, 2, 3, 255, 4, 5, 6, 255, // row 0 (stride 8)
            7, 8, 9, 255, 10, 11, 12, 255, // row 1 (stride 8)
        ];
        let tight_frame = copy_bgra_rows(&tight, 2, 2, 8).expect("valid tightly packed frame");
        assert_eq!(tight_frame.width, 2);
        assert_eq!(tight_frame.height, 2);
        assert_eq!(tight_frame.bgra, tight);

        assert!(copy_bgra_rows(&padded[..19], 2, 2, 12).is_none());
        assert!(copy_bgra_rows(&padded, 2, 2, 4).is_none());
        assert!(copy_bgra_rows(&padded, 0, 2, 12).is_none());
        assert!(copy_bgra_rows(&padded, 2, 2, -12).is_none());
    }

    #[test]
    fn extract_bgra_frame_reads_synthetic_sample_and_handles_preroll() {
        ensure_gst_init().expect("gstreamer should initialize");

        let caps = gst_video::VideoCapsBuilder::new()
            .format(gst_video::VideoFormat::Bgra)
            .width(2)
            .height(2)
            .framerate(gst::Fraction::new(30, 1))
            .build();
        let pixels = vec![
            10, 20, 30, 255, 40, 50, 60, 255, // row 0
            70, 80, 90, 255, 100, 110, 120, 255, // row 1
        ];
        let buffer = gst::Buffer::from_slice(pixels.clone());
        let sample = gst::Sample::builder()
            .caps(&caps)
            .buffer(&buffer)
            .build();

        let frame = extract_bgra_frame(&sample).expect("valid synthetic BGRA sample");
        assert_eq!(frame.width, 2);
        assert_eq!(frame.height, 2);
        assert_eq!(frame.bgra, pixels);

        // Missing buffer or caps returns None cleanly.
        let no_buffer = gst::Sample::builder().caps(&caps).build();
        assert!(extract_bgra_frame(&no_buffer).is_none());
        let no_caps = gst::Sample::builder().buffer(&buffer).build();
        assert!(extract_bgra_frame(&no_caps).is_none());

        // Pushing a preroll buffer into a Paused appsink must trigger new_preroll.
        let appsink = gst_app::AppSink::builder()
            .name("test_preroll_appsink")
            .sync(false)
            .drop(true)
            .max_buffers(2)
            .caps(&caps)
            .build();
        let latest_frame = Arc::new(Mutex::new(None));
        let frame_notify = Arc::new(Notify::new());
        configure_appsink_callbacks(&appsink, &latest_frame, &frame_notify);

        let appsrc = gst_app::AppSrc::builder()
            .name("test_preroll_appsrc")
            .caps(&caps)
            .build();
        let pipeline = gst::Pipeline::new();
        pipeline
            .add_many([appsrc.upcast_ref::<gst::Element>(), appsink.upcast_ref()])
            .expect("add test elements");
        appsrc.link(&appsink).expect("link appsrc to appsink");
        pipeline
            .set_state(gst::State::Paused)
            .expect("transition test pipeline to Paused");
        appsrc
            .push_buffer(gst::Buffer::from_slice(pixels.clone()))
            .expect("push preroll buffer");
        let _ = pipeline.state(gst::ClockTime::from_seconds(2));

        let delivered = latest_frame
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let _ = pipeline.set_state(gst::State::Null);

        assert_eq!(
            delivered,
            Some(VideoFrame {
                width: 2,
                height: 2,
                bgra: pixels,
            })
        );
    }

    #[test]
    fn player_smoke_test_if_plugins_present() {
        gstreamer::init().expect("gstreamer should initialize");

        let has_matroskademux = gstreamer::ElementFactory::find("matroskademux").is_some();
        let has_opusdec = gstreamer::ElementFactory::find("opusdec").is_some();
        if !has_matroskademux || !has_opusdec {
            println!(
                "SKIPPED player_smoke_test_if_plugins_present: missing required GStreamer plugins (matroskademux={}, opusdec={})",
                has_matroskademux, has_opusdec
            );
            return;
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let clip_path = dir.path().join("dual_opus.mkv");
        let status = Command::new("ffmpeg")
            .stdin(std::process::Stdio::null())
            .args([
                "-nostdin",
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=64x64:d=0.5",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=0.5",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:duration=0.5",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "libopus",
            ])
            .arg(&clip_path)
            .status()
            .expect("ffmpeg should run to build synthetic clip");
        assert!(status.success(), "ffmpeg failed with status {status}");

        let player = GStreamerPlayer::open(&clip_path, 2).expect("open dual-track MKV");
        let state = player.snapshot();
        assert_eq!(state.error, None, "unexpected player error: {:?}", state.error);
        assert_eq!(state.audio_track_count, 2);
        drop(player);
    }

    #[test]
    fn player_pause_resume_and_seek_advance_playback_if_plugins_present() {
        gstreamer::init().expect("gstreamer should initialize");

        let has_matroskademux = gstreamer::ElementFactory::find("matroskademux").is_some();
        let has_opusdec = gstreamer::ElementFactory::find("opusdec").is_some();
        let has_audio_sink = gstreamer::ElementFactory::find("autoaudiosink").is_some()
            || gstreamer::ElementFactory::find("pipewiresink").is_some();
        if !has_matroskademux || !has_opusdec || !has_audio_sink {
            println!(
                "SKIPPED player_pause_resume_and_seek_advance_playback_if_plugins_present: missing plugins (matroskademux={}, opusdec={}, audio_sink={})",
                has_matroskademux, has_opusdec, has_audio_sink
            );
            return;
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let clip_path = dir.path().join("pause_resume_dual_opus.mkv");
        let status = Command::new("ffmpeg")
            .stdin(std::process::Stdio::null())
            .args([
                "-nostdin",
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x64:rate=30:duration=3",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=3",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:duration=3",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "libopus",
            ])
            .arg(&clip_path)
            .status()
            .expect("ffmpeg should run to build synthetic clip");
        assert!(status.success(), "ffmpeg failed with status {status}");

        let poll_for = |player: &GStreamerPlayer, duration_ms: u64| -> (u32, PlayerState) {
            let start = std::time::Instant::now();
            let mut frames = 0u32;
            while start.elapsed() < std::time::Duration::from_millis(duration_ms) {
                if player.take_latest_frame().is_some() {
                    frames += 1;
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            if player.take_latest_frame().is_some() {
                frames += 1;
            }
            (frames, player.snapshot())
        };

        let player = GStreamerPlayer::open(&clip_path, 2).expect("open dual-track MKV");

        // 1. Wait up to 2s for initial preroll frame.
        let preroll_start = std::time::Instant::now();
        let mut got_preroll = false;
        while preroll_start.elapsed() < std::time::Duration::from_secs(2) {
            if player.take_latest_frame().is_some() {
                got_preroll = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let open_state = player.snapshot();
        assert_eq!(open_state.error, None, "open error: {:?}", open_state.error);
        assert!(got_preroll, "expected initial preroll frame within 2s");

        // 2. Initial play.
        player.play();
        let (play1_frames, play1_state) = poll_for(&player, 400);
        assert!(play1_state.playing, "expected playing=true during play1");
        assert_eq!(play1_state.error, None, "play1 error: {:?}", play1_state.error);
        assert!(play1_frames >= 1, "expected frames during play1, got {play1_frames}");
        assert!(
            play1_state.position_secs > 0.1,
            "expected position_secs > 0.1 during play1, got {}",
            play1_state.position_secs
        );

        // 3. Pause.
        player.pause();
        let (_pause_frames, paused_state) = poll_for(&player, 250);
        assert!(!paused_state.playing, "expected playing=false after pause");
        assert_eq!(paused_state.error, None, "pause error: {:?}", paused_state.error);
        let paused_pos = paused_state.position_secs;

        // 4. Resume from pause.
        player.play();
        let (resumed_frames, resumed_state) = poll_for(&player, 500);
        assert!(resumed_state.playing, "expected playing=true after resume");
        assert_eq!(resumed_state.error, None, "resume error: {:?}", resumed_state.error);
        assert!(
            resumed_frames >= 1,
            "expected frames after resuming from pause, got {resumed_frames}"
        );
        assert!(
            resumed_state.position_secs > paused_pos + 0.15,
            "expected position to advance after resume: paused={paused_pos}, resumed={}",
            resumed_state.position_secs
        );

        // 5. Rapid toggle_play pause->play + seek(1.5) + play.
        player.toggle_play();
        std::thread::sleep(std::time::Duration::from_millis(5));
        player.toggle_play();
        player.seek(1.5);
        player.play();
        let (seek_frames, seek_state) = poll_for(&player, 450);
        assert!(seek_state.playing, "expected playing=true after rapid toggle+seek");
        assert_eq!(seek_state.error, None, "seek error: {:?}", seek_state.error);
        assert!(
            seek_frames >= 1,
            "expected frames after rapid toggle+seek, got {seek_frames}"
        );
        assert!(
            seek_state.position_secs >= 1.5,
            "expected position_secs >= 1.5 after seek, got {}",
            seek_state.position_secs
        );

        player.shutdown_sync();
    }

    #[test]
    fn player_rapid_open_close_does_not_hang_if_plugins_present() {
        gstreamer::init().expect("gstreamer should initialize");

        let has_matroskademux = gstreamer::ElementFactory::find("matroskademux").is_some();
        let has_opusdec = gstreamer::ElementFactory::find("opusdec").is_some();
        let has_audio_sink = gstreamer::ElementFactory::find("autoaudiosink").is_some()
            || gstreamer::ElementFactory::find("pipewiresink").is_some();
        if !has_matroskademux || !has_opusdec || !has_audio_sink {
            println!(
                "SKIPPED player_rapid_open_close_does_not_hang_if_plugins_present: missing plugins (matroskademux={}, opusdec={}, audio_sink={})",
                has_matroskademux, has_opusdec, has_audio_sink
            );
            return;
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let clip_path = dir.path().join("rapid_close_dual_opus.mkv");
        let status = Command::new("ffmpeg")
            .stdin(std::process::Stdio::null())
            .args([
                "-nostdin",
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x64:rate=30:duration=2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:duration=2",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "libopus",
            ])
            .arg(&clip_path)
            .status()
            .expect("ffmpeg should run to build synthetic clip");
        assert!(status.success(), "ffmpeg failed with status {status}");

        let p1 = GStreamerPlayer::open(&clip_path, 2).expect("open 1");
        std::thread::sleep(std::time::Duration::from_millis(50));
        p1.shutdown_sync();

        let p2 = GStreamerPlayer::open(&clip_path, 2).expect("open 2");
        std::thread::sleep(std::time::Duration::from_millis(100));
        p2.shutdown_sync();

        let p3 = GStreamerPlayer::open(&clip_path, 2).expect("open 3");
        p3.play();
        std::thread::sleep(std::time::Duration::from_millis(200));
        drop(p3);
    }
}
