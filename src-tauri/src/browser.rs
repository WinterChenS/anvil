//! The right pane's browser: a real webview, and the way a runtime drives it.
//!
//! The pane is a Tauri child webview, not an iframe: a site that sends
//! `frame-ancestors 'none'` cannot be embedded in a frame, and the whole point
//! of the pane is to show the page the agent is working on. The webview is
//! positioned over the pane's content rect, which the page reports whenever it
//! moves or resizes.
//!
//! Driving it is a two-way bridge:
//!
//! * the page's script runtime runs a command (`click`, `fill`, `text`, …) and
//!   posts the answer back to the host's loopback server;
//! * the caller (a pi tool, through that same loopback server) is waiting on a
//!   channel for exactly that answer.
//!
//! `webview.eval` has no return value, which is why the answer travels back
//! through the bridge rather than as a function result.
//!
//! Reading the page is only half of looking at it: `capture` asks WebView2 to
//! rasterise what is on screen, because a broken layout and a hidden button are
//! invisible to a DOM query.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tauri::webview::Webview;
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager};

/// Whether this build can float a child webview over the pane.
///
/// Windows (WebView2) and macOS (AppKit) move a child webview to any rect the
/// page reports. Linux cannot: `tauri-runtime-wry` hands every webview the
/// window's own `GtkBox` (`build_gtk(window.default_vbox())`), so a second one
/// is packed *beside* the first as a sibling that shares the window instead of
/// floating over it — the app gets pushed aside by a page nobody can place. And
/// `set_bounds` is a no-op there anyway: wry only allocates a child it put in a
/// `GtkFixed`, and `add_to_container` reports `is_in_fixed_parent = false` for
/// a `GtkBox`.
///
/// So Linux embeds the page in an iframe inside the pane (the page owns that)
/// and never creates the native view. This is the switch both sides read.
pub const NATIVE_PANE: bool = cfg!(any(target_os = "windows", target_os = "macos"));

/// Place the pane's child webview through Tauri's own `set_bounds`.
///
/// This is the Windows/Linux path, and the macOS fallback when the view pair
/// could not be captured at creation. On macOS `window_position` flips the DOM
/// rect against the *superview* height, i.e. it assumes the page starts at the
/// view's own top edge. That holds with the transparent title bar this build
/// uses, and does not hold for a title bar AppKit draws (the page then starts a
/// title bar lower, and the child lands that much too high). `apply_place` uses
/// the AppKit conversion, which takes the inset into account either way.
fn place_native(
    app: &AppHandle,
    label: &str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(f64, f64, f64, f64), String> {
    let webview = app
        .get_webview(label)
        .ok_or_else(|| "browser webview not found".to_string())?;
    // Both calls must run on the main thread and the read-back is a getter that
    // otherwise waits without a bound. Bounding the whole hop keeps a busy or
    // exiting main loop from hanging a placement worker.
    crate::main_thread::run_on_main(app, Duration::from_secs(2), move || {
        webview
            .set_bounds(rect_for(x, y, w, h))
            .map_err(|error| format!("browser bounds: {error}"))?;
        // Read back what the platform actually took so a drift check compares like
        // with like.
        let read = webview.bounds().ok().and_then(logical_of).unwrap_or((x, y, w, h));
        Ok(read)
    })
    .ok_or_else(|| "browser placement timed out".to_string())?
}

/// The rect a placement asks for.
///
/// One call, not a move followed by a resize: the intermediate frame would be a
/// page drawn at the old size in the new place. Pure, so the numbers can be
/// asserted without a window.
fn rect_for(x: f64, y: f64, w: f64, h: f64) -> tauri::Rect {
    let (px, py, pw, ph) = placement(x, y, w, h);
    tauri::Rect {
        position: tauri::Position::Logical(LogicalPosition::new(px, py)),
        size: tauri::Size::Logical(LogicalSize::new(pw, ph)),
    }
}

/// One line saying what AppKit actually holds, right now and not as reported by
/// the read-back below.
///
/// The read-back goes through the same conversion as the placement, so it agrees
/// with itself even when the placement is wrong — that is exactly how a 28 pt
/// offset survived several rounds of "the numbers match". These are the raw
/// numbers: the superview, both frames, `isFlipped`, and the layout-viewport
/// inset. Comparing them with the rect the page reported is the only check that
/// does not share the assumption being tested.
#[cfg(target_os = "macos")]
fn macos_describe(main: usize, child: usize, app: &AppHandle) -> Option<String> {
    use objc2::msg_send;
    use objc2_foundation::NSRect;
    let (tx, rx) = channel::<String>();
    app.run_on_main_thread(move || {
        // SAFETY: live views for the child's lifetime; only geometry and class
        // reads, no writes.
        let note = unsafe {
            let main = main as *mut objc2::runtime::AnyObject;
            let child = child as *mut objc2::runtime::AnyObject;
            let sup: *mut objc2::runtime::AnyObject = msg_send![child, superview];
            if sup.is_null() {
                "child has no superview".to_string()
            } else {
                let sup_frame: NSRect = msg_send![sup, frame];
                let main_frame: NSRect = msg_send![main, frame];
                let child_frame: NSRect = msg_send![child, frame];
                let sup_flipped: bool = msg_send![sup, isFlipped];
                let main_flipped: bool = msg_send![main, isFlipped];
                let child_flipped: bool = msg_send![child, isFlipped];
                let name: *mut objc2::runtime::AnyObject = msg_send![sup, className];
                let utf8: *const std::os::raw::c_char = if name.is_null() {
                    std::ptr::null()
                } else {
                    msg_send![name, UTF8String]
                };
                let sup_name = if utf8.is_null() {
                    "?".to_string()
                } else {
                    std::ffi::CStr::from_ptr(utf8)
                        .to_string_lossy()
                        .into_owned()
                };
                format!(
                    "sup={sup_name} f={:.0},{:.0} {:.0}x{:.0} flipped={sup_flipped}; \
                     main f={:.0},{:.0} {:.0}x{:.0} flipped={main_flipped}; \
                     child f={:.0},{:.0} {:.0}x{:.0} flipped={child_flipped}; inset={:.0}",
                    sup_frame.origin.x,
                    sup_frame.origin.y,
                    sup_frame.size.width,
                    sup_frame.size.height,
                    main_frame.origin.x,
                    main_frame.origin.y,
                    main_frame.size.width,
                    main_frame.size.height,
                    child_frame.origin.x,
                    child_frame.origin.y,
                    child_frame.size.width,
                    child_frame.size.height,
                    viewport_inset(main, sup),
                )
            }
        };
        let _ = tx.send(note);
    })
    .ok()?;
    rx.recv_timeout(Duration::from_secs(2)).ok()
}

/// Read the pane's frame back in the same coordinates `getBoundingClientRect`
/// reports, so a drift check compares like with like.
fn read_native(app: &AppHandle, label: &str) -> Option<(f64, f64, f64, f64)> {
    let webview = app.get_webview(label)?;
    crate::main_thread::run_on_main(app, Duration::from_millis(500), move || {
        webview.bounds().ok().and_then(logical_of)
    })
    .flatten()
}

/// Pin the child view and capture the two AppKit views placement needs.
///
/// Pinning clears wry's `NSViewMinYMargin` mask (otherwise AppKit moves the
/// child on its own on every window resize, after the pane has already
/// reported) and re-adds the view so a theme switch cannot bury it. Capturing
/// returns `(main, child)` as addresses — a raw pointer is not `Send` — and is
/// done once here, so every later placement is a single main-thread hop
/// instead of three. Both happen in the child's one `with_webview` closure.
#[cfg(target_os = "macos")]
fn capture_views(app: &AppHandle, child: &Webview<tauri::Wry>) -> Option<(usize, usize)> {
    use objc2::msg_send;

    let (tx, rx) = channel::<usize>();
    child
        .with_webview(move |platform| {
            let view = platform.inner() as *mut objc2::runtime::AnyObject;
            // SAFETY: `inner` is wry's live `WKWebView`; both messages are the
            // ordinary `NSView` ones for clearing a mask and raising a subview.
            unsafe {
                let _: () = msg_send![view, setAutoresizingMask: 0usize];
                let sup: *mut objc2::runtime::AnyObject = msg_send![view, superview];
                if !sup.is_null() {
                    let _: () = msg_send![sup, addSubview: view];
                }
            }
            let _ = tx.send(view as usize);
        })
        .ok()?;
    let child_addr = rx.recv_timeout(Duration::from_secs(2)).ok()?;

    let main = app.get_webview("main")?;
    let (tx, rx) = channel::<usize>();
    main.with_webview(move |platform| {
        let _ = tx.send(platform.inner() as usize);
    })
    .ok()?;
    let main_addr = rx.recv_timeout(Duration::from_secs(2)).ok()?;
    Some((main_addr, child_addr))
}

/// How far the top of the page's layout viewport sits below the top of the main
/// webview's frame, in points.
///
/// With a title bar that AppKit draws, the content view (and the main webview
/// that fills it) reaches up under it, while WebKit lays the page out only in the
/// unobscured part the window reports as `contentLayoutRect`. So
/// `getBoundingClientRect().y == 0` is *not* the webview's frame top; it is one
/// title bar lower.
///
/// Measured on macOS 15 (Mac mini, 1180x820 window, `TitleBarStyle::Visible`):
/// content view 820 pt, `contentLayoutRect` 792 pt, `window.innerHeight` 792 — a
/// 28 pt inset. Treating a DOM `y` as if it started at the frame top puts the
/// pane 28 pt too high, over its own address bar, and a read-back that omits the
/// same inset agrees with itself while the picture on screen is wrong.
///
/// A *transparent* title bar is the other case, and WebKit does not inset at all:
/// with `TitleBarStyle::Overlay` the same window reported `window.innerHeight`
/// 820 — the whole content view — although `contentLayoutRect` was still 792. The
/// page draws its own top then, so the gap is zero.
#[cfg(target_os = "macos")]
unsafe fn viewport_inset(
    main: *mut objc2::runtime::AnyObject,
    sup: *mut objc2::runtime::AnyObject,
) -> f64 {
    use objc2::msg_send;
    use objc2_foundation::NSRect;
    // SAFETY: `main` and `sup` are live views for the child's lifetime, and both
    // messages are plain geometry reads with no interior mutation.
    unsafe {
        let window: *mut objc2::runtime::AnyObject = msg_send![sup, window];
        if window.is_null() {
            // Not in a window: no obscuring view to account for.
            return 0.0;
        }
        // The page paints under a transparent title bar, so nothing is obscured.
        let transparent: bool = msg_send![window, titlebarAppearsTransparent];
        if transparent {
            return 0.0;
        }
        // `contentLayoutRect` is in window base coordinates; `fromView:nil`
        // converts exactly those into the superview's, so the two tops compared
        // below are in one coordinate system whatever the superview's
        // orientation is.
        let layout: NSRect = msg_send![window, contentLayoutRect];
        let none: *mut objc2::runtime::AnyObject = std::ptr::null_mut();
        let viewport: NSRect = msg_send![sup, convertRect: layout, fromView: none];
        let frame: NSRect = msg_send![main, frame];
        let sup_flipped: bool = msg_send![sup, isFlipped];
        let viewport_top = if sup_flipped {
            viewport.origin.y
        } else {
            viewport.origin.y + viewport.size.height
        };
        let main_top = if sup_flipped {
            frame.origin.y
        } else {
            frame.origin.y + frame.size.height
        };
        (main_top - viewport_top).max(0.0)
    }
}

/// macOS placement: convert the DOM rect from the main webview's viewport into
/// the views' shared superview, then set the child's frame there.
///
/// The conversion is AppKit's own `convertRect:fromView:` rather than hand
/// arithmetic, because it alone accounts for the main view's origin inside the
/// superview, `isFlipped` on each side, and Retina scaling — and
/// `viewport_inset` adds the one offset AppKit does not know about: the gap
/// between the view's frame top and the page's layout viewport, which is where a
/// DOM `y` is measured from. One `run_on_main_thread` hop, one `setFrame:` — the
/// previous version looked the pointers up on every call (three hops, 3 s each)
/// and timed out under the pane's high-frequency reports.
#[cfg(target_os = "macos")]
fn macos_place(
    main: usize,
    child: usize,
    app: &AppHandle,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(f64, f64, f64, f64), String> {
    use objc2::msg_send;
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    let (tx, rx) = channel::<Result<(f64, f64, f64, f64), String>>();
    app.run_on_main_thread(move || {
        // SAFETY: both addresses are live views for the child's lifetime, and
        // every message is a plain NSView geometry call.
        let result = unsafe {
            let main = main as *mut objc2::runtime::AnyObject;
            let child = child as *mut objc2::runtime::AnyObject;
            let sup: *mut objc2::runtime::AnyObject = msg_send![child, superview];
            if sup.is_null() {
                Err("browser view has no superview".to_string())
            } else {
                let flipped: bool = msg_send![main, isFlipped];
                let bounds: NSRect = msg_send![main, bounds];
                // The page reports y from the layout viewport's top, which is
                // `inset` below the frame's top on a full-size-content window.
                let inset = viewport_inset(main, sup);
                let page_y = y + inset;
                // A flipped view shares the page's top-down origin; an unflipped
                // one counts from the bottom.
                let in_main_y = if flipped {
                    page_y
                } else {
                    bounds.size.height - page_y - h
                };
                let wanted = NSRect {
                    origin: NSPoint::new(x, in_main_y),
                    size: NSSize::new(w, h),
                };
                let frame: NSRect = msg_send![sup, convertRect: wanted, fromView: main];
                // AppKit moves a child view on its own when its autoresizing
                // mask allows it: the host log shows the pane at y=391 one beat
                // after asking for 156, corrected only by the watchdog 1.5 s
                // later. The mask is cleared once when the view pair is
                // captured; a relayout can put it back, so it is cleared again
                // right before every placement — an idempotent write, and the
                // only thing that keeps AppKit from moving the page under the
                // reader's cursor.
                let _: () = msg_send![child, setAutoresizingMask: 0usize];
                let _: () = msg_send![child, setFrame: frame];
                // Raise: a theme switch or wry relayout can bury the child
                // under the app's own webview, which reads as a blank pane. Only
                // when it is not already on top — re-adding an existing subview
                // invalidates its layer for nothing, on every placement.
                let siblings: *mut objc2::runtime::AnyObject = msg_send![sup, subviews];
                let topmost: *mut objc2::runtime::AnyObject = msg_send![siblings, lastObject];
                if topmost != child {
                    let _: () = msg_send![sup, addSubview: child];
                }
                let actual: NSRect = msg_send![child, frame];
                let back: NSRect = msg_send![sup, convertRect: actual, toView: main];
                let dom_y = if flipped {
                    back.origin.y
                } else {
                    bounds.size.height - back.origin.y - back.size.height
                } - inset;
                Ok((back.origin.x, dom_y, back.size.width, back.size.height))
            }
        };
        let _ = tx.send(result);
    })
    .map_err(|error| format!("browser dispatch: {error}"))?;
    rx.recv_timeout(Duration::from_secs(2))
        .map_err(|_| "browser placement timed out".to_string())?
}

/// macOS readback, in the same top-left coordinates the page reported.
#[cfg(target_os = "macos")]
fn macos_read(main: usize, child: usize, app: &AppHandle) -> Option<(f64, f64, f64, f64)> {
    use objc2::msg_send;
    use objc2_foundation::NSRect;
    let (tx, rx) = channel::<(f64, f64, f64, f64)>();
    app.run_on_main_thread(move || {
        // SAFETY: same as `macos_place` — live views, plain geometry calls.
        let rect = unsafe {
            let main = main as *mut objc2::runtime::AnyObject;
            let child = child as *mut objc2::runtime::AnyObject;
            let sup: *mut objc2::runtime::AnyObject = msg_send![child, superview];
            if sup.is_null() {
                None
            } else {
                let flipped: bool = msg_send![main, isFlipped];
                let bounds: NSRect = msg_send![main, bounds];
                let actual: NSRect = msg_send![child, frame];
                let back: NSRect = msg_send![sup, convertRect: actual, toView: main];
                // Report in the page's coordinates, i.e. minus the layout
                // viewport's own offset: the drift check compares this with the
                // rect the page reported, so the two must share an origin.
                let dom_y = if flipped {
                    back.origin.y
                } else {
                    bounds.size.height - back.origin.y - back.size.height
                } - viewport_inset(main, sup);
                Some((back.origin.x, dom_y, back.size.width, back.size.height))
            }
        };
        if let Some(rect) = rect {
            let _ = tx.send(rect);
        }
    })
    .ok()?;
    rx.recv_timeout(Duration::from_secs(2)).ok()
}

/// How long a command may take before the caller is told nobody answered.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// Poll interval while waiting for a requested navigation to commit.
const NAVIGATION_COMMIT_POLL: Duration = Duration::from_millis(25);

/// Whether navigating from `current` to `next` only changes the URL fragment.
/// Browsers apply that to the current document without committing a new one,
/// so the host must not wait for a commit event that will never come.
pub(crate) fn is_fragment_only_navigation(current: &str, next: &str) -> bool {
    let (Ok(mut from), Ok(mut to)) = (tauri::Url::parse(current), tauri::Url::parse(next)) else {
        return false;
    };
    if from.fragment() == to.fragment() {
        return false;
    }
    from.set_fragment(None);
    to.set_fragment(None);
    from == to
}

/// Event telling the window that the pane should come forward on a URL.
///
/// A pane that is closed is a webview parked off-screen: a runtime navigating
/// in the background would put the page where nobody can look at it.
pub const SHOW_EVENT: &str = "anvil://browser-show";

/// One page command the runtime understands.
pub type Reply = Result<CallReply, BrowserError>;

/// A successful reply: the command's value and the page state after it ran.
///
/// `value` is the exact shape callers (and the CLI) have always read; an
/// action also reports `post_state` at the top level so an agent can see the
/// page it just acted on without a second round trip.
#[derive(Clone, Debug)]
pub struct CallReply {
    pub value: Value,
    pub post_state: Option<Value>,
}

impl CallReply {
    pub fn value(value: Value) -> Self {
        Self {
            value,
            post_state: None,
        }
    }

    pub fn new(value: Value, post_state: Option<Value>) -> Self {
        Self { value, post_state }
    }
}

/// A structured failure for RPC/CLI callers.
///
/// `delivered` says whether the page may already have received input;
/// `retry` says whether replaying the command is safe. A validation/target
/// failure is always `not_delivered`/`safe`; a timeout while dispatching an
/// action is `maybe_delivered`/`unsafe`.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserError {
    pub code: String,
    pub message: String,
    pub delivered: String,
    pub retry: String,
    pub post_state: Option<Value>,
}

impl BrowserError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            delivered: "not_delivered".to_string(),
            retry: "safe".to_string(),
            post_state: None,
        }
    }

    pub fn maybe_delivered(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            delivered: "maybe_delivered".to_string(),
            retry: "unsafe".to_string(),
            post_state: None,
        }
    }

    pub fn with_post_state(mut self, post_state: Option<Value>) -> Self {
        if post_state.is_some() {
            self.post_state = post_state;
        }
        self
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({
            "code": self.code,
            "message": self.message,
            "disposition": {
                "delivered": self.delivered,
                "retry": self.retry,
            },
        });
        if let Some(post_state) = &self.post_state {
            value["post_state"] = post_state.clone();
        }
        value
    }

    pub fn from_page_error(value: &Value) -> Self {
        let code = value
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("page_error");
        let message = value
            .get("message")
            .or_else(|| value.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("the page failed");
        let disposition = value.get("disposition");
        let delivered = disposition
            .and_then(|d| d.get("delivered"))
            .and_then(Value::as_str)
            .unwrap_or("not_delivered");
        let retry = disposition
            .and_then(|d| d.get("retry"))
            .and_then(Value::as_str)
            .unwrap_or(if delivered == "maybe_delivered" {
                "unsafe"
            } else {
                "safe"
            });
        Self {
            code: code.to_string(),
            message: message.to_string(),
            delivered: delivered.to_string(),
            retry: retry.to_string(),
            post_state: value.get("post_state").cloned(),
        }
    }
}

/// Methods whose execution can change page state or dispatch input. Used to
/// decide whether a timeout is safe to retry.
pub fn is_mutating_method(method: &str) -> bool {
    matches!(
        method,
        "click"
            | "fill"
            | "press"
            | "keyDown"
            | "keyUp"
            | "paste"
            | "mouseMove"
            | "mouseDown"
            | "mouseUp"
            | "drag"
            | "hover"
            | "dblclick"
            | "longPress"
            | "scroll"
            | "navigate"
            | "act"
            | "menu"
            | "hint"
            | "snapshotOverlay"
            | "setInputFiles"
            | "dropFiles"
            | "setDialogPolicy"
            | "dialog"
    )
}

/// How long the host waits for a page answer. Defaults to 15 s; an explicit
/// `timeoutMs` (waitFor up to 60 s) or a long `durationMs` drag widens it with
/// a small margin so the page's own answer wins over the host timer.
pub fn timeout_for(method: &str, params: &Value) -> Duration {
    let mut ms = COMMAND_TIMEOUT.as_millis() as u64;
    if let Some(timeout) = params
        .get("timeoutMs")
        .or_else(|| params.get("timeout_ms"))
        .and_then(Value::as_u64)
    {
        ms = ms.max(timeout.min(120_000).saturating_add(2_500));
    }
    let duration = params
        .get("durationMs")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let hold = params
        .get("holdMs")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if duration > 0 || hold > 0 {
        ms = ms.max(
            duration
                .saturating_add(hold)
                .min(120_000)
                .saturating_add(3_000),
        );
    }
    if method == "screenshot" {
        ms = ms.max(30_000);
    }
    Duration::from_millis(ms.min(130_000))
}

fn timeout_disposition(method: &str, params: &Value) -> (&'static str, &'static str) {
    let read_only = params
        .get("readOnly")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let action = params.get("action").and_then(Value::as_str).unwrap_or("");
    let mutating = is_mutating_method(method)
        || (method == "evaluate" && !read_only)
        || (method == "cookies" && matches!(action, "set" | "clear"))
        || (method == "storage" && matches!(action, "set" | "remove" | "clear"));
    if mutating {
        ("maybe_delivered", "unsafe")
    } else {
        ("not_delivered", "safe")
    }
}

/// Whether a `waitFor` URL condition matches. Leading `=` demands an exact
/// match; otherwise a substring (or equal) match is accepted so both full URLs
/// and path fragments work.
pub fn url_matches(current: &str, wanted: &str) -> bool {
    if let Some(exact) = wanted.strip_prefix('=') {
        current == exact
    } else {
        current == wanted || current.contains(wanted)
    }
}

/// JavaScript truthiness for a JSON value returned by `waitForFunction`.
pub fn json_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().map(|n| n != 0.0 && !n.is_nan()).unwrap_or(false),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn clamp_css_rect(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    bounds_w: f64,
    bounds_h: f64,
) -> Option<(f64, f64, f64, f64)> {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return None;
    }
    let x0 = x.max(0.0).min(bounds_w);
    let y0 = y.max(0.0).min(bounds_h);
    let x1 = (x + w).max(0.0).min(bounds_w);
    let y1 = (y + h).max(0.0).min(bounds_h);
    if x1 - x0 <= 0.0 || y1 - y0 <= 0.0 {
        return None;
    }
    Some((x0, y0, x1 - x0, y1 - y0))
}

fn px_rect(
    css: (f64, f64, f64, f64),
    scale_x: f64,
    scale_y: f64,
    img_w: u32,
    img_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    let x = (css.0 * scale_x).round().max(0.0) as i64;
    let y = (css.1 * scale_y).round().max(0.0) as i64;
    let w = (css.2 * scale_x).round().max(1.0) as i64;
    let h = (css.3 * scale_y).round().max(1.0) as i64;
    let x = x.min(img_w as i64);
    let y = y.min(img_h as i64);
    let w = w.min(img_w as i64 - x);
    let h = h.min(img_h as i64 - y);
    if w <= 0 || h <= 0 {
        return None;
    }
    Some((x as u32, y as u32, w as u32, h as u32))
}

/// Why a page stayed silent, from the three facts the host can check.
///
/// The cases look identical to a caller and are three different bugs: a view
/// that is gone, a page that never finished loading (so it never ran the
/// runtime), and a page that ran it but whose answer could not reach the app.
fn silence_reason(attached: Option<bool>, loaded: Option<&str>, page: &str) -> String {
    if attached == Some(false) {
        return "the pane's view is no longer attached to the window, so nothing can answer; reopen the browser pane"
            .to_string();
    }
    match loaded {
        None => "the page has not finished loading yet".to_string(),
        Some(loaded) if loaded != page => format!(
            "the page has not finished loading (the last load that finished was {loaded})"
        ),
        Some(_) => {
            "the page finished loading and ran its runtime, but the answer never reached the app; the page-to-host channel is broken"
                .to_string()
        }
    }
}

/// Event telling the window that the pane's browser tab state changed.
pub const TABS_EVENT: &str = "anvil://browser-tabs";

/// Task-scoped browser profile. `Shared` keeps the normal persistent cookie and
/// storage jar; `Isolated` builds an incognito child webview whose data is
/// discarded when the tab closes or the app quits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserProfile {
    Shared,
    Isolated,
}

impl BrowserProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Isolated => "isolated",
        }
    }

    /// Whether `WebviewBuilder::incognito` must be enabled for this profile.
    pub fn incognito(self) -> bool {
        matches!(self, Self::Isolated)
    }
}

/// Primary input mode for pointer/keyboard actions. `Synthetic` is the DOM
/// event path (`isTrusted === false`); `Trusted` asks the host for platform
/// native input and never silently falls back to synthetic events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputMode {
    Synthetic,
    Trusted,
}

/// Parse `profile` with aliases `isolated: true` and `taskId` (a task id implies
/// an isolated profile unless an explicit profile is supplied). Returns `None`
/// when no profile selector was present, so `open` can preserve its old
/// behaviour.
pub fn explicit_profile(params: &Value) -> Result<Option<BrowserProfile>, BrowserError> {
    let mut chosen: Option<BrowserProfile> = None;
    if let Some(value) = params.get("profile") {
        if !value.is_null() {
            let raw = value.as_str().map(str::trim).ok_or_else(|| {
                BrowserError::new("param_error", "profile must be \"shared\" or \"isolated\"")
            })?;
            let profile = match raw.to_ascii_lowercase().as_str() {
                "shared" => BrowserProfile::Shared,
                "isolated" => BrowserProfile::Isolated,
                _ => {
                    return Err(BrowserError::new(
                        "param_error",
                        "profile must be \"shared\" or \"isolated\"",
                    ));
                }
            };
            chosen = Some(profile);
        }
    }
    if let Some(value) = params.get("isolated") {
        if !value.is_null() {
            let flag = value.as_bool().ok_or_else(|| {
                BrowserError::new("param_error", "isolated must be a boolean")
            })?;
            let profile = if flag {
                BrowserProfile::Isolated
            } else {
                BrowserProfile::Shared
            };
            if let Some(existing) = chosen && existing != profile {
                return Err(BrowserError::new(
                    "param_error",
                    "profile and isolated disagree; pass one profile selector",
                ));
            }
            chosen = Some(profile);
        }
    }
    if let Some(value) = params.get("taskId") {
        if !value.is_null() {
            let raw = value.as_str().map(str::trim).ok_or_else(|| {
                BrowserError::new("param_error", "taskId must be a non-empty string")
            })?;
            if raw.is_empty() {
                return Err(BrowserError::new(
                    "param_error",
                    "taskId must be a non-empty string",
                ));
            }
            // A task id means task-scoped isolation; an explicit profile wins
            // only when it was also isolated (shared+taskId is contradictory).
            match chosen {
                None => chosen = Some(BrowserProfile::Isolated),
                Some(BrowserProfile::Isolated) => {}
                Some(BrowserProfile::Shared) => {
                    return Err(BrowserError::new(
                        "param_error",
                        "taskId requests an isolated profile; it cannot be combined with profile:shared",
                    ));
                }
            }
        }
    }
    Ok(chosen)
}

pub fn parse_profile(params: &Value) -> Result<BrowserProfile, BrowserError> {
    Ok(explicit_profile(params)?.unwrap_or(BrowserProfile::Shared))
}

/// Parse the primary `inputMode` field plus `trusted`/`headed` boolean aliases.
/// An invalid value is a parameter error; conflicting selectors are refused
/// rather than resolved silently.
pub fn requested_input_mode(params: &Value) -> Result<InputMode, BrowserError> {
    let mut chosen: Option<InputMode> = None;
    if let Some(value) = params.get("inputMode") {
        if !value.is_null() {
            let raw = value.as_str().map(str::trim).ok_or_else(|| {
                BrowserError::new(
                    "param_error",
                    "inputMode must be \"synthetic\" or \"trusted\"",
                )
            })?;
            let mode = match raw.to_ascii_lowercase().as_str() {
                "synthetic" => InputMode::Synthetic,
                "trusted" => InputMode::Trusted,
                _ => {
                    return Err(BrowserError::new(
                        "param_error",
                        "inputMode must be \"synthetic\" or \"trusted\"",
                    ));
                }
            };
            chosen = Some(mode);
        }
    }
    for alias in ["trusted", "headed"] {
        if let Some(value) = params.get(alias) {
            if !value.is_null() {
                let flag = value.as_bool().ok_or_else(|| {
                    BrowserError::new("param_error", format!("{alias} must be a boolean"))
                })?;
                if flag {
                    if let Some(InputMode::Synthetic) = chosen {
                        return Err(BrowserError::new(
                            "param_error",
                            format!("{alias}:true conflicts with inputMode:synthetic"),
                        ));
                    }
                    chosen = Some(InputMode::Trusted);
                }
            }
        }
    }
    Ok(chosen.unwrap_or(InputMode::Synthetic))
}

/// Methods the host can dispatch through native platform input.
pub fn supports_trusted_input(method: &str) -> bool {
    matches!(
        method,
        "click"
            | "mouseMove"
            | "mouseDown"
            | "mouseUp"
            | "hover"
            | "dblclick"
            | "longPress"
            | "drag"
            | "scroll"
            | "press"
            | "keyDown"
            | "keyUp"
    )
}

/// In-memory browser security policy. Persisted for the life of the process
/// only (never written to disk); `setPolicy {}` restores the defaults.
#[derive(Clone, Debug, Default)]
struct BrowserPolicy {
    allowed_domains: Vec<String>,
    require_confirm: bool,
    audit: bool,
    audit_file: Option<String>,
}

impl BrowserPolicy {
    fn defaults() -> Self {
        Self {
            allowed_domains: Vec::new(),
            require_confirm: false,
            audit: true,
            audit_file: None,
        }
    }
}

/// The dangerous action name for policy confirmation, if the call mutates data
/// or runs non-read-only code.
pub fn dangerous_action(method: &str, params: &Value) -> Option<&'static str> {
    match method {
        "evaluate" => {
            if params.get("readOnly").and_then(Value::as_bool) == Some(true) {
                None
            } else {
                Some("evaluate")
            }
        }
        "cookies" => match params
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("list")
            .to_ascii_lowercase()
            .as_str()
        {
            "set" => Some("cookies.set"),
            "clear" => Some("cookies.clear"),
            _ => None,
        },
        "storage" => match params
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("get")
            .to_ascii_lowercase()
            .as_str()
        {
            "set" => Some("storage.set"),
            "remove" => Some("storage.remove"),
            "clear" => Some("storage.clear"),
            _ => None,
        },
        "download" => Some("download"),
        "setDownloadDir" => Some("setDownloadDir"),
        "setInputFiles" => Some("setInputFiles"),
        "dropFiles" => Some("dropFiles"),
        "paste" => Some("paste"),
        _ => None,
    }
}

/// Host-side policy check for a parsed URL. Patterns are case-insensitive
/// exact hosts or `*.example.com` suffixes (ports ignored). `about:blank` and
/// `file:` URLs require an explicit `about:blank` / `about:` / `file:` / `file`
/// pattern (or `*`). Empty patterns allow every URL (the default).
pub fn policy_allows_url(patterns: &[String], url: &tauri::Url) -> bool {
    if patterns.is_empty() {
        return true;
    }
    let cleaned: Vec<String> = patterns
        .iter()
        .map(|pattern| pattern.trim().to_ascii_lowercase())
        .filter(|pattern| !pattern.is_empty())
        .collect();
    if cleaned.is_empty() || cleaned.iter().any(|pattern| pattern == "*") {
        return true;
    }
    let scheme = url.scheme().to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" => {
            let host = url.host_str().unwrap_or("").to_ascii_lowercase();
            if host.is_empty() {
                return false;
            }
            cleaned.iter().any(|pattern| {
                if let Some(suffix) = pattern.strip_prefix("*.") {
                    let suffix = format!(".{suffix}");
                    host.ends_with(&suffix) && host.len() > suffix.len()
                } else {
                    let host_only = pattern.split(':').next().unwrap_or(pattern);
                    host_only == host
                }
            })
        }
        "about" => {
            let raw = url.as_str().to_ascii_lowercase();
            cleaned.iter().any(|pattern| {
                pattern == "about:"
                    || pattern == &raw
                    || (raw == "about:blank" && pattern == "about:blank")
            })
        }
        "file" => {
            let raw = url.as_str().to_ascii_lowercase();
            cleaned.iter().any(|pattern| {
                pattern == "file"
                    || pattern == "file:"
                    || pattern == "file://"
                    || pattern == "file://*"
                    || pattern == &raw
            })
        }
        _ => {
            let raw = url.as_str().to_ascii_lowercase();
            cleaned
                .iter()
                .any(|pattern| pattern == &format!("{scheme}:") || pattern == &raw)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenPoint {
    pub physical_x: f64,
    pub physical_y: f64,
    pub logical_x: f64,
    pub logical_y: f64,
}

/// Convert a CSS point relative to the pane's top-left corner into global
/// screen coordinates. `pane` is the reported pane rect `(x, y, w, h)` in CSS
/// pixels relative to the main webview viewport; `content_origin_physical` is
/// the main window's inner (client) origin in physical pixels; `scale` is the
/// window scale factor (Retina/HiDPI). On macOS CGEvent consumes logical
/// points, while Windows SendInput consumes physical pixels, so both are
/// returned from the same conversion.
pub fn pane_css_to_screen(
    css_x: f64,
    css_y: f64,
    pane: (f64, f64, f64, f64),
    content_origin_physical: (f64, f64),
    scale: f64,
) -> ScreenPoint {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let logical_x = content_origin_physical.0 / scale + pane.0 + css_x;
    let logical_y = content_origin_physical.1 / scale + pane.1 + css_y;
    let physical_x = content_origin_physical.0 + (pane.0 + css_x) * scale;
    let physical_y = content_origin_physical.1 + (pane.1 + css_y) * scale;
    ScreenPoint {
        physical_x,
        physical_y,
        logical_x,
        logical_y,
    }
}

/// Pure precondition check for trusted input, kept separate from the platform
/// calls so error semantics can be tested without touching the desktop.
pub fn trusted_input_precondition(
    platform_supported: bool,
    permission_ok: bool,
    pane_open: bool,
    pane_visible: bool,
    window_focused: bool,
) -> Result<(), (&'static str, &'static str)> {
    if !platform_supported {
        return Err((
            "trusted_input_unavailable",
            "native trusted input is unavailable on this platform (Linux has no implementation); use inputMode:\"synthetic\" or call handOff",
        ));
    }
    if !permission_ok {
        return Err((
            "trusted_input_unavailable",
            "native trusted input permission is missing (macOS Accessibility); grant Anvil Accessibility access, then call handOff",
        ));
    }
    if !pane_open || !pane_visible {
        return Err((
            "trusted_input_unavailable",
            "trusted input needs an open, visible browser pane in the foreground; call handOff and let the user handle it",
        ));
    }
    if !window_focused {
        return Err((
            "headed_required",
            "the main window is not in the foreground; call handOff to bring it forward, then retry or let the user handle it",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug, Default)]
struct AuditState {
    entries: Vec<Value>,
}

#[derive(Clone, Debug)]
pub enum AuditShotChoice {
    Default,
    Path(String),
}


/// A browser with more tabs than this would spawn one native webview process
/// per page; the cap keeps a stray `target="_blank"` loop from exhausting RAM.
const MAX_TABS: usize = 12;

#[derive(Clone)]
struct Tab {
    id: String,
    label: String,
    token: String,
    webview: Option<Webview<tauri::Wry>>,
    /// A URL asked for while the pane had no rect to place a view on. It waits
    /// here until the pane reports one, because a webview created at a
    /// degenerate rect is created off-screen — and a page that starts its life
    /// there may never commit its first navigation.
    pending_url: Option<String>,
    /// The URL of the last load that finished, for the silence diagnosis.
    last_load: Option<String>,
    /// Monotonic counter of host-requested navigations. A post-navigation
    /// wait compares the committed/finished generations against this so it
    /// never mistakes the previous document for the requested page.
    navigation_generation: u64,
    /// Latest navigation generation whose new document committed
    /// (`PageLoadEvent::Started`; fragment-only navigations commit at request).
    committed_generation: u64,
    /// Latest navigation generation whose load finished
    /// (`PageLoadEvent::Finished`).
    finished_generation: u64,
    url: String,
    title: String,
    /// Shared (normal persistent jar) or isolated (incognito child webview).
    profile: BrowserProfile,
    /// The requested pane rect this tab was last placed at, so repeated reports
    /// of the same rect do not make the page lay itself out again.
    placed: Option<(f64, f64, f64, f64)>,
    /// macOS: the main webview's `NSView` and this child's, captured once when
    /// the child is created.
    #[cfg(target_os = "macos")]
    views: Option<(usize, usize)>,
}

impl Tab {
    /// Record a host-requested navigation. Fragment-only navigations apply to
    /// the current document without a new commit, so they are marked committed
    /// at request time and a wait never blocks for an event that cannot come.
    fn note_navigation_requested(&mut self, fragment_only: bool) {
        self.navigation_generation = self.navigation_generation.saturating_add(1);
        if fragment_only {
            self.committed_generation = self.navigation_generation;
        }
    }
}

struct TabTable {
    tabs: Vec<Tab>,
    active: Option<String>,
    next: u64,
    /// Bumped every time the active tab changes (activate, switch, close-active,
    /// close all). A dedicated browser task captures this with its created tab
    /// so switching A -> B -> A cannot look like the original target again.
    active_generation: u64,
}

impl TabTable {
    /// Change the active tab and bump the activity generation when it changes.
    fn set_active(&mut self, next: Option<String>) -> Option<String> {
        let old = self.active.clone();
        if old != next {
            self.active = next;
            self.active_generation = self.active_generation.saturating_add(1);
        }
        old
    }

    /// Insert one tab record, optionally making it active. Creation returns the
    /// exact tab id and activity generation from the same critical section.
    fn create_tab_record(
        &mut self,
        target: String,
        activate: bool,
        profile: BrowserProfile,
    ) -> Result<(String, u64, Option<Tab>), String> {
        if self.tabs.len() >= MAX_TABS {
            return Err(format!("too many browser tabs (limit {MAX_TABS})"));
        }
        let number = self.next;
        self.next += 1;
        let id = format!("t{number}");
        let label = format!("anvil-browser-t{number}");
        let token = new_token();
        self.tabs.push(Tab {
            id: id.clone(),
            label,
            token,
            webview: None,
            pending_url: Some(target.clone()),
            last_load: None,
            navigation_generation: 0,
            committed_generation: 0,
            finished_generation: 0,
            url: target,
            title: String::new(),
            profile,
            placed: None,
            #[cfg(target_os = "macos")]
            views: None,
        });
        let old_active = if activate {
            let old = self.active.clone();
            self.set_active(Some(id.clone()));
            old.and_then(|old_id| self.tabs.iter().find(|tab| tab.id == old_id).cloned())
        } else {
            None
        };
        Ok((id, self.active_generation, old_active))
    }

    /// Remove one tab record and select its neighbour when the active tab went
    /// away, bumping the activity generation on any active-tab change.
    fn remove_tab(&mut self, id: &str) -> Option<(Tab, bool)> {
        let position = self.tabs.iter().position(|tab| tab.id == id)?;
        let was_active = self.active.as_deref() == Some(id);
        let removed = self.tabs.remove(position);
        if was_active {
            let next = if self.tabs.is_empty() {
                None
            } else {
                let index = if position < self.tabs.len() {
                    position
                } else {
                    self.tabs.len() - 1
                };
                Some(self.tabs[index].id.clone())
            };
            self.set_active(next);
        }
        Some((removed, was_active))
    }
}

/// Select an existing Super Bot-owned isolated tab for a follow-up browser
/// task and make it active in the same critical section. Only the exact id is
/// considered: a missing, shared-profile or view-less tab is refused, and
/// `active_tab` is never used as a fallback.
fn rebind_owned_tab_locked(
    table: &mut TabTable,
    id: &str,
    has_view: impl FnOnce(&Tab) -> bool,
) -> Result<(BrowserTarget, Option<Tab>, Tab), String> {
    let Some(tab) = table.tabs.iter().find(|tab| tab.id == id).cloned() else {
        return Err(format!("no browser tab {id}"));
    };
    if tab.profile != BrowserProfile::Isolated {
        return Err(format!(
            "browser tab {id} is not an isolated dedicated tab"
        ));
    }
    if !has_view(&tab) {
        return Err(format!("browser tab {id} has no usable view"));
    }
    let old_active = table
        .set_active(Some(tab.id.clone()))
        .filter(|old_id| old_id != &tab.id)
        .and_then(|old_id| {
            table
                .tabs
                .iter()
                .find(|candidate| candidate.id == old_id)
                .cloned()
        });
    let target = BrowserTarget {
        tab_id: tab.id.clone(),
        active_generation: table.active_generation,
        profile: BrowserProfile::Isolated,
    };
    Ok((target, old_active, tab))
}

/// Exact browser target owned by one dedicated task: the created tab id, the
/// active-tab generation at creation, and the profile the task requested.
///
/// Every dedicated bridge call re-validates this binding in the same critical
/// section that clones the exact WebView handle; it never falls back to
/// `active_tab()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BrowserTarget {
    pub(crate) tab_id: String,
    pub(crate) active_generation: u64,
    pub(crate) profile: BrowserProfile,
}

#[derive(Default)]
struct DownloadState {
    dir: Option<PathBuf>,
    records: Vec<Value>,
    errors: Vec<Value>,
    next_id: u64,
    seen_transfers: Vec<String>,
}

/// Clamp the pause an agent asked for, in milliseconds.
fn wait_ms(params: &Value) -> u64 {
    params
        .get("ms")
        .and_then(Value::as_u64)
        .unwrap_or(500)
        .min(5000)
}

const MAX_UPLOAD_FILE_BYTES: u64 = 25 * 1024 * 1024;
const MAX_UPLOAD_TOTAL_BYTES: u64 = 50 * 1024 * 1024;
const MAX_DOWNLOAD_BYTES: usize = 25 * 1024 * 1024;

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(B64_ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn b64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() % 4 == 1 {
        return Err("invalid base64 length".to_string());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let mut index = 0;
    while index < bytes.len() {
        let remaining = bytes.len() - index;
        let take = remaining.min(4);
        let mut chunk = [0u8; 4];
        let mut padding = 0usize;
        for slot in 0..take {
            let byte = bytes[index + slot];
            if byte == b'=' {
                if slot < 2 || index + take != bytes.len() {
                    return Err("invalid base64 padding".to_string());
                }
                chunk[slot] = 0;
                padding += 1;
            } else {
                chunk[slot] = b64_value(byte)
                    .ok_or_else(|| "invalid base64 character".to_string())?;
            }
        }
        if padding > 0 && take != 4 {
            return Err("invalid base64 padding".to_string());
        }
        let triple = ((chunk[0] as u32) << 18)
            | ((chunk[1] as u32) << 12)
            | ((chunk[2] as u32) << 6)
            | (chunk[3] as u32);
        out.push(((triple >> 16) & 0xff) as u8);
        if take > 2 && padding < 2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if take > 3 && padding == 0 {
            out.push((triple & 0xff) as u8);
        }
        index += take;
    }
    Ok(out)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn default_download_dir() -> PathBuf {
    home_dir()
        .map(|home| home.join(".anvil").join("downloads"))
        .unwrap_or_else(|| std::env::temp_dir().join("anvil-downloads"))
}

fn resolve_download_dir(explicit: Option<&str>) -> Result<PathBuf, BrowserError> {
    let raw = explicit.map(str::trim).filter(|value| !value.is_empty());
    let dir = match raw {
        Some(raw) => {
            let path = PathBuf::from(raw);
            if path.is_absolute() {
                path
            } else if let Some(home) = home_dir() {
                home.join(path)
            } else {
                path
            }
        }
        None => default_download_dir(),
    };
    std::fs::create_dir_all(&dir).map_err(|error| {
        BrowserError::new(
            "download_dir_failed",
            format!("cannot create download directory {}: {error}", dir.display()),
        )
    })?;
    let absolute = if dir.is_absolute() {
        dir.clone()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&dir))
            .unwrap_or_else(|_| dir.clone())
    };
    let canonical = absolute.canonicalize().unwrap_or(absolute);
    Ok(plain_path(&canonical))
}

/// Turn a page/remote supplied filename into a single safe file name.
///
/// Path separators are dropped by taking only the final component, Windows
/// reserved punctuation and control characters become `_`, leading/trailing
/// dots and spaces are stripped, and the result is bounded in length.
pub fn sanitize_download_filename(raw: &str) -> String {
    let base = raw
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .last()
        .unwrap_or("");
    let mut cleaned = String::new();
    for ch in base.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '/' | '\\') {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        return "download".to_string();
    }
    let mut limited: String = trimmed.chars().take(180).collect();
    let upper = limited
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    ) {
        limited.insert(0, '_');
    }
    limited
}

fn unique_download_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(filename);
    let stem = path.file_stem().and_then(|value| value.to_str()).unwrap_or("download");
    let extension = path.extension().and_then(|value| value.to_str());
    for index in 1..=9999 {
        let name = match extension {
            Some(extension) => format!("{stem}-{index}.{extension}"),
            None => format!("{stem}-{index}"),
        };
        let next = dir.join(name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(filename)
}

fn guess_mime(filename: &str) -> &'static str {
    let extension = Path::new(filename)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "txt" => "text/plain",
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "css" => "text/css",
        "csv" => "text/csv",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|gap| gap.as_millis() as u64)
        .unwrap_or(0)
}

/// Read upload/drop files on the host, enforcing size ceilings, and return
/// JSON-safe staged entries carrying base64 bytes for the page.
///
/// Paths and bytes are never echoed in errors, and only the staged base64 is
/// sent to the page action (the page never sees host file paths).
fn stage_files(params: &Value, max_file: u64, max_total: u64) -> Result<Value, BrowserError> {
    let files = params
        .get("files")
        .and_then(Value::as_array)
        .filter(|files| !files.is_empty())
        .ok_or_else(|| {
            BrowserError::new("param_error", "files must be a non-empty array of absolute paths")
        })?;
    if files.len() > 64 {
        return Err(BrowserError::new(
            "param_error",
            "too many files (limit 64 per call)",
        ));
    }
    let mut staged = Vec::with_capacity(files.len());
    let mut total: u64 = 0;
    for item in files {
        let raw = item.as_str().map(str::trim).unwrap_or("");
        if raw.is_empty() {
            return Err(BrowserError::new(
                "param_error",
                "each file must be a non-empty absolute path",
            ));
        }
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err(BrowserError::new(
                "param_error",
                format!("file path must be absolute: {raw}"),
            ));
        }
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .map(sanitize_download_filename)
            .unwrap_or_else(|| "file".to_string());
        let metadata = std::fs::metadata(&path).map_err(|error| {
            BrowserError::new(
                "file_read_failed",
                format!("could not read file {raw}: {error}"),
            )
        })?;
        if !metadata.is_file() {
            return Err(BrowserError::new(
                "file_read_failed",
                format!("not a regular file: {raw}"),
            ));
        }
        let size = metadata.len();
        if size > max_file {
            return Err(BrowserError::new(
                "param_error",
                format!(
                    "file {name} is {} bytes; single-file limit is {max_file} bytes",
                    size
                ),
            ));
        }
        total = total.saturating_add(size);
        if total > max_total {
            return Err(BrowserError::new(
                "param_error",
                format!("total upload size exceeds limit of {max_total} bytes"),
            ));
        }
        let bytes = std::fs::read(&path).map_err(|error| {
            BrowserError::new(
                "file_read_failed",
                format!("could not read file {raw}: {error}"),
            )
        })?;
        if bytes.len() as u64 > max_file {
            return Err(BrowserError::new(
                "param_error",
                format!(
                    "file {name} grew to {} bytes; single-file limit is {max_file} bytes",
                    bytes.len()
                ),
            ));
        }
        if total.saturating_sub(size).saturating_add(bytes.len() as u64) > max_total {
            return Err(BrowserError::new(
                "param_error",
                format!("total upload size exceeds limit of {max_total} bytes"),
            ));
        }
        total = total.saturating_sub(size).saturating_add(bytes.len() as u64);
        staged.push(json!({
            "name": name,
            "size": bytes.len(),
            "mime": guess_mime(&name),
            "data": base64_encode(&bytes),
        }));
    }
    Ok(json!({
        "files": staged,
        "count": staged.len(),
        "totalBytes": total,
    }))
}

/// Whether `on_new_window` should open the URL in a new pane tab. Only web,
/// local-file and blank URLs are accepted; script/javascript schemes are not.
pub fn new_window_target(url: &tauri::Url) -> Option<String> {
    match url.scheme() {
        "http" | "https" | "file" | "about" => Some(url.to_string()),
        _ => None,
    }
}

pub struct Browser {
    tabs: Mutex<TabTable>,
    /// Tabs whose native view is being created right now. `new_tab` and the
    /// pane's first bounds report can both decide to spawn the same tab at the
    /// same moment; without this claim the second `add_child` fails with
    /// "a webview with label ... already exists".
    spawning: Mutex<HashSet<String>>,
    /// Commands waiting for the page to post their answer, keyed by tab id and
    /// request id. The tab token in the reply keeps one arbitrary-origin page
    /// from answering a command that belongs to another tab.
    pending_replies: Mutex<HashMap<(String, u64), Sender<Reply>>>,
    next_id: AtomicU64,
    /// The loopback port the page posts answers to.
    port: AtomicU16,
    /// Where the pane sits, in logical pixels.
    bounds: Mutex<(f64, f64, f64, f64)>,
    /// How many times a native view was actually moved.
    placements: AtomicU64,
    /// The app handle is attached after Tauri builds the app so page state
    /// reports and tab mutations can notify the window.
    app: Mutex<Option<AppHandle>>,
    /// Where intercepted/explicit downloads are written and what finished.
    downloads: Mutex<DownloadState>,
    /// Domain whitelist / confirmation / audit settings (process memory only).
    policy: Mutex<BrowserPolicy>,
    /// Recent redacted audit entries and their JSONL sink.
    audit: Mutex<AuditState>,
    /// Active handOff reason keyed by tab id; replayed after navigation.
    handoff: Mutex<HashMap<String, String>>,
    /// Last trusted cursor position in pane CSS coordinates.
    trusted_cursor: Mutex<(f64, f64)>,
}

fn new_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|gap| gap.as_nanos())
        .unwrap_or(0);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(now);
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    format!(
        "{:016x}{:016x}",
        hasher.finish(),
        (now as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
    )
}

struct SpawnGuard<'a> {
    browser: &'a Browser,
    tab_id: String,
}

impl Drop for SpawnGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut spawning) = self.browser.spawning.lock() {
            spawning.remove(&self.tab_id);
        }
    }
}

/// A view counts as open for the dedicated browser target only when the pane
/// reported a real rect. Closing/hiding the pane parks the view at 0x0, and a
/// parked (or unplaced) view must not be treated as a visible target.
fn view_placed(placed: Option<(f64, f64, f64, f64)>) -> bool {
    placed.is_some_and(|(_, _, w, h)| w > 1.0 && h > 1.0)
}

impl Browser {
    pub fn new() -> Self {
        Self {
            tabs: Mutex::new(TabTable {
                tabs: Vec::new(),
                active: None,
                next: 1,
                active_generation: 0,
            }),
            spawning: Mutex::new(HashSet::new()),
            pending_replies: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            port: AtomicU16::new(0),
            bounds: Mutex::new((0.0, 0.0, 0.0, 0.0)),
            placements: AtomicU64::new(0),
            app: Mutex::new(None),
            downloads: Mutex::new(DownloadState::default()),
            policy: Mutex::new(BrowserPolicy::defaults()),
            audit: Mutex::new(AuditState::default()),
            handoff: Mutex::new(HashMap::new()),
            trusted_cursor: Mutex::new((0.0, 0.0)),
        }
    }

    pub fn attach_app(&self, app: AppHandle) {
        if let Ok(mut slot) = self.app.lock() {
            *slot = Some(app);
        }
    }

    pub fn set_port(&self, port: u16) {
        self.port.store(port, Ordering::Relaxed);
    }

    pub fn port(&self) -> u16 {
        self.port.load(Ordering::Relaxed)
    }

    fn bounds_now(&self) -> Result<(f64, f64, f64, f64), String> {
        self.bounds
            .lock()
            .map(|slot| *slot)
            .map_err(|_| "browser bounds".to_string())
    }

    fn app_handle(&self) -> Option<AppHandle> {
        self.app.lock().ok().and_then(|slot| slot.clone())
    }

    /// Runs a read-only Tauri getter on the main thread with a bound; `None`
    /// means the app handle is absent (tests) or the main thread did not answer.
    fn main_value<T: Send + 'static>(
        &self,
        timeout: Duration,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let app = self.app_handle()?;
        crate::main_thread::run_on_main(&app, timeout, work)
    }

    /// Clone one tab under the tabs lock, release the lock, then run `f`.
    /// Window getters inside `f` must never run while that lock is held: the
    /// main thread's `browser_page_reply` takes the same lock.
    fn with_tab<T>(&self, id: &str, f: impl FnOnce(&Tab) -> T) -> Option<T> {
        let tab = {
            let table = self.tabs.lock().ok()?;
            table.tabs.iter().find(|tab| tab.id == id)?.clone()
        };
        Some(f(&tab))
    }

    fn url_title_for_tab(&self, tab: &Tab) -> (Option<String>, Option<String>) {
        let live = tab
            .webview
            .as_ref()
            .and_then(|webview| {
                let webview = webview.clone();
                self.main_value(Duration::from_millis(400), move || {
                    webview.url().ok().map(|url| url.to_string())
                })
            })
            .flatten();
        let url = live.or_else(|| (!tab.url.is_empty()).then(|| tab.url.clone()));
        let title = (!tab.title.is_empty()).then(|| tab.title.clone());
        (url, title)
    }

    fn post_state_for_tab(&self, tab: &Tab) -> Option<Value> {
        let (url, title) = self.url_title_for_tab(tab);
        match (url, title) {
            (None, None) => None,
            (url, title) => Some(json!({
                "url": url.unwrap_or_default(),
                "title": title.unwrap_or_default(),
            })),
        }
    }

    fn current_url_title(&self) -> (Option<String>, Option<String>) {
        let Some(tab) = self.active_tab() else {
            return (None, None);
        };
        self.url_title_for_tab(&tab)
    }

    pub(crate) fn current_post_state(&self) -> Option<Value> {
        let Some(tab) = self.active_tab() else {
            return None;
        };
        self.post_state_for_tab(&tab)
    }

    /// Validate a bound target and clone its tab under the tabs lock, then run
    /// `f` after the lock is released. Never call a blocking window getter while
    /// holding that lock: the main thread's page-reply handler takes it.
    fn with_target_tab<T>(
        &self,
        target: &BrowserTarget,
        f: impl FnOnce(&Tab) -> Result<T, BrowserError>,
    ) -> Result<T, BrowserError> {
        let tab = {
            let table = self
                .tabs
                .lock()
                .map_err(|_| BrowserError::new("host_error", "browser tabs"))?;
            if let Err(message) = Self::binding_error_locked(&table, target) {
                drop(table);
                return Err(self.target_lost_error(target, message));
            }
            let Some(tab) = table.tabs.iter().find(|tab| tab.id == target.tab_id) else {
                drop(table);
                return Err(self.target_lost_error(
                    target,
                    format!("专属标签 {} 已关闭", target.tab_id),
                ));
            };
            tab.clone()
        };
        f(&tab)
    }

    /// Page state pinned to one bound target tab. Never falls back to the
    /// active tab: if the target tab is gone there is no post_state. This is
    /// also read from `target_lost_error`, so it must not validate the binding
    /// again or a lost binding would recurse into itself.
    pub(crate) fn target_post_state(&self, target: &BrowserTarget) -> Option<Value> {
        self.with_tab(&target.tab_id, |tab| self.post_state_for_tab(tab))
            .flatten()
    }

    /// Pinned URL/title for wait polling on a bound target.
    fn target_url_title(
        &self,
        target: &BrowserTarget,
    ) -> Result<(Option<String>, Option<String>), BrowserError> {
        self.with_target_tab(target, |tab| Ok(self.url_title_for_tab(tab)))
    }

    fn binding_error_locked(table: &TabTable, target: &BrowserTarget) -> Result<(), String> {
        let Some(tab) = table.tabs.iter().find(|tab| tab.id == target.tab_id) else {
            return Err(format!("专属标签 {} 已关闭，后续计划失效", target.tab_id));
        };
        if tab.profile != target.profile {
            return Err(format!(
                "标签 {} 不是本任务要求的浏览器配置，后续计划失效",
                target.tab_id
            ));
        }
        if table.active_generation != target.active_generation
            || table.active.as_deref() != Some(target.tab_id.as_str())
        {
            return Err(format!(
                "专属标签 {} 已被切换、接管或活动代次已变化，后续计划失效",
                target.tab_id
            ));
        }
        Ok(())
    }

    fn target_lost_error(&self, target: &BrowserTarget, message: impl Into<String>) -> BrowserError {
        let mut error = BrowserError::new("target_lost", message);
        error.post_state = self.target_post_state(target);
        error
    }

    /// Validate a dedicated target binding without touching the active tab.
    pub(crate) fn check_target_binding(&self, target: &BrowserTarget) -> Result<(), BrowserError> {
        let table = match self.tabs.lock() {
            Ok(table) => table,
            Err(_) => return Err(BrowserError::new("host_error", "browser tabs")),
        };
        let result = Self::binding_error_locked(&table, target);
        drop(table);
        result.map_err(|message| self.target_lost_error(target, message))
    }

    /// Whether the bound target still owns a live WebView handle.
    pub(crate) fn target_is_open(&self, target: &BrowserTarget) -> bool {
        let Ok(table) = self.tabs.lock() else {
            return false;
        };
        if Self::binding_error_locked(&table, target).is_err() {
            return false;
        }
        table
            .tabs
            .iter()
            .find(|tab| tab.id == target.tab_id)
            .map(|tab| tab.webview.is_some() && view_placed(tab.placed))
            .unwrap_or(false)
    }

    /// Validate the target binding and clone its exact WebView handle in one
    /// critical section; locks are released before any page wait or eval.
    fn resolve_target_webview(
        &self,
        target: &BrowserTarget,
    ) -> Result<(String, Webview<tauri::Wry>), BrowserError> {
        let table = match self.tabs.lock() {
            Ok(table) => table,
            Err(_) => return Err(BrowserError::new("host_error", "browser tabs")),
        };
        if let Err(message) = Self::binding_error_locked(&table, target) {
            drop(table);
            return Err(self.target_lost_error(target, message));
        }
        let Some(tab) = table.tabs.iter().find(|tab| tab.id == target.tab_id) else {
            drop(table);
            return Err(self.target_lost_error(
                target,
                format!("专属标签 {} 已关闭", target.tab_id),
            ));
        };
        let Some(webview) = tab.webview.clone() else {
            let tab = tab.clone();
            drop(table);
            let mut error = BrowserError::new("browser_closed", "the browser pane is not open");
            error.post_state = self.post_state_for_tab(&tab);
            return Err(error);
        };
        Ok((tab.id.clone(), webview))
    }

    fn active_tab(&self) -> Option<Tab> {
        let table = self.tabs.lock().ok()?;
        let active = table.active.as_deref()?;
        table.tabs.iter().find(|tab| tab.id == active).cloned()
    }

    pub fn active_tab_id(&self) -> Option<String> {
        self.tabs.lock().ok().and_then(|table| table.active.clone())
    }

    fn is_active(&self, id: &str) -> bool {
        self.tabs
            .lock()
            .ok()
            .map(|table| table.active.as_deref() == Some(id))
            .unwrap_or(false)
    }

    fn tab_by_id(&self, id: &str) -> Option<Tab> {
        let table = self.tabs.lock().ok()?;
        table.tabs.iter().find(|tab| tab.id == id).cloned()
    }

    fn tab_by_label(&self, label: &str) -> Option<Tab> {
        let table = self.tabs.lock().ok()?;
        table.tabs.iter().find(|tab| tab.label == label).cloned()
    }

    fn update_tab(&self, id: &str, change: impl FnOnce(&mut Tab)) {
        if let Ok(mut table) = self.tabs.lock()
            && let Some(tab) = table.tabs.iter_mut().find(|tab| tab.id == id)
        {
            change(tab);
        }
    }

    fn clear_replies(&self, tab_id: &str) {
        if let Ok(mut pending) = self.pending_replies.lock() {
            pending.retain(|(id, _), _| id != tab_id);
        }
    }

    /// The public snapshot the window renders as its tab strip.
    pub fn tabs_payload(&self) -> Value {
        let table = match self.tabs.lock() {
            Ok(table) => table,
            Err(_) => {
                return serde_json::json!({
                    "tabs": [],
                    "activeId": null,
                    "open": false,
                    "port": self.port()
                });
            }
        };
        let tabs: Vec<Value> = table
            .tabs
            .iter()
            .map(|tab| {
                serde_json::json!({
                    "id": tab.id,
                    "url": tab.url,
                    "title": tab.title,
                    "profile": tab.profile.as_str(),
                    "active": table.active.as_deref() == Some(tab.id.as_str()),
                })
            })
            .collect();
        let active = table
            .active
            .as_deref()
            .and_then(|id| table.tabs.iter().find(|tab| tab.id == id))
            .map(|tab| {
                serde_json::json!({
                    "id": tab.id,
                    "url": tab.url,
                    "title": tab.title,
                    "profile": tab.profile.as_str(),
                    "active": true,
                })
            });
        serde_json::json!({
            "tabs": tabs,
            "activeId": table.active,
            "active": active,
            "open": table
                .tabs
                .iter()
                .any(|tab| tab.webview.is_some()),
            "port": self.port(),
        })
    }

    /// Resolve a tab selector for `selectTab`/`switchTab`: exact id/tabId/tab,
    /// then title/url (exact, then case-insensitive substring), then 0-based
    /// index. Structured errors stay `not_delivered`/`safe`.
    pub fn resolve_tab_id(&self, params: &Value) -> Result<String, BrowserError> {
        let table = self
            .tabs
            .lock()
            .map_err(|_| BrowserError::new("host_error", "browser tabs"))?;
        for key in ["id", "tabId", "tab"] {
            if let Some(value) = params.get(key) {
                let raw = value.as_str().map(str::trim).filter(|s| !s.is_empty());
                let Some(raw) = raw else {
                    return Err(BrowserError::new(
                        "param_error",
                        format!("{key} must be a non-empty tab id string"),
                    ));
                };
                if table.tabs.iter().any(|tab| tab.id == raw) {
                    return Ok(raw.to_string());
                }
                return Err(BrowserError::new(
                    "target_not_found",
                    format!("no browser tab {raw}"),
                ));
            }
        }
        for key in ["title", "url"] {
            if let Some(wanted) = params
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let pick = |candidate: &str| candidate == wanted;
                if let Some(tab) = table.tabs.iter().find(|tab| match key {
                    "title" => pick(&tab.title),
                    _ => pick(&tab.url),
                }) {
                    return Ok(tab.id.clone());
                }
                let lower = wanted.to_lowercase();
                if let Some(tab) = table.tabs.iter().find(|tab| {
                    let field = if key == "title" { &tab.title } else { &tab.url };
                    field.to_lowercase().contains(&lower)
                }) {
                    return Ok(tab.id.clone());
                }
                return Err(BrowserError::new(
                    "target_not_found",
                    format!("no browser tab matches {key} {wanted}"),
                ));
            }
        }
        if let Some(index) = params.get("index") {
            let raw = index.as_u64().ok_or_else(|| {
                BrowserError::new("param_error", "index must be a non-negative integer")
            })?;
            let tab = table.tabs.get(raw as usize).ok_or_else(|| {
                BrowserError::new("target_not_found", format!("no browser tab at index {raw}"))
            })?;
            return Ok(tab.id.clone());
        }
        Err(BrowserError::new(
            "param_error",
            "selectTab/switchTab requires id, tabId, tab, title, url or index",
        ))
    }

    fn emit_tabs(&self) {
        let payload = self.tabs_payload();
        let app = self.app.lock().ok().and_then(|slot| slot.clone());
        if let Some(app) = app {
            let _ = tauri::Emitter::emit(&app, TABS_EVENT, payload);
        }
    }

    fn active_profile(&self) -> Option<BrowserProfile> {
        self.active_tab().map(|tab| tab.profile)
    }

    pub fn tab_profile(&self, id: &str) -> Option<BrowserProfile> {
        self.tab_by_id(id).map(|tab| tab.profile)
    }

    pub fn active_profile_name(&self) -> Option<&'static str> {
        self.active_profile().map(BrowserProfile::as_str)
    }

    fn policy_snapshot(&self) -> BrowserPolicy {
        self.policy
            .lock()
            .map(|policy| policy.clone())
            .unwrap_or_else(|_| BrowserPolicy::defaults())
    }

    fn audit_file_for(policy: &BrowserPolicy) -> PathBuf {
        if let Some(file) = &policy.audit_file {
            let trimmed = file.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        if let Ok(env) = std::env::var("ANVIL_BROWSER_AUDIT_FILE") {
            let trimmed = env.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed);
            }
        }
        home_dir()
            .map(|home| home.join(".anvil").join("browser-audit.jsonl"))
            .unwrap_or_else(|| std::env::temp_dir().join("anvil-browser-audit.jsonl"))
    }

    pub fn audit_file_path(&self) -> PathBuf {
        Self::audit_file_for(&self.policy_snapshot())
    }

    fn audit_shots_dir(&self) -> PathBuf {
        let file = self.audit_file_path();
        let parent = file
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir);
        parent.join("browser-audit-shots")
    }

    fn audit_shot_path(&self, method: &str, phase: &str, choice: &AuditShotChoice) -> PathBuf {
        static AUDIT_SHOT_SEQ: AtomicU64 = AtomicU64::new(1);
        let raw = match choice {
            AuditShotChoice::Default => {
                let safe: String = method
                    .chars()
                    .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
                    .collect();
                format!(
                    "{phase}-{safe}-{}-{}.png",
                    now_ms(),
                    AUDIT_SHOT_SEQ.fetch_add(1, Ordering::Relaxed)
                )
            }
            AuditShotChoice::Path(path) => path.clone(),
        };
        let path = PathBuf::from(raw);
        if path.is_absolute() {
            path
        } else {
            self.audit_shots_dir().join(path)
        }
    }

    pub fn audit_shot_request(
        params: &Value,
    ) -> Result<(Option<AuditShotChoice>, Option<AuditShotChoice>), BrowserError> {
        let parse_choice = |value: &Value, name: &str| -> Result<Option<AuditShotChoice>, BrowserError> {
            match value {
                Value::Null | Value::Bool(false) => Ok(None),
                Value::Bool(true) => Ok(Some(AuditShotChoice::Default)),
                Value::String(path) if !path.trim().is_empty() => {
                    Ok(Some(AuditShotChoice::Path(path.trim().to_string())))
                }
                Value::String(_) => Ok(None),
                _ => Err(BrowserError::new(
                    "param_error",
                    format!("{name} must be true, false or a screenshot path string"),
                )),
            }
        };
        let mut before: Option<AuditShotChoice> = None;
        let mut after: Option<AuditShotChoice> = None;
        if let Some(audit) = params.get("audit") {
            match audit {
                Value::Null | Value::Bool(_) => {}
                Value::Object(map) => {
                    if let Some(value) = map.get("before") {
                        before = parse_choice(value, "audit.before")?;
                    }
                    if let Some(value) = map.get("after") {
                        after = parse_choice(value, "audit.after")?;
                    }
                }
                _ => {
                    return Err(BrowserError::new(
                        "param_error",
                        "audit must be an object: {before?: true|\"path\", after?: true|\"path\"}",
                    ));
                }
            }
        }
        if let Some(value) = params.get("screenshotBefore") {
            if before.is_none() {
                before = parse_choice(value, "screenshotBefore")?;
            }
        }
        if let Some(value) = params.get("screenshotAfter") {
            if after.is_none() {
                after = parse_choice(value, "screenshotAfter")?;
            }
        }
        Ok((before, after))
    }

    pub fn take_audit_screenshot(
        &self,
        method: &str,
        phase: &str,
        choice: &AuditShotChoice,
    ) -> Result<String, BrowserError> {
        let path = self.audit_shot_path(method, phase, choice);
        let path_text = path.to_string_lossy().to_string();
        let reply = self.screenshot(&json!({ "path": path_text, "format": "png" }))?;
        Ok(reply
            .value
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or(path_text))
    }

    pub fn record_audit(
        &self,
        method: &str,
        params: &Value,
        result: &Reply,
        before: Option<&str>,
        after: Option<&str>,
        errors: &[String],
    ) {
        // Reading/clearing the audit log must not append to itself (and clear
        // must leave the sink empty).
        if method == "audit" {
            return;
        }
        let policy = self.policy_snapshot();
        if !policy.audit {
            return;
        }
        let mut entry = json!({
            "at": now_ms(),
            "method": method,
            "params": crate::bridge::redact_params(method, params),
        });
        match result {
            Ok(reply) => {
                entry["ok"] = json!(true);
                if let Some(post_state) = &reply.post_state {
                    entry["post_state"] = post_state.clone();
                }
            }
            Err(error) => {
                entry["ok"] = json!(false);
                entry["code"] = json!(error.code);
                entry["disposition"] = json!({
                    "delivered": error.delivered,
                    "retry": error.retry,
                });
                let message: String = error.message.chars().take(1000).collect();
                entry["error"] = json!(message);
                if let Some(post_state) = &error.post_state {
                    entry["post_state"] = post_state.clone();
                }
            }
        }
        if let Some(path) = before {
            entry["beforeScreenshot"] = json!(path);
        }
        if let Some(path) = after {
            entry["afterScreenshot"] = json!(path);
        }
        if !errors.is_empty() {
            entry["auditError"] = json!(errors.join("; "));
        }
        let line = match serde_json::to_string(&entry) {
            Ok(line) => line,
            Err(error) => {
                eprintln!("browser audit: cannot serialize entry: {error}");
                return;
            }
        };
        if let Ok(mut state) = self.audit.lock() {
            state.entries.push(entry);
            if state.entries.len() > 2000 {
                let drop_count = state.entries.len() - 2000;
                state.entries.drain(0..drop_count);
            }
        }
        let path = Self::audit_file_for(&policy);
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            eprintln!(
                "browser audit: cannot create {}: {error}",
                parent.display()
            );
            return;
        }
        let written = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?;
            file.write_all(line.as_bytes())?;
            file.write_all(b"\n")?;
            file.flush()
        })();
        if let Err(error) = written {
            eprintln!(
                "browser audit: cannot append {}: {error}",
                path.display()
            );
        }
    }

    pub fn audit(&self, params: &Value) -> Reply {
        let clear = match params.get("clear") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return Err(BrowserError::new("param_error", "audit clear must be a boolean"));
            }
        };
        let limit = match params.get("limit") {
            None | Some(Value::Null) => 50usize,
            Some(value) => value
                .as_u64()
                .filter(|value| *value > 0)
                .ok_or_else(|| {
                    BrowserError::new("param_error", "audit limit must be a positive integer")
                })?
                .clamp(1, 500) as usize,
        };
        let policy = self.policy_snapshot();
        let path = Self::audit_file_for(&policy);
        if clear {
            let removed = self
                .audit
                .lock()
                .map(|mut state| std::mem::take(&mut state.entries))
                .unwrap_or_default();
            if path.exists() {
                if let Err(error) = std::fs::remove_file(&path) {
                    eprintln!(
                        "browser audit: cannot clear {}: {error}",
                        path.display()
                    );
                }
            }
            return Ok(CallReply::new(
                json!({
                    "entries": removed,
                    "count": removed.len(),
                    "cleared": true,
                    "file": path.display().to_string(),
                    "enabled": policy.audit,
                }),
                self.current_post_state(),
            ));
        }
        let entries = {
            let memory = self
                .audit
                .lock()
                .map(|state| state.entries.clone())
                .unwrap_or_default();
            if memory.is_empty() {
                read_audit_file(&path, limit)
            } else {
                let start = memory.len().saturating_sub(limit);
                memory[start..].to_vec()
            }
        };
        Ok(CallReply::new(
            json!({
                "entries": entries,
                "count": entries.len(),
                "total": entries.len(),
                "file": path.display().to_string(),
                "enabled": policy.audit,
            }),
            self.current_post_state(),
        ))
    }

    fn policy_value(&self, policy: &BrowserPolicy) -> Value {
        let path = Self::audit_file_for(policy);
        json!({
            "allowedDomains": policy.allowed_domains,
            "allowAll": policy.allowed_domains.is_empty(),
            "requireConfirm": policy.require_confirm,
            "audit": policy.audit,
            "auditFile": policy.audit_file,
            "effectiveAuditFile": path.display().to_string(),
        })
    }

    pub fn set_policy(&self, params: &Value) -> Reply {
        let mut policy = BrowserPolicy::defaults();
        if let Some(object) = params.as_object() {
            if let Some(value) = object
                .get("allowedDomains")
                .or_else(|| object.get("allowed_domains"))
            {
                if !value.is_null() {
                    let list = value.as_array().ok_or_else(|| {
                        BrowserError::new(
                            "param_error",
                            "allowedDomains must be an array of host patterns",
                        )
                    })?;
                    let mut domains = Vec::new();
                    for item in list {
                        let raw = item.as_str().map(str::trim).filter(|raw| !raw.is_empty());
                        let Some(raw) = raw else {
                            return Err(BrowserError::new(
                                "param_error",
                                "each allowedDomains entry must be a non-empty string",
                            ));
                        };
                        if raw.chars().any(char::is_whitespace) {
                            return Err(BrowserError::new(
                                "param_error",
                                format!("invalid domain pattern: {raw}"),
                            ));
                        }
                        domains.push(raw.to_ascii_lowercase());
                    }
                    policy.allowed_domains = domains;
                }
            }
            if let Some(value) = object
                .get("requireConfirm")
                .or_else(|| object.get("require_confirm"))
            {
                if !value.is_null() {
                    policy.require_confirm = value.as_bool().ok_or_else(|| {
                        BrowserError::new("param_error", "requireConfirm must be a boolean")
                    })?;
                }
            }
            if let Some(value) = object.get("audit") {
                if !value.is_null() {
                    policy.audit = value.as_bool().ok_or_else(|| {
                        BrowserError::new("param_error", "audit must be a boolean")
                    })?;
                }
            }
            if let Some(value) = object.get("auditFile") {
                match value {
                    Value::Null => policy.audit_file = None,
                    Value::String(raw) if raw.trim().is_empty() => policy.audit_file = None,
                    Value::String(raw) => policy.audit_file = Some(raw.trim().to_string()),
                    _ => {
                        return Err(BrowserError::new(
                            "param_error",
                            "auditFile must be a path string or null",
                        ));
                    }
                }
            }
        } else if !params.is_null() {
            return Err(BrowserError::new(
                "param_error",
                "setPolicy params must be an object",
            ));
        }
        if let Ok(mut slot) = self.policy.lock() {
            *slot = policy.clone();
        }
        Ok(CallReply::new(
            self.policy_value(&policy),
            self.current_post_state(),
        ))
    }

    pub fn policy_reply(&self) -> Reply {
        let policy = self.policy_snapshot();
        Ok(CallReply::new(
            self.policy_value(&policy),
            self.current_post_state(),
        ))
    }

    pub fn check_confirmation(&self, method: &str, params: &Value) -> Result<(), BrowserError> {
        self.check_confirmation_with(method, params, self.current_post_state())
    }

    /// Confirmation policy with a caller-provided post_state fallback so the
    /// dedicated path can pin errors to the bound target instead of active_tab.
    pub(crate) fn check_confirmation_with(
        &self,
        method: &str,
        params: &Value,
        post_state: Option<Value>,
    ) -> Result<(), BrowserError> {
        if let Some(confirm) = params.get("confirm")
            && !confirm.is_null()
            && !confirm.is_boolean()
        {
            return Err(BrowserError::new("param_error", "confirm must be a boolean"));
        }
        let policy = self.policy_snapshot();
        if !policy.require_confirm {
            return Ok(());
        }
        let Some(action) = dangerous_action(method, params) else {
            return Ok(());
        };
        if params.get("confirm").and_then(Value::as_bool) == Some(true) {
            return Ok(());
        }
        Err(
            BrowserError::new(
                "confirmation_required",
                format!(
                    "dangerous action `{action}` requires explicit confirm:true after user confirmation (ask the user or use handOff)"
                ),
            )
            .with_post_state(post_state),
        )
    }

    pub fn check_url_policy(&self, url: &tauri::Url) -> Result<(), BrowserError> {
        self.check_url_policy_with(url, self.current_post_state())
    }

    pub(crate) fn check_url_policy_with(
        &self,
        url: &tauri::Url,
        post_state: Option<Value>,
    ) -> Result<(), BrowserError> {
        let policy = self.policy_snapshot();
        if policy_allows_url(&policy.allowed_domains, url) {
            return Ok(());
        }
        Err(BrowserError::new(
            "policy_denied",
            format!(
                "URL `{}` is not allowed by the browser domain policy (allowedDomains: {:?})",
                url, policy.allowed_domains
            ),
        )
        .with_post_state(post_state))
    }

    fn handoff_reason(&self, tab_id: &str) -> Option<String> {
        self.handoff.lock().ok()?.get(tab_id).cloned()
    }

    /// `handOff {reason?, resume?}`: bring the pane/main window forward and
    /// show a non-blocking page banner; `resume:true` clears both places.
    pub fn hand_off(&self, app: Option<&AppHandle>, params: &Value) -> Reply {
        let resume = match params.get("resume") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(flag)) => *flag,
            Some(_) => {
                return Err(BrowserError::new("param_error", "handOff resume must be a boolean"));
            }
        };
        let reason_opt = match params.get("reason") {
            None | Some(Value::Null) => None,
            Some(Value::String(raw)) => {
                let trimmed = raw.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            }
            Some(_) => {
                return Err(BrowserError::new("param_error", "handOff reason must be a string"));
            }
        };
        if resume {
            let reply = self.call("handOff", &json!({ "resume": true }))?;
            if let Some(id) = self.active_tab_id()
                && let Ok(mut map) = self.handoff.lock()
            {
                map.remove(&id);
            }
            let post_state = reply.post_state.or_else(|| self.current_post_state());
            let mut value = reply.value;
            if let Some(object) = value.as_object_mut() {
                object.insert("handedOff".to_string(), json!(false));
                object.insert("active".to_string(), json!(false));
                object.insert("resumed".to_string(), json!(true));
                if !object.contains_key("reason") {
                    object.insert("reason".to_string(), json!(""));
                }
                if !object.contains_key("url") {
                    object.insert(
                        "url".to_string(),
                        json!(post_state
                            .as_ref()
                            .and_then(|state| state.get("url"))
                            .and_then(Value::as_str)
                            .unwrap_or("")),
                    );
                }
                if !object.contains_key("title") {
                    object.insert(
                        "title".to_string(),
                        json!(post_state
                            .as_ref()
                            .and_then(|state| state.get("title"))
                            .and_then(Value::as_str)
                            .unwrap_or("")),
                    );
                }
            }
            return Ok(CallReply::new(value, post_state));
        }
        let reason = reason_opt.unwrap_or_else(|| "请人工检查当前页面并完成处理".to_string());
        let reply = self.call(
            "handOff",
            &json!({ "resume": false, "reason": reason }),
        )?;
        let tab_id = self.active_tab_id();
        if let Some(id) = &tab_id
            && let Ok(mut map) = self.handoff.lock()
        {
            map.insert(id.clone(), reason.clone());
        }
        let post_state = reply.post_state.clone().or_else(|| self.current_post_state());
        let mut value = reply.value;
        if let Some(object) = value.as_object_mut() {
            object.insert("handedOff".to_string(), json!(true));
            object.insert("active".to_string(), json!(true));
            object.insert("resumed".to_string(), json!(false));
            object.insert("reason".to_string(), json!(reason));
            if object
                .get("url")
                .and_then(Value::as_str)
                .map(|url| url.is_empty())
                .unwrap_or(true)
            {
                object.insert(
                    "url".to_string(),
                    json!(post_state
                        .as_ref()
                        .and_then(|state| state.get("url"))
                        .and_then(Value::as_str)
                        .unwrap_or("")),
                );
            }
            if object
                .get("title")
                .and_then(Value::as_str)
                .map(|title| title.is_empty())
                .unwrap_or(true)
            {
                object.insert(
                    "title".to_string(),
                    json!(post_state
                        .as_ref()
                        .and_then(|state| state.get("title"))
                        .and_then(Value::as_str)
                        .unwrap_or("")),
                );
            }
        }
        if let Some(app) = app {
            if let Some(window) = app.get_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            let url = post_state
                .as_ref()
                .and_then(|state| state.get("url"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| self.current_url_title().0)
                .unwrap_or_default();
            let payload = match tab_id {
                Some(id) => json!({
                    "url": url,
                    "tabId": id,
                    "handoff": true,
                    "reason": reason,
                }),
                None => json!({
                    "url": url,
                    "handoff": true,
                    "reason": reason,
                }),
            };
            let _ = tauri::Emitter::emit(app, SHOW_EVENT, payload);
        }
        Ok(CallReply::new(value, post_state))
    }

    fn trusted_ready(&self) -> Result<AppHandle, BrowserError> {
        let platform_supported = platform::trusted_supported();
        let permission_ok = platform::trusted_permission_ok();
        let app = self.app_handle();
        let pane_open = self
            .active_tab()
            .map(|tab| tab.webview.is_some())
            .unwrap_or(false);
        let (_, _, pane_w, pane_h) = self.bounds_now().unwrap_or((0.0, 0.0, 0.0, 0.0));
        let pane_visible = pane_w > 1.0 && pane_h > 1.0;
        let window = app.as_ref().and_then(|handle| handle.get_window("main"));
        let focused = match (app.as_ref(), window.as_ref()) {
            (Some(handle), Some(window)) => {
                let window = window.clone();
                crate::main_thread::run_on_main(
                    handle,
                    Duration::from_millis(500),
                    move || window.is_focused().ok(),
                )
                .flatten()
                .unwrap_or(false)
            }
            _ => false,
        };
        if let Err((code, message)) = trusted_input_precondition(
            platform_supported,
            permission_ok,
            pane_open,
            pane_visible,
            focused,
        ) {
            return Err(BrowserError::new(code, message)
                .with_post_state(self.current_post_state()));
        }
        app.ok_or_else(|| {
            BrowserError::new(
                "trusted_input_unavailable",
                "the desktop window handle is not attached; call handOff or use inputMode:\"synthetic\"",
            )
            .with_post_state(self.current_post_state())
        })
    }

    fn trusted_point(&self, app: &AppHandle, css_x: f64, css_y: f64) -> Result<ScreenPoint, BrowserError> {
        if !css_x.is_finite() || !css_y.is_finite() {
            return Err(BrowserError::new(
                "param_error",
                "trusted input coordinates must be finite numbers",
            ));
        }
        let window = app.get_window("main").ok_or_else(|| {
            BrowserError::new(
                "trusted_input_unavailable",
                "the main window is gone; call handOff and let the user handle it",
            )
            .with_post_state(self.current_post_state())
        })?;
        let measured = crate::main_thread::run_on_main(
            app,
            Duration::from_millis(500),
            move || -> Result<(f64, (i32, i32)), String> {
                let scale = window.scale_factor().unwrap_or(1.0);
                let origin = window
                    .inner_position()
                    .or_else(|_| window.outer_position())
                    .map_err(|error| {
                        format!("cannot read the main window position: {error}")
                    })?;
                Ok((scale, (origin.x, origin.y)))
            },
        )
        .ok_or_else(|| {
            BrowserError::new(
                "trusted_input_unavailable",
                "the main window state did not answer in time",
            )
            .with_post_state(self.current_post_state())
        })?
        .map_err(|message| {
            BrowserError::new("trusted_input_unavailable", message)
                .with_post_state(self.current_post_state())
        })?;
        let (scale, (origin_x, origin_y)) = measured;
        let pane = self.bounds_now().map_err(|error| BrowserError::new("host_error", error))?;
        Ok(pane_css_to_screen(
            css_x,
            css_y,
            pane,
            (origin_x as f64, origin_y as f64),
            scale,
        ))
    }

    fn trusted_center_for(&self, target: &Value) -> Result<(f64, f64), BrowserError> {
        let _ = self.call("scrollIntoView", target);
        let reply = self.call("boundingBox", target)?;
        let x = reply.value.get("x").and_then(Value::as_f64).unwrap_or(0.0);
        let y = reply.value.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        let w = reply.value.get("w").and_then(Value::as_f64).unwrap_or(0.0);
        let h = reply.value.get("h").and_then(Value::as_f64).unwrap_or(0.0);
        Ok((x + w / 2.0, y + h / 2.0))
    }

    fn trusted_target_center(
        &self,
        params: &Value,
        method: &str,
        include_xy: bool,
    ) -> Result<(f64, f64), BrowserError> {
        if include_xy
            && let (Some(x), Some(y)) = (
                params.get("x").and_then(Value::as_f64),
                params.get("y").and_then(Value::as_f64),
            )
        {
            return Ok((x, y));
        }
        let mut target = json!({});
        let mut found = false;
        for key in ["ref", "selector", "text"] {
            if let Some(value) = params.get(key) {
                if !value.is_null() {
                    target[key] = value.clone();
                    found = true;
                }
            }
        }
        if !found {
            return Err(BrowserError::new(
                "param_error",
                format!("trusted {method} requires x/y or ref/selector/text"),
            ));
        }
        self.trusted_center_for(&target)
    }

    fn trusted_modifiers(params: &Value) -> Result<Vec<String>, BrowserError> {
        match params.get("modifiers") {
            None | Some(Value::Null) => Ok(Vec::new()),
            Some(Value::Array(items)) => {
                let mut modifiers = Vec::new();
                for item in items {
                    let raw = item.as_str().ok_or_else(|| {
                        BrowserError::new(
                            "param_error",
                            "modifiers must be an array of key names",
                        )
                    })?;
                    modifiers.push(raw.to_string());
                }
                Ok(modifiers)
            }
            Some(_) => Err(BrowserError::new(
                "param_error",
                "modifiers must be an array of key names",
            )),
        }
    }

    fn trusted_button(params: &Value) -> Result<String, BrowserError> {
        match params.get("button") {
            None | Some(Value::Null) => Ok("left".to_string()),
            Some(Value::String(raw)) => match raw.trim().to_ascii_lowercase().as_str() {
                "left" => Ok("left".to_string()),
                "middle" | "center" => Ok("middle".to_string()),
                "right" => Ok("right".to_string()),
                _ => Err(BrowserError::new(
                    "param_error",
                    "button must be left, middle or right",
                )),
            },
            Some(Value::Number(number)) => match number.as_u64() {
                Some(0) => Ok("left".to_string()),
                Some(1) => Ok("middle".to_string()),
                Some(2) => Ok("right".to_string()),
                _ => Err(BrowserError::new(
                    "param_error",
                    "button must be left, middle or right",
                )),
            },
            Some(_) => Err(BrowserError::new(
                "param_error",
                "button must be left, middle or right",
            )),
        }
    }

    fn trusted_platform_error(&self, message: String) -> BrowserError {
        BrowserError::new("trusted_input_unavailable", message)
            .with_post_state(self.current_post_state())
    }

    fn set_trusted_cursor(&self, x: f64, y: f64) {
        if let Ok(mut cursor) = self.trusted_cursor.lock() {
            *cursor = (x, y);
        }
    }

    /// Dispatch a pointer/keyboard action through native platform input.
    /// Preconditions (platform support, permission, foreground window) are
    /// checked before any event; failures never fall back to synthetic events.
    pub fn trusted_input(&self, method: &str, params: &Value) -> Reply {
        if !supports_trusted_input(method) {
            return Err(
                BrowserError::new(
                    "trusted_input_unavailable",
                    format!(
                        "trusted input is not supported for `{method}`; use inputMode:\"synthetic\" or call handOff"
                    ),
                )
                .with_post_state(self.current_post_state()),
            );
        }
        let app = self.trusted_ready()?;
        let button = Self::trusted_button(params)?;
        let mut post_state = None;
        match method {
            "click" => {
                let (x, y) = self.trusted_target_center(params, method, true)?;
                let point = self.trusted_point(&app, x, y)?;
                platform::trusted_click(&point, &button, 1)
                    .map_err(|error| self.trusted_platform_error(error))?;
                self.set_trusted_cursor(x, y);
                Ok(CallReply::new(
                    json!({
                        "inputMode": "trusted",
                        "trusted": true,
                        "action": "click",
                        "x": x, "y": y, "button": button,
                        "screenX": point.logical_x, "screenY": point.logical_y,
                        "physicalX": point.physical_x, "physicalY": point.physical_y,
                    }),
                    self.current_post_state(),
                ))
            }
            "hover" => {
                let (x, y) = self.trusted_target_center(params, method, true)?;
                let point = self.trusted_point(&app, x, y)?;
                platform::trusted_move(&point)
                    .map_err(|error| self.trusted_platform_error(error))?;
                self.set_trusted_cursor(x, y);
                Ok(CallReply::new(
                    json!({
                        "inputMode": "trusted",
                        "trusted": true,
                        "action": "hover",
                        "x": x, "y": y,
                        "screenX": point.logical_x, "screenY": point.logical_y,
                        "physicalX": point.physical_x, "physicalY": point.physical_y,
                    }),
                    self.current_post_state(),
                ))
            }
            "mouseMove" => {
                let x = params.get("x").and_then(Value::as_f64).ok_or_else(|| {
                    BrowserError::new("param_error", "mouseMove requires numeric x and y")
                })?;
                let y = params.get("y").and_then(Value::as_f64).ok_or_else(|| {
                    BrowserError::new("param_error", "mouseMove requires numeric x and y")
                })?;
                let steps = params
                    .get("steps")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .clamp(1, 200);
                let duration_ms = params
                    .get("durationMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let start = self.trusted_cursor.lock().map(|c| *c).unwrap_or((0.0, 0.0));
                let delay = if steps > 1 && duration_ms > 0 {
                    Duration::from_millis(duration_ms / steps)
                } else {
                    Duration::from_millis(0)
                };
                for step in 1..=steps {
                    let t = step as f64 / steps as f64;
                    let nx = start.0 + (x - start.0) * t;
                    let ny = start.1 + (y - start.1) * t;
                    let point = self.trusted_point(&app, nx, ny)?;
                    platform::trusted_move(&point)
                        .map_err(|error| self.trusted_platform_error(error))?;
                    if !delay.is_zero() && step < steps {
                        std::thread::sleep(delay);
                    }
                }
                self.set_trusted_cursor(x, y);
                Ok(CallReply::new(
                    json!({
                        "inputMode": "trusted",
                        "trusted": true,
                        "x": x, "y": y, "steps": steps,
                    }),
                    self.current_post_state(),
                ))
            }
            "mouseDown" | "mouseUp" => {
                let x = params.get("x").and_then(Value::as_f64).ok_or_else(|| {
                    BrowserError::new("param_error", format!("{method} requires numeric x and y"))
                })?;
                let y = params.get("y").and_then(Value::as_f64).ok_or_else(|| {
                    BrowserError::new("param_error", format!("{method} requires numeric x and y"))
                })?;
                let point = self.trusted_point(&app, x, y)?;
                platform::trusted_move(&point)
                    .map_err(|error| self.trusted_platform_error(error))?;
                platform::trusted_button(&point, &button, method == "mouseDown")
                    .map_err(|error| self.trusted_platform_error(error))?;
                self.set_trusted_cursor(x, y);
                Ok(CallReply::new(
                    json!({
                        "inputMode": "trusted",
                        "trusted": true,
                        "action": method,
                        "x": x, "y": y, "button": button,
                    }),
                    self.current_post_state(),
                ))
            }
            "dblclick" => {
                let (x, y) = self.trusted_target_center(params, method, true)?;
                let point = self.trusted_point(&app, x, y)?;
                platform::trusted_click(&point, &button, 2)
                    .map_err(|error| self.trusted_platform_error(error))?;
                self.set_trusted_cursor(x, y);
                Ok(CallReply::new(
                    json!({
                        "inputMode": "trusted",
                        "trusted": true,
                        "action": "dblclick",
                        "x": x, "y": y, "button": button, "detail": 2,
                    }),
                    self.current_post_state(),
                ))
            }
            "longPress" => {
                let (x, y) = self.trusted_target_center(params, method, true)?;
                let duration_ms = params
                    .get("durationMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(600)
                    .clamp(50, 10_000);
                let point = self.trusted_point(&app, x, y)?;
                platform::trusted_move(&point)
                    .map_err(|error| self.trusted_platform_error(error))?;
                platform::trusted_button(&point, &button, true)
                    .map_err(|error| self.trusted_platform_error(error))?;
                std::thread::sleep(Duration::from_millis(duration_ms));
                platform::trusted_button(&point, &button, false)
                    .map_err(|error| self.trusted_platform_error(error))?;
                self.set_trusted_cursor(x, y);
                Ok(CallReply::new(
                    json!({
                        "inputMode": "trusted",
                        "trusted": true,
                        "action": "longPress",
                        "x": x, "y": y, "durationMs": duration_ms,
                    }),
                    self.current_post_state(),
                ))
            }
            "drag" => {
                let start = if let (Some(x), Some(y)) = (
                    params
                        .get("fromX")
                        .or_else(|| params.get("x"))
                        .and_then(Value::as_f64),
                    params
                        .get("fromY")
                        .or_else(|| params.get("y"))
                        .and_then(Value::as_f64),
                ) {
                    (x, y)
                } else {
                    let mut target = json!({});
                    let mut found = false;
                    if let Some(value) = params
                        .get("fromRef")
                        .or_else(|| params.get("ref"))
                    {
                        if !value.is_null() {
                            target["ref"] = value.clone();
                            found = true;
                        }
                    }
                    if let Some(value) = params
                        .get("fromSelector")
                        .or_else(|| params.get("selector"))
                    {
                        if !value.is_null() {
                            target["selector"] = value.clone();
                            found = true;
                        }
                    }
                    if let Some(value) = params
                        .get("fromText")
                        .or_else(|| params.get("text"))
                    {
                        if !value.is_null() {
                            target["text"] = value.clone();
                            found = true;
                        }
                    }
                    if !found {
                        return Err(BrowserError::new(
                            "param_error",
                            "trusted drag requires fromX/fromY or a ref/selector start",
                        ));
                    }
                    self.trusted_center_for(&target)?
                };
                let end = if let (Some(x), Some(y)) = (
                    params.get("toX").and_then(Value::as_f64),
                    params.get("toY").and_then(Value::as_f64),
                ) {
                    (x, y)
                } else {
                    let mut target = json!({});
                    let mut found = false;
                    if let Some(value) = params.get("toRef") {
                        if !value.is_null() {
                            target["ref"] = value.clone();
                            found = true;
                        }
                    }
                    if let Some(value) = params.get("toSelector") {
                        if !value.is_null() {
                            target["selector"] = value.clone();
                            found = true;
                        }
                    }
                    if let Some(value) = params.get("toText") {
                        if !value.is_null() {
                            target["text"] = value.clone();
                            found = true;
                        }
                    }
                    if !found {
                        return Err(BrowserError::new(
                            "param_error",
                            "trusted drag requires toX/toY or a toRef/toSelector target",
                        ));
                    }
                    self.trusted_center_for(&target)?
                };
                let steps = params
                    .get("steps")
                    .and_then(Value::as_u64)
                    .unwrap_or(12)
                    .clamp(1, 200);
                let duration_ms = params
                    .get("durationMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let hold_ms = params.get("holdMs").and_then(Value::as_u64).unwrap_or(0);
                let start_point = self.trusted_point(&app, start.0, start.1)?;
                platform::trusted_move(&start_point)
                    .map_err(|error| self.trusted_platform_error(error))?;
                platform::trusted_button(&start_point, &button, true)
                    .map_err(|error| self.trusted_platform_error(error))?;
                if hold_ms > 0 {
                    std::thread::sleep(Duration::from_millis(hold_ms));
                }
                let delay = if duration_ms > 0 {
                    Duration::from_millis(duration_ms / steps)
                } else {
                    Duration::from_millis(0)
                };
                let mut last_point = start_point;
                for step in 1..=steps {
                    let t = step as f64 / steps as f64;
                    let nx = start.0 + (end.0 - start.0) * t;
                    let ny = start.1 + (end.1 - start.1) * t;
                    last_point = self.trusted_point(&app, nx, ny)?;
                    platform::trusted_move(&last_point)
                        .map_err(|error| self.trusted_platform_error(error))?;
                    if !delay.is_zero() && step < steps {
                        std::thread::sleep(delay);
                    }
                }
                platform::trusted_button(&last_point, &button, false)
                    .map_err(|error| self.trusted_platform_error(error))?;
                self.set_trusted_cursor(end.0, end.1);
                Ok(CallReply::new(
                    json!({
                        "inputMode": "trusted",
                        "trusted": true,
                        "action": "drag",
                        "from": {"x": start.0, "y": start.1},
                        "to": {"x": end.0, "y": end.1},
                        "steps": steps,
                        "durationMs": duration_ms,
                        "holdMs": hold_ms,
                    }),
                    self.current_post_state(),
                ))
            }
            "scroll" => {
                let dy = params.get("dy").and_then(Value::as_f64).unwrap_or(600.0);
                let (_, _, w, h) = self
                    .bounds_now()
                    .map_err(|error| BrowserError::new("host_error", error))?;
                let point = self.trusted_point(&app, w / 2.0, h / 2.0)?;
                platform::trusted_scroll(&point, dy)
                    .map_err(|error| self.trusted_platform_error(error))?;
                Ok(CallReply::new(
                    json!({
                        "inputMode": "trusted",
                        "trusted": true,
                        "action": "scroll",
                        "dy": dy,
                    }),
                    self.current_post_state(),
                ))
            }
            "press" | "keyDown" | "keyUp" => {
                let key = match method {
                    "press" => params
                        .get("key")
                        .and_then(Value::as_str)
                        .unwrap_or("Enter")
                        .to_string(),
                    _ => params
                        .get("key")
                        .and_then(Value::as_str)
                        .filter(|key| !key.is_empty())
                        .ok_or_else(|| {
                            BrowserError::new("param_error", format!("{method} requires key"))
                        })?
                        .to_string(),
                };
                let modifiers = Self::trusted_modifiers(params)?;
                let mut target = json!({});
                let mut has_target = false;
                for key_name in ["ref", "selector", "text"] {
                    if let Some(value) = params.get(key_name) {
                        if !value.is_null() {
                            target[key_name] = value.clone();
                            has_target = true;
                        }
                    }
                }
                if has_target {
                    let focus = self.call("focusTarget", &target)?;
                    post_state = focus.post_state;
                }
                match method {
                    "press" => {
                        let repeat = match params.get("repeat") {
                            Some(Value::Bool(true)) => 2,
                            Some(Value::Bool(_)) | None | Some(Value::Null) => 1,
                            Some(value) => value
                                .as_u64()
                                .filter(|count| *count > 0)
                                .unwrap_or(1)
                                .clamp(1, 20),
                        };
                        for _ in 0..repeat {
                            platform::trusted_key_tap(&key, &modifiers)
                                .map_err(|error| self.trusted_platform_error(error))?;
                        }
                    }
                    "keyDown" => platform::trusted_key(&key, &modifiers, true)
                        .map_err(|error| self.trusted_platform_error(error))?,
                    "keyUp" => platform::trusted_key(&key, &modifiers, false)
                        .map_err(|error| self.trusted_platform_error(error))?,
                    _ => {}
                }
                Ok(CallReply::new(
                    json!(key),
                    post_state.or_else(|| self.current_post_state()),
                ))
            }
            _ => Err(BrowserError::new(
                "trusted_input_unavailable",
                format!("trusted input is not supported for `{method}`"),
            )),
        }
    }

    /// Place the view, using whichever path this platform needs. On macOS the
    /// cached view pair lets placement convert through AppKit's geometry; if
    /// the pair is missing, native `set_bounds` still moves the view.
    fn apply_place(
        &self,
        app: &AppHandle,
        tab: &Tab,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    ) -> Result<(f64, f64, f64, f64), String> {
        #[cfg(target_os = "macos")]
        {
            if let Some((main, child)) = tab.views {
                let (px, py, pw, ph) = placement(x, y, w, h);
                return macos_place(main, child, app, px, py, pw, ph);
            }
        }
        place_native(app, &tab.label, x, y, w, h)
    }

    fn apply_read(&self, app: &AppHandle, tab: &Tab) -> Option<(f64, f64, f64, f64)> {
        #[cfg(target_os = "macos")]
        {
            if let Some((main, child)) = tab.views {
                if let Some(rect) = macos_read(main, child, app) {
                    return Some(rect);
                }
            }
        }
        read_native(app, &tab.label)
    }

    fn place_tab(
        &self,
        app: &AppHandle,
        tab: &Tab,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    ) -> Result<(f64, f64, f64, f64), String> {
        let actual = self.apply_place(app, tab, x, y, w, h)?;
        self.update_tab(&tab.id, |current| {
            current.placed = Some((x, y, w, h));
        });
        Ok(actual)
    }

    fn park_tab(&self, app: &AppHandle, tab: &Tab) {
        if tab.webview.is_none() {
            return;
        }
        let _ = self.place_tab(app, tab, 0.0, 0.0, 0.0, 0.0);
    }

    /// Remember that a page finished loading, so a later silence can be told
    /// apart from a page that never got that far.
    fn note_loaded(&self, tab_id: &str, url: String) {
        let mut changed = false;
        if let Ok(mut table) = self.tabs.lock()
            && let Some(tab) = table.tabs.iter_mut().find(|tab| tab.id == tab_id)
        {
            tab.last_load = Some(url.clone());
            tab.finished_generation = tab.finished_generation.max(tab.navigation_generation);
            if tab.url != url {
                tab.url = url;
                changed = true;
            }
            tab.pending_url = None;
        }
        if changed {
            self.emit_tabs();
        }
    }

    /// Remember that the webview committed a new document for this tab's
    /// latest navigation request (`PageLoadEvent::Started`).
    fn note_navigation_committed(&self, tab_id: &str) {
        if let Ok(mut table) = self.tabs.lock()
            && let Some(tab) = table.tabs.iter_mut().find(|tab| tab.id == tab_id)
        {
            tab.committed_generation = tab.committed_generation.max(tab.navigation_generation);
        }
    }

    /// Remember that the page reported it is unloading for a new document
    /// (`pagehide`). This marks a navigation pending until the new document
    /// commits or finishes, so a post-action observation waits for the new
    /// page instead of reading the document being replaced.
    fn note_navigation_started(&self, tab_id: &str) {
        if let Ok(mut table) = self.tabs.lock()
            && let Some(tab) = table.tabs.iter_mut().find(|tab| tab.id == tab_id)
        {
            tab.navigation_generation = tab.navigation_generation.saturating_add(1);
        }
    }

    /// Whether a host-requested navigation on `tab_id` has not committed or
    /// finished yet.
    pub(crate) fn navigation_is_pending(&self, tab_id: &str) -> bool {
        self.tab_by_id(tab_id).is_some_and(|tab| {
            tab.navigation_generation > tab.committed_generation
                && tab.finished_generation < tab.navigation_generation
        })
    }

    /// Wait (bounded) until any host-requested navigation on `tab_id` has
    /// committed a new document or finished loading. Returns `true` when no
    /// navigation is pending or it completed within `timeout`; `false` when it
    /// is still pending at the deadline or the tab disappeared.
    pub(crate) fn wait_for_pending_navigation(&self, tab_id: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let Some(tab) = self.tab_by_id(tab_id) else {
                return false;
            };
            if tab.navigation_generation <= tab.committed_generation
                || tab.finished_generation >= tab.navigation_generation
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(NAVIGATION_COMMIT_POLL);
        }
    }

    fn note_state(&self, tab_id: &str, url: Option<String>, title: Option<String>) {
        let mut changed = false;
        if let Ok(mut table) = self.tabs.lock()
            && let Some(tab) = table.tabs.iter_mut().find(|tab| tab.id == tab_id)
        {
            if let Some(url) = url
                && !url.is_empty()
                && tab.url != url
            {
                tab.url = url;
                changed = true;
            }
            if let Some(title) = title
                && tab.title != title
            {
                tab.title = title;
                changed = true;
            }
        }
        if changed {
            self.emit_tabs();
        }
    }

    /// Whether the captured native view is still in a window, when the platform
    /// can say.
    fn views_attached(&self, tab: &Tab) -> Option<bool> {
        #[cfg(target_os = "macos")]
        {
            use objc2::msg_send;
            if let Some((_, child)) = tab.views {
                let view = child as *mut objc2::runtime::AnyObject;
                // SAFETY: the pair is captured from live views and cleared when
                // the tab closes; AppKit answers nil for a torn-down view.
                let (superview, was_in): (
                    *mut objc2::runtime::AnyObject,
                    *mut objc2::runtime::AnyObject,
                ) = unsafe { (msg_send![view, superview], msg_send![view, window]) };
                return Some(!superview.is_null() && !was_in.is_null());
            }
        }
        let _ = tab;
        None
    }

    /// Open `url` in the active tab, or create the first tab if none exists.
    pub fn open(&self, app: &AppHandle, url: &str) -> Result<(), String> {
        if !NATIVE_PANE {
            return Err(
                "this platform cannot place an embedded webview; open the address with the system browser"
                    .to_string(),
            );
        }
        let parsed = parse_url(url)?;
        self.check_url_policy(&parsed).map_err(|error| error.message)?;
        let target = parsed.to_string();
        let Some(tab) = self.active_tab() else {
            self.new_tab(app, Some(target), true)?;
            return Ok(());
        };
        self.navigate_tab_state(app, tab, parsed, target)
    }

    /// Navigate one tab (or the active one when `tab_id` is absent).
    pub fn navigate_tab(
        &self,
        app: &AppHandle,
        tab_id: Option<&str>,
        url: &str,
    ) -> Result<(), String> {
        if !NATIVE_PANE {
            return Err(
                "this platform cannot place an embedded webview; open the address with the system browser"
                    .to_string(),
            );
        }
        let parsed = parse_url(url)?;
        self.check_url_policy(&parsed).map_err(|error| error.message)?;
        let target = parsed.to_string();
        let tab = match tab_id {
            Some(id) => self
                .tab_by_id(id)
                .ok_or_else(|| format!("no browser tab {id}"))?,
            None => match self.active_tab() {
                Some(tab) => tab,
                None => {
                    self.new_tab(app, Some(target), true)?;
                    return Ok(());
                }
            },
        };
        self.navigate_tab_state(app, tab, parsed, target)
    }

    /// Navigate a bound dedicated target: validate the target binding and clone
    /// the exact tab in one critical section, then navigate only that target.
    /// Never falls back to the active tab when the binding is stale.
    pub(crate) fn navigate_bound(
        &self,
        app: &AppHandle,
        target: &BrowserTarget,
        parsed: tauri::Url,
        target_url: String,
    ) -> Result<(), BrowserError> {
        if !NATIVE_PANE {
            return Err(self
                .scope_bound_error(
                    target,
                    "host_error",
                    "this platform cannot place an embedded webview; open the address with the system browser",
                ));
        }
        self.check_url_policy_with(&parsed, self.target_post_state(target))?;
        let tab = {
            let table = self
                .tabs
                .lock()
                .map_err(|_| self.scope_bound_error(target, "host_error", "browser tabs"))?;
            if let Err(message) = Self::binding_error_locked(&table, target) {
                drop(table);
                return Err(self.target_lost_error(target, message));
            }
            let Some(tab) = table.tabs.iter().find(|tab| tab.id == target.tab_id).cloned() else {
                drop(table);
                return Err(self.target_lost_error(
                    target,
                    format!("专属标签 {} 已关闭", target.tab_id),
                ));
            };
            tab
        };
        self.navigate_tab_state(app, tab, parsed, target_url)
            .map_err(|error| {
                self.scope_bound_error(target, "host_error", format!("navigate: {error}"))
            })
    }

    pub(crate) fn scope_bound_error(
        &self,
        target: &BrowserTarget,
        code: &str,
        message: impl Into<String>,
    ) -> BrowserError {
        let mut error = BrowserError::new(code, message);
        error.post_state = self.target_post_state(target);
        error
    }

    fn navigate_tab_state(
        &self,
        app: &AppHandle,
        tab: Tab,
        parsed: tauri::Url,
        target: String,
    ) -> Result<(), String> {
        let fragment_only = is_fragment_only_navigation(&tab.url, &target);
        if let Some(webview) = tab.webview.as_ref() {
            if self.views_attached(&tab) == Some(false) {
                // The view was torn down from under the handle: drop it and
                // start over instead of pretending navigation worked.
                if let Some(stale) = tab.webview.as_ref() {
                    let _ = stale.close();
                }
                self.update_tab(&tab.id, |current| {
                    current.note_navigation_requested(fragment_only);
                    current.webview = None;
                    current.pending_url = Some(target.clone());
                    current.url = target.clone();
                    current.placed = None;
                    #[cfg(target_os = "macos")]
                    {
                        current.views = None;
                    }
                });
                self.emit_tabs();
                let (_, _, w, h) = self.bounds_now()?;
                if w > 1.0 && h > 1.0 && self.is_active(&tab.id) {
                    self.spawn_tab(app, &tab.id)?;
                }
                return Ok(());
            }
            webview
                .navigate(parsed)
                .map_err(|error| format!("navigate: {error}"))?;
            self.update_tab(&tab.id, |current| {
                current.note_navigation_requested(fragment_only);
                current.url = target;
                current.title.clear();
            });
            self.emit_tabs();
            return Ok(());
        }
        self.update_tab(&tab.id, |current| {
            current.note_navigation_requested(fragment_only);
            current.pending_url = Some(target.clone());
            current.url = target;
        });
        self.emit_tabs();
        let bounds = self.bounds_now()?;
        if bounds.2 > 1.0 && bounds.3 > 1.0 && self.is_active(&tab.id) {
            self.spawn_tab(app, &tab.id)?;
        }
        Ok(())
    }

    /// Create a tab. `url` may be omitted for a blank new-tab page.
    pub fn new_tab(
        &self,
        app: &AppHandle,
        url: Option<String>,
        activate: bool,
    ) -> Result<Value, String> {
        self.new_tab_with_profile(app, url, activate, BrowserProfile::Shared)
    }

    /// Create a tab with a shared or isolated cookie/storage profile.
    pub fn new_tab_with_profile(
        &self,
        app: &AppHandle,
        url: Option<String>,
        activate: bool,
        profile: BrowserProfile,
    ) -> Result<Value, String> {
        if !NATIVE_PANE {
            return Err(
                "this platform cannot place an embedded webview; open the address with the system browser"
                    .to_string(),
            );
        }
        let raw = url.unwrap_or_else(|| "about:blank".to_string());
        let parsed = parse_url(&raw)?;
        self.check_url_policy(&parsed).map_err(|error| error.message)?;
        let target = parsed.to_string();
        let (created, old_active) = self.create_tab_record(target, activate, profile)?;
        self.finish_created_tab(app, &created.tab_id, old_active)?;
        Ok(self.tabs_payload())
    }

    /// Create a tab record without native views; the same critical section
    /// returns the exact created id and activity generation.
    fn create_tab_record(
        &self,
        target: String,
        activate: bool,
        profile: BrowserProfile,
    ) -> Result<(BrowserTarget, Option<Tab>), String> {
        let mut table = self
            .tabs
            .lock()
            .map_err(|_| "browser tabs".to_string())?;
        let (tab_id, active_generation, old_active) =
            table.create_tab_record(target, activate, profile)?;
        Ok((
            BrowserTarget {
                tab_id,
                active_generation,
                profile,
            },
            old_active,
        ))
    }

    fn finish_created_tab(
        &self,
        app: &AppHandle,
        id: &str,
        old_active: Option<Tab>,
    ) -> Result<(), String> {
        if let Some(old) = old_active
            && old.id != id
            && old.webview.is_some()
        {
            self.park_tab(app, &old);
        }
        self.emit_tabs();
        let bounds = self.bounds_now()?;
        if bounds.2 > 1.0 && bounds.3 > 1.0 {
            self.spawn_tab(app, id)?;
        }
        Ok(())
    }

    /// SUPERBOT dedicated-tab creation: the creator receives the exact id and
    /// activity generation from the creation critical section instead of
    /// inferring ownership from a later `activeId` snapshot.
    pub(crate) fn new_dedicated_tab(
        &self,
        app: &AppHandle,
        url: Option<String>,
        profile: BrowserProfile,
    ) -> Result<BrowserTarget, String> {
        if !NATIVE_PANE {
            return Err(
                "this platform cannot place an embedded webview; open the address with the system browser"
                    .to_string(),
            );
        }
        let raw = url.unwrap_or_else(|| "about:blank".to_string());
        let parsed = parse_url(&raw)?;
        self.check_url_policy(&parsed).map_err(|error| error.message)?;
        let target = parsed.to_string();
        let (created, old_active) = self.create_tab_record(target, true, profile)?;
        if let Err(error) = self.finish_created_tab(app, &created.tab_id, old_active) {
            let _ = self.remove_tab_record(&created.tab_id);
            return Err(error);
        }
        Ok(created)
    }

    /// SUPERBOT follow-up reuse: validate and activate one exact Super Bot-owned
    /// isolated tab, preserving its current URL/DOM/history/login state without
    /// navigating or reloading. The previous active webview is parked and the
    /// selected owned tab is placed/spawned as `select_tab` does. Missing,
    /// shared-profile or view-less tabs are refused; `active_tab` is never a
    /// fallback. Returns the fresh binding and the tab's current URL.
    pub(crate) fn rebind_dedicated_tab(
        &self,
        app: &AppHandle,
        tab_id: &str,
    ) -> Result<(BrowserTarget, String), String> {
        if !NATIVE_PANE {
            return Err(
                "this platform cannot place an embedded webview; open the address with the system browser"
                    .to_string(),
            );
        }
        let (target, old_active, selected) = {
            let mut table = self
                .tabs
                .lock()
                .map_err(|_| "browser tabs".to_string())?;
            rebind_owned_tab_locked(&mut table, tab_id, |tab| tab.webview.is_some())?
        };
        if let Some(old) = old_active
            && old.webview.is_some()
        {
            self.park_tab(app, &old);
        }
        if selected.webview.is_some() {
            let (x, y, w, h) = self.bounds_now()?;
            if w > 1.0 && h > 1.0 {
                self.place_tab(app, &selected, x, y, w, h)?;
            } else {
                self.park_tab(app, &selected);
            }
        }
        let (live_url, _) = self.url_title_for_tab(&selected);
        let url = live_url
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| selected.url.clone());
        self.emit_tabs();
        #[cfg(target_os = "macos")]
        settle_later(app);
        Ok((target, url))
    }

    fn remove_tab_record(&self, id: &str) -> Option<(Tab, bool)> {
        let mut table = self.tabs.lock().ok()?;
        table.remove_tab(id)
    }

    /// Create a new active tab on `url` (or about:blank).
    pub fn open_new_tab(&self, app: &AppHandle, url: Option<String>) -> Result<Value, String> {
        self.new_tab(app, url, true)
    }

    /// Create a new active tab with an explicit profile.
    pub fn open_new_tab_with_profile(
        &self,
        app: &AppHandle,
        url: Option<String>,
        profile: BrowserProfile,
    ) -> Result<Value, String> {
        self.new_tab_with_profile(app, url, true, profile)
    }

    /// Create the native webview for a tab at the rect the pane last reported.
    fn spawn_tab(&self, app: &AppHandle, tab_id: &str) -> Result<(), String> {
        let Some(tab) = self.tab_by_id(tab_id) else {
            return Err(format!("no browser tab {tab_id}"));
        };
        if tab.webview.is_some() {
            return Ok(());
        }
        let _spawn_guard = {
            let mut spawning = self
                .spawning
                .lock()
                .map_err(|_| "browser spawning".to_string())?;
            if !spawning.insert(tab_id.to_string()) {
                return Ok(());
            }
            SpawnGuard {
                browser: self,
                tab_id: tab_id.to_string(),
            }
        };
        let (x, y, w, h) = self.bounds_now()?;
        if w <= 1.0 || h <= 1.0 {
            // Wait for the pane's first real rect; a page born off-screen can
            // stall before its first commit.
            return Ok(());
        }
        let active = self.is_active(tab_id);
        let target = tab
            .pending_url
            .clone()
            .or_else(|| (!tab.url.is_empty()).then(|| tab.url.clone()))
            .unwrap_or_else(|| "about:blank".to_string());
        let parsed = parse_url(&target)?;
        let window = app
            .get_window("main")
            .ok_or_else(|| "main window is gone".to_string())?;
        let script = page_runtime(&tab.id, &tab.token, self.port());
        let boot = script.clone();
        let watcher = app.try_state::<BrowserHandle>().map(|handle| handle.get());
        let watcher_load = watcher.clone();
        let watcher_new = watcher.clone();
        let tab_id_owned = tab.id.clone();
        let follow_app = app.clone();
        let follow_profile = tab.profile;
        let label = tab.label.clone();
        let (cx, cy, cw, ch) = if active {
            placement(x, y, w, h)
        } else {
            placement(0.0, 0.0, 0.0, 0.0)
        };
        let webview = window
            .add_child(
                tauri::WebviewBuilder::new(
                    label,
                    tauri::WebviewUrl::External(parsed),
                )
                .incognito(tab.profile.incognito())
                .initialization_script(&script)
                // Re-inject the runtime after every finished load: an
                // initialization script can race the first real document when
                // the page starts on about:blank.
                .on_page_load(move |webview, payload| {
                    match payload.event() {
                        tauri::webview::PageLoadEvent::Started => {
                            if let Some(browser) = watcher_load.as_ref() {
                                browser.note_navigation_committed(&tab_id_owned);
                            }
                        }
                        tauri::webview::PageLoadEvent::Finished => {
                            if let Some(browser) = watcher_load.as_ref() {
                                browser.note_loaded(&tab_id_owned, payload.url().to_string());
                                let _ = webview.eval(&boot);
                                if let Some(reason) = browser.handoff_reason(&tab_id_owned) {
                                    let params = serde_json::to_string(&json!({ "reason": reason }))
                                        .unwrap_or_else(|_| "{}".to_string());
                                    let script = format!(
                                        "window.__anvilBrowser && window.__anvilBrowser.run(0, 'handOff', {params}, {});",
                                        browser.port()
                                    );
                                    let _ = webview.eval(&script);
                                }
                            } else {
                                let _ = webview.eval(&boot);
                            }
                        }
                    }
                })
                // A real browser opens target="_blank" / window.open in a new
                // tab. This callback runs on the main thread, so creating the
                // child webview is handed to a worker: `add_child` waits for
                // the main thread and would otherwise wait for itself.
                .on_new_window(move |url, _features| {
                    if let Some(target) = new_window_target(&url) {
                        let app = follow_app.clone();
                        let watcher = watcher_new.clone();
                        std::thread::spawn(move || {
                            if let Some(browser) = watcher.as_ref() {
                                let _ = browser.new_tab_with_profile(
                                    &app,
                                    Some(target),
                                    true,
                                    follow_profile,
                                );
                            }
                        });
                    }
                    tauri::webview::NewWindowResponse::Deny
                }),
                LogicalPosition::new(cx, cy),
                LogicalSize::new(cw, ch),
            )
            .map_err(|error| format!("open browser: {error}"))?;
        #[cfg(target_os = "macos")]
        let mut pair = None;
        #[cfg(target_os = "macos")]
        {
            match capture_views(app, &webview) {
                Some(captured) => {
                    pair = Some(captured);
                    let (px, py, pw, ph) = placement(cx, cy, cw, ch);
                    let _ = macos_place(captured.0, captured.1, app, px, py, pw, ph);
                }
                None => {
                    if let Some(host) = app.try_state::<crate::state::HostState>() {
                        host.config
                            .log
                            .info("browser: could not capture views; placement falls back to set_bounds");
                    }
                }
            }
        }
        self.update_tab(tab_id, |current| {
            current.webview = Some(webview);
            current.pending_url = None;
            current.url = target;
            current.placed = None;
            #[cfg(target_os = "macos")]
            {
                current.views = pair;
            }
        });
        let updated = self.tab_by_id(tab_id).unwrap_or(tab);
        if active {
            self.place_tab(app, &updated, x, y, w, h)?;
        } else {
            self.park_tab(app, &updated);
        }
        #[cfg(target_os = "macos")]
        settle_later(app);
        self.emit_tabs();
        Ok(())
    }

    /// Make one tab active, parking the previous one off-screen.
    pub fn select_tab(&self, app: &AppHandle, id: &str) -> Result<Value, String> {
        let (old_active, selected) = {
            let mut table = self
                .tabs
                .lock()
                .map_err(|_| "browser tabs".to_string())?;
            let selected = table
                .tabs
                .iter()
                .find(|tab| tab.id == id)
                .cloned()
                .ok_or_else(|| format!("no browser tab {id}"))?;
            let old_id = table.active.clone();
            if old_id.as_deref() == Some(id) {
                (None, selected)
            } else {
                table.set_active(Some(id.to_string()));
                let old = old_id.and_then(|old_id| {
                    table.tabs.iter().find(|tab| tab.id == old_id).cloned()
                });
                (old, selected)
            }
        };
        if let Some(old) = old_active
            && old.webview.is_some()
        {
            self.park_tab(app, &old);
        }
        let selected = self.tab_by_id(&selected.id).unwrap_or(selected);
        if selected.webview.is_some() {
            let (x, y, w, h) = self.bounds_now()?;
            if w > 1.0 && h > 1.0 {
                let _ = self.place_tab(app, &selected, x, y, w, h);
            } else {
                self.park_tab(app, &selected);
            }
        } else {
            let (_, _, w, h) = self.bounds_now()?;
            if w > 1.0 && h > 1.0 {
                self.spawn_tab(app, &selected.id)?;
            }
        }
        self.emit_tabs();
        #[cfg(target_os = "macos")]
        settle_later(app);
        Ok(self.tabs_payload())
    }

    /// Close one tab, selecting its neighbour when the active tab goes away.
    pub fn close_tab(&self, app: &AppHandle, id: &str) -> Result<Value, String> {
        let (removed, was_active) = {
            let mut table = self
                .tabs
                .lock()
                .map_err(|_| "browser tabs".to_string())?;
            let Some(removed) = table.remove_tab(id) else {
                // Drop the table lock before reading the public snapshot: the
                // snapshot takes the same lock, and re-entering it deadlocked
                // every later browser command on a stale tab id.
                drop(table);
                return Ok(self.tabs_payload());
            };
            removed
        };
        if let Some(webview) = removed.webview.as_ref() {
            let _ = webview.close();
        }
        self.clear_replies(&removed.id);
        if let Ok(mut map) = self.handoff.lock() {
            map.remove(&removed.id);
        }
        if was_active
            && let Some(tab) = self.active_tab()
        {
            let (x, y, w, h) = self.bounds_now()?;
            if tab.webview.is_some() {
                if w > 1.0 && h > 1.0 {
                    let _ = self.place_tab(app, &tab, x, y, w, h);
                } else {
                    self.park_tab(app, &tab);
                }
            } else if w > 1.0 && h > 1.0 {
                let _ = self.spawn_tab(app, &tab.id);
            }
        }
        self.emit_tabs();
        #[cfg(target_os = "macos")]
        settle_later(app);
        Ok(self.tabs_payload())
    }

    /// Move the pane to a reported rect. A closed pane is parked off-screen
    /// rather than destroyed: coming back should not reload the page.
    pub fn set_bounds(
        &self,
        app: &AppHandle,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    ) -> Result<bool, String> {
        let real = w > 1.0 && h > 1.0;
        *self
            .bounds
            .lock()
            .map_err(|_| "browser bounds".to_string())? = (x, y, w, h);
        let Some(tab) = self.active_tab() else {
            return Ok(false);
        };
        if tab.webview.is_some() {
            if tab.placed == Some((x, y, w, h)) {
                return Ok(false);
            }
            return match self.place_tab(app, &tab, x, y, w, h) {
                Ok(_) => {
                    self.placements.fetch_add(1, Ordering::Relaxed);
                    Ok(true)
                }
                Err(error) => Err(format!("browser bounds: {error}")),
            };
        }
        if real && tab.pending_url.is_some() {
            self.spawn_tab(app, &tab.id)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Place the active view at the last reported rect again, ignoring the
    /// "same place" shortcut, and report what the native view says its frame is.
    pub fn reapply(&self, app: &AppHandle) -> Result<String, String> {
        let Some(tab) = self.active_tab() else {
            return Ok("no webview".to_string());
        };
        if tab.webview.is_none() {
            return Ok("no webview".to_string());
        }
        let (x, y, w, h) = self.bounds_now()?;
        let (px, py, pw, ph) = placement(x, y, w, h);
        let read = self.apply_place(app, &tab, x, y, w, h)?;
        self.update_tab(&tab.id, |current| {
            current.placed = Some((x, y, w, h));
        });
        self.placements.fetch_add(1, Ordering::Relaxed);
        let asked = format!("{px:.0},{py:.0} {pw:.0}x{ph:.0}");
        Ok(format!(
            "asked {asked}; view reports {:.0},{:.0} {:.0}x{:.0}",
            read.0, read.1, read.2, read.3
        ))
    }

    /// Puts the active view back if it is not where the pane says it should be.
    pub fn check(&self, app: &AppHandle) -> Result<Option<String>, String> {
        let Some(tab) = self.active_tab() else {
            return Ok(None);
        };
        if tab.webview.is_none() {
            return Ok(None);
        }
        let want = self.bounds_now()?;
        if want.2 <= 1.0 || want.3 <= 1.0 {
            return Ok(None);
        }
        let Some(actual) = self.apply_read(app, &tab) else {
            return Ok(None);
        };
        let close_enough = (actual.0 - want.0).abs() <= 1.5
            && (actual.1 - want.1).abs() <= 1.5
            && (actual.2 - want.2).abs() <= 1.5
            && (actual.3 - want.3).abs() <= 1.5;
        if close_enough {
            return Ok(None);
        }
        let found = format!(
            "{:.0},{:.0} {:.0}x{:.0}",
            actual.0, actual.1, actual.2, actual.3
        );
        self.apply_place(app, &tab, want.0, want.1, want.2, want.3)?;
        self.update_tab(&tab.id, |current| {
            current.placed = Some(want);
        });
        self.placements.fetch_add(1, Ordering::Relaxed);
        Ok(Some(format!(
            "was at {found}, put back on {:.0},{:.0} {:.0}x{:.0}",
            want.0, want.1, want.2, want.3
        )))
    }

    /// Close every tab and release their native views.
    pub fn close(&self) -> Result<(), String> {
        let tabs = {
            let mut table = self
                .tabs
                .lock()
                .map_err(|_| "browser tabs".to_string())?;
            table.set_active(None);
            std::mem::take(&mut table.tabs)
        };
        for tab in tabs {
            if let Some(webview) = tab.webview.as_ref() {
                let _ = webview.close();
            }
            self.clear_replies(&tab.id);
        }
        if let Ok(mut map) = self.handoff.lock() {
            map.clear();
        }
        self.emit_tabs();
        Ok(())
    }

    /// How many real placements views have had since launch.
    pub fn placements(&self) -> u64 {
        self.placements.load(Ordering::Relaxed)
    }

    pub fn is_open(&self) -> bool {
        self.active_tab()
            .map(|tab| tab.webview.is_some())
            .unwrap_or(false)
    }

    /// The address the active page is on, for the watchdog's log.
    pub fn page_url(&self) -> Option<String> {
        let tab = self.active_tab()?;
        let webview = tab.webview.as_ref()?.clone();
        let live = self
            .main_value(Duration::from_millis(500), move || {
                webview.url().ok().map(|url| url.to_string())
            })
            .flatten();
        live.or_else(|| (!tab.url.is_empty()).then(|| tab.url.clone()))
    }

    /// A PNG of what the active page looks like right now.
    pub fn capture(&self, target: Option<&str>) -> Result<Value, String> {
        let Some(tab) = self.active_tab() else {
            return Err("the browser pane is not open".to_string());
        };
        let Some(webview) = tab.webview.clone() else {
            return Err("the browser pane is not open".to_string());
        };
        let _ = self.call("settle", &Value::Null);
        let bytes = platform::capture_png(&webview)?;
        let path = shot_path(target);
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir).map_err(|error| format!("screenshot: {error}"))?;
        }
        std::fs::write(&path, &bytes).map_err(|error| format!("screenshot: {error}"))?;
        let (width, height) = png_size(&bytes);
        Ok(serde_json::json!({
            "path": path.display().to_string(),
            "bytes": bytes.len(),
            "width": width,
            "height": height,
        }))
    }

    /// Run a script in the active page without waiting for an answer.
    pub fn run_script(&self, script: &str) -> Result<(), String> {
        let Some(tab) = self.active_tab() else {
            return Err("the browser pane is not open".to_string());
        };
        let Some(webview) = tab.webview.as_ref() else {
            return Err("the browser pane is not open".to_string());
        };
        webview
            .eval(script)
            .map_err(|error| format!("eval: {error}"))
    }

    /// Run one command in the active page and wait for the page's own answer.
    pub fn call(&self, method: &str, params: &Value) -> Reply {
        let timeout = timeout_for(method, params);
        self.call_with_timeout(method, params, timeout)
    }

    /// Run one command with an explicit host wait bound (ordinary path: active
    /// tab semantics unchanged, including `wait` not requiring an open pane).
    pub fn call_with_timeout(&self, method: &str, params: &Value, timeout: Duration) -> Reply {
        self.call_in_scope(None, method, params, timeout)
    }

    /// Run one page command pinned to an owned dedicated target. The binding
    /// is re-validated and the exact WebView handle cloned in the same critical
    /// section; locks are never held across the page wait. `wait` validates
    /// before and after sleeping. Timeout/error/success fallbacks use only the
    /// target's post_state, never active_tab.
    pub(crate) fn call_on_target_with_timeout(
        &self,
        target: &BrowserTarget,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Reply {
        self.call_in_scope(Some(target), method, params, timeout)
    }

    pub(crate) fn call_on_target(
        &self,
        target: &BrowserTarget,
        method: &str,
        params: &Value,
    ) -> Reply {
        let timeout = timeout_for(method, params);
        self.call_on_target_with_timeout(target, method, params, timeout)
    }

    fn bound_post_state(&self, target: Option<&BrowserTarget>) -> Option<Value> {
        match target {
            Some(target) => self.target_post_state(target),
            None => self.current_post_state(),
        }
    }

    fn call_in_scope(
        &self,
        target: Option<&BrowserTarget>,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Reply {
        // A pause is the host's promise, not the page's: an agent that runs
        // `back` and then `wait` navigates away inside the 380 ms hint window,
        // and a timer owned by the departing document would never report back.
        if method == "wait" {
            let ms = wait_ms(params);
            if let Some(target) = target {
                self.check_target_binding(target)?;
                std::thread::sleep(Duration::from_millis(ms));
                self.check_target_binding(target)?;
                let post_state = self.target_post_state(target);
                return Ok(CallReply::new(json!(ms), post_state));
            }
            std::thread::sleep(Duration::from_millis(ms));
            return Ok(CallReply::value(json!(ms)));
        }
        let (tab_id, webview) = if let Some(target) = target {
            self.resolve_target_webview(target)?
        } else {
            let Some(tab) = self.active_tab() else {
                return Err(BrowserError::new(
                    "browser_closed",
                    "the browser pane is not open",
                ));
            };
            let Some(webview) = tab.webview.clone() else {
                return Err(BrowserError::new(
                    "browser_closed",
                    "the browser pane is not open",
                ));
            };
            (tab.id, webview)
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let key = (tab_id.clone(), id);
        let (tx, rx) = channel();
        if let Err(error) = self
            .pending_replies
            .lock()
            .map_err(|_| "browser pending".to_string())
            .map(|mut pending| {
                pending.insert(key.clone(), tx);
            })
        {
            let mut failure = BrowserError::new("browser_pending", error);
            if target.is_some() {
                failure.post_state = self.bound_post_state(target);
            }
            return Err(failure);
        }
        let script = format!(
            "window.__anvilBrowser && window.__anvilBrowser.run({id}, {}, {}, {});",
            serde_json::to_string(method).unwrap_or_else(|_| "\"\"".to_string()),
            params,
            self.port()
        );
        if let Err(error) = webview.eval(&script) {
            self.pending_replies
                .lock()
                .map(|mut pending| pending.remove(&key))
                .ok();
            let mut failure = BrowserError::new("eval_failed", format!("eval: {error}"));
            if target.is_some() {
                failure.post_state = self.bound_post_state(target);
            }
            return Err(failure);
        }
        match rx.recv_timeout(timeout) {
            Ok(reply) => {
                if target.is_some() {
                    match reply {
                        Ok(mut call) => {
                            if call.post_state.is_none() {
                                call.post_state = self.bound_post_state(target);
                            }
                            Ok(call)
                        }
                        Err(mut error) => {
                            if error.post_state.is_none() {
                                error.post_state = self.bound_post_state(target);
                            }
                            Err(error)
                        }
                    }
                } else {
                    reply
                }
            }
            Err(_) => {
                self.pending_replies
                    .lock()
                    .map(|mut pending| pending.remove(&key))
                    .ok();
                let page = {
                    let webview = webview.clone();
                    self.main_value(Duration::from_millis(300), move || {
                        webview.url().ok().map(|url| url.to_string())
                    })
                    .flatten()
                    .unwrap_or_else(|| "unreadable".to_string())
                };
                let reason = self.silence(&tab_id, &page);
                let (delivered, retry) = timeout_disposition(method, params);
                Err(BrowserError {
                    code: "timeout".to_string(),
                    message: format!(
                        "the page did not answer `{method}` in time (page: {page}): {reason}"
                    ),
                    delivered: delivered.to_string(),
                    retry: retry.to_string(),
                    post_state: self.bound_post_state(target),
                })
            }
        }
    }

    fn silence(&self, tab_id: &str, page: &str) -> String {
        let tab = self.tab_by_id(tab_id);
        let loaded = tab
            .as_ref()
            .and_then(|tab| tab.last_load.as_deref());
        let attached = tab.as_ref().and_then(|tab| self.views_attached(tab));
        silence_reason(attached, loaded, page)
    }

    /// Complete one pending command with the page's answer.
    fn settle_key(&self, key: (String, u64), reply: Reply) {
        if let Ok(mut pending) = self.pending_replies.lock()
            && let Some(tx) = pending.remove(&key)
        {
            let _ = tx.send(reply);
        }
    }

    fn apply_reply(&self, tab_id: &str, value: &Value) {
        match value.get("type").and_then(Value::as_str) {
            Some("state") => {
                let url = value.get("url").and_then(Value::as_str).map(str::to_string);
                let title = value.get("title").and_then(Value::as_str).map(str::to_string);
                self.note_state(tab_id, url, title);
                return;
            }
            Some("download") => {
                self.handle_download_message(tab_id, value);
                return;
            }
            Some("navigating") => {
                self.note_navigation_started(tab_id);
                return;
            }
            _ => {}
        }
        let Some(id) = value.get("id").and_then(Value::as_u64) else {
            return;
        };
        let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let reply = if ok {
            let payload = value.get("value").cloned().unwrap_or(Value::Null);
            let post_state = value.get("post_state").cloned();
            Ok(CallReply::new(payload, post_state))
        } else if let Some(error) = value.get("error") {
            if error.is_object() {
                let mut failure = BrowserError::from_page_error(error);
                if failure.post_state.is_none() {
                    failure.post_state = value.get("post_state").cloned();
                }
                Err(failure)
            } else {
                let mut failure = BrowserError::new(
                    "page_error",
                    error.as_str().unwrap_or("the page failed"),
                );
                failure.post_state = value.get("post_state").cloned();
                Err(failure)
            }
        } else {
            // Old page runtime shape: `{ok:false, value:"message"}`.
            let payload = value.get("value").cloned().unwrap_or(Value::Null);
            let message = payload
                .as_str()
                .unwrap_or("the page failed")
                .to_string();
            Err(BrowserError::new("page_error", message))
        };
        self.settle_key((tab_id.to_string(), id), reply);
    }

    /// Complete a pending command from the loopback bridge. The payload must
    /// name a live tab and carry that tab's secret token.
    pub fn settle_value(&self, value: &Value) {
        let Some(tab_id) = value.get("tab").and_then(Value::as_str) else {
            return;
        };
        let Some(token) = value.get("token").and_then(Value::as_str) else {
            return;
        };
        let valid = self
            .tabs
            .lock()
            .ok()
            .map(|table| {
                table
                    .tabs
                    .iter()
                    .any(|tab| tab.id == tab_id && tab.token == token)
            })
            .unwrap_or(false);
        if valid {
            self.apply_reply(tab_id, value);
        }
    }

    /// Complete a pending command from the pane's own IPC channel, checking
    /// that the calling webview is the tab that owns the token.
    pub fn settle_from_webview(&self, label: &str, value: &Value) -> Result<(), String> {
        let Some(tab) = self.tab_by_label(label) else {
            return Err("browser pane is not a live tab".to_string());
        };
        let token = value.get("token").and_then(Value::as_str).unwrap_or_default();
        if token != tab.token {
            return Err("browser pane token mismatch".to_string());
        }
        if let Some(tab_id) = value.get("tab").and_then(Value::as_str)
            && tab_id != tab.id
        {
            return Err("browser pane tab mismatch".to_string());
        }
        self.apply_reply(&tab.id, value);
        Ok(())
    }
}


impl Browser {
    /// Evaluate an expression/function body in the page and return bounded,
    /// JSON-serialisable data.
    pub fn evaluate(&self, params: &Value) -> Reply {
        self.evaluate_in_scope(None, params)
    }

    pub(crate) fn evaluate_on_target(&self, target: &BrowserTarget, params: &Value) -> Reply {
        self.evaluate_in_scope(Some(target), params)
    }

    fn evaluate_in_scope(&self, target: Option<&BrowserTarget>, params: &Value) -> Reply {
        if params.get("expression").is_none() && params.get("functionBody").is_none() {
            return Err(BrowserError::new(
                "param_error",
                "evaluate requires expression or functionBody",
            ));
        }
        let mut effective = params.clone();
        if effective.get("timeoutMs").is_none() {
            effective["timeoutMs"] = json!(10_000);
        }
        match target {
            Some(target) => self.call_on_target(target, "evaluate", &effective),
            None => self.call("evaluate", &effective),
        }
    }

    pub fn bounding_box(&self, params: &Value) -> Reply {
        self.call("boundingBox", params)
    }

    fn scope_error(
        &self,
        target: Option<&BrowserTarget>,
        code: &str,
        message: impl Into<String>,
    ) -> BrowserError {
        let mut error = BrowserError::new(code, message);
        if target.is_some() {
            error.post_state = self.bound_post_state(target);
        }
        error
    }

    fn scope_check_open(&self, target: Option<&BrowserTarget>) -> Result<(), BrowserError> {
        if let Some(target) = target {
            self.check_target_binding(target)?;
            if !self.target_is_open(target) {
                self.check_target_binding(target)?;
                let mut error = BrowserError::new(
                    "browser_closed",
                    "the browser pane is not open",
                );
                error.post_state = self.target_post_state(target);
                return Err(error);
            }
            Ok(())
        } else if self.is_open() {
            Ok(())
        } else {
            Err(BrowserError::new(
                "browser_closed",
                "the browser pane is not open",
            ))
        }
    }

    fn scope_call_with_timeout(
        &self,
        target: Option<&BrowserTarget>,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Reply {
        match target {
            Some(target) => self.call_on_target_with_timeout(target, method, params, timeout),
            None => self.call_with_timeout(method, params, timeout),
        }
    }

    /// Poll the page from the host until a condition matches or the timeout
    /// expires. Polling on a worker thread keeps the webview's main thread
    /// free while the page navigates or settles.
    pub fn wait_for(&self, params: &Value) -> Reply {
        self.wait_for_scope(None, params)
    }

    /// `waitFor` pinned to an owned dedicated target: every poll reads the
    /// target tab, every probe runs against its exact WebView, and errors carry
    /// only the target's post_state (never active_tab).
    pub(crate) fn wait_for_on_target(&self, target: &BrowserTarget, params: &Value) -> Reply {
        self.wait_for_scope(Some(target), params)
    }

    fn wait_for_scope(&self, target: Option<&BrowserTarget>, params: &Value) -> Reply {
        let start = Instant::now();
        let timeout_ms = params
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(10_000)
            .clamp(1, 60_000);
        let interval_ms = params
            .get("intervalMs")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(10, 2_000);
        let state = params
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("visible")
            .to_lowercase();
        if !["visible", "hidden", "attached", "detached"].contains(&state.as_str()) {
            return Err(self.scope_error(
                target,
                "param_error",
                "state must be visible, hidden, attached or detached",
            ));
        }
        let has_selector = params
            .get("selector")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        let has_text = params
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        let wanted_url = params
            .get("url")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let has_condition = params
            .get("condition")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty());
        if !has_selector && !has_text && wanted_url.is_none() && !has_condition {
            return Err(self.scope_error(
                target,
                "param_error",
                "waitFor requires selector, text, url or condition",
            ));
        }
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut last_post_state: Option<Value> = None;
        let mut last_error: Option<BrowserError> = None;
        let needs_page = has_selector || has_text || has_condition;
        loop {
            self.scope_check_open(target)?;
            let (current_url, current_title) = match target {
                Some(target) => self.target_url_title(target)?,
                None => self.current_url_title(),
            };
            let mut url_ok = true;
            if let Some(wanted) = &wanted_url {
                url_ok = current_url
                    .as_deref()
                    .map(|current| url_matches(current, wanted))
                    .unwrap_or(false);
            }
            let mut matched = url_ok;
            let mut detail = Value::Null;
            if matched && needs_page {
                let probe = json!({
                    "selector": params.get("selector").cloned().unwrap_or(Value::Null),
                    "text": params.get("text").cloned().unwrap_or(Value::Null),
                    "state": state,
                    "condition": params.get("condition").cloned().unwrap_or(Value::Null),
                    "args": params.get("args").cloned().unwrap_or(Value::Null),
                });
                let remaining = deadline.saturating_duration_since(Instant::now());
                let probe_timeout = remaining
                    .min(Duration::from_millis(900))
                    .max(Duration::from_millis(150));
                match self.scope_call_with_timeout(target, "probe", &probe, probe_timeout) {
                    Ok(reply) => {
                        last_post_state = reply.post_state.clone();
                        detail = reply.value.clone();
                        matched = detail
                            .get("matched")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                    }
                    Err(error)
                        if error.code == "param_error"
                            || error.code == "readonly_violation" =>
                    {
                        return Err(error.with_post_state(
                            last_post_state.or_else(|| self.bound_post_state(target)),
                        ));
                    }
                    Err(error) if error.code == "browser_closed" => return Err(error),
                    Err(error) => {
                        // The page may be navigating/unloading; keep polling.
                        last_error = Some(error);
                        matched = false;
                    }
                }
            }
            if matched {
                let mut post_state = last_post_state.clone();
                if post_state.is_none()
                    && let Ok(reply) = self.scope_call_with_timeout(
                        target,
                        "metrics",
                        &json!({}),
                        Duration::from_millis(800),
                    )
                {
                    post_state = reply.post_state;
                }
                let post_state = post_state.or_else(|| self.bound_post_state(target));
                let value = json!({
                    "matched": true,
                    "state": state,
                    "url": current_url,
                    "title": current_title,
                    "elapsedMs": start.elapsed().as_millis() as u64,
                    "detail": detail,
                });
                return Ok(CallReply::new(value, post_state));
            }
            if Instant::now() >= deadline {
                break;
            }
            let sleep_for = Duration::from_millis(interval_ms)
                .min(deadline.saturating_duration_since(Instant::now()));
            std::thread::sleep(sleep_for);
        }
        let mut error = BrowserError::new(
            "timeout",
            format!("waitFor timed out after {timeout_ms}ms (state={state})"),
        );
        if let Some(last) = last_error {
            error.message = format!("{}; last page error: {}: {}", error.message, last.code, last.message);
        }
        error.post_state = last_post_state.or_else(|| self.bound_post_state(target));
        Err(error)
    }

    /// Read-only expression polling until the result is truthy.
    pub fn wait_for_function(&self, params: &Value) -> Reply {
        self.wait_for_function_scope(None, params)
    }

    /// `waitForFunction` pinned to an owned dedicated target.
    pub(crate) fn wait_for_function_on_target(
        &self,
        target: &BrowserTarget,
        params: &Value,
    ) -> Reply {
        self.wait_for_function_scope(Some(target), params)
    }

    fn wait_for_function_scope(&self, target: Option<&BrowserTarget>, params: &Value) -> Reply {
        let has_source = params
            .get("expression")
            .and_then(Value::as_str)
            .is_some()
            || params
                .get("functionBody")
                .and_then(Value::as_str)
                .is_some();
        if !has_source {
            return Err(self.scope_error(
                target,
                "param_error",
                "waitForFunction requires expression or functionBody",
            ));
        }
        let start = Instant::now();
        let timeout_ms = params
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(10_000)
            .clamp(1, 60_000);
        let interval_ms = params
            .get("intervalMs")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(10, 2_000);
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut last_post_state: Option<Value> = None;
        let mut last_error: Option<BrowserError> = None;
        let mut last_value = Value::Null;
        loop {
            self.scope_check_open(target)?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            let probe_timeout = remaining
                .min(Duration::from_millis(2_500))
                .max(Duration::from_millis(150));
            let probe = json!({
                "expression": params.get("expression").cloned().unwrap_or(Value::Null),
                "functionBody": params.get("functionBody").cloned().unwrap_or(Value::Null),
                "args": params.get("args").cloned().unwrap_or(Value::Null),
                "awaitPromise": params.get("awaitPromise").cloned().unwrap_or(json!(true)),
                "readOnly": true,
                "timeoutMs": timeout_ms,
            });
            match self.scope_call_with_timeout(target, "evaluate", &probe, probe_timeout) {
                Ok(reply) => {
                    last_post_state = reply.post_state.clone();
                    if json_truthy(&reply.value) {
                        return Ok(CallReply::new(
                            json!({
                                "matched": true,
                                "value": reply.value,
                                "elapsedMs": start.elapsed().as_millis() as u64,
                            }),
                            reply.post_state,
                        ));
                    }
                    last_value = reply.value;
                    last_error = None;
                }
                Err(error) if error.code == "browser_closed" => return Err(error),
                Err(error) => {
                    last_error = Some(error);
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            let sleep_for = Duration::from_millis(interval_ms)
                .min(deadline.saturating_duration_since(Instant::now()));
            std::thread::sleep(sleep_for);
        }
        let post_state = last_post_state.or_else(|| self.bound_post_state(target));
        let mut error = if let Some(last) = last_error {
            BrowserError::new(
                if last.code == "timeout" {
                    "timeout"
                } else {
                    "expression_error"
                },
                format!(
                    "waitForFunction timed out after {timeout_ms}ms; last error: {}: {}",
                    last.code, last.message
                ),
            )
        } else {
            BrowserError::new(
                "timeout",
                format!(
                    "waitForFunction timed out after {timeout_ms}ms; last value was {}",
                    last_value
                ),
            )
        };
        error.post_state = post_state;
        Err(error)
    }

    /// Put `text` on the system clipboard, paste into the page, and always put
    /// the user's previous clipboard back.
    pub fn paste(&self, params: &Value) -> Reply {
        let Some(text) = params.get("text").and_then(Value::as_str) else {
            return Err(BrowserError::new("param_error", "paste requires text"));
        };
        let text = text.to_string();
        let app = self.app_handle();
        let backup = platform::clipboard_backup(app.as_ref())
            .map_err(|error| BrowserError::new("clipboard_unavailable", error))?;
        if let Err(error) = platform::clipboard_write_text(app.as_ref(), &text) {
            let _ = platform::clipboard_restore(app.as_ref(), &backup);
            return Err(BrowserError::new("clipboard_unavailable", error));
        }
        let mut page_params = params.clone();
        page_params["text"] = Value::String(text);
        let outcome = self.call("paste", &page_params);
        let restore = platform::clipboard_restore(app.as_ref(), &backup);
        match (outcome, restore) {
            (Ok(reply), Ok(())) => Ok(reply),
            (Ok(reply), Err(error)) => {
                let mut failure = BrowserError::new(
                    "clipboard_restore_failed",
                    format!("paste ran but restoring the previous clipboard failed: {error}"),
                );
                failure.delivered = "maybe_delivered".to_string();
                failure.retry = "unsafe".to_string();
                failure.post_state = reply.post_state;
                Err(failure)
            }
            (Err(error), Ok(())) => Err(error),
            (Err(mut error), Err(restore_error)) => {
                error.message = format!(
                    "{}; restoring the previous clipboard also failed: {restore_error}",
                    error.message
                );
                Err(error)
            }
        }
    }

    /// Stage host file bytes and hand them to the page's DataTransfer/file
    /// input action. File paths stay on the host; only names and base64 cross.
    pub fn set_input_files(&self, params: &Value) -> Reply {
        let staged = stage_files(params, MAX_UPLOAD_FILE_BYTES, MAX_UPLOAD_TOTAL_BYTES)?;
        let mut page = params.clone();
        page["files"] = staged["files"].clone();
        self.call("setInputFiles", &page)
    }

    /// Stage host file bytes for a page drop event carrying DataTransfer files.
    pub fn drop_files(&self, params: &Value) -> Reply {
        let staged = stage_files(params, MAX_UPLOAD_FILE_BYTES, MAX_UPLOAD_TOTAL_BYTES)?;
        let mut page = params.clone();
        page["files"] = staged["files"].clone();
        self.call("dropFiles", &page)
    }

    fn require_authorize(&self, method: &str, params: &Value) -> Result<(), BrowserError> {
        if params.get("authorize").and_then(Value::as_bool) == Some(true) {
            return Ok(());
        }
        Err(
            BrowserError::new(
                "authorization_required",
                format!("{method} requires explicit authorization: pass authorize:true"),
            )
            .with_post_state(self.current_post_state()),
        )
    }

    /// Cookie list/set/clear limited to the current page origin; explicit
    /// `authorize:true` is enforced here and again in the page runtime.
    pub fn cookies(&self, params: &Value) -> Reply {
        self.require_authorize("cookies", params)?;
        self.call("cookies", params)
    }

    pub fn storage(&self, params: &Value) -> Reply {
        self.require_authorize("storage", params)?;
        self.call("storage", params)
    }

    pub fn set_download_dir(&self, params: &Value) -> Reply {
        let raw = match params.get("dir") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if text.trim().is_empty() => None,
            Some(Value::String(text)) => Some(text.as_str()),
            Some(_) => {
                return Err(BrowserError::new(
                    "param_error",
                    "setDownloadDir dir must be a path string",
                ));
            }
        };
        let dir = resolve_download_dir(raw)?;
        {
            let mut state = self
                .downloads
                .lock()
                .map_err(|_| BrowserError::new("host_error", "downloads"))?;
            state.dir = Some(dir.clone());
        }
        Ok(CallReply::new(
            json!({ "dir": plain_path(&dir).display().to_string() }),
            self.current_post_state(),
        ))
    }

    pub fn downloads(&self, params: &Value) -> Reply {
        let mut state = self
            .downloads
            .lock()
            .map_err(|_| BrowserError::new("host_error", "downloads"))?;
        let dir = state
            .dir
            .clone()
            .unwrap_or_else(default_download_dir);
        let records = state.records.clone();
        let errors = state.errors.clone();
        if params.get("clear").and_then(Value::as_bool) == Some(true) {
            state.records.clear();
            state.errors.clear();
            state.seen_transfers.clear();
        }
        drop(state);
        Ok(CallReply::new(
            json!({
                "downloads": records,
                "count": records.len(),
                "dir": plain_path(&dir).display().to_string(),
                "errors": errors,
            }),
            self.current_post_state(),
        ))
    }

    pub fn wait_for_download(&self, params: &Value) -> Reply {
        let start = Instant::now();
        let timeout_ms = params
            .get("timeoutMs")
            .and_then(Value::as_u64)
            .unwrap_or(10_000)
            .clamp(1, 120_000);
        let interval_ms = params
            .get("intervalMs")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(10, 2_000);
        let path_contains = params
            .get("pathContains")
            .or_else(|| params.get("path_contains"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_lowercase);
        let wanted_count = match params.get("count") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let count = value.as_u64().filter(|count| *count > 0).ok_or_else(|| {
                    BrowserError::new("param_error", "waitForDownload count must be a positive integer")
                })?;
                Some(count)
            }
        };
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let records = {
                let state = self
                    .downloads
                    .lock()
                    .map_err(|_| BrowserError::new("host_error", "downloads"))?;
                state.records.clone()
            };
            let matched: Vec<Value> = records
                .iter()
                .filter(|record| match &path_contains {
                    Some(needle) => record
                        .get("path")
                        .and_then(Value::as_str)
                        .map(|path| path.to_lowercase().contains(needle))
                        .unwrap_or(false),
                    None => true,
                })
                .cloned()
                .collect();
            let enough = match wanted_count {
                Some(count) => matched.len() as u64 >= count,
                None => !matched.is_empty(),
            };
            if enough {
                let paths: Vec<Value> = matched
                    .iter()
                    .filter_map(|record| record.get("path").cloned())
                    .collect();
                return Ok(CallReply::new(
                    json!({
                        "matched": true,
                        "count": matched.len(),
                        "total": records.len(),
                        "downloads": matched,
                        "paths": paths,
                        "elapsedMs": start.elapsed().as_millis() as u64,
                    }),
                    self.current_post_state(),
                ));
            }
            if Instant::now() >= deadline {
                let mut error = BrowserError::new(
                    "timeout",
                    format!(
                        "waitForDownload timed out after {timeout_ms}ms (have {} downloads, want {})",
                        records.len(),
                        wanted_count
                            .map(|count| count.to_string())
                            .unwrap_or_else(|| "at least 1".to_string())
                    ),
                );
                error.post_state = self.current_post_state();
                return Err(error);
            }
            let sleep_for = Duration::from_millis(interval_ms)
                .min(deadline.saturating_duration_since(Instant::now()));
            std::thread::sleep(sleep_for);
        }
    }

    fn download_dir(&self) -> Result<PathBuf, BrowserError> {
        let mut state = self
            .downloads
            .lock()
            .map_err(|_| BrowserError::new("host_error", "downloads"))?;
        if let Some(dir) = &state.dir {
            return Ok(dir.clone());
        }
        let dir = resolve_download_dir(None)?;
        state.dir = Some(dir.clone());
        Ok(dir)
    }

    /// Write download bytes to the configured directory and append a record.
    fn save_download_bytes(
        &self,
        tab_id: &str,
        filename: &str,
        url: &str,
        mime: &str,
        source: &str,
        bytes: &[u8],
        explicit_path: Option<&Path>,
    ) -> Result<Value, BrowserError> {
        if bytes.len() > MAX_DOWNLOAD_BYTES {
            return Err(BrowserError::new(
                "download_too_large",
                format!(
                    "download is {} bytes; limit is {MAX_DOWNLOAD_BYTES} bytes",
                    bytes.len()
                ),
            ));
        }
        let dir = self.download_dir()?;
        let safe_name = sanitize_download_filename(filename);
        let destination = match explicit_path {
            Some(raw) => {
                let mut destination = if raw.is_absolute() {
                    raw.to_path_buf()
                } else {
                    dir.join(raw)
                };
                let raw_text = raw.to_string_lossy();
                if destination.is_dir() || raw_text.ends_with('/') || raw_text.ends_with('\\') {
                    destination = destination.join(&safe_name);
                }
                destination
            }
            None => unique_download_path(&dir, &safe_name),
        };
        if let Some(parent) = destination.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                BrowserError::new(
                    "download_write_failed",
                    format!("cannot create {}: {error}", parent.display()),
                )
            })?;
        }
        std::fs::write(&destination, bytes).map_err(|error| {
            BrowserError::new(
                "download_write_failed",
                format!("cannot write {}: {error}", destination.display()),
            )
        })?;
        let url = if url.chars().count() > 4096 {
            url.chars().take(4096).collect::<String>()
        } else {
            url.to_string()
        };
        let record = {
            let mut state = self
                .downloads
                .lock()
                .map_err(|_| BrowserError::new("host_error", "downloads"))?;
            state.next_id += 1;
            let id = state.next_id;
            let record = json!({
                "id": id,
                "path": plain_path(&destination).display().to_string(),
                "bytes": bytes.len(),
                "filename": safe_name,
                "url": url,
                "mime": mime,
                "tabId": tab_id,
                "source": source,
                "at": now_ms(),
            });
            state.records.push(record.clone());
            if state.records.len() > 500 {
                state.records.remove(0);
            }
            record
        };
        Ok(record)
    }

    fn record_download_error(&self, tab_id: &str, value: &Value, message: String) {
        if let Ok(mut state) = self.downloads.lock() {
            let filename = value
                .get("filename")
                .and_then(Value::as_str)
                .unwrap_or("download");
            let url = value.get("url").and_then(Value::as_str).unwrap_or("");
            let code = value
                .get("code")
                .or_else(|| value.get("error").and_then(|error| error.get("code")))
                .and_then(Value::as_str)
                .unwrap_or("download_failed");
            state.errors.push(json!({
                "tabId": tab_id,
                "filename": sanitize_download_filename(filename),
                "url": url.chars().take(4096).collect::<String>(),
                "code": code,
                "message": message,
                "at": now_ms(),
            }));
            if state.errors.len() > 50 {
                state.errors.remove(0);
            }
        }
    }

    /// Handle an unsolicited page download message (`type:"download"`), which
    /// is written under the configured download dir and recorded.
    fn handle_download_message(&self, tab_id: &str, value: &Value) {
        // The page posts each answer on both the IPC and loopback channels;
        // normal commands dedupe by pending id, while download messages carry
        // their own transfer id so one click is written and recorded once.
        if let Some(transfer_id) = value.get("transferId").and_then(Value::as_str) {
            if let Ok(mut state) = self.downloads.lock() {
                if state.seen_transfers.iter().any(|seen| seen == transfer_id) {
                    return;
                }
                state.seen_transfers.push(transfer_id.to_string());
                if state.seen_transfers.len() > 200 {
                    state.seen_transfers.remove(0);
                }
            }
        }
        let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(true);
        if !ok {
            let message = value
                .get("message")
                .or_else(|| value.get("error").and_then(|error| error.get("message")))
                .or_else(|| value.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("the page could not download the target")
                .to_string();
            self.record_download_error(tab_id, value, message);
            return;
        }
        let Some(data) = value.get("data").and_then(Value::as_str) else {
            self.record_download_error(tab_id, value, "download message has no data".to_string());
            return;
        };
        if data.len() > MAX_DOWNLOAD_BYTES.div_ceil(3) * 4 + 16 {
            self.record_download_error(
                tab_id,
                value,
                format!("download exceeds {MAX_DOWNLOAD_BYTES} byte limit"),
            );
            return;
        }
        let filename = value
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("download");
        let url = value.get("url").and_then(Value::as_str).unwrap_or("");
        let mime = value.get("mime").and_then(Value::as_str).unwrap_or("");
        let source = value
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("click");
        let bytes = match base64_decode(data) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.record_download_error(
                    tab_id,
                    value,
                    format!("download base64 could not be decoded: {error}"),
                );
                return;
            }
        };
        if let Err(error) =
            self.save_download_bytes(tab_id, filename, url, mime, source, &bytes, None)
        {
            self.record_download_error(tab_id, value, error.message);
        }
    }

    /// Explicit `download`: fetch bytes in the current page context (keeping
    /// same-origin cookies), then write them on the host and return the record.
    pub fn download(&self, params: &Value) -> Reply {
        let has_target = params
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
            || params
                .get("ref")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
            || params
                .get("selector")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty())
            || params
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|value| !value.trim().is_empty());
        if !has_target {
            return Err(BrowserError::new(
                "param_error",
                "download requires url, ref, selector or text",
            ));
        }
        let mut page_params = params.clone();
        if page_params.get("timeoutMs").is_none() {
            page_params["timeoutMs"] = json!(30_000);
        }
        let reply = self.call("download", &page_params)?;
        let page = &reply.value;
        let Some(data) = page.get("base64").and_then(Value::as_str) else {
            return Err(BrowserError::new(
                "download_failed",
                "page download did not return base64 data",
            ));
        };
        if data.len() > MAX_DOWNLOAD_BYTES.div_ceil(3) * 4 + 16 {
            return Err(BrowserError::new(
                "download_too_large",
                format!("download exceeds {MAX_DOWNLOAD_BYTES} byte limit"),
            ));
        }
        let bytes = base64_decode(data).map_err(|error| {
            BrowserError::new(
                "download_decode_failed",
                format!("page download base64 could not be decoded: {error}"),
            )
        })?;
        let filename = params
            .get("filename")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .or_else(|| page.get("filename").and_then(Value::as_str))
            .unwrap_or("download");
        let url = page
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_else(|| params.get("url").and_then(Value::as_str).unwrap_or(""));
        let mime = page.get("mime").and_then(Value::as_str).unwrap_or("");
        let explicit_path = params
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let tab_id = self.active_tab_id().unwrap_or_default();
        let record = self.save_download_bytes(
            &tab_id,
            filename,
            url,
            mime,
            "explicit",
            &bytes,
            explicit_path.as_deref(),
        )?;
        Ok(CallReply::new(
            record,
            reply.post_state.or_else(|| self.current_post_state()),
        ))
    }

    fn screenshot_page_region(
        &self,
        params: &Value,
        scroll_x: f64,
        scroll_y: f64,
        full_w: f64,
        full_h: f64,
    ) -> Result<Option<(f64, f64, f64, f64)>, BrowserError> {
        let has_target = params
            .get("selector")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
            || params
                .get("ref")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
        if has_target {
            let mut bbox_params = json!({});
            for key in ["selector", "ref", "text"] {
                if let Some(value) = params.get(key) {
                    bbox_params[key] = value.clone();
                }
            }
            let reply = self.call_with_timeout(
                "boundingBox",
                &bbox_params,
                Duration::from_secs(3),
            )?;
            let x = reply.value.get("x").and_then(Value::as_f64).unwrap_or(0.0) + scroll_x;
            let y = reply.value.get("y").and_then(Value::as_f64).unwrap_or(0.0) + scroll_y;
            let w = reply.value.get("w").and_then(Value::as_f64).unwrap_or(0.0);
            let h = reply.value.get("h").and_then(Value::as_f64).unwrap_or(0.0);
            let clipped = clamp_css_rect(x, y, w, h, full_w, full_h)
                .ok_or_else(|| BrowserError::new("screenshot_clip_empty", "selector is outside the page"))?;
            return Ok(Some(clipped));
        }
        if let Some(clip) = params.get("clip").and_then(Value::as_object) {
            let x = clip.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = clip.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            let w = clip
                .get("w")
                .or_else(|| clip.get("width"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let h = clip
                .get("h")
                .or_else(|| clip.get("height"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let clipped = clamp_css_rect(x, y, w, h, full_w, full_h)
                .ok_or_else(|| BrowserError::new("param_error", "clip must be {x,y,w,h} with positive size"))?;
            return Ok(Some(clipped));
        }
        Ok(None)
    }

    /// Cross-platform page screenshot with optional clip, selector cropping,
    /// full-page stitching and snapshot overlays.
    pub fn screenshot(&self, params: &Value) -> Reply {
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = params;
            Err(BrowserError::new(
                "unsupported_platform",
                "screenshot is unavailable on this platform: on Linux the browser pane is an iframe with no native view to rasterise (macOS uses WKWebView takeSnapshot, Windows uses WebView2 CapturePreview)",
            ))
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            let Some(tab) = self.active_tab() else {
                return Err(BrowserError::new(
                    "browser_closed",
                    "the browser pane is not open",
                ));
            };
            let Some(webview) = tab.webview.clone() else {
                return Err(BrowserError::new(
                    "browser_closed",
                    "the browser pane is not open",
                ));
            };
            let format = match screenshot_format(params) {
                Ok(format) => format,
                Err(error) => return Err(error),
            };
            let quality = params
                .get("quality")
                .and_then(Value::as_u64)
                .unwrap_or(80)
                .clamp(1, 100) as u8;
            let full_page = params
                .get("fullPage")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let snapshot_image = params
                .get("snapshotImage")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let target_path =
                shot_path_for(params.get("path").and_then(Value::as_str), format);
            let metrics = match self.call_with_timeout("metrics", &json!({}), Duration::from_secs(5))
            {
                Ok(reply) => reply,
                Err(error) => return Err(error),
            };
            let mv = &metrics.value;
            let viewport_w = mv
                .get("viewportWidth")
                .or_else(|| mv.get("width"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let viewport_h = mv
                .get("viewportHeight")
                .or_else(|| mv.get("height"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if viewport_w < 1.0 || viewport_h < 1.0 {
                return Err(BrowserError::new(
                    "screenshot_failed",
                    "the page viewport has no size",
                ));
            }
            let dpr = mv
                .get("dpr")
                .or_else(|| mv.get("devicePixelRatio"))
                .and_then(Value::as_f64)
                .unwrap_or(1.0);
            let content_h = mv
                .get("contentHeight")
                .and_then(Value::as_f64)
                .unwrap_or(viewport_h);
            let scroll_x = mv.get("scrollX").and_then(Value::as_f64).unwrap_or(0.0);
            let scroll_y = mv.get("scrollY").and_then(Value::as_f64).unwrap_or(0.0);

            let mut overlay_active = false;
            let outcome = (|| -> Result<(image::RgbaImage, f64, f64, f64), BrowserError> {
                if snapshot_image {
                    self.call_with_timeout(
                        "snapshotOverlay",
                        &json!({}),
                        Duration::from_secs(3),
                    )
                    .map_err(|error| {
                        BrowserError::new("screenshot_overlay_failed", error.message)
                    })?;
                    overlay_active = true;
                }
                let capture_viewport = || -> Result<image::RgbaImage, BrowserError> {
                    let bytes = platform::capture_png(&webview).map_err(|error| {
                        BrowserError::new("screenshot_failed", error)
                    })?;
                    let image = image::load_from_memory_with_format(
                        &bytes,
                        image::ImageFormat::Png,
                    )
                    .map_err(|error| {
                        BrowserError::new(
                            "screenshot_failed",
                            format!("captured image could not be decoded: {error}"),
                        )
                    })?;
                    Ok(image.to_rgba8())
                };
                if full_page {
                    let full_w = viewport_w;
                    let full_h = content_h.max(viewport_h);
                    if full_h > 16_384.0 || full_w > 4_096.0 {
                        return Err(BrowserError::new(
                            "screenshot_too_large",
                            format!(
                                "full-page screenshot is too large ({full_w:.0}x{full_h:.0} CSS px; limit 4096x16384)"
                            ),
                        ));
                    }
                    let capture_result = (|| -> Result<(image::RgbaImage, f64, f64), BrowserError> {
                        let mut canvas: Option<image::RgbaImage> = None;
                        let mut scale_x = 1.0;
                        let mut scale_y = 1.0;
                        let mut css_w = full_w;
                        let mut y = 0.0;
                        let mut guard = 0;
                        while y < full_h && guard < 256 {
                            guard += 1;
                            let scroll_reply = self.call_with_timeout(
                                "scrollTo",
                                &json!({ "x": 0.0, "y": y }),
                                Duration::from_secs(3),
                            )
                            .map_err(|error| {
                                BrowserError::new("screenshot_scroll_failed", error.message)
                            })?;
                            let actual_y = scroll_reply
                                .value
                                .get("scrollY")
                                .and_then(Value::as_f64)
                                .unwrap_or(y);
                            let inner_w = scroll_reply
                                .value
                                .get("innerWidth")
                                .and_then(Value::as_f64)
                                .unwrap_or(viewport_w);
                            let inner_h = scroll_reply
                                .value
                                .get("innerHeight")
                                .and_then(Value::as_f64)
                                .unwrap_or(viewport_h);
                            std::thread::sleep(Duration::from_millis(50));
                            let tile = capture_viewport()?;
                            if canvas.is_none() {
                                scale_x = tile.width() as f64 / inner_w.max(1.0);
                                scale_y = tile.height() as f64 / inner_h.max(1.0);
                                if !scale_x.is_finite() || scale_x <= 0.0 {
                                    scale_x = dpr.max(1.0);
                                }
                                if !scale_y.is_finite() || scale_y <= 0.0 {
                                    scale_y = dpr.max(1.0);
                                }
                                css_w = full_w;
                                let pw = (full_w * scale_x).round().max(1.0) as u32;
                                let ph = (full_h * scale_y).round().max(1.0) as u32;
                                if pw as u64 * ph as u64 > 40_000_000 {
                                    return Err(BrowserError::new(
                                        "screenshot_too_large",
                                        format!(
                                            "full-page screenshot pixel budget exceeded ({pw}x{ph})"
                                        ),
                                    ));
                                }
                                canvas = Some(image::RgbaImage::new(pw, ph));
                            }
                            let dst_y = (actual_y * scale_y).round() as i64;
                            if let Some(buffer) = canvas.as_mut() {
                                image::imageops::overlay(buffer, &tile, 0, dst_y);
                            }
                            if actual_y + inner_h >= full_h - 0.5 {
                                break;
                            }
                            let next = actual_y + inner_h;
                            if next <= y + 0.5 {
                                break;
                            }
                            y = next;
                        }
                        let canvas = canvas.ok_or_else(|| {
                            BrowserError::new("screenshot_failed", "no page tiles were captured")
                        })?;
                        Ok((canvas, css_w, full_h))
                    })();
                    let _ = self.call_with_timeout(
                        "scrollTo",
                        &json!({ "x": scroll_x, "y": scroll_y }),
                        Duration::from_secs(3),
                    );
                    let (canvas, css_w, css_h) = capture_result?;
                    let scale_x = canvas.width() as f64 / css_w.max(1.0);
                    let scale_y = canvas.height() as f64 / css_h.max(1.0);
                    let region = self.screenshot_page_region(
                        params, scroll_x, scroll_y, css_w, css_h,
                    )?;
                    if let Some((cx, cy, cw, ch)) = region {
                        let (x, y, w, h) = px_rect(
                            (cx, cy, cw, ch),
                            scale_x,
                            scale_y,
                            canvas.width(),
                            canvas.height(),
                        )
                        .ok_or_else(|| {
                            BrowserError::new(
                                "screenshot_clip_empty",
                                "clip/selector did not intersect the captured page",
                            )
                        })?;
                        let cropped = image::imageops::crop_imm(&canvas, x, y, w, h).to_image();
                        return Ok((cropped, w as f64 / scale_x, h as f64 / scale_y, dpr));
                    }
                    return Ok((canvas, css_w, css_h, dpr));
                }

                // Viewport capture: selector scrolls into view first, clip is
                // in viewport CSS coordinates.
                let has_selector = params
                    .get("selector")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
                if has_selector {
                    let mut scroll_params = json!({});
                    for key in ["selector", "ref", "text"] {
                        if let Some(value) = params.get(key) {
                            scroll_params[key] = value.clone();
                        }
                    }
                    let reply = self.call_with_timeout(
                        "scrollIntoView",
                        &scroll_params,
                        Duration::from_secs(5),
                    )?;
                    let image = capture_viewport()?;
                    let sx = image.width() as f64 / viewport_w.max(1.0);
                    let sy = image.height() as f64 / viewport_h.max(1.0);
                    let bx = reply.value.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                    let by = reply.value.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                    let bw = reply.value.get("w").and_then(Value::as_f64).unwrap_or(0.0);
                    let bh = reply.value.get("h").and_then(Value::as_f64).unwrap_or(0.0);
                    let clipped = clamp_css_rect(bx, by, bw, bh, viewport_w, viewport_h)
                        .ok_or_else(|| {
                            BrowserError::new(
                                "screenshot_clip_empty",
                                "selector is outside the viewport",
                            )
                        })?;
                    let (x, y, w, h) =
                        px_rect(clipped, sx, sy, image.width(), image.height()).ok_or_else(
                            || {
                                BrowserError::new(
                                    "screenshot_clip_empty",
                                    "selector did not intersect the captured viewport",
                                )
                            },
                        )?;
                    let cropped = image::imageops::crop_imm(&image, x, y, w, h).to_image();
                    return Ok((cropped, w as f64 / sx, h as f64 / sy, dpr));
                }
                let image = capture_viewport()?;
                let sx = image.width() as f64 / viewport_w.max(1.0);
                let sy = image.height() as f64 / viewport_h.max(1.0);
                if let Some(clip) = params.get("clip").and_then(Value::as_object) {
                    let cx = clip.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                    let cy = clip.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                    let cw = clip
                        .get("w")
                        .or_else(|| clip.get("width"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let ch = clip
                        .get("h")
                        .or_else(|| clip.get("height"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    let clipped = clamp_css_rect(cx, cy, cw, ch, viewport_w, viewport_h)
                        .ok_or_else(|| {
                            BrowserError::new(
                                "param_error",
                                "clip must be {x,y,w,h} with positive size inside the viewport",
                            )
                        })?;
                    let (x, y, w, h) =
                        px_rect(clipped, sx, sy, image.width(), image.height()).ok_or_else(
                            || {
                                BrowserError::new(
                                    "screenshot_clip_empty",
                                    "clip did not intersect the captured viewport",
                                )
                            },
                        )?;
                    let cropped = image::imageops::crop_imm(&image, x, y, w, h).to_image();
                    return Ok((cropped, w as f64 / sx, h as f64 / sy, dpr));
                }
                Ok((image, viewport_w, viewport_h, dpr))
            })();
            if overlay_active {
                let _ = self.call_with_timeout("clearOverlay", &json!({}), Duration::from_secs(2));
            }
            let (image, css_w, css_h, dpr) = outcome?;
            let (bytes, out_w, out_h) = encode_screenshot(&image, format, quality)?;
            if let Some(dir) = target_path.parent()
                && !dir.as_os_str().is_empty()
            {
                std::fs::create_dir_all(dir).map_err(|error| {
                    BrowserError::new("screenshot_write_failed", format!("screenshot: {error}"))
                })?;
            }
            std::fs::write(&target_path, &bytes).map_err(|error| {
                BrowserError::new("screenshot_write_failed", format!("screenshot: {error}"))
            })?;
            Ok(CallReply::new(
                json!({
                    "path": target_path.display().to_string(),
                    "bytes": bytes.len(),
                    "width": out_w,
                    "height": out_h,
                    "cssWidth": (css_w * 100.0).round() / 100.0,
                    "cssHeight": (css_h * 100.0).round() / 100.0,
                    "dpr": dpr,
                    "format": format,
                    "fullPage": full_page,
                }),
                Some(metrics.post_state.unwrap_or_else(|| {
                    json!({
                        "url": mv.get("url").cloned().unwrap_or(Value::Null),
                        "title": mv.get("title").cloned().unwrap_or(Value::Null),
                    })
                })),
            ))
        }
    }
}

fn read_audit_file(path: &Path, limit: usize) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let entries: Vec<Value> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    let start = entries.len().saturating_sub(limit);
    entries[start..].to_vec()
}

fn screenshot_format(params: &Value) -> Result<&'static str, BrowserError> {
    let explicit = params.get("format").and_then(Value::as_str);
    let from_path = params
        .get("path")
        .and_then(Value::as_str)
        .and_then(|path| std::path::Path::new(path).extension())
        .and_then(|ext| ext.to_str());
    let chosen = explicit.or(from_path).unwrap_or("png").to_ascii_lowercase();
    match chosen.as_str() {
        "png" => Ok("png"),
        "jpeg" | "jpg" => Ok("jpeg"),
        other => Err(BrowserError::new(
            "param_error",
            format!("unsupported screenshot format: {other} (use png or jpeg)"),
        )),
    }
}

fn shot_path_for(target: Option<&str>, format: &str) -> std::path::PathBuf {
    match target.map(str::trim).filter(|value| !value.is_empty()) {
        Some(raw) => std::path::PathBuf::from(raw),
        None => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|gap| gap.as_millis())
                .unwrap_or(0);
            let extension = if format == "jpeg" { "jpg" } else { "png" };
            std::env::temp_dir()
                .join("anvil-shots")
                .join(format!("shot-{stamp}.{extension}"))
        }
    }
}

fn encode_screenshot(
    image: &image::RgbaImage,
    format: &str,
    quality: u8,
) -> Result<(Vec<u8>, u32, u32), BrowserError> {
    use image::ImageEncoder;
    let (width, height) = image.dimensions();
    let mut bytes = Vec::new();
    if format == "jpeg" {
        let rgb = image::DynamicImage::ImageRgba8(image.clone()).to_rgb8();
        let mut cursor = std::io::Cursor::new(&mut bytes);
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut cursor, quality);
        encoder.encode_image(&rgb).map_err(|error| {
            BrowserError::new("screenshot_encode_failed", format!("jpeg encode: {error}"))
        })?;
    } else {
        let mut cursor = std::io::Cursor::new(&mut bytes);
        let encoder = image::codecs::png::PngEncoder::new(&mut cursor);
        encoder
            .write_image(
                image.as_raw(),
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|error| {
                BrowserError::new("screenshot_encode_failed", format!("png encode: {error}"))
            })?;
    }
    Ok((bytes, width, height))
}

pub(crate) fn parse_url(url: &str) -> Result<tauri::Url, String> {
    let trimmed = url.trim();
    let candidate = if trimmed.contains("://") || trimmed.to_ascii_lowercase().starts_with("about:") {
        trimmed.to_string()
    } else if trimmed.is_empty() {
        "about:blank".to_string()
    } else {
        format!("https://{trimmed}")
    };
    candidate
        .parse()
        .map_err(|error| format!("not a URL: {candidate} ({error})"))
}

/// A path without Windows' extended-length prefix.
///
/// `canonicalize` answers `\\?\D:\…`; a file URL built from that is not one a
/// webview loads (`file:///?/D:/…`). UNC paths keep their `\\server\share`.
fn plain_path(path: &std::path::Path) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return std::path::PathBuf::from(rest);
    }
    path.to_path_buf()
}

/// The `file://` URL a local page is shown through, without touching the disk.
fn local_url(path: &std::path::Path) -> Result<String, String> {
    tauri::Url::from_file_path(plain_path(path))
        .map(|url| url.to_string())
        .map_err(|()| format!("open {}: not a local path", path.display()))
}

/// The URL a written file is shown through, or the reason it cannot be shown.
///
/// An HTML artifact is a page, not a document: it is opened as a real `file://`
/// URL in the pane's browser, so its own scripts run and its relative
/// stylesheets and images resolve exactly as they do on disk. (The preview pane
/// renders HTML as a sandboxed `srcDoc` on purpose — that is right for *reading*
/// a file and wrong for *running* the report the turn just wrote.)
fn file_url(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("open file: no path".to_string());
    }
    let requested = std::path::Path::new(trimmed);
    let canonical = requested
        .canonicalize()
        .map_err(|error| format!("open {}: {error}", requested.display()))?;
    if !canonical.is_file() {
        return Err(format!("open {}: not a file", requested.display()));
    }
    local_url(&canonical)
}

/// The script every page in the pane carries.
///
/// It only knows how to look at and act on the page; the decisions are made by
/// whoever called the bridge.
fn page_runtime(tab_id: &str, token: &str, port: u16) -> String {
    let tab_json = serde_json::to_string(tab_id).unwrap_or_else(|_| "\"\"".to_string());
    let token_json = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string());
    // The runtime lives in its own file so the browser code can be read (and
    // syntax-checked) as JavaScript; the host substitutes the per-tab identity
    // and bridge port once per injected script.
    include_str!("browser_runtime.js")
        .replace("__ANVIL_PORT__", &port.to_string())
        .replace("__ANVIL_TAB_ID__", &tab_json)
        .replace("__ANVIL_TOKEN__", &token_json)
}

/// Managed handle for the commands.
pub struct BrowserHandle(pub std::sync::Arc<Browser>);

impl BrowserHandle {
    pub fn get(&self) -> std::sync::Arc<Browser> {
        self.0.clone()
    }
}

/// A browser tab reporting the answer to a command it ran (or its URL/title).
///
/// This is the reply channel that works from any origin: Tauri's IPC is a
/// message handler on every platform, while the loopback `POST /result` is a
/// plain-http request that WebKit refuses to make from an `https` page. The
/// permission lives in its own capability, granted only to `anvil-browser-*`
/// tabs, and each reply must carry the tab's own token so one arbitrary-origin
/// page cannot answer another tab's command.
#[tauri::command]
pub fn browser_page_reply(
    webview: tauri::Webview<tauri::Wry>,
    state: tauri::State<'_, BrowserHandle>,
    reply: Value,
) -> Result<(), String> {
    state.get().settle_from_webview(webview.label(), &reply)
}

/// Open the pane (or navigate the page already in it). `tab_id` targets one
/// tab; without it the active tab is used, creating one when the browser is
/// empty.
///
/// Async on purpose: `add_child` hands the work to the main thread and waits
/// for it, so a command that already runs on the main thread would wait for
/// itself. Async commands run on the pool instead.
#[tauri::command]
pub async fn browser_open(
    app: AppHandle,
    state: tauri::State<'_, BrowserHandle>,
    url: String,
    tab_id: Option<String>,
) -> Result<(), String> {
    state.get().navigate_tab(&app, tab_id.as_deref(), &url)
}

/// Open a file the turn wrote in the pane, as the page it is. Each artifact
/// gets its own tab so opening a second report does not replace the first.
#[tauri::command]
pub async fn browser_open_path(
    app: AppHandle,
    state: tauri::State<'_, BrowserHandle>,
    path: String,
) -> Result<String, String> {
    let url = file_url(&path)?;
    state.get().open_new_tab(&app, Some(url.clone()))?;
    Ok(url)
}

/// Snapshot of the tab strip.
#[tauri::command]
pub async fn browser_tabs(app: AppHandle) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        app.try_state::<BrowserHandle>()
            .map(|state| state.get().tabs_payload())
            .unwrap_or_else(|| {
                json!({
                    "tabs": [],
                    "activeId": null,
                    "active": null,
                    "open": false,
                    "port": 0
                })
            })
    })
    .await
    .unwrap_or_else(|error| {
        crate::log::error(format!(
            "browser: tab snapshot task ended unexpectedly: {error}"
        ));
        json!({
            "tabs": [],
            "activeId": null,
            "active": null,
            "open": false,
            "port": 0
        })
    })
}

/// Open a new active tab on `url` (or about:blank).
#[tauri::command]
pub async fn browser_tab_new(
    app: AppHandle,
    state: tauri::State<'_, BrowserHandle>,
    url: Option<String>,
) -> Result<Value, String> {
    state.get().open_new_tab(&app, url)
}

/// Switch the active tab.
#[tauri::command]
pub async fn browser_tab_select(
    app: AppHandle,
    state: tauri::State<'_, BrowserHandle>,
    id: String,
) -> Result<Value, String> {
    state.get().select_tab(&app, &id)
}

/// Close one tab.
#[tauri::command]
pub async fn browser_tab_close(
    app: AppHandle,
    state: tauri::State<'_, BrowserHandle>,
    id: String,
) -> Result<Value, String> {
    state.get().close_tab(&app, &id)
}

/// Place the native view over the pane's content rect. A zero size parks it
/// off-screen without losing the page.
#[tauri::command]
pub async fn browser_bounds(
    app: AppHandle,
    state: tauri::State<'_, BrowserHandle>,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(), String> {
    let browser = state.get();
    let placed = browser.set_bounds(&app, x, y, w, h);
    // The page swallows this command's error (a placement hint must not raise
    // into the chat UI), so a failing platform would otherwise be invisible —
    // exactly why three reports of "it just sits there" carried no cause. Log
    // the first failure with the rect, then stay quiet while it keeps failing.
    if placed.is_err() {
        use std::sync::atomic::{AtomicU8, Ordering};
        static LOGGED: AtomicU8 = AtomicU8::new(0);
        if LOGGED.fetch_add(1, Ordering::Relaxed) < 3 {
            if let Some(host) = app.try_state::<crate::state::HostState>() {
                host.config.log.info(&format!(
                    "browser: place {:.0},{:.0} {:.0}x{:.0} failed: {}",
                    x, y, w, h,
                    placed.as_ref().err().map(String::as_str).unwrap_or("")
                ));
            }
        }
    }
    // macOS: say what AppKit actually holds for the first few placements. A
    // read-back goes through the conversion being tested; these are raw frames
    // and class names, the only numbers that can contradict the assumption.
    // `ANVIL_BROWSER_VIEWS=1` logs one for every placement instead of the first
    // three — the switch to reach for when "it sits in the wrong place".
    #[cfg(target_os = "macos")]
    {
        use std::sync::atomic::{AtomicU8, Ordering};
        static DESCRIBED: AtomicU8 = AtomicU8::new(0);
        let every = std::env::var_os("ANVIL_BROWSER_VIEWS").is_some();
        if placed.is_ok()
            && (every || DESCRIBED.fetch_add(1, Ordering::Relaxed) < 3)
            && let Some(host) = app.try_state::<crate::state::HostState>()
            && let Some((main, child)) = browser.active_tab().and_then(|tab| tab.views)
            && let Some(note) = macos_describe(main, child, &app)
        {
            host.config.log.info(&format!(
                "browser: views for {:.0},{:.0} {:.0}x{:.0}: {note}",
                x, y, w, h
            ));
        }
    }
    // macOS repositions child views on its own while the window resizes, and it
    // does so after this call — see `settle_later`. The placement below is the
    // one that survives; this one keeps the pane following during a drag. Only a
    // placement that actually moved the view needs it: a no-op report must not
    // schedule a second frame change under the page the reader is typing in.
    #[cfg(target_os = "macos")]
    if matches!(&placed, Ok(true)) {
        settle_later(&app);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = &app;
    placed.map(|_| ())
}

#[tauri::command]
pub async fn browser_close(state: tauri::State<'_, BrowserHandle>) -> Result<(), String> {
    state.get().close()
}

/// Whether the pane currently holds a page, and the bridge port it answers on.
#[tauri::command]
pub async fn browser_status(app: AppHandle) -> serde_json::Value {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(state) = app.try_state::<BrowserHandle>() else {
            return json!({
                "open": false,
                "port": 0,
                "activeId": null,
                "tabs": []
            });
        };
        let browser = state.get();
        json!({
            "open": browser.is_open(),
            "port": browser.port(),
            "activeId": browser.active_tab_id(),
            "tabs": browser.tabs_payload()["tabs"],
        })
    })
    .await
    .unwrap_or_else(|error| {
        crate::log::error(format!(
            "browser: status task ended unexpectedly: {error}"
        ));
        json!({
            "open": false,
            "port": 0,
            "activeId": null,
            "tabs": []
        })
    })
}

/// Navigation verbs the pane's own toolbar uses.
#[tauri::command]
pub async fn browser_action(
    state: tauri::State<'_, BrowserHandle>,
    method: String,
) -> Result<(), String> {
    let browser = state.get();
    let script = match method.as_str() {
        "back" => "history.back()",
        "forward" => "history.forward()",
        "reload" => "location.reload()",
        other => return Err(format!("unknown browser action: {other}")),
    };
    browser.run_script(script)
}

/// Scroll the page by `dy` pixels.
///
/// Windows delivers a wheel message to the *focused* window, not to the one
/// under the cursor. The child webview rarely holds focus — the app's own
/// composer does — so a wheel over the pane reached the app, found nothing
/// scrollable there, and the page stood still while the reader spun. The pane
/// forwards the gesture here instead. A focused page swallows the wheel itself,
/// so this path never runs twice.
#[tauri::command]
pub async fn browser_scroll(
    state: tauri::State<'_, BrowserHandle>,
    dy: f64,
) -> Result<(), String> {
    if !dy.is_finite() || dy == 0.0 {
        return Ok(());
    }
    state
        .get()
        .run_script(&format!("window.scrollBy(0, {dy})"))
}

/// Where the native view goes for a reported rect.///
/// A pane that is not on screen reports a zero size. The view is parked far
/// off-screen instead of being hidden: hiding and showing it again reloads
/// nothing but does drop the page's focus and any playing media, while a page
/// at (-20000, -20000) keeps running and comes back exactly as it was.
fn placement(x: f64, y: f64, w: f64, h: f64) -> (f64, f64, f64, f64) {
    if w > 1.0 && h > 1.0 {
        (x, y, w, h)
    } else {
        (-20_000.0, -20_000.0, 1.0, 1.0)
    }
}

/// The logical rect a platform reports, if it reported one.
///
/// The readback is asked for in logical pixels; a physical answer means the
/// platform handed back what the window manager thinks instead, and comparing
/// it with the requested rect would be comparing two different units.
fn logical_of(rect: tauri::Rect) -> Option<(f64, f64, f64, f64)> {
    match (rect.position, rect.size) {
        (tauri::Position::Logical(p), tauri::Size::Logical(s)) => {
            Some((p.x, p.y, s.width, s.height))
        }
        _ => None,
    }
}

/// Places the pane once more after the window (or the divider) stops moving.
///
/// Two things happen behind the pane's back while it is being moved:
///
/// * AppKit repositions child views itself when the window resizes — the child
///   carries a `ViewMinYMargin` autoresizing mask, so it stays put and keeps
///   its old size — and it does that *after* the page has reported the pane's
///   new rect. The last word is AppKit's, which is why maximising the window
///   leaves the page visibly behind.
/// * A pane placed in the same frame as a layout change can be placed from the
///   bounds that were current when the frame started.
///
/// Both are cured by the same thing: wait until the size stops changing, then
/// place the last reported rect again. One watcher runs at a time; further
/// resizes just extend its wait.
pub fn settle_later(app: &AppHandle) {
    static GENERATION: AtomicU64 = AtomicU64::new(0);
    static WATCHING: AtomicBool = AtomicBool::new(false);

    GENERATION.fetch_add(1, Ordering::Relaxed);
    if WATCHING.swap(true, Ordering::Relaxed) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        loop {
            let before = GENERATION.load(Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(160));
            if GENERATION.load(Ordering::Relaxed) == before {
                break;
            }
        }
        WATCHING.store(false, Ordering::Relaxed);
        place_last(&app, "settled");
    });
}

/// Applies the last reported rect and writes what the view answered about it.
fn place_last(app: &AppHandle, reason: &str) {
    use tauri::Manager;
    let Some(browser) = app.try_state::<BrowserHandle>() else {
        return;
    };
    let browser = browser.get();
    let message = match browser.reapply(app) {
        Ok(report) => format!("browser: {reason} {report}"),
        Err(error) => format!("browser: {reason} failed: {error}"),
    };
    if let Some(state) = app.try_state::<crate::state::HostState>() {
        state.config.log.info(&message);
    }
}

/// Keeps the page on its pane, once every beat.
///
/// Every other placement in this file reacts to something: a reported rect, a
/// window resize, a pane opening. This one reacts to nothing, which is the
/// point — a platform can move a child view without telling anyone (AppKit's
/// autoresizing mask does exactly that), and no event follows. One readback
/// every 1.5 s costs nothing visible and puts the view back when the numbers
/// disagree.
pub fn spawn_watchdog(app: AppHandle) {
    use tauri::Manager;
    std::thread::spawn(move || {
        let mut reported = 0u32;
        // The page's address, logged whenever it changes. The watchdog's other
        // corrections are silent unless they act; this one speaks, because a
        // blank page has no other symptom in the log.
        let mut last_url: Option<Option<String>> = None;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let Some(host) = app.try_state::<crate::state::HostState>() else {
                return;
            };
            if !host.running.load(Ordering::Relaxed) {
                return;
            }
            let Some(browser) = app.try_state::<BrowserHandle>() else {
                continue;
            };
            let browser = browser.get();
            let url = browser.page_url();
            if last_url.as_ref() != Some(&url) {
                last_url = Some(url.clone());
                host.config.log.info(&format!(
                    "browser: page {}",
                    url.as_deref().unwrap_or("(no webview)")
                ));
            }
            match browser.check(&app) {
                Ok(None) => {}
                Ok(Some(note)) => {
                    // A pane that is being fixed every beat is a bug worth
                    // reading about; a pane that is fixed once is not.
                    if reported < 5 {
                        reported += 1;
                        host.config.log.info(&format!("browser: watchdog {note}"));
                    }
                }
                Err(error) => {
                    if reported < 5 {
                        reported += 1;
                        host.config
                            .log
                            .info(&format!("browser: watchdog failed: {error}"));
                    }
                }
            }
        }
    });
}

/// Where a screenshot goes when the caller did not say.
fn shot_path(target: Option<&str>) -> std::path::PathBuf {
    match target.map(str::trim).filter(|value| !value.is_empty()) {
        Some(raw) => std::path::PathBuf::from(raw),
        None => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|gap| gap.as_millis())
                .unwrap_or(0);
            std::env::temp_dir()
                .join("anvil-shots")
                .join(format!("shot-{stamp}.png"))
        }
    }
}

/// The pixel size out of a PNG header, so the caller knows what it got.
fn png_size(bytes: &[u8]) -> (u32, u32) {
    if bytes.len() < 24 || &bytes[0..8] != b"\x89PNG\r\n\x1a\n" {
        return (0, 0);
    }
    let read =
        |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    (read(16), read(20))
}

/// Read the system clipboard's plain text through the platform's own pasteboard.
///
/// The desktop page uses this instead of `navigator.clipboard.readText()`,
/// because WKWebView answers the Web Clipboard read with a system "Paste"
/// authorization bubble. `None` means the clipboard holds no text.
pub fn clipboard_read_text(app: Option<&AppHandle>) -> Result<Option<String>, String> {
    platform::clipboard_read_text(app)
}

#[cfg(windows)]
mod platform {
    use std::sync::mpsc;
    use std::time::Duration;

    use tauri::AppHandle;
    use tauri::webview::Webview;
    use webview2_com::CapturePreviewCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32 as wv2;
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::Com::IStream;
    use windows::Win32::System::Com::StructuredStorage::{
        CreateStreamOnHGlobal, GetHGlobalFromStream,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    /// Ask WebView2 to rasterise the page, and wait for the pixels.
    ///
    /// The wait happens here, on a worker thread, and not inside the UI
    /// closure: the completion handler is delivered by the UI message loop, so
    /// blocking that loop would be waiting for a callback that cannot run.
    pub fn capture_png(webview: &Webview<tauri::Wry>) -> Result<Vec<u8>, String> {
        let (tx, rx) = mpsc::channel::<Result<Vec<u8>, String>>();
        let reporter = tx.clone();
        webview
            .with_webview(move |platform| {
                if let Err(error) = begin(&platform.controller(), reporter.clone()) {
                    let _ = reporter.send(Err(error));
                }
            })
            .map_err(|error| format!("screenshot: {error}"))?;
        match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(outcome) => outcome,
            Err(_) => Err("the page did not produce a screenshot in time".to_string()),
        }
    }

    fn begin(
        controller: &wv2::ICoreWebView2Controller,
        tx: mpsc::Sender<Result<Vec<u8>, String>>,
    ) -> Result<(), String> {
        // A memory-backed stream: no temp file, and the handler can read it the
        // moment the capture finishes.
        let (webview, stream): (wv2::ICoreWebView2, IStream) = unsafe {
            let webview = controller
                .CoreWebView2()
                .map_err(|error| format!("screenshot: {error}"))?;
            let stream = CreateStreamOnHGlobal(HGLOBAL(std::ptr::null_mut()), true)
                .map_err(|error| format!("screenshot: {error}"))?;
            (webview, stream)
        };
        let sink = stream.clone();
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
            let outcome = match result {
                Ok(()) => read(&sink),
                Err(error) => Err(format!("screenshot: {error}")),
            };
            let _ = tx.send(outcome);
            Ok(())
        }));
        unsafe {
            webview
                .CapturePreview(
                    wv2::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                    &stream,
                    &handler,
                )
                .map_err(|error| format!("screenshot: {error}"))
        }
    }

    fn read(stream: &IStream) -> Result<Vec<u8>, String> {
        unsafe {
            let memory =
                GetHGlobalFromStream(stream).map_err(|error| format!("screenshot: {error}"))?;
            let size = GlobalSize(memory);
            if size == 0 {
                return Err("the page produced an empty image".to_string());
            }
            let start = GlobalLock(memory) as *const u8;
            if start.is_null() {
                return Err("screenshot memory could not be read".to_string());
            }
            let bytes = std::slice::from_raw_parts(start, size).to_vec();
            let _ = GlobalUnlock(memory);
            Ok(bytes)
        }
    }

    use super::ScreenPoint;

    pub fn trusted_supported() -> bool {
        true
    }

    pub fn trusted_permission_ok() -> bool {
        true
    }

    fn send_mouse(flags: u32, dx: i32, dy: i32, mouse_data: u32) -> Result<(), String> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse as km;
        let mut input: km::INPUT = unsafe { std::mem::zeroed() };
        input.r#type = km::INPUT_MOUSE;
        input.Anonymous.mi = km::MOUSEINPUT {
            dx,
            dy,
            mouseData: mouse_data,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        };
        let sent = unsafe { km::SendInput(1, &input, std::mem::size_of::<km::INPUT>() as i32) };
        if sent != 1 {
            return Err("SendInput failed to inject the mouse event".to_string());
        }
        Ok(())
    }

    fn absolute_xy(point: &ScreenPoint) -> (i32, i32) {
        use windows_sys::Win32::UI::WindowsAndMessaging as wm;
        let (vx, vy, vw, vh) = unsafe {
            (
                wm::GetSystemMetrics(wm::SM_XVIRTUALSCREEN),
                wm::GetSystemMetrics(wm::SM_YVIRTUALSCREEN),
                wm::GetSystemMetrics(wm::SM_CXVIRTUALSCREEN).max(1),
                wm::GetSystemMetrics(wm::SM_CYVIRTUALSCREEN).max(1),
            )
        };
        let dx = ((point.physical_x - vx as f64) * 65535.0 / (vw - 1).max(1) as f64)
            .round()
            .clamp(0.0, 65535.0) as i32;
        let dy = ((point.physical_y - vy as f64) * 65535.0 / (vh - 1).max(1) as f64)
            .round()
            .clamp(0.0, 65535.0) as i32;
        (dx, dy)
    }

    fn button_flags(button: &str, down: bool) -> Result<u32, String> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse as km;
        match (button, down) {
            ("left", true) => Ok(km::MOUSEEVENTF_LEFTDOWN),
            ("left", false) => Ok(km::MOUSEEVENTF_LEFTUP),
            ("right", true) => Ok(km::MOUSEEVENTF_RIGHTDOWN),
            ("right", false) => Ok(km::MOUSEEVENTF_RIGHTUP),
            ("middle", true) => Ok(km::MOUSEEVENTF_MIDDLEDOWN),
            ("middle", false) => Ok(km::MOUSEEVENTF_MIDDLEUP),
            _ => Err(format!("unsupported mouse button {button}")),
        }
    }

    pub fn trusted_move(point: &ScreenPoint) -> Result<(), String> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse as km;
        let (dx, dy) = absolute_xy(point);
        send_mouse(
            km::MOUSEEVENTF_MOVE | km::MOUSEEVENTF_ABSOLUTE | km::MOUSEEVENTF_VIRTUALDESK,
            dx,
            dy,
            0,
        )
    }

    pub fn trusted_button(point: &ScreenPoint, button: &str, down: bool) -> Result<(), String> {
        let flags = button_flags(button, down)?;
        send_mouse(flags, 0, 0, 0)
    }

    pub fn trusted_click(point: &ScreenPoint, button: &str, count: u32) -> Result<(), String> {
        trusted_move(point)?;
        std::thread::sleep(Duration::from_millis(15));
        for _ in 0..count.max(1) {
            trusted_button(point, button, true)?;
            std::thread::sleep(Duration::from_millis(25));
            trusted_button(point, button, false)?;
            std::thread::sleep(Duration::from_millis(45));
        }
        Ok(())
    }

    pub fn trusted_scroll(point: &ScreenPoint, dy: f64) -> Result<(), String> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse as km;
        trusted_move(point)?;
        let notches = ((-dy / 100.0) * 120.0).round() as i32;
        send_mouse(km::MOUSEEVENTF_WHEEL, 0, 0, notches as u32)
    }

    fn key_code(key: &str) -> Result<u16, String> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse as km;
        let lower = key.trim().to_ascii_lowercase();
        let named = match lower.as_str() {
            "enter" | "return" => Some(km::VK_RETURN),
            "tab" => Some(km::VK_TAB),
            "space" | " " => Some(km::VK_SPACE),
            "backspace" => Some(km::VK_BACK),
            "delete" | "del" => Some(km::VK_DELETE),
            "escape" | "esc" => Some(km::VK_ESCAPE),
            "arrowleft" | "left" => Some(km::VK_LEFT),
            "arrowup" | "up" => Some(km::VK_UP),
            "arrowright" | "right" => Some(km::VK_RIGHT),
            "arrowdown" | "down" => Some(km::VK_DOWN),
            "home" => Some(km::VK_HOME),
            "end" => Some(km::VK_END),
            "pageup" => Some(km::VK_PRIOR),
            "pagedown" => Some(km::VK_NEXT),
            "shift" => Some(km::VK_SHIFT),
            "control" | "ctrl" => Some(km::VK_CONTROL),
            "alt" | "option" => Some(km::VK_MENU),
            "meta" | "cmd" | "command" | "super" | "win" => Some(km::VK_LWIN),
            _ => None,
        };
        if let Some(code) = named {
            return Ok(code);
        }
        let ch = key.chars().next().ok_or_else(|| "empty key".to_string())?;
        if key.chars().count() == 1 {
            if ch.is_ascii_alphabetic() {
                return Ok(ch.to_ascii_uppercase() as u16);
            }
            if ch.is_ascii_digit() {
                return Ok(ch as u16);
            }
            let punctuation = match ch {
                ',' => 0xBC,
                '.' => 0xBE,
                '/' => 0xBF,
                ';' => 0xBA,
                '\'' => 0xDE,
                '[' => 0xDB,
                ']' => 0xDD,
                '\\' => 0xDC,
                '-' => 0xBD,
                '=' => 0xBB,
                '`' => 0xC0,
                _ => 0,
            };
            if punctuation != 0 {
                return Ok(punctuation);
            }
        }
        Err(format!("unsupported trusted key on Windows: {key}"))
    }

    fn modifier_codes(modifiers: &[String]) -> Result<Vec<u16>, String> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse as km;
        let mut codes = Vec::new();
        for modifier in modifiers {
            let lower = modifier.trim().to_ascii_lowercase();
            let code = match lower.as_str() {
                "shift" => km::VK_SHIFT,
                "control" | "ctrl" => km::VK_CONTROL,
                "alt" | "option" => km::VK_MENU,
                "meta" | "cmd" | "command" | "super" | "win" => km::VK_LWIN,
                _ => return Err(format!("unsupported modifier: {modifier}")),
            };
            codes.push(code);
        }
        Ok(codes)
    }

    fn send_key(code: u16, down: bool) -> Result<(), String> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse as km;
        let mut input: km::INPUT = unsafe { std::mem::zeroed() };
        input.r#type = km::INPUT_KEYBOARD;
        input.Anonymous.ki = km::KEYBDINPUT {
            wVk: code,
            wScan: 0,
            dwFlags: if down { 0 } else { km::KEYEVENTF_KEYUP },
            time: 0,
            dwExtraInfo: 0,
        };
        let sent = unsafe { km::SendInput(1, &input, std::mem::size_of::<km::INPUT>() as i32) };
        if sent != 1 {
            return Err("SendInput failed to inject the key event".to_string());
        }
        Ok(())
    }

    pub fn trusted_key(key: &str, modifiers: &[String], down: bool) -> Result<(), String> {
        let code = key_code(key)?;
        let mods = modifier_codes(modifiers)?;
        if down {
            for modifier in &mods {
                send_key(*modifier, true)?;
            }
            send_key(code, true)
        } else {
            let result = send_key(code, false);
            for modifier in mods.iter().rev() {
                let _ = send_key(*modifier, false);
            }
            result
        }
    }

    pub fn trusted_key_tap(key: &str, modifiers: &[String]) -> Result<(), String> {
        let code = key_code(key)?;
        let mods = modifier_codes(modifiers)?;
        for modifier in &mods {
            send_key(*modifier, true)?;
        }
        send_key(code, true)?;
        std::thread::sleep(Duration::from_millis(12));
        let result = send_key(code, false);
        for modifier in mods.iter().rev() {
            let _ = send_key(*modifier, false);
        }
        result
    }

    pub struct ClipboardBackup {
        text: Option<String>,
    }

    fn powershell(script: &str, stdin_text: Option<&str>) -> Result<String, String> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Windows clipboard needs PowerShell: {error}"))?;
        if let Some(text) = stdin_text {
            if let Some(mut stdin) = child.stdin.take() {
                stdin
                    .write_all(text.as_bytes())
                    .map_err(|error| format!("Windows clipboard write failed: {error}"))?;
            }
        } else {
            drop(child.stdin.take());
        }
        let output = child
            .wait_with_output()
            .map_err(|error| format!("Windows clipboard helper failed: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "Windows clipboard helper failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    pub fn clipboard_backup(_app: Option<&AppHandle>) -> Result<ClipboardBackup, String> {
        let text = powershell(
            "[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); $t=Get-Clipboard -Raw; if ($null -ne $t) { [Console]::Out.Write($t) }",
            None,
        )?;
        Ok(ClipboardBackup {
            text: if text.is_empty() { None } else { Some(text) },
        })
    }

    pub fn clipboard_write_text(_app: Option<&AppHandle>, text: &str) -> Result<(), String> {
        powershell(
            "[Console]::InputEncoding=[Text.UTF8Encoding]::new($false); $t=[Console]::In.ReadToEnd(); Set-Clipboard -Value $t",
            Some(text),
        )?;
        Ok(())
    }

    pub fn clipboard_read_text(app: Option<&AppHandle>) -> Result<Option<String>, String> {
        clipboard_backup(app).map(|backup| backup.text)
    }

    pub fn clipboard_restore(
        app: Option<&AppHandle>,
        backup: &ClipboardBackup,
    ) -> Result<(), String> {
        match &backup.text {
            Some(text) => clipboard_write_text(app, text),
            None => {
                let _ = powershell("Set-Clipboard -Value $null", None);
                Ok(())
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::sync::mpsc;
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSPasteboard, NSPasteboardItem,
        NSPasteboardTypeString,
    };
    use objc2_foundation::{NSArray, NSData, NSError, NSString};
    use objc2_web_kit::{WKSnapshotConfiguration, WKWebView};
    use tauri::AppHandle;
    use tauri::webview::Webview;

    /// Ask WKWebView for a snapshot and convert the returned NSImage to PNG.
    ///
    /// The snapshot is started on the main thread (inside `with_webview`) and
    /// the completion block is delivered by the main run loop; the worker then
    /// waits on the channel, never blocking the UI loop.
    pub fn capture_png(webview: &Webview<tauri::Wry>) -> Result<Vec<u8>, String> {
        let (tx, rx) = mpsc::channel::<Result<Vec<u8>, String>>();
        let sender = tx.clone();
        webview
            .with_webview(move |platform| {
                let result = (|| -> Result<(), String> {
                    let mtm = MainThreadMarker::new()
                        .ok_or_else(|| "WKWebView snapshot must start on the main thread".to_string())?;
                    let pointer = platform.inner() as *const WKWebView;
                    if pointer.is_null() {
                        return Err("the browser pane has no WKWebView handle".to_string());
                    }
                    // SAFETY: `inner()` is wry's live WKWebView, used only on
                    // the main thread for the duration of this call.
                    let view: &WKWebView = unsafe { &*pointer };
                    // SAFETY: WKSnapshotConfiguration::new only touches AppKit
                    // state and we hold a MainThreadMarker.
                    let configuration = unsafe { WKSnapshotConfiguration::new(mtm) };
                    let block_sender = sender.clone();
                    let block: RcBlock<dyn Fn(*mut NSImage, *mut NSError)> =
                        RcBlock::new(move |image, error| {
                            let _ = block_sender.send(snapshot_bytes(image, error));
                        });
                    // SAFETY: live view on the main thread; the completion
                    // handler is copied by WebKit and invoked later on main.
                    unsafe {
                        view.takeSnapshotWithConfiguration_completionHandler(
                            Some(&configuration),
                            &block,
                        );
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    let _ = sender.send(Err(error));
                }
            })
            .map_err(|error| format!("screenshot: {error}"))?;
        match rx.recv_timeout(Duration::from_secs(20)) {
            Ok(outcome) => outcome,
            Err(_) => Err("the page did not produce a screenshot in time".to_string()),
        }
    }

    fn snapshot_bytes(image: *mut NSImage, error: *mut NSError) -> Result<Vec<u8>, String> {
        // SAFETY: WebKit passes borrowed objects valid for the duration of the
        // completion callback; we copy the bytes before returning.
        unsafe {
            if !error.is_null() {
                let error = &*error;
                return Err(format!(
                    "WKWebView snapshot failed: {}",
                    error.localizedDescription()
                ));
            }
            if image.is_null() {
                return Err("WKWebView returned no snapshot image".to_string());
            }
            let image = &*image;
            let tiff = image
                .TIFFRepresentation()
                .ok_or_else(|| "WKWebView snapshot has no bitmap data".to_string())?;
            let rep = NSBitmapImageRep::imageRepWithData(&tiff)
                .ok_or_else(|| "WKWebView snapshot bitmap could not be decoded".to_string())?;
            let properties = objc2_foundation::NSDictionary::<
                objc2_app_kit::NSBitmapImageRepPropertyKey,
                objc2::runtime::AnyObject,
            >::new();
            let png = rep
                .representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
                .ok_or_else(|| "WKWebView snapshot could not be encoded as PNG".to_string())?;
            Ok(png.to_vec())
        }
    }

    fn on_main<T: Send + 'static>(
        app: Option<&AppHandle>,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        if let Some(app) = app {
            let (tx, rx) = mpsc::channel();
            app.run_on_main_thread(move || {
                let _ = tx.send(work());
            })
            .map_err(|error| format!("clipboard main-thread dispatch: {error}"))?;
            rx.recv_timeout(Duration::from_secs(5))
                .map_err(|_| "clipboard main-thread call timed out".to_string())?
        } else {
            work()
        }
    }

    use super::ScreenPoint;

    #[repr(C)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    type CGEventRef = *mut std::ffi::c_void;
    type CGEventSourceRef = *mut std::ffi::c_void;
    type CFTypeRef = *const std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
        fn CGEventCreateMouseEvent(
            source: CGEventSourceRef,
            mouse_type: u32,
            mouse_cursor_position: CGPoint,
            mouse_button: u32,
        ) -> CGEventRef;
        fn CGEventCreateKeyboardEvent(
            source: CGEventSourceRef,
            virtual_key: u16,
            key_down: bool,
        ) -> CGEventRef;
        fn CGEventCreateScrollWheelEvent2(
            source: CGEventSourceRef,
            units: u32,
            wheel_count: u32,
            wheel1: i32,
            wheel2: i32,
            wheel3: i32,
        ) -> CGEventRef;
        fn CGEventSetFlags(event: CGEventRef, flags: u64);
        fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
        fn CGEventPost(tap: u32, event: CGEventRef);
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(value: CFTypeRef);
    }
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> u8;
    }

    const HID_EVENT_TAP: u32 = 0;
    const SOURCE_STATE_HID: i32 = 1;
    const EVENT_MOUSE_MOVED: u32 = 5;
    const EVENT_LEFT_DOWN: u32 = 1;
    const EVENT_LEFT_UP: u32 = 2;
    const EVENT_RIGHT_DOWN: u32 = 3;
    const EVENT_RIGHT_UP: u32 = 4;
    const EVENT_OTHER_DOWN: u32 = 25;
    const EVENT_OTHER_UP: u32 = 26;
    const FIELD_CLICK_STATE: u32 = 1;
    const FLAG_SHIFT: u64 = 0x0002_0000;
    const FLAG_CONTROL: u64 = 0x0004_0000;
    const FLAG_ALT: u64 = 0x0008_0000;
    const FLAG_COMMAND: u64 = 0x0010_0000;

    pub fn trusted_supported() -> bool {
        true
    }

    pub fn trusted_permission_ok() -> bool {
        // SAFETY: ApplicationServices exposes AXIsProcessTrusted as a pure
        // permission query with no arguments.
        unsafe { AXIsProcessTrusted() != 0 }
    }

    fn release(value: *const std::ffi::c_void) {
        if !value.is_null() {
            // SAFETY: balanced retain from CoreGraphics create functions.
            unsafe { CFRelease(value) };
        }
    }

    fn post_mouse(
        event_type: u32,
        point: &ScreenPoint,
        button: u32,
        click_state: Option<i64>,
    ) -> Result<(), String> {
        // SAFETY: CoreGraphics event creation with a valid HID source; the
        // event and source are released after posting.
        unsafe {
            let source = CGEventSourceCreate(SOURCE_STATE_HID);
            if source.is_null() {
                return Err("CGEventSourceCreate returned null".to_string());
            }
            let event = CGEventCreateMouseEvent(
                source,
                event_type,
                CGPoint {
                    x: point.logical_x,
                    y: point.logical_y,
                },
                button,
            );
            if event.is_null() {
                release(source as *const std::ffi::c_void);
                return Err("CGEventCreateMouseEvent returned null".to_string());
            }
            if let Some(state) = click_state {
                CGEventSetIntegerValueField(event, FIELD_CLICK_STATE, state);
            }
            CGEventPost(HID_EVENT_TAP, event);
            release(event as *const std::ffi::c_void);
            release(source as *const std::ffi::c_void);
        }
        Ok(())
    }

    fn button_events(button: &str) -> Result<(u32, u32, u32), String> {
        match button {
            "left" => Ok((0, EVENT_LEFT_DOWN, EVENT_LEFT_UP)),
            "right" => Ok((1, EVENT_RIGHT_DOWN, EVENT_RIGHT_UP)),
            "middle" | "center" => Ok((2, EVENT_OTHER_DOWN, EVENT_OTHER_UP)),
            other => Err(format!("unsupported mouse button {other}")),
        }
    }

    pub fn trusted_move(point: &ScreenPoint) -> Result<(), String> {
        post_mouse(EVENT_MOUSE_MOVED, point, 0, None)
    }

    pub fn trusted_button(point: &ScreenPoint, button: &str, down: bool) -> Result<(), String> {
        let (code, down_type, up_type) = button_events(button)?;
        post_mouse(if down { down_type } else { up_type }, point, code, None)
    }

    pub fn trusted_click(point: &ScreenPoint, button: &str, count: u32) -> Result<(), String> {
        let (code, down_type, up_type) = button_events(button)?;
        trusted_move(point)?;
        std::thread::sleep(Duration::from_millis(15));
        for index in 1..=count.max(1) {
            let state = if count > 1 { Some(index as i64) } else { None };
            post_mouse(down_type, point, code, state)?;
            std::thread::sleep(Duration::from_millis(25));
            post_mouse(up_type, point, code, state)?;
            std::thread::sleep(Duration::from_millis(45));
        }
        Ok(())
    }

    pub fn trusted_scroll(point: &ScreenPoint, dy: f64) -> Result<(), String> {
        trusted_move(point)?;
        // SAFETY: scroll event with one wheel axis, pixel units.
        unsafe {
            let source = CGEventSourceCreate(SOURCE_STATE_HID);
            if source.is_null() {
                return Err("CGEventSourceCreate returned null".to_string());
            }
            let event = CGEventCreateScrollWheelEvent2(
                source,
                0,
                1,
                -(dy.round() as i32),
                0,
                0,
            );
            if event.is_null() {
                release(source as *const std::ffi::c_void);
                return Err("CGEventCreateScrollWheelEvent2 returned null".to_string());
            }
            CGEventPost(HID_EVENT_TAP, event);
            release(event as *const std::ffi::c_void);
            release(source as *const std::ffi::c_void);
        }
        Ok(())
    }

    fn key_code(key: &str) -> Result<u16, String> {
        let lower = key.trim().to_ascii_lowercase();
        let named = match lower.as_str() {
            "a" => Some(0),
            "s" => Some(1),
            "d" => Some(2),
            "f" => Some(3),
            "h" => Some(4),
            "g" => Some(5),
            "z" => Some(6),
            "x" => Some(7),
            "c" => Some(8),
            "v" => Some(9),
            "b" => Some(11),
            "q" => Some(12),
            "w" => Some(13),
            "e" => Some(14),
            "r" => Some(15),
            "y" => Some(16),
            "t" => Some(17),
            "1" => Some(18),
            "2" => Some(19),
            "3" => Some(20),
            "4" => Some(21),
            "6" => Some(22),
            "5" => Some(23),
            "=" => Some(24),
            "9" => Some(25),
            "7" => Some(26),
            "-" => Some(27),
            "8" => Some(28),
            "0" => Some(29),
            "]" => Some(30),
            "o" => Some(31),
            "u" => Some(32),
            "[" => Some(33),
            "i" => Some(34),
            "p" => Some(35),
            "enter" | "return" => Some(36),
            "l" => Some(37),
            "j" => Some(38),
            "'" => Some(39),
            "k" => Some(40),
            ";" => Some(41),
            "\\" => Some(42),
            "," => Some(43),
            "/" => Some(44),
            "n" => Some(45),
            "m" => Some(46),
            "." => Some(47),
            "tab" => Some(48),
            "space" | " " => Some(49),
            "`" => Some(50),
            "backspace" => Some(51),
            "escape" | "esc" => Some(53),
            "meta" | "cmd" | "command" | "super" => Some(55),
            "shift" => Some(56),
            "alt" | "option" => Some(58),
            "control" | "ctrl" => Some(59),
            "delete" | "del" => Some(117),
            "home" => Some(115),
            "end" => Some(119),
            "pageup" => Some(116),
            "pagedown" => Some(121),
            "arrowleft" | "left" => Some(123),
            "arrowright" | "right" => Some(124),
            "arrowdown" | "down" => Some(125),
            "arrowup" | "up" => Some(126),
            _ => None,
        };
        named.ok_or_else(|| format!("unsupported trusted key on macOS: {key}"))
    }

    fn modifier_flags(modifiers: &[String]) -> Result<u64, String> {
        let mut flags = 0u64;
        for modifier in modifiers {
            match modifier.trim().to_ascii_lowercase().as_str() {
                "shift" => flags |= FLAG_SHIFT,
                "control" | "ctrl" => flags |= FLAG_CONTROL,
                "alt" | "option" => flags |= FLAG_ALT,
                "meta" | "cmd" | "command" | "super" => flags |= FLAG_COMMAND,
                _ => return Err(format!("unsupported modifier: {modifier}")),
            }
        }
        Ok(flags)
    }

    fn post_key(key: &str, modifiers: &[String], down: bool) -> Result<(), String> {
        let code = key_code(key)?;
        let flags = modifier_flags(modifiers)?;
        // SAFETY: keyboard event created with a valid HID source and released
        // after posting.
        unsafe {
            let source = CGEventSourceCreate(SOURCE_STATE_HID);
            if source.is_null() {
                return Err("CGEventSourceCreate returned null".to_string());
            }
            let event = CGEventCreateKeyboardEvent(source, code, down);
            if event.is_null() {
                release(source as *const std::ffi::c_void);
                return Err("CGEventCreateKeyboardEvent returned null".to_string());
            }
            if flags != 0 {
                CGEventSetFlags(event, flags);
            }
            CGEventPost(HID_EVENT_TAP, event);
            release(event as *const std::ffi::c_void);
            release(source as *const std::ffi::c_void);
        }
        Ok(())
    }

    pub fn trusted_key(key: &str, modifiers: &[String], down: bool) -> Result<(), String> {
        post_key(key, modifiers, down)
    }

    pub fn trusted_key_tap(key: &str, modifiers: &[String]) -> Result<(), String> {
        post_key(key, modifiers, true)?;
        std::thread::sleep(Duration::from_millis(12));
        post_key(key, modifiers, false)
    }

    #[derive(Clone, Debug, Default)]
    pub struct ClipboardBackup {
        items: Vec<Vec<(String, Vec<u8>)>>,
    }

    fn read_backup() -> Result<ClipboardBackup, String> {
        let pasteboard = NSPasteboard::generalPasteboard();
        let mut items = Vec::new();
        if let Some(list) = pasteboard.pasteboardItems() {
            for index in 0..list.count() {
                let item = list.objectAtIndex(index);
                let types = item.types();
                let mut pairs = Vec::new();
                for type_index in 0..types.count() {
                    let kind = types.objectAtIndex(type_index);
                    if let Some(data) = item.dataForType(&kind) {
                        pairs.push((kind.to_string(), data.to_vec()));
                    }
                }
                if !pairs.is_empty() {
                    items.push(pairs);
                }
            }
        }
        Ok(ClipboardBackup { items })
    }

    pub fn clipboard_backup(app: Option<&AppHandle>) -> Result<ClipboardBackup, String> {
        on_main(app, read_backup)
    }

    pub fn clipboard_read_text(app: Option<&AppHandle>) -> Result<Option<String>, String> {
        on_main(app, || {
            let pasteboard = NSPasteboard::generalPasteboard();
            // SAFETY: AppKit pasteboard type constant.
            let kind = unsafe { NSPasteboardTypeString };
            Ok(pasteboard
                .stringForType(kind)
                .map(|text| text.to_string())
                .filter(|text| !text.is_empty()))
        })
    }

    pub fn clipboard_write_text(app: Option<&AppHandle>, text: &str) -> Result<(), String> {
        let text = text.to_string();
        on_main(app, move || {
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            let value = NSString::from_str(&text);
            // SAFETY: AppKit pasteboard type constant.
            let kind = unsafe { NSPasteboardTypeString };
            if !pasteboard.setString_forType(&value, kind) {
                return Err("NSPasteboard refused to store the clipboard text".to_string());
            }
            Ok(())
        })
    }

    pub fn clipboard_restore(
        app: Option<&AppHandle>,
        backup: &ClipboardBackup,
    ) -> Result<(), String> {
        let items = backup.items.clone();
        on_main(app, move || {
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            if items.is_empty() {
                return Ok(());
            }
            let mut objects = Vec::new();
            for pairs in items {
                let item = NSPasteboardItem::new();
                for (name, bytes) in pairs {
                    let kind = NSString::from_str(&name);
                    let data = NSData::with_bytes(&bytes);
                    if !item.setData_forType(&data, &kind) {
                        return Err(format!("NSPasteboard refused to restore type {name}"));
                    }
                }
                objects.push(ProtocolObject::from_retained(item));
            }
            let array = NSArray::from_retained_slice(&objects);
            if !pasteboard.writeObjects(&array) {
                return Err("NSPasteboard refused to restore the previous items".to_string());
            }
            Ok(())
        })
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::io::Write;
    use std::process::{Command, Stdio};

    use tauri::AppHandle;
    use tauri::webview::Webview;

    use super::ScreenPoint;

    pub fn trusted_supported() -> bool {
        false
    }

    pub fn trusted_permission_ok() -> bool {
        false
    }

    pub fn trusted_move(_point: &ScreenPoint) -> Result<(), String> {
        Err("trusted input is unavailable on Linux".to_string())
    }

    pub fn trusted_button(_point: &ScreenPoint, _button: &str, _down: bool) -> Result<(), String> {
        Err("trusted input is unavailable on Linux".to_string())
    }

    pub fn trusted_click(_point: &ScreenPoint, _button: &str, _count: u32) -> Result<(), String> {
        Err("trusted input is unavailable on Linux".to_string())
    }

    pub fn trusted_scroll(_point: &ScreenPoint, _dy: f64) -> Result<(), String> {
        Err("trusted input is unavailable on Linux".to_string())
    }

    pub fn trusted_key(_key: &str, _modifiers: &[String], _down: bool) -> Result<(), String> {
        Err("trusted input is unavailable on Linux".to_string())
    }

    pub fn trusted_key_tap(_key: &str, _modifiers: &[String]) -> Result<(), String> {
        Err("trusted input is unavailable on Linux".to_string())
    }

    pub fn capture_png(_webview: &Webview<tauri::Wry>) -> Result<Vec<u8>, String> {
        Err("screenshot is unavailable on Linux: the browser pane is embedded as an iframe there and has no native view to rasterise (macOS uses WKWebView snapshot, Windows uses WebView2 CapturePreview)".to_string())
    }

    fn has_command(name: &str) -> bool {
        let Some(paths) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&paths).any(|dir| dir.join(name).is_file())
    }

    #[derive(Clone, Copy)]
    enum Backend {
        Wl,
        Xclip,
        Xsel,
    }

    fn backend() -> Result<Backend, String> {
        if has_command("wl-copy") && has_command("wl-paste") {
            Ok(Backend::Wl)
        } else if has_command("xclip") {
            Ok(Backend::Xclip)
        } else if has_command("xsel") {
            Ok(Backend::Xsel)
        } else {
            Err("Linux clipboard requires wl-clipboard (wl-copy/wl-paste), xclip or xsel".to_string())
        }
    }

    fn run(cmd: &str, args: &[&str], input: Option<&str>) -> Result<String, String> {
        let mut child = Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("{cmd}: {error}"))?;
        if let Some(text) = input
            && let Some(mut stdin) = child.stdin.take()
        {
            stdin
                .write_all(text.as_bytes())
                .map_err(|error| format!("{cmd}: {error}"))?;
        } else {
            drop(child.stdin.take());
        }
        let output = child
            .wait_with_output()
            .map_err(|error| format!("{cmd}: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "{cmd} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn read_text() -> Result<Option<String>, String> {
        let text = match backend()? {
            Backend::Wl => run("wl-paste", &["--no-newline"], None)?,
            Backend::Xclip => run("xclip", &["-selection", "clipboard", "-o"], None)?,
            Backend::Xsel => run("xsel", &["--clipboard", "--output"], None)?,
        };
        Ok(if text.is_empty() { None } else { Some(text) })
    }

    fn write_text(text: &str) -> Result<(), String> {
        match backend()? {
            Backend::Wl => run("wl-copy", &[], Some(text)).map(|_| ()),
            Backend::Xclip => run("xclip", &["-selection", "clipboard", "-i"], Some(text)).map(|_| ()),
            Backend::Xsel => run("xsel", &["--clipboard", "--input"], Some(text)).map(|_| ()),
        }
    }

    pub struct ClipboardBackup {
        text: Option<String>,
    }

    pub fn clipboard_backup(_app: Option<&AppHandle>) -> Result<ClipboardBackup, String> {
        Ok(ClipboardBackup { text: read_text()? })
    }

    pub fn clipboard_read_text(_app: Option<&AppHandle>) -> Result<Option<String>, String> {
        read_text()
    }

    pub fn clipboard_write_text(_app: Option<&AppHandle>, text: &str) -> Result<(), String> {
        write_text(text)
    }

    pub fn clipboard_restore(
        _app: Option<&AppHandle>,
        backup: &ClipboardBackup,
    ) -> Result<(), String> {
        match &backup.text {
            Some(text) => write_text(text),
            None => write_text(""),
        }
    }
}

#[cfg(test)]
#[path = "superbot/browser/browser_guard_tests.rs"]
mod browser_guard_tests;

#[cfg(test)]
mod placement_tests {
    use super::*;

    #[test]
    fn a_silent_page_says_which_kind_of_silence_it_was() {
        // A view that was torn down: nothing can answer, whatever the URL says.
        let gone = silence_reason(Some(false), Some("https://example.com/"), "https://example.com/");
        assert!(gone.contains("no longer attached"), "{gone}");

        // A page that never finished loading never ran the runtime.
        let loading = silence_reason(Some(true), None, "https://example.com/");
        assert!(loading.contains("has not finished loading yet"), "{loading}");

        // Finished, then navigated: the new document's runtime is not there
        // yet, and calling that a broken channel would look for the wrong bug.
        let moved = silence_reason(Some(true), Some("https://example.com/"), "https://example.com/next");
        assert!(moved.contains("the last load that finished was"), "{moved}");
        assert!(!moved.contains("channel is broken"), "{moved}");

        // A platform that cannot tell: never claim the view is gone.
        let unknown = silence_reason(None, Some("https://example.com/"), "https://example.com/");
        assert!(unknown.contains("channel is broken"), "{unknown}");

        // The reported macOS failure: loaded, and still nothing came back.
        let broken = silence_reason(Some(true), Some("https://example.com/"), "https://example.com/");
        assert!(broken.contains("channel is broken"), "{broken}");
    }

    #[test]
    fn fragment_only_navigation_never_waits_for_a_new_document_commit() {
        assert!(is_fragment_only_navigation(
            "https://example.test/page",
            "https://example.test/page#section"
        ));
        assert!(is_fragment_only_navigation(
            "https://example.test/page#one",
            "https://example.test/page#two"
        ));
        assert!(is_fragment_only_navigation(
            "https://example.test/page?q=1#one",
            "https://example.test/page?q=1"
        ));
        // Same URL is a reload; a different path/query/host is a new document.
        assert!(!is_fragment_only_navigation(
            "https://example.test/page#one",
            "https://example.test/page#one"
        ));
        assert!(!is_fragment_only_navigation(
            "https://example.test/page",
            "https://example.test/page?q=2#section"
        ));
        assert!(!is_fragment_only_navigation(
            "https://example.test/page",
            "https://example.test/other#section"
        ));
        assert!(!is_fragment_only_navigation(
            "https://example.test/page",
            "https://other.test/page#section"
        ));
        assert!(!is_fragment_only_navigation("not a url", "https://example.test/page#x"));
    }

    #[test]
    fn pending_navigation_wait_is_bounded_and_clears_on_commit_or_finish() {
        let browser = Browser::new();
        let make_tab = |id: &str| Tab {
            id: id.to_string(),
            label: format!("anvil-browser-{id}"),
            token: format!("token-{id}"),
            webview: None,
            pending_url: None,
            last_load: None,
            navigation_generation: 0,
            committed_generation: 0,
            finished_generation: 0,
            url: "https://example.test/old".to_string(),
            title: "Old".to_string(),
            profile: BrowserProfile::Shared,
            placed: None,
            #[cfg(target_os = "macos")]
            views: None,
        };
        {
            let mut table = browser.tabs.lock().expect("tabs");
            let mut tab = make_tab("t1");
            tab.note_navigation_requested(false);
            table.tabs.push(tab);
            table.tabs.push(make_tab("t2"));
            table.active = Some("t1".to_string());
        }
        assert!(browser.navigation_is_pending("t1"));
        assert!(!browser.navigation_is_pending("t2"));
        let started = Instant::now();
        assert!(
            !browser.wait_for_pending_navigation("t1", Duration::from_millis(40)),
            "an uncommitted navigation must time out instead of reporting the old page ready"
        );
        assert!(started.elapsed() >= Duration::from_millis(30));
        assert!(started.elapsed() < Duration::from_secs(1));

        // The new document committing satisfies the wait immediately.
        browser.note_navigation_committed("t1");
        assert!(!browser.navigation_is_pending("t1"));
        assert!(browser.wait_for_pending_navigation("t1", Duration::from_millis(10)));

        // A finished load also clears a pending navigation even if no commit
        // event was observed (for example a platform that only reports finish).
        {
            let mut table = browser.tabs.lock().expect("tabs");
            table.tabs[0].note_navigation_requested(false);
        }
        assert!(browser.navigation_is_pending("t1"));
        browser.note_loaded("t1", "https://example.test/new".to_string());
        assert!(!browser.navigation_is_pending("t1"));
        assert!(browser.wait_for_pending_navigation("t1", Duration::from_millis(10)));

        // A fragment-only navigation is current-document work: it commits at
        // request time and never stalls the wait.
        {
            let mut table = browser.tabs.lock().expect("tabs");
            table.tabs[1].note_navigation_requested(true);
        }
        assert!(!browser.navigation_is_pending("t2"));
        assert!(browser.wait_for_pending_navigation("t2", Duration::from_millis(10)));

        // A vanished tab fails the bounded wait instead of hanging.
        assert!(!browser.wait_for_pending_navigation("missing", Duration::from_millis(10)));
    }

    #[test]
    fn page_unload_report_marks_a_navigation_pending_until_the_new_document_commits() {
        let browser = Browser::new();
        let make_tab = |id: &str, token: &str| Tab {
            id: id.to_string(),
            label: format!("anvil-browser-{id}"),
            token: token.to_string(),
            webview: None,
            pending_url: None,
            last_load: None,
            navigation_generation: 0,
            committed_generation: 0,
            finished_generation: 0,
            url: "https://example.test/news".to_string(),
            title: "News".to_string(),
            profile: BrowserProfile::Shared,
            placed: None,
            #[cfg(target_os = "macos")]
            views: None,
        };
        {
            let mut table = browser.tabs.lock().expect("tabs");
            table.tabs.push(make_tab("t1", "token-a"));
            table.active = Some("t1".to_string());
        }
        assert!(!browser.navigation_is_pending("t1"));
        browser
            .settle_from_webview(
                "anvil-browser-t1",
                &json!({ "type": "navigating", "tab": "t1", "token": "token-a" }),
            )
            .expect("navigating report");
        assert!(
            browser.navigation_is_pending("t1"),
            "a page unload report must hold observations until the new document commits"
        );
        assert!(!browser.wait_for_pending_navigation("t1", Duration::from_millis(30)));
        browser.note_navigation_committed("t1");
        assert!(!browser.navigation_is_pending("t1"));
        assert!(browser.wait_for_pending_navigation("t1", Duration::from_millis(10)));
    }

    #[test]
    fn the_page_runtime_answers_over_the_app_channel_first() {
        let script = page_runtime("t1", "secret-token", 57121);
        // Tauri's IPC is a message handler, so an `https` page can use it.
        // WebKit refuses the loopback POST from an https document (mixed
        // content) — the macOS-only timeout this exists for.
        assert!(
            script.contains("__TAURI_INTERNALS__"),
            "the page must try the app channel"
        );
        assert!(
            script.contains("browser_page_reply"),
            "the page must answer on the command the pane's capability grants"
        );
        assert!(
            script.contains("location.protocol === 'https:'"),
            "an https page must not be asked to POST to loopback"
        );
        assert!(script.contains("/result"), "the fallback must stay");
        // A rebuilt pane changes the port; the page takes the new one with it.
        assert!(script.contains("window.__anvilBrowser.setPort(57121)"));
        assert!(script.contains("run: function (id, method, params, currentPort)"));
        // Every reply names its tab and carries the per-tab token so one page
        // cannot answer another tab's command.
        assert!(script.contains("var tabId = \"t1\""));
        assert!(script.contains("var token = \"secret-token\""));
        assert!(script.contains("payload.tab = tabId"));
        assert!(script.contains("payload.token = token"));
        assert!(script.contains("type: 'state'"));
        assert!(
            script.contains("window.addEventListener('pagehide', reportNavigating)"),
            "a page must report its unload so the host waits for the new document"
        );
        assert!(script.contains("post({ type: 'navigating' })"));
    }

    #[test]
    fn a_new_blank_tab_parses_as_about_blank() {
        let parsed = parse_url("about:blank").expect("about:blank");
        assert_eq!(parsed.as_str(), "about:blank");
        assert_eq!(parse_url("").expect("empty").as_str(), "about:blank");
        assert_eq!(
            parse_url("example.com/path").expect("host").as_str(),
            "https://example.com/path"
        );
    }

    #[test]
    fn a_wait_is_clamped_to_five_seconds() {
        assert_eq!(wait_ms(&serde_json::json!({})), 500);
        assert_eq!(wait_ms(&serde_json::json!({ "ms": 1200 })), 1200);
        assert_eq!(wait_ms(&serde_json::json!({ "ms": 999_999 })), 5000);
        assert_eq!(wait_ms(&serde_json::json!({ "ms": "bad" })), 500);
    }

    #[test]
    fn tab_tokens_are_unique_and_tabs_start_empty() {
        let browser = Browser::new();
        let first = new_token();
        let second = new_token();
        assert_ne!(first, second);
        assert!(first.len() >= 32);
        let payload = browser.tabs_payload();
        assert_eq!(payload["activeId"], Value::Null);
        assert_eq!(payload["tabs"].as_array().map(Vec::len), Some(0));
        assert_eq!(payload["open"], false);
        assert!(!browser.is_open());
        assert!(browser.active_tab_id().is_none());
    }

    #[test]
    fn a_page_cannot_answer_another_tabs_command() {
        let browser = Browser::new();
        let make_tab = |id: &str, label: &str, token: &str| Tab {
            id: id.to_string(),
            label: label.to_string(),
            token: token.to_string(),
            webview: None,
            pending_url: None,
            last_load: None,
            navigation_generation: 0,
            committed_generation: 0,
            finished_generation: 0,
            url: "https://example.com/".to_string(),
            title: "Example".to_string(),
            profile: BrowserProfile::Shared,
            placed: None,
            #[cfg(target_os = "macos")]
            views: None,
        };
        {
            let mut table = browser.tabs.lock().expect("tabs");
            table.tabs.push(make_tab("t1", "anvil-browser-t1", "token-a"));
            table.tabs.push(make_tab("t2", "anvil-browser-t2", "token-b"));
            table.active = Some("t1".to_string());
        }
        let (tx, rx) = channel();
        browser
            .pending_replies
            .lock()
            .expect("pending")
            .insert(("t1".to_string(), 7), tx);
        // Wrong token over the loopback channel is ignored.
        browser.settle_value(&serde_json::json!({
            "tab": "t1", "token": "token-b", "id": 7, "ok": true, "value": "spoofed"
        }));
        assert!(rx.recv_timeout(Duration::from_millis(20)).is_err());
        // The right token from the wrong webview is refused too.
        assert!(
            browser
                .settle_from_webview(
                    "anvil-browser-t2",
                    &serde_json::json!({
                        "tab": "t1", "token": "token-a", "id": 7, "ok": true, "value": "spoofed"
                    }),
                )
                .is_err()
        );
        // The owning tab's reply completes the command.
        browser
            .settle_from_webview(
                "anvil-browser-t1",
                &serde_json::json!({
                    "tab": "t1", "token": "token-a", "id": 7, "ok": true, "value": "ok"
                }),
            )
            .expect("settle");
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(100))
                .expect("reply")
                .expect("ok")
                .value,
            Value::String("ok".to_string())
        );
        // In-page state reports update the tab metadata without touching a
        // pending command.
        browser.settle_from_webview(
            "anvil-browser-t1",
            &serde_json::json!({
                "type": "state", "tab": "t1", "token": "token-a",
                "url": "https://example.com/next", "title": "Next"
            }),
        )
        .expect("state");
        let tab = browser.tab_by_id("t1").expect("tab");
        assert_eq!(tab.url, "https://example.com/next");
        assert_eq!(tab.title, "Next");
    }

    #[test]
    fn a_written_page_is_opened_as_a_file_url() {
        // Windows canonicalizes to `\\?\D:\…`; a URL built from that prefix
        // is not one a webview loads (`file:///?/D:/…`), so the prefix is
        // stripped before the URL is built.
        #[cfg(windows)]
        {
            let url = local_url(std::path::Path::new(r"\\?\D:\work\report.html")).expect("url");
            assert_eq!(url, "file:///D:/work/report.html");
        }
        #[cfg(not(windows))]
        {
            let url = local_url(std::path::Path::new("/tmp/report.html")).expect("url");
            assert_eq!(url, "file:///tmp/report.html");
        }
    }

    #[test]
    fn a_missing_file_is_a_reason_not_a_blank_page() {
        let error = file_url("anvil-no-such-file-9f13.html").expect_err("missing");
        assert!(error.starts_with("open "), "{error}");
        assert!(file_url("   ").is_err());
    }

    #[test]
    fn a_file_url_survives_the_pane_url_parser() {
        // `open` parses everything it is asked for; a `file://` URL must not be
        // turned into `https://file:///…`.
        let parsed = parse_url("file:///D:/work/report.html").expect("parse");
        assert_eq!(parsed.scheme(), "file");
    }

    #[test]
    fn a_visible_pane_is_placed_where_it_is() {
        assert_eq!(
            placement(540.0, 120.0, 420.0, 600.0),
            (540.0, 120.0, 420.0, 600.0)
        );
    }

    #[test]
    fn a_hidden_pane_is_parked_off_screen_rather_than_hidden() {
        // Hiding the view would drop focus and stop media; parking keeps the
        // page exactly as it was.
        assert_eq!(
            placement(0.0, 0.0, 0.0, 0.0),
            (-20_000.0, -20_000.0, 1.0, 1.0)
        );
        // A sliver (a pane mid-collapse) counts as hidden.
        assert_eq!(
            placement(10.0, 10.0, 1.0, 400.0),
            (-20_000.0, -20_000.0, 1.0, 1.0)
        );
    }

    #[test]
    fn structured_errors_default_to_not_delivered_and_safe() {
        let error = BrowserError::new("target_not_found", "nothing matches");
        assert_eq!(error.delivered, "not_delivered");
        assert_eq!(error.retry, "safe");
        let value = error.to_json();
        assert_eq!(value["code"], "target_not_found");
        assert_eq!(value["disposition"]["delivered"], "not_delivered");
        assert_eq!(value["disposition"]["retry"], "safe");

        let maybe = BrowserError::maybe_delivered("timeout", "no answer");
        assert_eq!(maybe.delivered, "maybe_delivered");
        assert_eq!(maybe.retry, "unsafe");

        let with_state = error.with_post_state(Some(serde_json::json!({
            "url": "https://example.com/", "title": "Example"
        })));
        assert_eq!(with_state.to_json()["post_state"]["title"], "Example");
    }

    #[test]
    fn page_errors_keep_their_code_disposition_and_post_state() {
        let error = BrowserError::from_page_error(&serde_json::json!({
            "code": "stale_ref",
            "message": "ref @9 is stale",
            "disposition": { "delivered": "not_delivered", "retry": "safe" },
            "post_state": { "url": "https://example.com/", "title": "Example" }
        }));
        assert_eq!(error.code, "stale_ref");
        assert_eq!(error.delivered, "not_delivered");
        assert_eq!(error.retry, "safe");
        assert_eq!(error.post_state.expect("post state")["url"], "https://example.com/");
    }

    #[test]
    fn timeout_disposition_depends_on_whether_input_may_have_landed() {
        assert!(is_mutating_method("click"));
        assert!(is_mutating_method("drag"));
        assert!(is_mutating_method("paste"));
        assert!(!is_mutating_method("snapshot"));
        assert!(!is_mutating_method("metrics"));
        assert_eq!(
            timeout_disposition("click", &serde_json::json!({})),
            ("maybe_delivered", "unsafe")
        );
        assert_eq!(
            timeout_disposition("snapshot", &serde_json::json!({})),
            ("not_delivered", "safe")
        );
        assert_eq!(
            timeout_disposition("evaluate", &serde_json::json!({"readOnly": true})),
            ("not_delivered", "safe")
        );
        assert_eq!(
            timeout_disposition("evaluate", &serde_json::json!({})),
            ("maybe_delivered", "unsafe")
        );
    }

    #[test]
    fn host_wait_time_extends_for_long_timeouts_and_drags() {
        assert_eq!(
            timeout_for("click", &serde_json::json!({})),
            Duration::from_secs(15)
        );
        assert!(
            timeout_for("waitFor", &serde_json::json!({"timeoutMs": 60_000}))
                >= Duration::from_millis(62_500)
        );
        assert!(
            timeout_for("drag", &serde_json::json!({"durationMs": 4000, "holdMs": 1000}))
                == Duration::from_secs(15)
        );
        assert!(
            timeout_for("drag", &serde_json::json!({"durationMs": 16_000, "holdMs": 1000}))
                >= Duration::from_millis(20_000)
        );
        assert_eq!(
            timeout_for("waitForFunction", &serde_json::json!({"timeoutMs": 3000})),
            Duration::from_secs(15)
        );
    }

    #[test]
    fn wait_helpers_match_urls_and_json_truthiness() {
        assert!(url_matches("https://example.com/a", "example.com"));
        assert!(url_matches("https://example.com/a", "https://example.com/a"));
        assert!(!url_matches("https://example.com/a", "=https://example.com"));
        assert!(url_matches("https://example.com/a", "=https://example.com/a"));
        assert!(json_truthy(&serde_json::json!(true)));
        assert!(json_truthy(&serde_json::json!(1)));
        assert!(json_truthy(&serde_json::json!([1])));
        assert!(json_truthy(&serde_json::json!({"a": 1})));
        assert!(!json_truthy(&serde_json::json!(false)));
        assert!(!json_truthy(&serde_json::json!(0)));
        assert!(!json_truthy(&serde_json::json!("")));
        assert!(!json_truthy(&Value::Null));
    }

    #[test]
    fn page_runtime_has_ref_resolution_async_actions_and_redaction() {
        let script = page_runtime("t1", "secret-token", 57121);
        // Async run awaits and posts once.
        assert!(script.contains("function handle(method, params)"));
        assert!(script.contains("Promise.resolve(result).then"));
        assert!(script.contains("replySuccess(id, value)"));
        // Stable ref map and structured target errors.
        assert!(script.contains("var refMap = new Map()"));
        assert!(script.contains("function normalizeRef(value)"));
        assert!(script.contains("function lookupRef(refValue)"));
        assert!(script.contains("stale_ref"));
        assert!(script.contains("target_not_found"));
        assert!(script.contains("function buildSnapshot(limit, includeBounds)"));
        assert!(script.contains("refMap.clear()"));
        // Pointer sequence fires both pointer* and mouse* events.
        assert!(script.contains("firePointer(downEl, 'pointerdown'"));
        assert!(script.contains("fireMouse(downEl, 'mousedown'"));
        assert!(script.contains("firePointer(moveEl, 'pointermove'"));
        assert!(script.contains("fireMouse(moveEl, 'mousemove'"));
        // Password values are masked in snapshots.
        assert!(script.contains("function isPasswordField(el)"));
        assert!(script.contains("'••••'"));
        // waitFor/evaluate/readOnly surfaces.
        assert!(script.contains("function probeWait(params)"));
        assert!(script.contains("function buildEvaluation(params)"));
        assert!(script.contains("checkReadonlySource(source)"));
        assert!(script.contains("readonly_violation"));
        assert!(script.contains("snapshotOverlay"));
        assert!(script.contains("data-anvil-ui"));
        // Cross-origin / closed shadow / canvas are reported as unsupported
        // placeholders rather than fabricated elements.
        assert!(script.contains("cross-origin-iframe"));
        assert!(script.contains("canvas-content-not-readable"));
        assert!(script.contains("closed-shadow-or-empty-custom-element"));
    }

    #[test]
    fn screenshot_format_and_css_to_pixel_helpers() {
        assert_eq!(
            screenshot_format(&serde_json::json!({})).expect("png"),
            "png"
        );
        assert_eq!(
            screenshot_format(&serde_json::json!({"path": "shot.JPG"})).expect("jpeg"),
            "jpeg"
        );
        assert_eq!(
            screenshot_format(&serde_json::json!({"format": "jpeg"})).expect("jpeg"),
            "jpeg"
        );
        assert!(screenshot_format(&serde_json::json!({"format": "webp"})).is_err());
        let clamped = clamp_css_rect(10.0, 20.0, 200.0, 300.0, 100.0, 150.0).expect("clip");
        assert_eq!(clamped, (10.0, 20.0, 90.0, 130.0));
        assert!(clamp_css_rect(200.0, 0.0, 10.0, 10.0, 100.0, 150.0).is_none());
        // 2x Retina capture: 10,20 50x40 CSS becomes 20,40 100x80 pixels.
        assert_eq!(
            px_rect((10.0, 20.0, 50.0, 40.0), 2.0, 2.0, 800, 600),
            Some((20, 40, 100, 80))
        );
        assert!(
            shot_path_for(None, "jpeg")
                .extension()
                .and_then(|e| e.to_str())
                == Some("jpg")
        );
    }

    #[test]
    fn base64_helpers_roundtrip_binary_and_reject_bad_input() {
        assert_eq!(base64_encode(b"Hello"), "SGVsbG8=");
        assert_eq!(base64_encode(b"Hi"), "SGk=");
        assert_eq!(base64_decode("SGVsbG8=").expect("decode"), b"Hello");
        let bytes: Vec<u8> = (0..=255u8).collect();
        let encoded = base64_encode(&bytes);
        assert_eq!(base64_decode(&encoded).expect("roundtrip"), bytes);
        assert!(base64_decode("!!!").is_err());
        assert!(base64_decode("A").is_err());
    }

    #[test]
    fn upload_staging_reads_files_and_enforces_size_limits() {
        let dir = std::env::temp_dir().join(format!("anvil-stage-{}", new_token()));
        std::fs::create_dir_all(&dir).expect("tmp dir");
        let one = dir.join("note.txt");
        let two = dir.join("data.bin");
        std::fs::write(&one, b"hello upload").expect("write one");
        std::fs::write(&two, [0u8, 1, 2, 255]).expect("write two");
        let staged = stage_files(
            &json!({ "files": [one.to_string_lossy(), two.to_string_lossy()] }),
            MAX_UPLOAD_FILE_BYTES,
            MAX_UPLOAD_TOTAL_BYTES,
        )
        .expect("stage");
        assert_eq!(staged["count"], 2);
        assert_eq!(staged["files"][0]["name"], "note.txt");
        assert_eq!(staged["files"][0]["mime"], "text/plain");
        let decoded = base64_decode(staged["files"][0]["data"].as_str().expect("data")).expect("decode");
        assert_eq!(decoded, b"hello upload");
        let binary = base64_decode(staged["files"][1]["data"].as_str().expect("data")).expect("decode");
        assert_eq!(binary, vec![0u8, 1, 2, 255]);
        assert!(!staged.to_string().contains("hello upload"));
        // A file over the configured per-file limit is a parameter error.
        let too_big = stage_files(&json!({ "files": [one.to_string_lossy()] }), 3, 1000)
            .expect_err("too big");
        assert_eq!(too_big.code, "param_error");
        assert_eq!(too_big.delivered, "not_delivered");
        // A total-size ceiling is enforced across files.
        let total_big = stage_files(
            &json!({ "files": [one.to_string_lossy(), two.to_string_lossy()] }),
            100,
            8,
        )
        .expect_err("total too big");
        assert_eq!(total_big.code, "param_error");
        // Missing files and relative paths are structured failures.
        let missing = stage_files(
            &json!({ "files": [dir.join("nope.txt").to_string_lossy()] }),
            MAX_UPLOAD_FILE_BYTES,
            MAX_UPLOAD_TOTAL_BYTES,
        )
        .expect_err("missing");
        assert_eq!(missing.code, "file_read_failed");
        let relative = stage_files(&json!({ "files": ["relative.txt"] }), 100, 100)
            .expect_err("relative");
        assert_eq!(relative.code, "param_error");
        let empty = stage_files(&json!({ "files": [] }), 100, 100).expect_err("empty");
        assert_eq!(empty.code, "param_error");
        assert_eq!(empty.retry, "safe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_filenames_are_sanitized_and_paths_stay_in_dir() {
        assert_eq!(sanitize_download_filename("../../evil.txt"), "evil.txt");
        assert_eq!(sanitize_download_filename("C:\\Windows\\file.txt"), "file.txt");
        assert_eq!(sanitize_download_filename("a/b/.."), "download");
        assert_eq!(sanitize_download_filename(".."), "download");
        assert_eq!(sanitize_download_filename("bad<>:\"|?*name.txt"), "bad_______name.txt");
        assert_eq!(sanitize_download_filename("CON"), "_CON");
        assert!(sanitize_download_filename(&"x".repeat(400)).len() <= 180);
        let dir = std::env::temp_dir().join(format!("anvil-dl-{}", new_token()));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join("file.txt"), b"one").expect("write");
        let unique = unique_download_path(&dir, "file.txt");
        assert_eq!(unique.file_name().and_then(|n| n.to_str()), Some("file-1.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_records_decode_base64_write_files_and_clear() {
        let browser = Browser::new();
        let dir = std::env::temp_dir().join(format!("anvil-dl-state-{}", new_token()));
        std::fs::create_dir_all(&dir).expect("dir");
        let canonical_dir = dir.canonicalize().expect("canonical dir");
        let set = browser
            .set_download_dir(&json!({ "dir": dir.to_string_lossy() }))
            .expect("set dir");
        assert_eq!(set.value["dir"], plain_path(&canonical_dir).display().to_string());
        browser
            .handle_download_message(
                "t1",
                &json!({
                    "type": "download",
                    "ok": true,
                    "filename": "../../fixture.txt",
                    "url": "http://127.0.0.1/download",
                    "mime": "text/plain",
                    "source": "click",
                    "transferId": "dl-test-1",
                    "data": base64_encode(b"downloaded bytes"),
                }),
            );
        // The same transfer arriving on the second channel is ignored.
        browser.handle_download_message(
            "t1",
            &json!({
                "type": "download",
                "ok": true,
                "filename": "../../fixture.txt",
                "url": "http://127.0.0.1/download",
                "mime": "text/plain",
                "source": "click",
                "transferId": "dl-test-1",
                "data": base64_encode(b"downloaded bytes"),
            }),
        );
        let listed = browser.downloads(&json!({})).expect("list");
        let records = listed.value["downloads"].as_array().expect("array");
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record["filename"], "fixture.txt");
        assert_eq!(record["bytes"], 16);
        assert_eq!(record["tabId"], "t1");
        let path = record["path"].as_str().expect("path");
        assert!(path.starts_with(&plain_path(&canonical_dir).display().to_string()));
        assert!(!path.contains(".."));
        assert_eq!(std::fs::read(path).expect("read"), b"downloaded bytes");
        let waited = browser
            .wait_for_download(&json!({ "pathContains": "fixture", "count": 1, "timeoutMs": 500 }))
            .expect("wait");
        assert_eq!(waited.value["matched"], true);
        assert_eq!(waited.value["paths"].as_array().map(Vec::len), Some(1));
        // Bad base64 is recorded in errors instead of inventing a file.
        browser.handle_download_message(
            "t1",
            &json!({
                "type": "download",
                "ok": true,
                "filename": "broken.bin",
                "url": "http://127.0.0.1/broken",
                "data": "not base64!!!",
            }),
        );
        let errors = browser.downloads(&json!({})).expect("list").value["errors"].clone();
        assert_eq!(errors.as_array().map(Vec::len), Some(1));
        // Download size limit is a structured failure.
        let too_big = vec![0u8; MAX_DOWNLOAD_BYTES + 1];
        let too_big_error = browser
            .save_download_bytes("t1", "big.bin", "http://127.0.0.1/big", "", "click", &too_big, None)
            .expect_err("too big");
        assert_eq!(too_big_error.code, "download_too_large");
        assert_eq!(too_big_error.delivered, "not_delivered");
        // clear:true returns the current records and resets the log.
        let cleared = browser.downloads(&json!({ "clear": true })).expect("clear");
        assert_eq!(cleared.value["count"], 1);
        let after = browser.downloads(&json!({})).expect("list after");
        assert_eq!(after.value["count"], 0);
        let timeout = browser
            .wait_for_download(&json!({ "timeoutMs": 60, "intervalMs": 10 }))
            .expect_err("timeout");
        assert_eq!(timeout.code, "timeout");
        assert_eq!(timeout.delivered, "not_delivered");
        assert_eq!(timeout.retry, "safe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dialog_upload_download_cookie_and_storage_runtime_snippets_exist() {
        let script = page_runtime("t1", "secret-token", 57121);
        for needle in [
            "nativeDialogs",
            "window.alert = function",
            "window.confirm = function",
            "window.prompt = function",
            "setDialogPolicy",
            "dialogOneShot",
            "function recordDialog",
            "dialogLog",
            "DataTransfer",
            "setInputFiles",
            "dropFiles",
            "dispatchDropFiles",
            "wrong_input_type",
            "MAX_TRANSFER_BYTES",
            "type: 'download'",
            "postDownloadError",
            "fetchDownloadBytes",
            "filenameFromUrl",
            "authorization_required",
            "origin_not_allowed",
            "document.cookie",
            "localStorage",
            "sessionStorage",
            "storage_unavailable",
            "base64ToBytes",
            "bytesToBase64",
        ] {
            assert!(script.contains(needle), "runtime is missing {needle}");
        }
        // Default policy does not hijack native dialogs.
        assert!(script.contains("auto: false"));
    }

    #[test]
    fn browser_runtime_fill_does_not_shadow_set_value_helper() {
        let script = page_runtime("t1", "secret-token", 57121);
        // The outer fill helper must stay callable; a local `var setValue` in
        // handle() hoists over it and breaks every fill with
        // "setValue is not a function" (BROWSER-04).
        assert!(script.contains("function setValue(el, value)"));
        assert!(!script.contains("var setValue"));
        assert!(script.contains("setValue(field.el, text)"));
        assert!(script.contains("var storedValue;"));
        assert!(script.contains("store.setItem(setKey, storedValue)"));
        // scripts/browser-runtime-check.mjs executes the real fill/storage
        // paths in a minimal Node DOM stub for regression coverage.
    }

    #[test]
    fn browser_runtime_dialog_policy_prefers_one_shot_over_auto() {
        let script = page_runtime("t1", "secret-token", 57121);
        // A one-shot `dialog {action, once:true}` must be consumed before an
        // active auto policy, otherwise dismiss/accept overrides are ignored
        // and the one-shot is never cleared (BROWSER-06).
        let function_start = script
            .find("function currentDialogPolicy()")
            .expect("currentDialogPolicy missing");
        let policy_body = &script[function_start..];
        let one_shot = policy_body
            .find("if (dialogOneShot)")
            .expect("one-shot branch missing");
        let auto = policy_body
            .find("if (dialogPolicy.auto)")
            .expect("auto policy branch missing");
        assert!(
            one_shot < auto,
            "one-shot dialog policy must take precedence over auto policy"
        );
        // scripts/browser-runtime-check.mjs executes auto/one-shot/native
        // precedence paths in a minimal Node DOM stub for regression coverage.
    }

    #[test]
    fn browser_runtime_redacts_password_and_excludes_agent_overlays_from_text() {
        let script = page_runtime("t1", "secret-token", 57121);
        assert!(script.contains("function isPasswordField(el)"));
        // Password fill overlay labels never include the typed characters.
        assert!(script.contains(
            "var fillLabel = isPasswordField(field.el) ? '输入密码' : '输入「' + clip(text, 20) + '」';"
        ));
        // Password targets never read `el.value` in describe/shortOf/ariaName.
        assert!(script.contains("if (isPasswordField(el)) return tag;"));
        let short_start = script
            .find("function shortOf(el)")
            .expect("shortOf missing");
        let short_end = script[short_start..]
            .find("function actWithHint")
            .expect("actWithHint missing")
            + short_start;
        let short_body = &script[short_start..short_end];
        let short_guard = short_body
            .find("if (isPasswordField(el))")
            .expect("shortOf password guard missing");
        let short_value = short_body
            .find("el.value")
            .expect("shortOf fallback value read missing");
        assert!(short_guard < short_value, "shortOf must guard password before el.value");
        assert!(short_body.contains("return cleanSafe ? clip(cleanSafe, 16) : '密码框';"));

        let aria_start = script
            .find("function ariaName(el)")
            .expect("ariaName missing");
        let aria_end = script[aria_start..]
            .find("function valueOf(el)")
            .expect("valueOf missing")
            + aria_start;
        let aria_body = &script[aria_start..aria_end];
        let aria_guard = aria_body
            .find("if (isPasswordField(el))")
            .expect("ariaName password guard missing");
        let aria_value = aria_body
            .find("el.value")
            .expect("ariaName submit value read missing");
        assert!(aria_guard < aria_value, "ariaName must guard password before el.value");

        // textSummary and text() share a visible-text helper that skips every
        // agent-owned overlay subtree via data-anvil-ui or overlay ids.
        assert!(script.contains("function isAnvilUiElement(el)"));
        assert!(script.contains("el.hasAttribute('data-anvil-ui')"));
        assert!(script.contains("if (isSkippedTag(el) || isAnvilUiElement(el)) return;"));
        assert!(script.contains("function collectVisibleText(root, limit)"));
        assert!(script.contains("collectVisibleText(body, 400)"));
        assert!(script.contains("collectVisibleText(document.body, 30000)"));
        // Direct browser.text supports an optional selector scoped to one root.
        assert!(script.contains("if (params.selector) {"));
        assert!(script.contains("resolveTarget({ selector: params.selector }, true)"));
        assert!(script.contains("collectVisibleText(textTarget.el, 30000)"));
        for needle in [
            "__anvil_action",
            "__anvil_context",
            "__anvil_snapshot_overlay",
            "__anvil_bubble",
        ] {
            assert!(script.contains(needle), "runtime is missing overlay id {needle}");
        }
        // scripts/browser-runtime-check.mjs exercises password fill/click,
        // overlay exclusion in post_state/text and snapshot masking in fake DOM.
    }

    #[test]
    fn browser_runtime_pointer_mode_keeps_arrow_and_restores_default_hide() {
        let script = page_runtime("t1", "secret-token", 57121);
        assert!(script.contains("var persistentPointer = false, lastPointer = null;"));
        assert!(script.contains("function applyPointerMode(enabled)"));
        assert!(script.contains("if (method === 'pointerMode') {"));
        assert!(script.contains("return applyPointerMode(params.enabled === true);"));
        // Enabling shows the arrow at the previous action point or viewport center.
        assert!(script.contains(
            "var point = lastPointer || { x: window.innerWidth / 2, y: window.innerHeight / 2 };"
        ));
        // Missing/invalid `enabled` degrades to disabled instead of throwing.
        assert!(script.contains("return { enabled: false, persistent: false, visible: false };"));
        // The overlay stays non-interactive so it never blocks clicks or typing.
        assert!(script.contains(
            "z-index:2147483647;pointer-events:none;opacity:0;transition:opacity .12s ease"
        ));

        // Persistent actions: the hold timer expires only the label bubble; the
        // default auto-hide of the whole overlay stays for ordinary actions.
        let show_start = script
            .find("function showAction(x, y, label, opts)")
            .expect("showAction missing");
        let show_end = script[show_start..]
            .find("// Human hand-off banner")
            .expect("showAction end missing")
            + show_start;
        let show_body = &script[show_start..show_end];
        let persistent = show_body
            .find("if (persistentPointer) {")
            .expect("persistent branch missing");
        let bubble_hide = show_body
            .find("if (actionBubble) actionBubble.style.opacity = '0';")
            .expect("persistent bubble hide missing");
        let default_hide = show_body
            .find("if (actionRoot) actionRoot.style.opacity = '0';")
            .expect("default hide timer missing");
        assert!(
            persistent < bubble_hide && bubble_hide < default_hide,
            "persistent branch must hide only the bubble; default hide stays for ordinary actions"
        );
        assert!(show_body.contains("lastPointer = { x: x, y: y };"));
        assert!(show_body.contains("actionBubble.style.opacity = '1';"));

        // Disabling hides the whole overlay, clears the label and resets state
        // so later ordinary actions auto-hide exactly as before.
        let apply_start = script
            .find("function applyPointerMode(enabled)")
            .expect("applyPointerMode missing");
        let apply_end = script
            .find("function showAction(x, y, label, opts)")
            .expect("showAction missing");
        let apply_body = &script[apply_start..apply_end];
        assert!(apply_body.contains("persistentPointer = false;"));
        assert!(apply_body.contains("actionRoot.style.opacity = '0';"));
        assert!(apply_body.contains("actionBubble.style.opacity = '';"));
        assert!(apply_body.contains("actionBubble.textContent = '';"));
        assert!(apply_body.contains("lastPointer = null;"));

        // The persistent overlay stays internal (excluded from text/snapshot).
        assert!(script.contains(
            "id === '__anvil_action' || id === '__anvil_arrow' || id === '__anvil_ripple'"
        ));
        // scripts/browser-runtime-check.mjs executes the persistent/default
        // pointer timers in a fake DOM and asserts arrow/bubble visibility.
    }

    #[test]
    fn browser_runtime_guarded_hit_test_ignores_owned_overlay_descendants() {
        let script = page_runtime("t1", "secret-token", 57121);
        // The pointer overlay's children reset pointer-events through
        // `all:initial`; every layer keeps pointer-events:none itself so
        // document.elementFromPoint never returns the agent's own arrow.
        assert!(
            script.contains("width:22px;height:22px;pointer-events:none;filter:drop-shadow(0 2px 5px"),
            "pointer arrow layer must stay non-interactive"
        );
        assert!(
            script.contains("left:0;top:0;pointer-events:none;max-width:320px;"),
            "pointer bubble layer must stay non-interactive"
        );
        // A covered-target hit on any descendant of an Anvil-owned overlay
        // (data-anvil-ui or __anvil_* ancestor) is agent UI, not a real
        // covering element. Guarded fill/click show the arrow at the target
        // center before revalidating, so the arrow's <svg> must be ignored.
        let start = script
            .find("function isAnvilOwnedNode(node)")
            .expect("isAnvilOwnedNode missing");
        let end = script[start..]
            .find("function targetSignature(el)")
            .expect("targetSignature missing")
            + start;
        let owned = &script[start..end];
        assert!(
            owned.contains("current.parentElement"),
            "isAnvilOwnedNode must walk the ancestor chain"
        );
        assert!(owned.contains("depth < 16"));
        assert!(script.contains("if (isAnvilOwnedNode(hit)) return false;"));
        // scripts/browser-runtime-check.mjs runs a guarded fill whose
        // elementFromPoint returns the arrow <svg> (fails before this fix with
        // target_not_ready "target is covered by another element") and a
        // foreign covering element (must still be refused).
    }

    #[test]
    fn switch_tab_alias_resolves_id_title_url_and_index() {
        let browser = Browser::new();
        let make_tab = |id: &str, url: &str, title: &str| Tab {
            id: id.to_string(),
            label: format!("anvil-browser-{id}"),
            token: format!("token-{id}"),
            webview: None,
            pending_url: None,
            last_load: None,
            navigation_generation: 0,
            committed_generation: 0,
            finished_generation: 0,
            url: url.to_string(),
            title: title.to_string(),
            profile: BrowserProfile::Shared,
            placed: None,
            #[cfg(target_os = "macos")]
            views: None,
        };
        {
            let mut table = browser.tabs.lock().expect("tabs");
            table.tabs.push(make_tab("t1", "http://127.0.0.1/a", "Fixture A"));
            table.tabs.push(make_tab("t2", "http://127.0.0.1/window-target.html", "Anvil Window Target"));
            table.active = Some("t1".to_string());
        }
        assert_eq!(browser.resolve_tab_id(&json!({ "id": "t2" })).unwrap(), "t2");
        assert_eq!(browser.resolve_tab_id(&json!({ "tabId": "t1" })).unwrap(), "t1");
        assert_eq!(browser.resolve_tab_id(&json!({ "tab": "t2" })).unwrap(), "t2");
        assert_eq!(browser.resolve_tab_id(&json!({ "title": "Anvil Window Target" })).unwrap(), "t2");
        assert_eq!(browser.resolve_tab_id(&json!({ "title": "window target" })).unwrap(), "t2");
        assert_eq!(browser.resolve_tab_id(&json!({ "url": "window-target.html" })).unwrap(), "t2");
        assert_eq!(browser.resolve_tab_id(&json!({ "index": 1 })).unwrap(), "t2");
        let unknown = browser.resolve_tab_id(&json!({ "id": "t9" })).expect_err("missing");
        assert_eq!(unknown.code, "target_not_found");
        assert_eq!(unknown.delivered, "not_delivered");
        assert_eq!(unknown.retry, "safe");
        let missing = browser.resolve_tab_id(&json!({})).expect_err("selectors");
        assert_eq!(missing.code, "param_error");
        assert_eq!(missing.retry, "safe");
        let payload = browser.tabs_payload();
        assert_eq!(payload["activeId"], "t1");
        assert_eq!(payload["active"]["title"], "Fixture A");
        assert_eq!(payload["tabs"][1]["active"], false);
        assert_eq!(payload["tabs"][1]["url"], "http://127.0.0.1/window-target.html");
    }

    #[test]
    fn cookie_and_storage_require_explicit_authorization() {
        let browser = Browser::new();
        for (method, result) in [
            ("cookies", browser.cookies(&json!({ "action": "list" }))),
            ("storage", browser.storage(&json!({ "action": "get", "area": "local" }))),
        ] {
            let error = result.expect_err("authorization required");
            assert_eq!(error.code, "authorization_required", "{method}");
            assert_eq!(error.delivered, "not_delivered");
            assert_eq!(error.retry, "safe");
            assert!(error.message.contains("authorize:true"));
        }
        // With authorization the guard passes and the missing pane is reported.
        let no_pane = browser
            .cookies(&json!({ "authorize": true, "action": "list" }))
            .expect_err("no pane");
        assert_eq!(no_pane.code, "browser_closed");
        let no_pane = browser
            .storage(&json!({ "authorize": true, "action": "get" }))
            .expect_err("no pane");
        assert_eq!(no_pane.code, "browser_closed");
        assert_eq!(
            timeout_disposition("cookies", &json!({ "action": "set" })),
            ("maybe_delivered", "unsafe")
        );
        assert_eq!(
            timeout_disposition("cookies", &json!({ "action": "list" })),
            ("not_delivered", "safe")
        );
        assert_eq!(
            timeout_disposition("storage", &json!({ "action": "get" })),
            ("not_delivered", "safe")
        );
    }

    #[test]
    fn p1_method_errors_are_structured_and_new_windows_are_filtered() {
        let browser = Browser::new();
        let missing_target = browser
            .download(&json!({}))
            .expect_err("download target");
        assert_eq!(missing_target.code, "param_error");
        assert_eq!(missing_target.delivered, "not_delivered");
        assert_eq!(missing_target.retry, "safe");
        let input_missing = browser
            .set_input_files(&json!({ "selector": "#upload" }))
            .expect_err("files");
        assert_eq!(input_missing.code, "param_error");
        assert_eq!(input_missing.retry, "safe");
        assert!(new_window_target(&"https://example.com".parse().expect("url")).is_some());
        assert!(new_window_target(&"about:blank".parse().expect("url")).is_some());
        assert!(new_window_target(&"javascript:alert(1)".parse().expect("url")).is_none());
    }

    #[test]
    fn p2_audit_logs_redacted_jsonl_and_clear_removes_memory_and_file() {
        let dir = std::env::temp_dir().join(format!("anvil-audit-{}", new_token()));
        std::fs::create_dir_all(&dir).expect("tmp dir");
        let audit_file = dir.join("browser-audit.jsonl");
        let browser = Browser::new();
        let policy = browser
            .set_policy(&json!({ "auditFile": audit_file.to_string_lossy() }))
            .expect("policy");
        assert_eq!(policy.value["audit"], true);
        assert_eq!(policy.value["allowAll"], true);
        assert_eq!(policy.value["effectiveAuditFile"], audit_file.to_string_lossy().as_ref());

        let fill = Ok(CallReply::new(
            json!({ "filled": true }),
            Some(json!({ "url": "https://example.com/", "title": "Example" })),
        ));
        browser.record_audit(
            "fill",
            &json!({
                "selector": "#pw",
                "value": "hunter2",
                "cookie": "sid=secret",
                "nested": {
                    "token": "t-secret",
                    "authorization": "Bearer x",
                    "data": "base64-bytes",
                    "upload": "hidden",
                    "path": "/tmp/upload.txt"
                }
            }),
            &fill,
            Some("/tmp/before.png"),
            Some("/tmp/after.png"),
            &[],
        );
        // Recording the audit method itself must not recurse into the sink.
        browser.record_audit("audit", &json!({}), &fill, None, None, &[]);
        let lines = std::fs::read_to_string(&audit_file).expect("audit file");
        let entries: Vec<Value> = lines
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("json line"))
            .collect();
        assert_eq!(entries.len(), 1, "before/after screenshots must not add extra entries");
        let entry = &entries[0];
        assert_eq!(entry["method"], "fill");
        assert_eq!(entry["ok"], true);
        assert_eq!(entry["params"]["selector"], "#pw");
        assert_eq!(entry["params"]["value"], "[redacted]");
        assert_eq!(entry["params"]["cookie"], "[redacted]");
        assert_eq!(entry["params"]["nested"]["token"], "[redacted]");
        assert_eq!(entry["params"]["nested"]["authorization"], "[redacted]");
        assert_eq!(entry["params"]["nested"]["data"], "[redacted]");
        assert_eq!(entry["params"]["nested"]["upload"], "[redacted]");
        assert_eq!(entry["params"]["nested"]["path"], "/tmp/upload.txt");
        assert_eq!(entry["beforeScreenshot"], "/tmp/before.png");
        assert_eq!(entry["afterScreenshot"], "/tmp/after.png");
        assert_eq!(entry["post_state"]["title"], "Example");
        assert!(entry["at"].as_u64().is_some());
        assert!(!lines.contains("hunter2"));
        assert!(!lines.contains("sid=secret"));
        assert!(!lines.contains("t-secret"));

        // Error entries carry code, disposition and auditError.
        let failure = Err(BrowserError::new("policy_denied", "blocked"));
        browser.record_audit("open", &json!({ "url": "https://evil.test/" }), &failure, None, None, &["after screenshot failed: screenshot_failed: no pane".to_string()]);
        let listed = browser.audit(&json!({ "limit": 10 })).expect("audit list");
        assert_eq!(listed.value["count"], 2);
        assert_eq!(listed.value["entries"][1]["code"], "policy_denied");
        assert_eq!(listed.value["entries"][1]["disposition"]["retry"], "safe");
        assert!(listed.value["entries"][1]["auditError"]
            .as_str()
            .unwrap_or("")
            .contains("after screenshot failed"));

        // clear:true clears both the in-memory ring and the file.
        let cleared = browser.audit(&json!({ "clear": true })).expect("audit clear");
        assert_eq!(cleared.value["cleared"], true);
        assert_eq!(cleared.value["count"], 2);
        assert!(!audit_file.exists());
        let after = browser.audit(&json!({})).expect("audit after clear");
        assert_eq!(after.value["count"], 0);
        // Invalid parameters are structured.
        assert_eq!(
            browser.audit(&json!({ "limit": 0 })).expect_err("limit").code,
            "param_error"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn p2_policy_domains_confirm_and_defaults() {
        assert!(policy_allows_url(&[], &"https://example.com/".parse().expect("url")));
        let patterns = vec![
            "example.com".to_string(),
            "*.sub.example.com".to_string(),
            "about:blank".to_string(),
            "file:".to_string(),
        ];
        assert!(policy_allows_url(&patterns, &"https://EXAMPLE.com:8443/a".parse().expect("url")));
        assert!(policy_allows_url(&patterns, &"http://example.com/a".parse().expect("url")));
        assert!(policy_allows_url(&patterns, &"https://a.b.sub.example.com/x".parse().expect("url")));
        assert!(!policy_allows_url(&patterns, &"https://sub.example.com/x".parse().expect("url")));
        assert!(!policy_allows_url(&patterns, &"https://evil.example.com/x".parse().expect("url")));
        assert!(policy_allows_url(&patterns, &"about:blank".parse().expect("url")));
        assert!(policy_allows_url(&patterns, &"file:///tmp/a.html".parse().expect("url")));
        assert!(!policy_allows_url(&["example.com".to_string()], &"about:blank".parse().expect("url")));
        assert!(!policy_allows_url(&["example.com".to_string()], &"file:///tmp/a.html".parse().expect("url")));
        assert!(!policy_allows_url(&["example.com".to_string()], &"javascript:alert(1)".parse().expect("url")));
        assert!(policy_allows_url(&["*".to_string()], &"file:///tmp/a.html".parse().expect("url")));

        let browser = Browser::new();
        let configured = browser
            .set_policy(&json!({
                "allowedDomains": ["Example.com", "*.example.org"],
                "requireConfirm": true,
                "audit": false,
                "auditFile": "/tmp/custom-audit.jsonl"
            }))
            .expect("set policy");
        assert_eq!(configured.value["allowedDomains"][0], "example.com");
        assert_eq!(configured.value["requireConfirm"], true);
        assert_eq!(configured.value["audit"], false);
        let read = browser.policy_reply().expect("policy");
        assert_eq!(read.value["allowedDomains"][1], "*.example.org");
        let denied = browser
            .check_url_policy(&"https://blocked.test/".parse().expect("url"))
            .expect_err("denied");
        assert_eq!(denied.code, "policy_denied");
        assert_eq!(denied.delivered, "not_delivered");
        assert_eq!(denied.retry, "safe");
        assert!(browser
            .check_url_policy(&"https://docs.example.org/".parse().expect("url"))
            .is_ok());
        // Empty setPolicy restores defaults.
        let reset = browser.set_policy(&json!({})).expect("reset");
        assert_eq!(reset.value["allowAll"], true);
        assert_eq!(reset.value["requireConfirm"], false);
        assert_eq!(reset.value["audit"], true);
        assert_eq!(reset.value["auditFile"], Value::Null);
        assert_eq!(
            browser
                .set_policy(&json!({ "allowedDomains": "not-an-array" }))
                .expect_err("bad domains")
                .code,
            "param_error"
        );

        // Dangerous actions need confirm:true only when requireConfirm is on.
        browser
            .set_policy(&json!({ "requireConfirm": true }))
            .expect("confirm policy");
        for (method, params) in [
            ("evaluate", json!({ "expression": "1 + 1" })),
            ("cookies", json!({ "authorize": true, "action": "set", "name": "a", "value": "b" })),
            ("cookies", json!({ "authorize": true, "action": "clear" })),
            ("storage", json!({ "authorize": true, "action": "set", "key": "k", "value": "v" })),
            ("storage", json!({ "authorize": true, "action": "remove", "key": "k" })),
            ("storage", json!({ "authorize": true, "action": "clear" })),
            ("download", json!({ "url": "https://example.com/file" })),
            ("setDownloadDir", json!({ "dir": "/tmp" })),
            ("setInputFiles", json!({ "selector": "#file", "files": ["/tmp/a"] })),
            ("dropFiles", json!({ "selector": "#drop", "files": ["/tmp/a"] })),
            ("paste", json!({ "text": "secret" })),
        ] {
            let blocked = browser
                .check_confirmation(method, &params)
                .expect_err("confirm required");
            assert_eq!(blocked.code, "confirmation_required", "{method}");
            assert_eq!(blocked.delivered, "not_delivered");
            assert_eq!(blocked.retry, "safe");
            assert!(blocked.message.contains("confirm:true"));
            let mut confirmed = params.clone();
            confirmed["confirm"] = json!(true);
            assert!(browser.check_confirmation(method, &confirmed).is_ok(), "{method}");
        }
        for (method, params) in [
            ("evaluate", json!({ "expression": "1 + 1", "readOnly": true })),
            ("cookies", json!({ "authorize": true, "action": "list" })),
            ("storage", json!({ "authorize": true, "action": "get" })),
            ("click", json!({ "selector": "#go" })),
        ] {
            assert!(browser.check_confirmation(method, &params).is_ok(), "{method}");
        }
        assert_eq!(
            browser
                .check_confirmation("paste", &json!({ "text": "x", "confirm": "yes" }))
                .expect_err("bad confirm")
                .code,
            "param_error"
        );
    }

    #[test]
    fn p2_profiles_record_isolated_metadata_and_incognito_flag() {
        assert_eq!(parse_profile(&json!({})).unwrap(), BrowserProfile::Shared);
        assert_eq!(
            parse_profile(&json!({ "profile": "isolated" })).unwrap(),
            BrowserProfile::Isolated
        );
        assert_eq!(
            parse_profile(&json!({ "isolated": true })).unwrap(),
            BrowserProfile::Isolated
        );
        assert_eq!(
            parse_profile(&json!({ "taskId": "task-7" })).unwrap(),
            BrowserProfile::Isolated
        );
        assert_eq!(parse_profile(&json!({ "profile": "shared" })).unwrap(), BrowserProfile::Shared);
        assert_eq!(
            explicit_profile(&json!({})).expect("missing"),
            None
        );
        assert_eq!(
            explicit_profile(&json!({ "profile": "isolated", "isolated": false }))
                .expect_err("conflict")
                .code,
            "param_error"
        );
        assert_eq!(
            explicit_profile(&json!({ "profile": "shared", "taskId": "task-1" }))
                .expect_err("shared+task")
                .code,
            "param_error"
        );
        assert_eq!(
            parse_profile(&json!({ "profile": "other" }))
                .expect_err("bad profile")
                .code,
            "param_error"
        );
        assert!(!BrowserProfile::Shared.incognito());
        assert!(BrowserProfile::Isolated.incognito());
        // The builder path enables incognito exactly for isolated tabs.
        let incognito_flags: Vec<bool> = [BrowserProfile::Shared, BrowserProfile::Isolated]
            .into_iter()
            .map(BrowserProfile::incognito)
            .collect();
        assert_eq!(incognito_flags, vec![false, true]);

        let browser = Browser::new();
        let make_tab = |id: &str, profile: BrowserProfile| Tab {
            id: id.to_string(),
            label: format!("anvil-browser-{id}"),
            token: format!("token-{id}"),
            webview: None,
            pending_url: None,
            last_load: None,
            navigation_generation: 0,
            committed_generation: 0,
            finished_generation: 0,
            url: "about:blank".to_string(),
            title: String::new(),
            profile,
            placed: None,
            #[cfg(target_os = "macos")]
            views: None,
        };
        {
            let mut table = browser.tabs.lock().expect("tabs");
            table.tabs.push(make_tab("t1", BrowserProfile::Shared));
            table.tabs.push(make_tab("t2", BrowserProfile::Isolated));
            table.active = Some("t1".to_string());
        }
        let payload = browser.tabs_payload();
        assert_eq!(payload["tabs"][0]["profile"], "shared");
        assert_eq!(payload["tabs"][1]["profile"], "isolated");
        assert_eq!(payload["active"]["profile"], "shared");
        assert_eq!(browser.tab_profile("t2"), Some(BrowserProfile::Isolated));
        assert_eq!(browser.active_profile(), Some(BrowserProfile::Shared));
    }

    #[test]
    fn p2_handoff_parameters_and_runtime_banner() {
        let browser = Browser::new();
        let bad_resume = browser
            .hand_off(None, &json!({ "resume": "yes" }))
            .expect_err("resume type");
        assert_eq!(bad_resume.code, "param_error");
        let bad_reason = browser
            .hand_off(None, &json!({ "reason": 42 }))
            .expect_err("reason type");
        assert_eq!(bad_reason.code, "param_error");

        let script = page_runtime("t1", "secret-token", 57121);
        for needle in [
            "method === 'handOff'",
            "data-anvil-ui",
            "handoff",
            "需要人工处理：",
            "pointer-events:none",
            "handoffState",
            "focusTarget",
        ] {
            assert!(script.contains(needle), "runtime is missing handoff piece {needle}");
        }
        let (before, after) =
            Browser::audit_shot_request(&json!({ "audit": { "before": true, "after": "/tmp/a.png" } }))
                .expect("shots");
        assert!(matches!(before, Some(AuditShotChoice::Default)));
        assert!(matches!(after, Some(AuditShotChoice::Path(ref path)) if path == "/tmp/a.png"));
        assert_eq!(
            Browser::audit_shot_request(&json!({ "audit": { "before": 7 } }))
                .expect_err("bad shot")
                .code,
            "param_error"
        );
        // Default audit screenshot directory follows the audit log location.
        let dir = std::env::temp_dir().join(format!("anvil-shots-{}", new_token()));
        browser
            .set_policy(&json!({ "auditFile": dir.join("audit.jsonl").to_string_lossy() }))
            .expect("policy");
        let path = browser.audit_shot_path("click", "before", &AuditShotChoice::Default);
        assert!(path.to_string_lossy().contains("browser-audit-shots"));
        assert!(path.extension().and_then(|ext| ext.to_str()) == Some("png"));
    }

    #[test]
    fn p2_input_mode_and_trusted_input_error_semantics() {
        assert_eq!(requested_input_mode(&json!({})).unwrap(), InputMode::Synthetic);
        assert_eq!(
            requested_input_mode(&json!({ "inputMode": "synthetic" })).unwrap(),
            InputMode::Synthetic
        );
        assert_eq!(
            requested_input_mode(&json!({ "inputMode": "trusted" })).unwrap(),
            InputMode::Trusted
        );
        assert_eq!(
            requested_input_mode(&json!({ "trusted": true })).unwrap(),
            InputMode::Trusted
        );
        assert_eq!(
            requested_input_mode(&json!({ "headed": true })).unwrap(),
            InputMode::Trusted
        );
        assert_eq!(
            requested_input_mode(&json!({ "inputMode": "other" }))
                .expect_err("bad mode")
                .code,
            "param_error"
        );
        assert_eq!(
            requested_input_mode(&json!({ "trusted": "yes" }))
                .expect_err("bad alias")
                .code,
            "param_error"
        );
        assert_eq!(
            requested_input_mode(&json!({ "inputMode": "synthetic", "trusted": true }))
                .expect_err("conflict")
                .code,
            "param_error"
        );
        assert!(supports_trusted_input("click"));
        assert!(supports_trusted_input("press"));
        assert!(supports_trusted_input("drag"));
        assert!(!supports_trusted_input("fill"));
        assert!(!supports_trusted_input("paste"));

        assert_eq!(
            trusted_input_precondition(false, true, true, true, true)
                .expect_err("platform")
                .0,
            "trusted_input_unavailable"
        );
        assert_eq!(
            trusted_input_precondition(true, false, true, true, true)
                .expect_err("permission")
                .0,
            "trusted_input_unavailable"
        );
        assert_eq!(
            trusted_input_precondition(true, true, false, true, true)
                .expect_err("pane")
                .0,
            "trusted_input_unavailable"
        );
        assert_eq!(
            trusted_input_precondition(true, true, true, false, true)
                .expect_err("visible")
                .0,
            "trusted_input_unavailable"
        );
        assert_eq!(
            trusted_input_precondition(true, true, true, true, false)
                .expect_err("focus")
                .0,
            "headed_required"
        );
        assert!(trusted_input_precondition(true, true, true, true, true).is_ok());

        let browser = Browser::new();
        // Unsupported action on the trusted path is refused, never downgraded.
        let unsupported = browser
            .trusted_input("fill", &json!({ "inputMode": "trusted", "selector": "#a", "value": "x" }))
            .expect_err("unsupported trusted");
        assert_eq!(unsupported.code, "trusted_input_unavailable");
        assert_eq!(unsupported.delivered, "not_delivered");
        assert_eq!(unsupported.retry, "safe");
        let unavailable = browser
            .trusted_input("click", &json!({ "inputMode": "trusted", "x": 1, "y": 2 }))
            .expect_err("unavailable");
        assert!(
            matches!(unavailable.code.as_str(), "trusted_input_unavailable" | "headed_required"),
            "{}",
            unavailable.code
        );
        assert_eq!(unavailable.delivered, "not_delivered");
        assert_eq!(unavailable.retry, "safe");
        assert!(unavailable.message.contains("handOff"));

        // CSS pane -> screen coordinate conversion (physical + logical).
        let p1 = pane_css_to_screen(10.0, 20.0, (100.0, 50.0, 400.0, 300.0), (2000.0, 1000.0), 2.0);
        assert_eq!(p1.physical_x, 2220.0);
        assert_eq!(p1.physical_y, 1140.0);
        assert_eq!(p1.logical_x, 1110.0);
        assert_eq!(p1.logical_y, 570.0);
        let p2 = pane_css_to_screen(5.0, 6.0, (0.0, 0.0, 100.0, 100.0), (300.0, 400.0), 1.0);
        assert_eq!((p2.physical_x, p2.logical_x), (305.0, 305.0));
        assert_eq!((p2.physical_y, p2.logical_y), (406.0, 406.0));
    }

    #[test]
    fn target_reads_release_the_tabs_lock_before_reading_window_state() {
        let browser = Browser::new();
        let tab = Tab {
            id: "t1".to_string(),
            label: "anvil-browser-t1".to_string(),
            token: "token-t1".to_string(),
            webview: None,
            pending_url: None,
            last_load: None,
            navigation_generation: 0,
            committed_generation: 0,
            finished_generation: 0,
            url: "https://example.test/page".to_string(),
            title: "Example".to_string(),
            profile: BrowserProfile::Shared,
            placed: None,
            #[cfg(target_os = "macos")]
            views: None,
        };
        let active_generation = {
            let mut table = browser.tabs.lock().expect("tabs");
            let generation = table.active_generation;
            table.tabs.push(tab);
            table.active = Some("t1".to_string());
            generation
        };
        let target = BrowserTarget {
            tab_id: "t1".to_string(),
            active_generation,
            profile: BrowserProfile::Shared,
        };

        // Both helpers invoke their closure only after the tabs lock is free;
        // before the fix target_url_title/target_post_state held it across
        // `webview.url()`, which deadlocked against the main thread's
        // `browser_page_reply` -> `tab_by_label` lock.
        assert_eq!(
            browser.with_tab("t1", |_| browser.tabs.try_lock().is_ok()),
            Some(true)
        );
        assert!(matches!(
            browser.with_target_tab(&target, |_| Ok(browser.tabs.try_lock().is_ok())),
            Ok(true)
        ));
        // A lost binding still answers post_state from the stale tab without
        // recursing back into validation.
        let lost = BrowserTarget {
            tab_id: "t1".to_string(),
            active_generation: active_generation + 1,
            profile: BrowserProfile::Shared,
        };
        assert!(browser.target_url_title(&lost).is_err());
        assert_eq!(
            browser.target_post_state(&target),
            Some(serde_json::json!({
                "url": "https://example.test/page",
                "title": "Example",
            }))
        );
        let (url, title) = browser.target_url_title(&target).expect("target url");
        assert_eq!(url.as_deref(), Some("https://example.test/page"));
        assert_eq!(title.as_deref(), Some("Example"));
    }

    #[test]
    fn rebind_owned_tab_selects_only_exact_existing_isolated_view_tab() {
        let make_tab = |id: &str, profile: BrowserProfile, url: &str| Tab {
            id: id.to_string(),
            label: format!("anvil-browser-{id}"),
            token: "token".to_string(),
            webview: None,
            pending_url: None,
            last_load: None,
            navigation_generation: 0,
            committed_generation: 0,
            finished_generation: 0,
            url: url.to_string(),
            title: "Page".to_string(),
            profile,
            placed: None,
            #[cfg(target_os = "macos")]
            views: None,
        };
        let mut table = TabTable {
            tabs: vec![
                make_tab("t1", BrowserProfile::Shared, "https://example.test/shared"),
                make_tab("t2", BrowserProfile::Isolated, "https://example.test/login"),
                make_tab("t3", BrowserProfile::Isolated, "https://example.test/other"),
            ],
            active: Some("t1".to_string()),
            next: 4,
            active_generation: 3,
        };
        // A missing tab is refused even though an active tab exists.
        assert!(rebind_owned_tab_locked(&mut table, "missing", |_| true).is_err());
        // A shared/user profile is never adopted, even when it is active.
        let shared = rebind_owned_tab_locked(&mut table, "t1", |_| true)
            .err()
            .expect("shared tab refused");
        assert!(shared.contains("isolated"), "{shared}");
        assert_eq!(
            table.active.as_deref(),
            Some("t1"),
            "a refusal must not switch the active tab"
        );
        // An isolated record without a usable view refuses reuse (fresh tab fallback).
        assert!(rebind_owned_tab_locked(&mut table, "t2", |_| false).is_err());
        assert_eq!(table.active.as_deref(), Some("t1"));
        // The exact owned isolated tab is accepted with its current URL and a
        // fresh active generation; the prior active tab is reported for parking.
        let generation = table.active_generation;
        let (target, old_active, selected) = rebind_owned_tab_locked(&mut table, "t2", |_| true)
            .expect("isolated tab accepted");
        assert_eq!(target.tab_id, "t2");
        assert_eq!(target.profile, BrowserProfile::Isolated);
        assert_eq!(target.active_generation, generation + 1);
        assert_eq!(table.active.as_deref(), Some("t2"));
        assert_eq!(selected.url, "https://example.test/login");
        assert_eq!(old_active.map(|tab| tab.id), Some("t1".to_string()));
        // Already active: the generation stays stable and nothing needs parking.
        let (again, old_active, _) = rebind_owned_tab_locked(&mut table, "t2", |_| true)
            .expect("already active");
        assert_eq!(again.active_generation, target.active_generation);
        assert!(old_active.is_none());
    }

    #[test]
    fn a_rect_carries_the_same_numbers_in_one_call() {
        match rect_for(540.0, 120.0, 420.0, 600.0) {
            tauri::Rect {
                position: tauri::Position::Logical(position),
                size: tauri::Size::Logical(size),
            } => {
                assert_eq!((position.x, position.y), (540.0, 120.0));
                assert_eq!((size.width, size.height), (420.0, 600.0));
            }
            _ => panic!("the pane is placed in logical pixels"),
        }
    }
}
