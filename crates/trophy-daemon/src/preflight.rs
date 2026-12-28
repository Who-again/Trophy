use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

const REQUIRED_BINARIES: [&str; 4] = ["gpu-screen-recorder", "ffmpeg", "ffprobe", "wl-copy"];
const REQUIRED_GST_ELEMENTS: [&str; 3] = ["matroskademux", "opusdec", "autoaudiosink"];

/// Summary of runtime binary and GStreamer element availability required by Trophy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreflightReport {
    pub missing_binaries: Vec<String>,
    pub missing_gst_elements: Vec<String>,
    pub install_hint: Option<String>,
}

impl PreflightReport {
    /// Builds a `PreflightReport` from already-probed missing binaries and GStreamer elements.
    pub fn from_missing(
        missing_binaries: Vec<String>,
        missing_gst_elements: Vec<String>,
    ) -> Self {
        let install_hint = build_install_hint(&missing_binaries, &missing_gst_elements);
        Self {
            missing_binaries,
            missing_gst_elements,
            install_hint,
        }
    }

    /// Returns `true` when all required runtime binaries and GStreamer elements are present.
    pub fn is_ok(&self) -> bool {
        self.missing_binaries.is_empty() && self.missing_gst_elements.is_empty()
    }

    /// Returns all missing binary and GStreamer element names in deterministic order.
    pub fn missing_items(&self) -> Vec<String> {
        let mut items =
            Vec::with_capacity(self.missing_binaries.len() + self.missing_gst_elements.len());
        items.extend(self.missing_binaries.iter().cloned());
        items.extend(self.missing_gst_elements.iter().cloned());
        items
    }
}

/// Checks required runtime binaries and GStreamer elements on the local system.
pub fn run_preflight() -> PreflightReport {
    let path_var = std::env::var_os("PATH");
    let missing_binaries = REQUIRED_BINARIES
        .iter()
        .filter(|bin| !binary_exists_in_path(bin, path_var.as_deref()))
        .map(|bin| (*bin).to_string())
        .collect();

    let missing_gst_elements = REQUIRED_GST_ELEMENTS
        .iter()
        .filter(|elem| !gst_element_exists(elem))
        .map(|elem| (*elem).to_string())
        .collect();

    PreflightReport::from_missing(missing_binaries, missing_gst_elements)
}

fn build_install_hint(
    missing_binaries: &[String],
    missing_gst_elements: &[String],
) -> Option<String> {
    if missing_binaries.is_empty() && missing_gst_elements.is_empty() {
        return None;
    }

    let mut packages = Vec::new();
    let mut seen = HashSet::new();

    for item in missing_binaries.iter().chain(missing_gst_elements.iter()) {
        let pkg = package_for_missing_item(item);
        if seen.insert(pkg) {
            packages.push(pkg);
        }
    }

    Some(format!(
        "Install missing runtime dependencies (e.g. on Arch/CachyOS: sudo pacman -S {})",
        packages.join(" ")
    ))
}

fn package_for_missing_item(item: &str) -> &str {
    match item {
        "gpu-screen-recorder" => "gpu-screen-recorder",
        "ffmpeg" | "ffprobe" => "ffmpeg",
        "wl-copy" => "wl-clipboard",
        "matroskademux" | "autoaudiosink" => "gst-plugins-good",
        "opusdec" => "gst-plugins-base",
        "pipewiresink" => "gst-plugin-pipewire",
        other => other,
    }
}

fn binary_exists_in_path(binary: &str, path_var: Option<&OsStr>) -> bool {
    if binary.contains('/') {
        return is_executable_file(Path::new(binary));
    }

    let Some(path_var) = path_var else {
        return false;
    };

    std::env::split_paths(path_var).any(|dir| is_executable_file(&dir.join(binary)))
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

fn gst_element_exists(element: &str) -> bool {
    Command::new("gst-inspect-1.0")
        .arg(element)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::Permissions;
    use tempfile::TempDir;

    #[test]
    fn preflight_install_hint_mentions_missing_packages() {
        let report = PreflightReport::from_missing(
            vec!["gpu-screen-recorder".to_string()],
            vec!["matroskademux".to_string(), "opusdec".to_string()],
        );

        assert!(!report.is_ok());
        assert_eq!(
            report.missing_items(),
            vec![
                "gpu-screen-recorder".to_string(),
                "matroskademux".to_string(),
                "opusdec".to_string(),
            ]
        );

        let hint = report
            .install_hint
            .as_deref()
            .expect("expected install_hint when dependencies are missing");
        assert!(hint.contains("gpu-screen-recorder"), "hint: {hint}");
        assert!(hint.contains("gst-plugins-good"), "hint: {hint}");
        assert!(hint.contains("gst-plugins-base"), "hint: {hint}");
    }

    #[test]
    fn preflight_report_ok_when_nothing_missing() {
        let report = PreflightReport::from_missing(Vec::new(), Vec::new());
        assert!(report.is_ok());
        assert!(report.missing_items().is_empty());
        assert_eq!(report.install_hint, None);
    }

    #[test]
    fn binary_exists_in_path_checks_executable_bit() {
        let dir = TempDir::new().expect("tempdir");
        let non_exec = dir.path().join("non_exec_tool");
        std::fs::write(&non_exec, "#!/bin/sh\n").expect("write non_exec");
        std::fs::set_permissions(&non_exec, Permissions::from_mode(0o644)).expect("chmod 644");

        let exec = dir.path().join("exec_tool");
        std::fs::write(&exec, "#!/bin/sh\n").expect("write exec");
        std::fs::set_permissions(&exec, Permissions::from_mode(0o755)).expect("chmod 755");

        let path_os = dir.path().as_os_str();
        assert!(!binary_exists_in_path("non_exec_tool", Some(path_os)));
        assert!(binary_exists_in_path("exec_tool", Some(path_os)));
        assert!(!binary_exists_in_path("missing_tool", Some(path_os)));
    }

    #[test]
    fn preflight_deduplicates_shared_packages_in_hint() {
        let report = PreflightReport::from_missing(
            vec!["ffmpeg".to_string(), "ffprobe".to_string()],
            Vec::new(),
        );
        let hint = report.install_hint.expect("install hint");
        assert_eq!(hint.matches("ffmpeg").count(), 1, "hint: {hint}");
    }
}
