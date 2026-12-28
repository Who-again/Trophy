use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// PipeWire / PulseAudio device descriptor suitable for `gpu-screen-recorder -a`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub label: String,
}

/// Parses `pactl list sinks` (`is_source = false`) or `pactl list sources` (`is_source = true`)
/// output into `AudioDevice` entries.
///
/// Desktop sinks receive a `.monitor` suffix so they can be passed directly as capture sources;
/// `.monitor` entries are excluded when listing microphone sources.
pub fn parse_pactl_devices(output: &str, is_source: bool) -> Vec<AudioDevice> {
    let header_prefix = if is_source { "Source #" } else { "Sink #" };
    let mut devices = Vec::new();
    let mut current_name: Option<String> = None;
    let mut current_desc: Option<String> = None;
    let mut nested_section_indent: Option<usize> = None;
    let mut in_target_block = false;

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let indent = line
            .bytes()
            .take_while(|b| *b == b'\t' || *b == b' ')
            .count();
        if indent == 0 {
            flush_device(
                &mut devices,
                current_name.take(),
                current_desc.take(),
                is_source,
            );
            nested_section_indent = None;
            in_target_block = trimmed.starts_with(header_prefix);
            continue;
        }

        if !in_target_block {
            continue;
        }

        if let Some(section_indent) = nested_section_indent {
            if indent > section_indent {
                continue;
            }
            nested_section_indent = None;
        }

        if matches!(trimmed, "Properties:" | "Ports:" | "Formats:") {
            nested_section_indent = Some(indent);
            continue;
        }

        if let Some(name) = trimmed.strip_prefix("Name:") {
            current_name = Some(name.trim().to_string());
        } else if let Some(desc) = trimmed.strip_prefix("Description:") {
            current_desc = Some(desc.trim().to_string());
        }
    }

    flush_device(&mut devices, current_name, current_desc, is_source);
    devices
}

/// Discovers desktop output sinks via `pactl list sinks` and returns their `.monitor` IDs.
pub fn list_desktop_sinks() -> Result<Vec<AudioDevice>> {
    run_pactl_list(&["list", "sinks"], false)
}

/// Discovers physical/virtual microphone sources via `pactl list sources`, excluding `.monitor` devices.
pub fn list_mic_sources() -> Result<Vec<AudioDevice>> {
    run_pactl_list(&["list", "sources"], true)
}

fn run_pactl_list(args: &[&str], is_source: bool) -> Result<Vec<AudioDevice>> {
    let output = Command::new("pactl")
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .context("failed to execute pactl")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "pactl {} failed ({}): {}",
            args.join(" "),
            output.status,
            stderr.trim()
        );
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_pactl_devices(&stdout, is_source))
}

fn flush_device(
    devices: &mut Vec<AudioDevice>,
    name: Option<String>,
    desc: Option<String>,
    is_source: bool,
) {
    let Some(name) = name.filter(|n| !n.is_empty()) else {
        return;
    };

    if is_source && name.ends_with(".monitor") {
        return;
    }

    let id = if !is_source && !name.ends_with(".monitor") {
        format!("{name}.monitor")
    } else {
        name.clone()
    };

    let label = desc.filter(|d| !d.is_empty()).unwrap_or(name);
    devices.push(AudioDevice { id, label });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_PACTL_SINKS: &str = "\
Sink #47
\tState: RUNNING
\tName: alsa_output.pci-0000_0c_00.4.analog-stereo
\tDescription: Starship/Matisse HD Audio Controller Analog Stereo
\tDriver: PipeWire
\tSample Specification: s32le 2ch 48000Hz
\tMute: no
\tMonitor Source: alsa_output.pci-0000_0c_00.4.analog-stereo.monitor
\tProperties:
\t\talsa.card = \"1\"
\t\tnode.name = \"alsa_output.pci-0000_0c_00.4.analog-stereo\"
\t\tdevice.description = \"Starship/Matisse HD Audio Controller Analog Stereo\"
\tPorts:
\t\tanalog-output-lineout: Line Out (type: Line, priority: 9000, available)

Sink #52
\tState: SUSPENDED
\tName: alsa_output.usb-SteelSeries_Arctis_7-00.stereo-game
\tDescription: Arctis 7 Game
\tDriver: PipeWire
";

    const SAMPLE_PACTL_SOURCES: &str = "\
Source #48
\tState: SUSPENDED
\tName: alsa_output.pci-0000_0c_00.4.analog-stereo.monitor
\tDescription: Monitor of Starship/Matisse HD Audio Controller Analog Stereo
\tDriver: PipeWire
\tMonitor of Sink: alsa_output.pci-0000_0c_00.4.analog-stereo
\tProperties:
\t\tnode.name = \"alsa_output.pci-0000_0c_00.4.analog-stereo.monitor\"

Source #49
\tState: RUNNING
\tName: alsa_input.usb-Blue_Microphones_Yeti_Stereo_Microphone-00.analog-stereo
\tDescription: Yeti Stereo Microphone Analog Stereo
\tDriver: PipeWire
\tMonitor of Sink: n/a
\tProperties:
\t\tdevice.description = \"Yeti Stereo Microphone Analog Stereo\"

Source #53
\tState: IDLE
\tName: alsa_input.pci-0000_0c_00.4.analog-stereo
\tDriver: PipeWire
";

    #[test]
    fn parse_pactl_sinks_and_sources() {
        let sinks = parse_pactl_devices(SAMPLE_PACTL_SINKS, false);
        assert_eq!(
            sinks,
            vec![
                AudioDevice {
                    id: "alsa_output.pci-0000_0c_00.4.analog-stereo.monitor".to_string(),
                    label: "Starship/Matisse HD Audio Controller Analog Stereo".to_string(),
                },
                AudioDevice {
                    id: "alsa_output.usb-SteelSeries_Arctis_7-00.stereo-game.monitor".to_string(),
                    label: "Arctis 7 Game".to_string(),
                },
            ]
        );

        let sources = parse_pactl_devices(SAMPLE_PACTL_SOURCES, true);
        assert_eq!(
            sources,
            vec![
                AudioDevice {
                    id: "alsa_input.usb-Blue_Microphones_Yeti_Stereo_Microphone-00.analog-stereo"
                        .to_string(),
                    label: "Yeti Stereo Microphone Analog Stereo".to_string(),
                },
                AudioDevice {
                    id: "alsa_input.pci-0000_0c_00.4.analog-stereo".to_string(),
                    label: "alsa_input.pci-0000_0c_00.4.analog-stereo".to_string(),
                },
            ]
        );
    }
}
