//! Audio devices and what this build can do with them.
//!
//! Enumeration only: opening a stream belongs to the recorder, so asking the
//! page "what devices do I have" can never start a capture or hold a device
//! busy.

use cpal::traits::{DeviceTrait, HostTrait};
use serde::{Deserialize, Serialize};

use super::model::codes;
use super::{Error, Result};

/// An input or output endpoint the page can show.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    /// Stable enough to select with. WASAPI's endpoint id is not exposed by
    /// cpal, so this is the friendly name, which is also what the page shows.
    pub id: String,
    pub name: String,
    /// `input` | `output`.
    pub kind: String,
    /// Whether this is the system default for its kind.
    pub is_default: bool,
}

/// What the meeting feature may offer on this machine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// `windows` | `macos` | `linux`.
    pub platform: String,
    /// Whether system output can be captured as a second track.
    ///
    /// Only the Windows backend is verified for this release. The page hides
    /// the dual mode elsewhere instead of offering a mode that fails at start.
    pub can_capture_system: bool,
    /// Whether microphone capture exists at all.
    pub can_capture_microphone: bool,
    /// Whether a local transcription engine is wired up in this build.
    pub can_transcribe: bool,
}

/// What this build can do.
#[must_use]
pub fn capabilities() -> Capabilities {
    let platform = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    Capabilities {
        platform: platform.to_string(),
        // Verified on Windows only (MT-02). Other targets keep their existing
        // build entry and report the mode as unavailable.
        can_capture_system: cfg!(windows),
        can_capture_microphone: true,
        // The engine is the same on every target, and what made macOS different
        // was never the decoder: the build did not carry the voice-activity
        // runtime, so both passes died before the first decode. Now that the
        // runtime ships with the app and its absence is a reported error, the
        // two platforms Anvil is built for both transcribe. Linux is untested
        // and stays out rather than claiming something nobody ran.
        can_transcribe: cfg!(any(windows, target_os = "macos")),
    }
}

/// Every active input and output endpoint, with the system defaults marked.
pub fn list_devices() -> Result<Vec<AudioDeviceInfo>> {
    let host = cpal::default_host();
    let default_in = host
        .default_input_device()
        .and_then(|device| device.name().ok());
    let default_out = host
        .default_output_device()
        .and_then(|device| device.name().ok());

    let mut out = Vec::new();
    let inputs = host
        .input_devices()
        .map_err(|error| Error::conflict(codes::DEVICE_UNAVAILABLE, error.to_string()))?;
    for device in inputs {
        let Ok(name) = device.name() else {
            continue;
        };
        out.push(AudioDeviceInfo {
            is_default: default_in.as_deref() == Some(name.as_str()),
            id: name.clone(),
            name,
            kind: "input".to_string(),
        });
    }
    if cfg!(windows) {
        let outputs = host
            .output_devices()
            .map_err(|error| Error::conflict(codes::DEVICE_UNAVAILABLE, error.to_string()))?;
        for device in outputs {
            let Ok(name) = device.name() else {
                continue;
            };
            out.push(AudioDeviceInfo {
                is_default: default_out.as_deref() == Some(name.as_str()),
                id: name.clone(),
                name,
                kind: "output".to_string(),
            });
        }
    }
    // Deterministic order for the picker and for tests.
    out.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| b.is_default.cmp(&a.is_default))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(out)
}

/// Resolve a device by the id the page sent, falling back to the system default
/// of that kind.
///
/// A device that disappeared between enumeration and start is reported as
/// unavailable rather than silently replaced when the user picked it
/// explicitly — a recording made from the wrong microphone is worse than one
/// that did not start.
pub(crate) fn resolve(host: &cpal::Host, kind: &str, id: &str) -> Result<cpal::Device> {
    let want_input = kind == "input";
    let mut devices = if want_input {
        host.input_devices()
            .map_err(|error| Error::conflict(codes::DEVICE_UNAVAILABLE, error.to_string()))?
            .collect::<Vec<_>>()
    } else {
        host.output_devices()
            .map_err(|error| Error::conflict(codes::DEVICE_UNAVAILABLE, error.to_string()))?
            .collect::<Vec<_>>()
    };
    if !id.trim().is_empty() {
        if let Some(index) = devices
            .iter()
            .position(|device| device.name().map(|name| name == id).unwrap_or(false))
        {
            return Ok(devices.remove(index));
        }
        return Err(Error::conflict(
            codes::DEVICE_UNAVAILABLE,
            format!("audio device '{id}' is no longer connected"),
        ));
    }
    let fallback = if want_input {
        host.default_input_device()
    } else {
        host.default_output_device()
    };
    if let Some(device) = fallback {
        return Ok(device);
    }
    // No system default is a normal state, not a broken one: a machine whose only
    // input is a virtual cable has no default at all, and refusing to record from
    // the one device present helps nobody. The first device is named in the log so
    // a wrong pick is visible rather than mysterious.
    devices.into_iter().next().map(|device| {
        if let Ok(name) = device.name() {
            crate::log::warn(format!(
                "meetings: no default {kind} device; recording from \"{name}\" instead"
            ));
        }
        device
    }).ok_or_else(|| {
        Error::conflict(
            codes::DEVICE_UNAVAILABLE,
            format!("no default {kind} device"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_name_the_platform_this_build_runs_on() {
        let caps = capabilities();
        if cfg!(windows) {
            assert_eq!(caps.platform, "windows");
            assert!(caps.can_capture_system);
        }
        assert!(caps.can_capture_microphone);
    }

    /// Not part of the default run: CI machines have no audio endpoints, and the
    /// point of this test is to prove enumeration on the acceptance machine.
    ///
    /// It deliberately does not require a microphone. The acceptance machine
    /// reports only output endpoints (Realtek + two display audio devices), so
    /// requiring an input would turn a machine fact into a red test; the
    /// microphone path is tracked as BLOCKED in the MT-02 evidence instead.
    #[test]
    #[ignore = "requires a machine with audio endpoints"]
    fn devices_can_be_enumerated() {
        let devices = list_devices().expect("enumerate");
        println!("{devices:#?}");
        assert!(!devices.is_empty(), "no audio endpoints on this machine");
        for device in &devices {
            assert!(!device.name.trim().is_empty());
            assert!(device.kind == "input" || device.kind == "output");
        }
        if capabilities().can_capture_system {
            assert!(
                devices.iter().any(|d| d.kind == "output"),
                "system capture is offered but no output endpoint was enumerated"
            );
        }
    }
}
