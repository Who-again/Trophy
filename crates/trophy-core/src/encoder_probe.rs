use std::collections::HashSet;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::models::Encoder;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderAvailability {
    pub encoder: Encoder,
    pub available: bool,
    pub reason: Option<String>,
}

const NVENC_ENCODER_SPECS: [(Encoder, &str, &str, &str); 3] = [
    (Encoder::NvencH264, "h264", "h264_nvenc", "NVENC H.264"),
    (Encoder::NvencHevc, "hevc", "hevc_nvenc", "NVENC HEVC"),
    (Encoder::NvencAv1, "av1", "av1_nvenc", "NVENC AV1"),
];

/// Parses `gpu-screen-recorder --info` and `ffmpeg -hide_banner -encoders` outputs
/// into per-encoder availability entries.
pub fn parse_gsr_info_encoders(
    gsr_info_output: &str,
    ffmpeg_encoders_output: &str,
) -> Vec<EncoderAvailability> {
    let gsr_available = !gsr_info_output.trim().is_empty();
    let gsr_codecs = extract_gsr_video_codecs(gsr_info_output);
    let ffmpeg_encoders = extract_ffmpeg_encoders(ffmpeg_encoders_output);

    let mut result = Vec::with_capacity(NVENC_ENCODER_SPECS.len() + 1);

    for (encoder, gsr_codec, ffmpeg_name, label) in NVENC_ENCODER_SPECS {
        let reason = if !gsr_available {
            Some("gpu-screen-recorder capability info is unavailable".to_string())
        } else if !gsr_codecs.contains(gsr_codec) {
            Some(format!(
                "{label} is not supported by this GPU (not reported by gpu-screen-recorder --info)"
            ))
        } else if !ffmpeg_encoders.contains(ffmpeg_name) {
            Some(format!("ffmpeg encoder '{ffmpeg_name}' is not available"))
        } else {
            None
        };

        result.push(EncoderAvailability {
            encoder,
            available: reason.is_none(),
            reason,
        });
    }

    let x264_reason = if ffmpeg_encoders.contains("libx264") {
        None
    } else {
        Some("ffmpeg encoder 'libx264' is not available".to_string())
    };
    result.push(EncoderAvailability {
        encoder: Encoder::X264,
        available: x264_reason.is_none(),
        reason: x264_reason,
    });

    result
}

/// Probes the local system using `gpu-screen-recorder --info` and `ffmpeg -hide_banner -encoders`.
pub fn probe_available_encoders() -> Vec<EncoderAvailability> {
    let gsr_output = run_command_output("gpu-screen-recorder", &["--info"]);
    let ffmpeg_output = run_command_output("ffmpeg", &["-hide_banner", "-encoders"]);
    parse_gsr_info_encoders(&gsr_output, &ffmpeg_output)
}

fn run_command_output(program: &str, args: &[&str]) -> String {
    let Ok(output) = Command::new(program).args(args).output() else {
        return String::new();
    };
    if !output.status.success() {
        return String::new();
    }
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn parse_section_header(line: &str) -> Option<&str> {
    let (prefix, rest) = line.split_once('=')?;
    if prefix.trim().eq_ignore_ascii_case("section") {
        Some(rest.trim())
    } else {
        None
    }
}

fn extract_gsr_video_codecs(output: &str) -> HashSet<String> {
    let has_sections = output
        .lines()
        .any(|line| parse_section_header(line.trim()).is_some());

    let mut codecs = HashSet::new();
    let mut in_video_codecs_section = !has_sections;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(section) = parse_section_header(line) {
            let section_name = section.to_ascii_lowercase();
            in_video_codecs_section = section_name == "video_codecs" || section_name == "codecs";
            continue;
        }
        if !in_video_codecs_section {
            continue;
        }

        for token in line.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':')) {
            if let Some(normalized) = normalize_gsr_codec_token(token) {
                codecs.insert(normalized.to_string());
            }
        }
    }

    codecs
}

fn normalize_gsr_codec_token(token: &str) -> Option<&'static str> {
    match token.trim().to_ascii_lowercase().as_str() {
        "h264" | "h.264" => Some("h264"),
        "hevc" | "h265" | "h.265" => Some("hevc"),
        "av1" => Some("av1"),
        _ => None,
    }
}

fn extract_ffmpeg_encoders(output: &str) -> HashSet<String> {
    let mut encoders = HashSet::new();
    let mut saw_flag_row = false;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line == "Encoders:" || line.starts_with("---") || line.contains(" = ")
        {
            continue;
        }

        let mut tokens = line.split_whitespace();
        let Some(first) = tokens.next() else {
            continue;
        };

        if is_ffmpeg_flag_column(first) {
            saw_flag_row = true;
            if let Some(name) = tokens.next() {
                encoders.insert(name.to_ascii_lowercase());
            }
        }
    }

    if saw_flag_row {
        return encoders;
    }

    // Fallback only for minimal mocks listing bare encoder identifiers without flag rows or prose.
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = line
            .split(|c: char| c.is_whitespace() || c == ',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect();
        if !tokens.is_empty() && tokens.iter().all(|t| is_bare_encoder_identifier(t)) {
            for token in tokens {
                encoders.insert(token.to_ascii_lowercase());
            }
        }
    }

    encoders
}

fn is_bare_encoder_identifier(token: &str) -> bool {
    !token.is_empty()
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && (token.contains('_') || token.starts_with("lib"))
}

fn is_ffmpeg_flag_column(token: &str) -> bool {
    token.len() == 6
        && matches!(token.as_bytes()[0], b'V' | b'A' | b'S')
        && token
            .bytes()
            .skip(1)
            .all(|b| b.is_ascii_uppercase() || b == b'.')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_encoder(list: &[EncoderAvailability], encoder: Encoder) -> &EncoderAvailability {
        list.iter()
            .find(|item| item.encoder == encoder)
            .expect("encoder should be present in availability list")
    }

    #[test]
    fn encoder_probe_disables_av1_on_ga104() {
        let gsr_info = "\
SECTION=gpu_info
vendor=nvidia
SECTION=video_codecs
h264
hevc
SECTION=audio_codecs
opus
aac
";
        let ffmpeg_encoders = "\
Encoders:
 V..... = Video
 ------
 V....D av1_nvenc            NVIDIA NVENC av1 encoder (codec av1)
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V....D hevc_nvenc           NVIDIA NVENC hevc encoder (codec hevc)
 V..... libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-2 Part 2 (codec h264)
";

        let result = parse_gsr_info_encoders(gsr_info, ffmpeg_encoders);

        let h264 = find_encoder(&result, Encoder::NvencH264);
        assert!(h264.available);
        assert_eq!(h264.reason, None);

        let hevc = find_encoder(&result, Encoder::NvencHevc);
        assert!(hevc.available);
        assert_eq!(hevc.reason, None);

        let x264 = find_encoder(&result, Encoder::X264);
        assert!(x264.available);
        assert_eq!(x264.reason, None);

        let av1 = find_encoder(&result, Encoder::NvencAv1);
        assert!(!av1.available);
        assert!(
            av1.reason.as_deref().is_some_and(|r| !r.is_empty()),
            "expected non-empty reason for unavailable NvencAv1"
        );
    }

    #[test]
    fn encoder_probe_handles_missing_gsr_output() {
        let ffmpeg_encoders = "\
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V....D hevc_nvenc           NVIDIA NVENC hevc encoder (codec hevc)
 V....D av1_nvenc            NVIDIA NVENC av1 encoder (codec av1)
 V..... libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-2 Part 2 (codec h264)
";

        let result = parse_gsr_info_encoders("", ffmpeg_encoders);

        for enc in [Encoder::NvencH264, Encoder::NvencHevc, Encoder::NvencAv1] {
            let entry = find_encoder(&result, enc);
            assert!(
                !entry.available,
                "{enc:?} should be unavailable without GSR"
            );
            assert!(
                entry.reason.as_deref().is_some_and(|r| !r.is_empty()),
                "{enc:?} should have a non-empty reason"
            );
        }

        let x264 = find_encoder(&result, Encoder::X264);
        assert!(x264.available);
        assert_eq!(x264.reason, None);
    }

    #[test]
    fn encoder_probe_handles_flat_gsr_output_and_missing_ffmpeg_encoder() {
        let gsr_info = "Supported video codecs: h264, hevc, av1";
        let ffmpeg_encoders = "\
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V..... libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-2 Part 2 (codec h264)
";

        let result = parse_gsr_info_encoders(gsr_info, ffmpeg_encoders);

        assert!(find_encoder(&result, Encoder::NvencH264).available);
        assert!(find_encoder(&result, Encoder::X264).available);

        let hevc = find_encoder(&result, Encoder::NvencHevc);
        assert!(!hevc.available);
        assert!(hevc
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("hevc_nvenc")));

        let av1 = find_encoder(&result, Encoder::NvencAv1);
        assert!(!av1.available);
        assert!(av1
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("av1_nvenc")));
    }

    #[test]
    fn encoder_probe_ignores_codecs_outside_lowercase_video_codecs_section() {
        let gsr_info = "\
section=system_info
gpu=RTX 3060
section=video_codecs
h264
hevc
section=video_yuv444
av1
section=capture_options
screen
section=image_formats
png
";
        let ffmpeg_encoders = "\
 V....D av1_nvenc            NVIDIA NVENC av1 encoder (codec av1)
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V....D hevc_nvenc           NVIDIA NVENC hevc encoder (codec hevc)
 V..... libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-2 Part 2 (codec h264)
";

        let result = parse_gsr_info_encoders(gsr_info, ffmpeg_encoders);

        assert!(find_encoder(&result, Encoder::NvencH264).available);
        assert!(find_encoder(&result, Encoder::NvencHevc).available);
        assert!(find_encoder(&result, Encoder::X264).available);

        let av1 = find_encoder(&result, Encoder::NvencAv1);
        assert!(!av1.available);
        assert!(av1.reason.as_deref().is_some_and(|r| !r.is_empty()));
    }

    #[test]
    fn encoder_probe_ignores_ffmpeg_prose_mentioning_unavailable_encoder() {
        let gsr_info = "\
section=video_codecs
h264
hevc
av1
";
        let ffmpeg_encoders = "\
Encoders:
 V..... = Video
 ------
warning: av1_nvenc disabled or failed to probe
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V....D hevc_nvenc           NVIDIA NVENC hevc encoder (codec hevc)
 V..... libx264              libx264 H.264 / AVC / MPEG-4 AVC / MPEG-2 Part 2 (codec h264)
";

        let result = parse_gsr_info_encoders(gsr_info, ffmpeg_encoders);

        assert!(find_encoder(&result, Encoder::NvencH264).available);
        assert!(find_encoder(&result, Encoder::NvencHevc).available);
        assert!(find_encoder(&result, Encoder::X264).available);

        let av1 = find_encoder(&result, Encoder::NvencAv1);
        assert!(!av1.available);
        assert!(av1
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("av1_nvenc")));

        // Prose-only output without flag rows must not falsely enable any encoder.
        let prose_only = parse_gsr_info_encoders(
            gsr_info,
            "error: av1_nvenc, h264_nvenc, hevc_nvenc, and libx264 failed",
        );
        for enc in [
            Encoder::NvencH264,
            Encoder::NvencHevc,
            Encoder::NvencAv1,
            Encoder::X264,
        ] {
            assert!(!find_encoder(&prose_only, enc).available);
        }
    }

    #[test]
    fn probe_available_encoders_returns_all_variants_without_panicking() {
        let result = probe_available_encoders();
        assert_eq!(result.len(), 4);
        for enc in [
            Encoder::NvencH264,
            Encoder::NvencHevc,
            Encoder::NvencAv1,
            Encoder::X264,
        ] {
            let _ = find_encoder(&result, enc);
        }
    }
}
