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
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use serde_json::Value;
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
fn place_native(app: &AppHandle, label: &str, x: f64, y: f64, w: f64, h: f64) -> Result<(f64, f64, f64, f64), String> {
    let webview = app
        .get_webview(label)
        .ok_or_else(|| "browser webview not found".to_string())?;
    webview
        .set_bounds(rect_for(x, y, w, h))
        .map_err(|error| format!("browser bounds: {error}"))?;
    // Read back what the platform actually took so a drift check compares like
    // with like.
    let read = webview.bounds().ok().and_then(logical_of).unwrap_or((x, y, w, h));
    Ok(read)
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
    webview.bounds().ok().and_then(logical_of)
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

/// Event telling the window that the pane should come forward on a URL.
///
/// A pane that is closed is a webview parked off-screen: a runtime navigating
/// in the background would put the page where nobody can look at it.
pub const SHOW_EVENT: &str = "anvil://browser-show";

/// One page command the runtime understands.
pub type Reply = Result<Value, String>;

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
    url: String,
    title: String,
    /// The requested pane rect this tab was last placed at, so repeated reports
    /// of the same rect do not make the page lay itself out again.
    placed: Option<(f64, f64, f64, f64)>,
    /// macOS: the main webview's `NSView` and this child's, captured once when
    /// the child is created.
    #[cfg(target_os = "macos")]
    views: Option<(usize, usize)>,
}

struct TabTable {
    tabs: Vec<Tab>,
    active: Option<String>,
    next: u64,
}

/// Clamp the pause an agent asked for, in milliseconds.
fn wait_ms(params: &Value) -> u64 {
    params
        .get("ms")
        .and_then(Value::as_u64)
        .unwrap_or(500)
        .min(5000)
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

impl Browser {
    pub fn new() -> Self {
        Self {
            tabs: Mutex::new(TabTable {
                tabs: Vec::new(),
                active: None,
                next: 1,
            }),
            spawning: Mutex::new(HashSet::new()),
            pending_replies: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            port: AtomicU16::new(0),
            bounds: Mutex::new((0.0, 0.0, 0.0, 0.0)),
            placements: AtomicU64::new(0),
            app: Mutex::new(None),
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
                    "active": table.active.as_deref() == Some(tab.id.as_str()),
                })
            })
            .collect();
        serde_json::json!({
            "tabs": tabs,
            "activeId": table.active,
            "open": table
                .tabs
                .iter()
                .any(|tab| tab.webview.is_some()),
            "port": self.port(),
        })
    }

    fn emit_tabs(&self) {
        let payload = self.tabs_payload();
        let app = self.app.lock().ok().and_then(|slot| slot.clone());
        if let Some(app) = app {
            let _ = tauri::Emitter::emit(&app, TABS_EVENT, payload);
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

    fn navigate_tab_state(
        &self,
        app: &AppHandle,
        tab: Tab,
        parsed: tauri::Url,
        target: String,
    ) -> Result<(), String> {
        if let Some(webview) = tab.webview.as_ref() {
            if self.views_attached(&tab) == Some(false) {
                // The view was torn down from under the handle: drop it and
                // start over instead of pretending navigation worked.
                if let Some(stale) = tab.webview.as_ref() {
                    let _ = stale.close();
                }
                self.update_tab(&tab.id, |current| {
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
                current.url = target;
                current.title.clear();
            });
            self.emit_tabs();
            return Ok(());
        }
        self.update_tab(&tab.id, |current| {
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
        if !NATIVE_PANE {
            return Err(
                "this platform cannot place an embedded webview; open the address with the system browser"
                    .to_string(),
            );
        }
        let raw = url.unwrap_or_else(|| "about:blank".to_string());
        let parsed = parse_url(&raw)?;
        let target = parsed.to_string();
        let (id, old_active) = {
            let mut table = self
                .tabs
                .lock()
                .map_err(|_| "browser tabs".to_string())?;
            if table.tabs.len() >= MAX_TABS {
                return Err(format!("too many browser tabs (limit {MAX_TABS})"));
            }
            let number = table.next;
            table.next += 1;
            let id = format!("t{number}");
            let label = format!("anvil-browser-t{number}");
            let token = new_token();
            let old_active = if activate {
                table.active.clone().and_then(|active| {
                    table.tabs.iter().find(|tab| tab.id == active).cloned()
                })
            } else {
                None
            };
            table.tabs.push(Tab {
                id: id.clone(),
                label,
                token,
                webview: None,
                pending_url: Some(target.clone()),
                last_load: None,
                url: target.clone(),
                title: String::new(),
                placed: None,
                #[cfg(target_os = "macos")]
                views: None,
            });
            if activate {
                table.active = Some(id.clone());
            }
            (id, old_active)
        };
        if let Some(old) = old_active {
            if old.id != id && old.webview.is_some() {
                self.park_tab(app, &old);
            }
        }
        self.emit_tabs();
        let bounds = self.bounds_now()?;
        if bounds.2 > 1.0 && bounds.3 > 1.0 {
            self.spawn_tab(app, &id)?;
        }
        Ok(self.tabs_payload())
    }

    /// Create a new active tab on `url` (or about:blank).
    pub fn open_new_tab(&self, app: &AppHandle, url: Option<String>) -> Result<Value, String> {
        self.new_tab(app, url, true)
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
                .initialization_script(&script)
                // Re-inject the runtime after every finished load: an
                // initialization script can race the first real document when
                // the page starts on about:blank.
                .on_page_load(move |webview, payload| {
                    if payload.event() == tauri::webview::PageLoadEvent::Finished {
                        if let Some(browser) = watcher_load.as_ref() {
                            browser.note_loaded(&tab_id_owned, payload.url().to_string());
                        }
                        let _ = webview.eval(&boot);
                    }
                })
                // A real browser opens target="_blank" / window.open in a new
                // tab. This callback runs on the main thread, so creating the
                // child webview is handed to a worker: `add_child` waits for
                // the main thread and would otherwise wait for itself.
                .on_new_window(move |url, _features| {
                    if url.scheme() != "about" {
                        let app = follow_app.clone();
                        let watcher = watcher_new.clone();
                        std::thread::spawn(move || {
                            if let Some(browser) = watcher.as_ref() {
                                let _ = browser.new_tab(&app, Some(url.to_string()), true);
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
                table.active = Some(id.to_string());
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
            let Some(position) = table.tabs.iter().position(|tab| tab.id == id) else {
                // Drop the table lock before reading the public snapshot: the
                // snapshot takes the same lock, and re-entering it deadlocked
                // every later browser command on a stale tab id.
                drop(table);
                return Ok(self.tabs_payload());
            };
            let was_active = table.active.as_deref() == Some(id);
            let removed = table.tabs.remove(position);
            if was_active {
                if table.tabs.is_empty() {
                    table.active = None;
                } else {
                    let next = if position < table.tabs.len() {
                        position
                    } else {
                        table.tabs.len() - 1
                    };
                    table.active = Some(table.tabs[next].id.clone());
                }
            }
            (removed, was_active)
        };
        if let Some(webview) = removed.webview.as_ref() {
            let _ = webview.close();
        }
        self.clear_replies(&removed.id);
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
            table.active = None;
            std::mem::take(&mut table.tabs)
        };
        for tab in tabs {
            if let Some(webview) = tab.webview.as_ref() {
                let _ = webview.close();
            }
            self.clear_replies(&tab.id);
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
        tab.webview
            .as_ref()?
            .url()
            .ok()
            .map(|url| url.to_string())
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
        // A pause is the host's promise, not the page's: an agent that runs
        // `back` and then `wait` navigates away inside the 380 ms hint window,
        // and a timer owned by the departing document would never report back.
        if method == "wait" {
            let ms = wait_ms(params);
            std::thread::sleep(Duration::from_millis(ms));
            return Ok(serde_json::json!(ms));
        }
        let Some(tab) = self.active_tab() else {
            return Err("the browser pane is not open".to_string());
        };
        let Some(webview) = tab.webview.clone() else {
            return Err("the browser pane is not open".to_string());
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let key = (tab.id.clone(), id);
        let (tx, rx) = channel();
        if let Err(error) = self
            .pending_replies
            .lock()
            .map_err(|_| "browser pending".to_string())
            .map(|mut pending| {
                pending.insert(key.clone(), tx);
            })
        {
            return Err(error);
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
            return Err(format!("eval: {error}"));
        }
        match rx.recv_timeout(COMMAND_TIMEOUT) {
            Ok(reply) => reply,
            Err(_) => {
                self.pending_replies
                    .lock()
                    .map(|mut pending| pending.remove(&key))
                    .ok();
                let page = webview
                    .url()
                    .map(|url| url.to_string())
                    .unwrap_or_else(|_| "unreadable".to_string());
                let reason = self.silence(&tab.id, &page);
                Err(format!(
                    "the page did not answer `{method}` in time (page: {page}): {reason}"
                ))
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
        if value.get("type").and_then(Value::as_str) == Some("state") {
            let url = value.get("url").and_then(Value::as_str).map(str::to_string);
            let title = value.get("title").and_then(Value::as_str).map(str::to_string);
            self.note_state(tab_id, url, title);
            return;
        }
        let Some(id) = value.get("id").and_then(Value::as_u64) else {
            return;
        };
        let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let payload = value.get("value").cloned().unwrap_or(Value::Null);
        let reply = if ok {
            Ok(payload)
        } else {
            Err(payload.as_str().unwrap_or("the page failed").to_string())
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
    format!(
        // `r##` because the page carries CSS colours like `fill="#ffffff"`, and
        // `"#` would end a single-hash raw string in the middle of the script.
        r##"
(function () {{
  if (window.__anvilBrowser) {{
    if (window.__anvilBrowser.setPort) window.__anvilBrowser.setPort({port});
    return;
  }}
  var port = {port};
  var tabId = {tab_json};
  var token = {token_json};
  function setPort(value) {{
    if (typeof value === 'number' && value > 0) port = value;
  }}
  function post(payload) {{
    payload.tab = tabId;
    payload.token = token;
    // The app's own IPC channel first. It is a message handler, not a request,
    // so an `https` page can use it — WebKit blocks a plain-http fetch from an
    // https document as mixed content, which is why every page action timed out
    // on macOS while the same page answered on Windows.
    var text = JSON.stringify(payload);
    try {{
      var internals = window.__TAURI_INTERNALS__;
      if (internals && typeof internals.invoke === 'function') {{
        // Not awaited: a rejection here must not surface as page noise, and
        // the loopback below still has its chance.
        var sent = internals.invoke('browser_page_reply', {{ reply: payload }});
        if (sent && sent.catch) sent.catch(function () {{}});
      }}
    }} catch (error) {{ /* no IPC on this page: fall back */ }}
    if (location.protocol === 'https:' && location.hostname !== '127.0.0.1' && location.hostname !== 'localhost') {{
      // WebKit would refuse this as mixed content and log it; nothing to gain.
      return;
    }}
    try {{
      fetch('http://127.0.0.1:' + port + '/result', {{
        method: 'POST',
        headers: {{ 'content-type': 'application/json' }},
        body: text
      }});
    }} catch (error) {{ /* the host is gone; nothing to tell */ }}
  }}
  function describe(el) {{
    if (!el) return '';
    var tag = (el.tagName || '').toLowerCase();
    var text = (el.innerText || el.textContent || '').trim().replace(/\s+/g, ' ');
    return tag + (text ? ': ' + text.slice(0, 80) : '');
  }}
  function findAll(selector) {{
    try {{ return Array.from(document.querySelectorAll(selector)); }} catch (error) {{ return []; }}
  }}
  function byText(text) {{
    var wanted = String(text).trim();
    if (!wanted) return null;
    var nodes = Array.from(document.querySelectorAll('a,button,input,textarea,select,label,summary,[role="button"],[role="link"],[role="tab"],[contenteditable="true"]'));
    var hit = nodes.find(function (el) {{ return (el.innerText || el.textContent || '').trim() === wanted; }});
    if (hit) return hit;
    hit = nodes.find(function (el) {{ return (el.innerText || el.textContent || '').trim().indexOf(wanted) !== -1; }});
    if (hit) return hit;
    return Array.from(document.querySelectorAll('*')).find(function (el) {{
      return el.children.length === 0 && (el.innerText || el.textContent || '').trim().indexOf(wanted) !== -1;
    }}) || null;
  }}
  function pick(params) {{
    if (params && params.selector) {{
      var found = findAll(params.selector);
      var index = typeof params.index === 'number' ? params.index : 0;
      return found[index] || null;
    }}
    if (params && params.text) return byText(params.text);
    return null;
  }}
  function setValue(el, value) {{
    var proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype
      : el instanceof HTMLSelectElement ? HTMLSelectElement.prototype
      : HTMLInputElement.prototype;
    var setter = Object.getOwnPropertyDescriptor(proto, 'value');
    if (setter && setter.set) setter.set.call(el, value); else el.value = value;
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  }}
  function snapshot(limit) {{
    var rows = [];
    var nodes = document.querySelectorAll('a,button,input,textarea,select,[role="button"],[role="link"]');
    for (var i = 0; i < nodes.length && rows.length < limit; i++) {{
      var el = nodes[i];
      var box = el.getBoundingClientRect();
      if (box.width < 1 || box.height < 1) continue;
      rows.push({{
        tag: (el.tagName || '').toLowerCase(),
        type: el.getAttribute('type') || '',
        text: (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || '').trim().slice(0, 100),
        href: el.getAttribute('href') || '',
        name: el.getAttribute('name') || ''
      }});
    }}
    return rows;
  }}
  var actionRoot = null, actionArrow = null, actionPath = null, actionBubble = null, actionTimer = null;
  var actionRipple = null, actionPlaced = false;
  function ensureActionUi() {{
    if (actionRoot && document.documentElement.contains(actionRoot)) return;
    actionRoot = document.createElement('div');
    actionRoot.id = '__anvil_action';
    actionRoot.setAttribute('data-anvil-ui', '1');
    actionRoot.style.cssText = 'all:initial;position:fixed;left:0;top:0;z-index:2147483647;pointer-events:none;opacity:0;transition:opacity .12s ease';
    actionArrow = document.createElement('div');
    actionArrow.id = '__anvil_arrow';
    actionArrow.style.cssText = 'all:initial;position:absolute;left:0;top:0;width:22px;height:22px;filter:drop-shadow(0 2px 5px rgba(0,0,0,.35));transition:transform .34s cubic-bezier(.22,.7,.2,1)';
    // A dark arrow with a light outline: it has to read on a white page and on
    // a black one, and the outline is what buys that. The drop shadow keeps it
    // visible over busy photography, where a flat arrow disappears.
    actionArrow.innerHTML = '<svg width="22" height="22" viewBox="0 0 20 20" fill="none" xmlns="http://www.w3.org/2000/svg"><path d="M3.4 2.2 L3.4 15.6 L7.6 11.5 L10.6 17.7 L12.9 16.6 L10 10.6 L15.6 10.6 Z" fill="#141416" stroke="#ffffff" stroke-width="1.7" stroke-linejoin="round"/></svg>';
    actionPath = actionArrow.querySelector('path');
    // The ripple answers "did it land here?" even when the page reacts slower
    // than the eye. It is animated through the Web Animations API so no style
    // sheet (which a page's CSP could block) is needed.
    actionRipple = document.createElement('div');
    actionRipple.id = '__anvil_ripple';
    actionRipple.style.cssText = 'all:initial;position:absolute;left:0;top:0;width:22px;height:22px;border-radius:999px;border:2px solid rgba(59,110,245,.9);opacity:0;pointer-events:none';
    actionBubble = document.createElement('div');
    actionBubble.id = '__anvil_bubble';
    // A capsule, not a card: one short line, read at a glance, then gone.
    actionBubble.style.cssText = 'all:initial;position:absolute;left:0;top:0;max-width:320px;padding:6px 12px;border-radius:999px;background:rgba(22,22,24,.88);color:#ffffff;font:12.5px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif;letter-spacing:.2px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;box-shadow:0 0 0 1px rgba(255,255,255,.16),0 4px 16px rgba(0,0,0,.45);transition:transform .34s cubic-bezier(.22,.7,.2,1)';
    actionRoot.appendChild(actionRipple);
    actionRoot.appendChild(actionArrow);
    actionRoot.appendChild(actionBubble);
    (document.body || document.documentElement).appendChild(actionRoot);
  }}
  function rippleAt(x, y) {{
    if (!actionRipple) return;
    var from = 'translate(' + Math.round(x - 11) + 'px,' + Math.round(y - 11) + 'px) scale(.35)';
    var to = 'translate(' + Math.round(x - 11) + 'px,' + Math.round(y - 11) + 'px) scale(2.1)';
    try {{
      actionRipple.animate(
        [{{ transform: from, opacity: .9 }}, {{ transform: to, opacity: 0 }}],
        {{ duration: 560, easing: 'cubic-bezier(.22,.7,.2,1)' }}
      );
    }} catch (error) {{ actionRipple.style.opacity = '0'; }}
  }}
  function clip(text, limit) {{
    var value = String(text == null ? '' : text).replace(/\s+/g, ' ').trim();
    return value.length > limit ? value.slice(0, limit) + '…' : value;
  }}
  function shortOf(el) {{
    var text = el.getAttribute('aria-label') || el.getAttribute('placeholder') || (el.tagName === 'INPUT' ? el.value : '') || el.innerText || '';
    var clean = String(text).replace(/\s+/g, ' ').trim();
    if (clean) return clip(clean, 16);
    var tag = (el.tagName || '').toLowerCase();
    if (tag === 'input' || tag === 'textarea') return '输入框';
    if (tag === 'a') return '链接';
    if (tag === 'button') return '按钮';
    return tag;
  }}
  // Is the surface under this point dark? The cursor has to read on both: a
  // black arrow with a white rim on a light page, the inverse on a dark one.
  function underIsDark(x, y) {{
    var node = document.elementFromPoint(x, y);
    while (node) {{
      var bg = '';
      try {{ bg = getComputedStyle(node).backgroundColor || ''; }} catch (error) {{ bg = ''; }}
      var parts = /rgba?\(([\d.]+),\s*([\d.]+),\s*([\d.]+)(?:,\s*([\d.]+))?\)/.exec(bg);
      if (parts) {{
        var alpha = parts[4] === undefined ? 1 : Number(parts[4]);
        if (alpha > 0.5) {{
          var luminance = (0.2126 * Number(parts[1]) + 0.7152 * Number(parts[2]) + 0.0722 * Number(parts[3])) / 255;
          return luminance < 0.5;
        }}
      }}
      node = node.parentElement;
    }}
    return false;
  }}
  // Where the agent is acting, said in one short line. It is drawn inside the
  // page because that is the only layer above the native view: the app's own
  // DOM sits underneath it.
  //
  // `options.hold` is how long the label stays after the action settles, and
  // `options.ripple` marks the exact point a click landed on.
  function showAction(x, y, label, options) {{
    ensureActionUi();
    options = options || {{}};
    // The first appearance is a jump, not a glide from the page's corner.
    if (!actionPlaced) actionArrow.style.transition = 'none';
    actionBubble.textContent = label;
    var w = actionBubble.offsetWidth, h = actionBubble.offsetHeight;
    // Beside the pointer, its middle a little below the tip — the shape the
    // reference puts on screen.
    var bx = x + 15, by = y + 9;
    if (bx + w > window.innerWidth - 8) bx = x - w - 12;
    if (by + h > window.innerHeight - 8) by = y - h - 8;
    if (actionPath) {{
      var dark = underIsDark(x, y);
      actionPath.setAttribute('fill', dark ? '#ffffff' : '#141416');
      actionPath.setAttribute('stroke', dark ? '#141416' : '#ffffff');
    }}
    actionRoot.style.opacity = '1';
    actionArrow.style.transform = 'translate(' + Math.round(x) + 'px,' + Math.round(y) + 'px)';
    actionBubble.style.transform = 'translate(' + Math.round(bx) + 'px,' + Math.round(by) + 'px)';
    if (!actionPlaced) {{
      actionPlaced = true;
      window.requestAnimationFrame(function () {{
        if (actionArrow) actionArrow.style.transition = 'transform .34s cubic-bezier(.22,.7,.2,1)';
      }});
    }}
    if (options.ripple) rippleAt(x, y);
    if (actionTimer) clearTimeout(actionTimer);
    actionTimer = setTimeout(function () {{
      if (actionRoot) actionRoot.style.opacity = '0';
    }}, Number(options.hold || 3200));
  }}
  // Navigation verbs are said first, then performed: the page that would draw
  // the label is gone the moment it navigates, so the label has to come first.
  function actWithHint(verb, label) {{
    showAction(window.innerWidth / 2, 56, label, {{ hold: 2400 }});
    window.setTimeout(function () {{
      try {{
        if (verb === 'back') history.back();
        else if (verb === 'forward') history.forward();
        else if (verb === 'reload') location.reload();
      }} catch (error) {{ /* a frame that refuses to move */ }}
    }}, 380);
  }}
  // Let the pointer arrive before the page reacts: long enough to read as a
  // movement, short enough that a run of steps does not feel stuck.
  function actLater(id, act) {{
    return setTimeout(function () {{
      var out;
      try {{ out = {{ ok: true, value: act() }}; }}
      catch (error) {{ out = {{ ok: false, value: String((error && error.message) || error) }}; }}
      post({{ id: id, ok: out.ok, value: out.value }});
    }}, 200);
  }}

  // The pane's own context menu. WebView2's native menu would cover the page
  // with commands that act on a browser the reader cannot see, so every
  // contextmenu is taken here and only actions this pane can really do are
  // offered. The menu lives in the page because that is the only layer above
  // the native view.
  var contextRoot = null, contextDismiss = null;
  var CONTEXT_ICONS = {{
    back: '<path d="M14 5 7 12l7 7" />',
    forward: '<path d="m10 5 7 7-7 7" />',
    reload: '<path d="M18 12a6 6 0 1 1-2-4.5M18 4v4h-4" />',
    open: '<path d="M13 5h6v6M19 5l-9 9M18 13v6H5V6h6" />',
    link: '<path d="M10 14a4 4 0 0 0 6 .4l2-2a4 4 0 0 0-5.7-5.7L11 8M14 10a4 4 0 0 0-6-.4l-2 2A4 4 0 0 0 11.7 17L13 16" />',
    copy: '<rect x="8" y="8" width="12" height="12" rx="2" /><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2" />',
    select: '<path d="M4 6h16M4 12h10M4 18h7" />',
  }};
  function contextIcon(name) {{
    return '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
      (CONTEXT_ICONS[name] || CONTEXT_ICONS.copy) + '</svg>';
  }}
  function legacyCopy(text) {{
    try {{
      var field = document.createElement('textarea');
      field.value = text;
      field.setAttribute('readonly', '');
      field.style.cssText = 'position:fixed;top:-1000px;opacity:0';
      document.body.appendChild(field);
      field.select();
      var ok = typeof document.execCommand === 'function' ? document.execCommand('copy') : false;
      field.remove();
      return ok;
    }} catch (error) {{ return false; }}
  }}
  function contextCopy(text, x, y) {{
    if (!text) return;
    try {{
      if (navigator.clipboard && navigator.clipboard.writeText) {{
        navigator.clipboard.writeText(text).catch(function () {{ legacyCopy(text); }});
      }} else legacyCopy(text);
    }} catch (error) {{ legacyCopy(text); }}
    if (typeof showAction === 'function') showAction(x, y, '已复制');
  }}
  function contextItems(event) {{
    var node = event.target && event.target.nodeType === 1 ? event.target : document.elementFromPoint(event.clientX, event.clientY);
    var link = node && node.closest ? node.closest('a[href]') : null;
    var image = node && node.closest ? node.closest('img[src]') : null;
    var editable = node && node.closest ? node.closest('input,textarea,[contenteditable="true"]') : null;
    var selected = String((window.getSelection() || {{}}).toString() || '').trim();
    var items = [
      {{ icon: 'back', label: '返回', action: 'back' }},
      {{ icon: 'forward', label: '前进', action: 'forward' }},
      {{ icon: 'reload', label: '重新加载', action: 'reload' }},
    ];
    if (link) {{
      items.push({{ divider: true }});
      items.push({{ icon: 'open', label: '在此面板打开链接', action: 'openLink', href: link.href }});
      items.push({{ icon: 'link', label: '复制链接地址', action: 'copy', value: link.href }});
    }}
    if (image) {{
      items.push({{ divider: true }});
      items.push({{ icon: 'open', label: '查看图片', action: 'openLink', href: image.src }});
      items.push({{ icon: 'link', label: '复制图片地址', action: 'copy', value: image.src }});
    }}
    if (selected) {{
      items.push({{ divider: true }});
      items.push({{ icon: 'copy', label: '复制选中内容', action: 'copy', value: selected }});
    }}
    if (editable) {{
      items.push({{ divider: true }});
      items.push({{ icon: 'select', label: '全选', action: 'selectAll', field: editable }});
    }}
    items.push({{ divider: true }});
    items.push({{ icon: 'link', label: '复制页面地址', action: 'copy', value: location.href }});
    return items;
  }}
  function closeContext() {{
    if (!contextRoot) return;
    var root = contextRoot;
    contextRoot = null;
    if (contextDismiss) {{ document.removeEventListener('pointerdown', contextDismiss, true); contextDismiss = null; }}
    root.style.opacity = '0';
    root.style.transform = 'scale(.97)';
    window.setTimeout(function () {{ root.remove(); }}, 120);
  }}
  function openContext(event) {{
    event.preventDefault();
    event.stopPropagation();
    closeContext();
    var items = contextItems(event);
    var root = document.createElement('div');
    root.id = '__anvil_context';
    root.setAttribute('data-anvil-ui', '1');
    root.setAttribute('role', 'menu');
    root.style.cssText = 'all:initial;position:fixed;left:0;top:0;z-index:2147483646;display:block;min-width:172px;max-width:min(280px,90vw);padding:5px;border-radius:12px;background:rgba(24,25,29,.94);border:1px solid rgba(255,255,255,.14);box-shadow:0 12px 34px rgba(0,0,0,.38);color:#f5f6f8;font:12.5px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif;opacity:0;transform:scale(.97);transform-origin:top left;transition:opacity .12s ease,transform .12s ease;backdrop-filter:blur(10px)';
    items.forEach(function (item) {{
      if (item.divider) {{
        var line = document.createElement('div');
        line.style.cssText = 'height:1px;margin:4px 6px;background:rgba(255,255,255,.12)';
        root.appendChild(line);
        return;
      }}
      var button = document.createElement('button');
      button.type = 'button';
      button.setAttribute('role', 'menuitem');
      button.setAttribute('data-action', item.action);
      button.setAttribute('data-label', item.label);
      button.style.cssText = 'all:unset;display:flex;align-items:center;gap:9px;width:100%;box-sizing:border-box;padding:6px 9px;border-radius:8px;color:inherit;cursor:pointer;white-space:nowrap';
      button.innerHTML = contextIcon(item.icon) + '<span>' + item.label + '</span>';
      button.addEventListener('mouseenter', function () {{ button.style.background = 'rgba(255,255,255,.12)'; }});
      button.addEventListener('mouseleave', function () {{ button.style.background = 'transparent'; }});
      button.addEventListener('click', function (clickEvent) {{
        clickEvent.preventDefault();
        clickEvent.stopPropagation();
        var x = clickEvent.clientX || event.clientX, y = clickEvent.clientY || event.clientY;
        if (item.action === 'back') history.back();
        else if (item.action === 'forward') history.forward();
        else if (item.action === 'reload') location.reload();
        else if (item.action === 'openLink' && item.href) location.href = item.href;
        else if (item.action === 'copy') contextCopy(item.value, x, y);
        else if (item.action === 'selectAll') {{
          try {{ item.field.focus(); item.field.select(); }} catch (error) {{ /* detached */ }}
        }}
        closeContext();
      }});
      root.appendChild(button);
    }});
    (document.body || document.documentElement).appendChild(root);
    var box = root.getBoundingClientRect();
    var x = Math.max(6, Math.min(event.clientX, window.innerWidth - box.width - 6));
    var y = Math.max(6, Math.min(event.clientY, window.innerHeight - box.height - 6));
    root.style.transform = 'translate(' + Math.round(x) + 'px,' + Math.round(y) + 'px) scale(.97)';
    contextRoot = root;
    window.requestAnimationFrame(function () {{
      if (contextRoot === root) root.style.transform = 'translate(' + Math.round(x) + 'px,' + Math.round(y) + 'px) scale(1)';
    }});
    root.style.opacity = '1';
    contextDismiss = function (pointer) {{
      if (!root.contains(pointer.target)) closeContext();
    }};
    document.addEventListener('pointerdown', contextDismiss, true);
  }}
  document.addEventListener('contextmenu', openContext, true);
  document.addEventListener('keydown', function (event) {{
    if (event.key === 'Escape') closeContext();
  }}, true);
  window.addEventListener('scroll', closeContext, true);
  window.addEventListener('resize', closeContext);

  // Keep the host's tab strip and address bar in step with in-page navigation.
  // A finished load is only half the story: SPAs change history and title
  // without leaving the document, so hook history and poll as a fallback.
  var lastReportedState = '';
  function reportState() {{
    try {{
      var next = location.href + '\n' + document.title;
      if (next === lastReportedState) return;
      lastReportedState = next;
      post({{ type: 'state', url: location.href, title: document.title }});
    }} catch (error) {{}}
  }}
  try {{
    var originalPush = history.pushState;
    history.pushState = function () {{
      var result = originalPush.apply(this, arguments);
      window.setTimeout(reportState, 0);
      return result;
    }};
    var originalReplace = history.replaceState;
    history.replaceState = function () {{
      var result = originalReplace.apply(this, arguments);
      window.setTimeout(reportState, 0);
      return result;
    }};
  }} catch (error) {{}}
  window.addEventListener('popstate', reportState);
  window.addEventListener('hashchange', reportState);
  window.addEventListener('load', reportState);
  window.setTimeout(reportState, 0);
  window.setInterval(reportState, 700);

  window.__anvilBrowser = {{
    setPort: setPort,
    act: function (verb) {{
      var labels = {{ back: '返回上一页', forward: '前进一页', reload: '重新加载' }};
      actWithHint(verb, labels[verb] || '操作');
    }},
    run: function (id, method, params, currentPort) {{
      // Every call carries the port the host is listening on now: a pane can be
      // rebuilt under a page, and the runtime installed earlier would otherwise
      // keep posting to a number nothing listens on.
      setPort(currentPort);
      var out;
      try {{
        out = {{ ok: true, value: null }};
        params = params || {{}};
        if (method === 'menu') {{
          var mx = Number(params.x || 120), my = Number(params.y || 120);
          if (params.selector) {{
            var anchor = document.querySelector(params.selector);
            if (anchor) {{
              var rect = anchor.getBoundingClientRect();
              mx = rect.left + rect.width / 2;
              my = rect.top + rect.height / 2;
            }}
          }}
          openContext({{
            clientX: mx, clientY: my,
            target: document.elementFromPoint(mx, my),
            preventDefault: function () {{}},
            stopPropagation: function () {{}}
          }});
          out.value = {{ items: document.querySelectorAll('#__anvil_context [role="menuitem"]').length }};
        }} else if (method === 'text') {{
          out.value = (document.body ? document.body.innerText : '').slice(0, 30000);
        }} else if (method === 'title') {{
          out.value = document.title;
        }} else if (method === 'url') {{
          out.value = location.href;
        }} else if (method === 'html') {{
          var el = params.selector ? document.querySelector(params.selector) : document.documentElement;
          out.value = el ? el.outerHTML.slice(0, 60000) : '';
        }} else if (method === 'metrics') {{
          out.value = {{
            url: location.href,
            title: document.title,
            width: window.innerWidth,
            height: window.innerHeight,
            scrollY: Math.round(window.scrollY)
          }};
        }} else if (method === 'snapshot') {{
          out.value = snapshot(params.limit || 80);
        }} else if (method === 'click') {{
          // A point is a real instruction too: some targets have no selector
          // and no text worth matching.
          var target = null;
          var cx = typeof params.x === 'number' ? Number(params.x) : null;
          var cy = typeof params.y === 'number' ? Number(params.y) : null;
          if (cx !== null && cy !== null) target = document.elementFromPoint(cx, cy);
          if (!target) target = pick(params);
          if (!target) throw new Error('nothing matches ' + JSON.stringify(params));
          target.scrollIntoView({{ block: 'center' }});
          var box = target.getBoundingClientRect();
          if (cx === null) {{ cx = box.left + box.width / 2; cy = box.top + box.height / 2; }}
          showAction(cx, cy, '点击「' + shortOf(target) + '」', {{ ripple: true }});
          return actLater(id, function () {{ target.click(); return describe(target); }});
        }} else if (method === 'fill') {{
          var field = pick(params);
          if (!field) throw new Error('nothing matches ' + JSON.stringify(params));
          field.focus();
          var fieldBox = field.getBoundingClientRect();
          var text = params.value == null ? '' : String(params.value);
          showAction(fieldBox.left + fieldBox.width / 2, fieldBox.top + fieldBox.height / 2, '输入「' + clip(text, 20) + '」');
          return actLater(id, function () {{ setValue(field, text); return describe(field); }});
        }} else if (method === 'press') {{
          var key = String(params.key || 'Enter');
          var keyOn = pick(params) || document.activeElement || document.body;
          var keyBox = keyOn && keyOn.getBoundingClientRect ? keyOn.getBoundingClientRect() : null;
          showAction(
            keyBox ? keyBox.left + keyBox.width / 2 : window.innerWidth / 2,
            keyBox ? keyBox.top + keyBox.height / 2 : window.innerHeight / 2,
            '按下 ' + key,
            {{ ripple: true }}
          );
          return actLater(id, function () {{
            keyOn.dispatchEvent(new KeyboardEvent('keydown', {{ key: key, bubbles: true }}));
            keyOn.dispatchEvent(new KeyboardEvent('keyup', {{ key: key, bubbles: true }}));
            return key;
          }});
        }} else if (method === 'scroll') {{
          var dy = Number(params.dy || 600);
          showAction(window.innerWidth / 2, window.innerHeight / 2, (dy < 0 ? '向上滚动 ' : '向下滚动 ') + Math.abs(dy) + 'px');
          return actLater(id, function () {{ window.scrollBy(0, dy); return Math.round(window.scrollY); }});
        }} else if (method === 'wait') {{
          var ms = Math.min(Number(params.ms || 500), 5000);
          showAction(window.innerWidth / 2, window.innerHeight / 2, '等待 ' + ms + 'ms', {{ hold: ms + 900 }});
          return setTimeout(function () {{ post({{ id: id, ok: true, value: ms }}); }}, ms);
        }} else if (method === 'hint') {{
          // A label with no action: screenshots and other host-side steps.
          var hx = typeof params.x === 'number' ? Number(params.x) : window.innerWidth / 2;
          var hy = typeof params.y === 'number' ? Number(params.y) : window.innerHeight / 2;
          showAction(hx, hy, String(params.label || '操作'), {{ hold: Number(params.hold || 2200), ripple: !!params.ripple }});
          out.value = true;
        }} else if (method === 'navigate') {{
          var navUrl = String(params.url || '');
          var shown = navUrl;
          try {{ shown = new URL(navUrl).host || navUrl; }} catch (error) {{ shown = navUrl; }}
          showAction(window.innerWidth / 2, 56, '打开 ' + shown, {{ hold: 2400 }});
          out.value = {{ url: navUrl }};
          // Reply first, then leave: a navigated page cannot answer.
          window.setTimeout(function () {{ try {{ location.href = navUrl; }} catch (error) {{}} }}, 380);
        }} else if (method === 'act') {{
          var verb = String(params.verb || '');
          var labels = {{ back: '返回上一页', forward: '前进一页', reload: '重新加载' }};
          actWithHint(verb, labels[verb] || '操作');
          out.value = verb;
        }} else {{
          throw new Error('unknown method: ' + method);
        }}
      }} catch (error) {{
        out = {{ ok: false, value: String((error && error.message) || error) }};
      }}
      post({{ id: id, ok: out.ok, value: out.value }});
    }}
  }};
}})();
"##
    )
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
pub fn browser_tabs(state: tauri::State<'_, BrowserHandle>) -> Value {
    state.get().tabs_payload()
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
pub fn browser_status(state: tauri::State<'_, BrowserHandle>) -> serde_json::Value {
    let browser = state.get();
    serde_json::json!({
        "open": browser.is_open(),
        "port": browser.port(),
        "activeId": browser.active_tab_id(),
        "tabs": browser.tabs_payload()["tabs"],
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

#[cfg(windows)]
mod platform {
    use std::sync::mpsc;
    use std::time::Duration;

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
}

#[cfg(not(windows))]
mod platform {
    use tauri::webview::Webview;

    pub fn capture_png(_webview: &Webview<tauri::Wry>) -> Result<Vec<u8>, String> {
        Err("this build cannot capture the browser pane on this platform".to_string())
    }
}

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
            url: "https://example.com/".to_string(),
            title: "Example".to_string(),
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
                .expect("ok"),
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
