//! Microphone permission, for the one platform that has a gate in front of it.
//!
//! macOS does not fail when an app opens an audio input it may not use: Core
//! Audio hands back a perfectly valid stream of zeros. The recording looks
//! healthy — it has a duration, a waveform of silence, and a `ready` state — and
//! the user only finds out when the transcript refuses to be invented. Two
//! recordings were made that way before this module existed, both 100 % digital
//! silence, both with no microphone permission ever requested: the bundle had no
//! `NSMicrophoneUsageDescription`, so the system had nothing to show in the
//! prompt and answered "no" without asking.
//!
//! Asking explicitly before the capture opens turns that into one prompt, once,
//! at the moment the user pressed record — and into `permission_denied`, a code
//! the page already translates, whenever the answer is no.
//!
//! Windows and Linux have no equivalent gate; there these functions are no-ops.

use super::{Error, Result};

/// Make sure the microphone may be used, asking the system if it has not been
/// asked yet.
///
/// Blocks until the user answers the prompt. A denial is a `permission_denied`
/// error rather than a recording that is silent for its whole length.
#[cfg(target_os = "macos")]
pub fn ensure_microphone() -> Result<()> {
    match status() {
        Status::Authorized => Ok(()),
        Status::Denied | Status::Restricted => Err(denied()),
        Status::Unavailable => Err(unavailable()),
        Status::NotDetermined => {
            if request() {
                Ok(())
            } else {
                Err(denied())
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn ensure_microphone() -> Result<()> {
    Ok(())
}

/// What the system says about the microphone right now.
///
/// `authorized` | `not_determined` | `denied` | `restricted` | `unavailable`.
/// The page asks once when it opens, so the prompt can appear then instead of
/// when a recording is already expected to be running.
#[must_use]
pub fn status_code() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        match status() {
            Status::Authorized => "authorized",
            Status::NotDetermined => "not_determined",
            Status::Denied => "denied",
            Status::Restricted => "restricted",
            // Not a refusal: the framework that owns the gate is not reachable,
            // which is a broken build rather than a person saying no.
            Status::Unavailable => "unavailable",
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        "authorized"
    }
}

/// Ask the system for the microphone, if it has not been asked yet.
///
/// Blocks until the prompt is answered, and reports the state afterwards.
/// Called from the recording page as it opens: the dialog belongs to the moment
/// somebody goes looking for the microphone, not to the moment they press
/// record and lose the first seconds of a meeting to it.
#[must_use]
pub fn request_access() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        if matches!(status(), Status::NotDetermined) {
            let _ = request();
        }
        status_code()
    }
    #[cfg(not(target_os = "macos"))]
    {
        "authorized"
    }
}

#[cfg(target_os = "macos")]
fn denied() -> Error {
    Error::conflict(
        super::model::codes::PERMISSION_DENIED,
        "microphone access was not granted: allow Anvil in System Settings > \
         Privacy & Security > Microphone, then start the recording again"
            .to_string(),
    )
}

/// The build cannot reach `AVFoundation`. Reported on its own instead of as a
/// denial, so a packaging mistake does not send the reader into the privacy
/// pane looking for a switch that is already on.
#[cfg(target_os = "macos")]
fn unavailable() -> Error {
    Error::conflict(
        super::model::codes::PERMISSION_UNAVAILABLE,
        "the microphone permission gate could not be reached: this build did not load \
         AVFoundation, so the system cannot be asked"
            .to_string(),
    )
}

#[cfg(target_os = "macos")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    NotDetermined,
    /// The person said no.
    Denied,
    /// A profile or policy says no; the person cannot change it here.
    Restricted,
    Authorized,
    /// AVFoundation is not there to ask.
    Unavailable,
}

#[cfg(target_os = "macos")]
fn status() -> Status {
    use objc2::msg_send;
    use objc2::runtime::AnyClass;

    // The status is a plain enum read; no object is touched, so no pool is
    // needed. `AVCaptureDevice` lives in AVFoundation, which the `link` above
    // this module has already loaded by the time recording starts.
    let Some(class) = AnyClass::get(c"AVCaptureDevice") else {
        return Status::Unavailable;
    };
    let Some(media) = audio_media_type() else {
        return Status::Unavailable;
    };
    let raw: isize = unsafe { msg_send![class, authorizationStatusForMediaType: media] };
    // AVAuthorizationStatus: 0 notDetermined, 1 restricted, 2 denied, 3 authorized.
    match raw {
        3 => Status::Authorized,
        0 => Status::NotDetermined,
        1 => Status::Restricted,
        _ => Status::Denied,
    }
}

/// Show the system prompt and wait for the answer.
///
/// The callback is asynchronous by design — the prompt is another process — so
/// the result comes back over a channel. The wait is bounded: a prompt that is
/// never answered must not wedge the recording command, and treating a timeout
/// as "not yet allowed" keeps the failure visible.
#[cfg(target_os = "macos")]
fn request() -> bool {
    use std::time::Duration;

    use objc2::msg_send;
    use objc2::runtime::AnyClass;

    let Some(class) = AnyClass::get(c"AVCaptureDevice") else {
        return false;
    };
    let Some(media) = audio_media_type() else {
        return false;
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    // `AVCaptureDevice` answers with an Objective-C `BOOL`, which is not Rust's
    // `bool` on every architecture.
    let handler: block2::RcBlock<dyn Fn(objc2::runtime::Bool)> =
        block2::RcBlock::new(move |granted: objc2::runtime::Bool| {
            let _ = sender.send(granted.as_bool());
        });
    unsafe {
        let _: () = msg_send![
            class,
            requestAccessForMediaType: media,
            completionHandler: &*handler
        ];
    }
    receiver.recv_timeout(Duration::from_secs(120)).unwrap_or(false)
}

/// `AVMediaTypeAudio` (`@"soun"`), loaded from the framework that exports it.
#[cfg(target_os = "macos")]
fn audio_media_type() -> Option<&'static objc2::runtime::AnyObject> {
    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        static AVMediaTypeAudio: *const objc2::runtime::AnyObject;
    }
    // SAFETY: a framework constant, non-null whenever AVFoundation is loaded.
    unsafe { AVMediaTypeAudio.as_ref() }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    /// Reading the status must not prompt and must not panic — it runs on the
    /// record path, and a wrong answer here is a recording the user cannot make.
    #[test]
    fn status_is_one_of_the_three_values() {
        let status = status();
        assert!(matches!(
            status,
            Status::Authorized | Status::Denied | Status::NotDetermined
        ));
    }
}
