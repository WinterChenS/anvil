//! The floating recorder: a card while it is open, a square while it is out of
//! the way.
//!
//! Two shapes, one window. The card shows the clock, the state, the last lines
//! and pause/stop; the square keeps the clock and the two buttons and gives the
//! screen back. There is no snapping: an earlier version docked itself to the
//! screen edges, which turned out to be a trap — a strip that folded away when
//! you dragged it near an edge, and could not be dragged back out on a slow
//! mouse. The user moves the window where they want it and that is where it
//! stays.
//!
//! The window is the host's, not the page's: it is a second webview so it
//! survives minimising the main window, and the host owns its size and
//! position.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// Label of the second window.
pub const WINDOW: &str = "meeting-overlay";

/// Event the host sends when the reader asked for the main window.
pub const FOCUS_EVENT: &str = "anvil://meeting-focus";

/// Event telling the page which shape it is in.
pub const SHAPE_EVENT: &str = "anvil://meeting-overlay-shape";

/// The open card. Narrow on purpose: two lines of transcript and the clock, not
/// a panel. The width is also what makes it easy to park out of the way.
const CARD_W: f64 = 288.0;
const CARD_H: f64 = 100.0;

/// The collapsed square: the clock, the expand button and the two controls, all
/// inside one frame. Small enough to sit out of the way, big enough that the
/// time is readable at a glance.
const SQUARE_W: f64 = 116.0;
const SQUARE_H: f64 = 116.0;

/// Smallest the window is ever allowed to be, for the platform's sake.
const MIN: f64 = 96.0;

/// Fresh placement: bottom-right of the work area.
const MARGIN: i32 = 20;

/// Frames of the collapse/expand movement, and how long each lasts.
const STEPS: u32 = 12;
const STEP: Duration = Duration::from_millis(13);

/// Whether the reader asked for the overlay to stay up even when the main window
/// is in front, and which shape it is in.
#[derive(Default)]
pub struct OverlayState {
    pinned: AtomicBool,
    collapsed: AtomicBool,
}

impl OverlayState {
    #[must_use]
    pub fn pinned(&self) -> bool {
        self.pinned.load(Ordering::Relaxed)
    }

    pub fn set_pinned(&self, pinned: bool) {
        self.pinned.store(pinned, Ordering::Relaxed);
    }

    #[must_use]
    pub fn collapsed(&self) -> bool {
        self.collapsed.load(Ordering::Relaxed)
    }

    pub fn set_collapsed(&self, collapsed: bool) {
        self.collapsed.store(collapsed, Ordering::Relaxed);
    }
}

/// Whether the float belongs on screen.
///
/// It follows the meeting window: while that window is in front the reader can
/// see the recorder controls there, and the moment it is covered, minimised or
/// left behind the float takes over. `pinned` keeps it up regardless.
#[must_use]
pub fn should_show(recording: bool, pinned: bool, main_in_front: bool) -> bool {
    recording && (pinned || !main_in_front)
}

/// The size of a shape at a display scale.
#[must_use]
pub fn size_of(collapsed: bool, scale: f64) -> (i32, i32) {
    let (width, height) = if collapsed {
        (SQUARE_W, SQUARE_H)
    } else {
        (CARD_W, CARD_H)
    };
    (
        ((width * scale) as i32).max((MIN * scale) as i32),
        ((height * scale) as i32).max((MIN * scale) as i32),
    )
}

/// Where a shape goes when it changes shape.
///
/// The window grows and shrinks from its own top-right corner: collapsing keeps
/// the corner the reader just clicked steady, so the square appears where the
/// button was instead of jumping somewhere else.
#[must_use]
pub fn reshaped(origin: (i32, i32), size: (i32, i32), next: (i32, i32)) -> (i32, i32) {
    let (x, y) = origin;
    let (width, _) = size;
    let (next_width, _) = next;
    (x + width - next_width, y)
}

/// One rectangle the window occupies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    #[must_use]
    pub fn right(&self) -> i32 {
        self.x + self.width
    }

    #[must_use]
    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }
}

/// The part of a monitor a window may occupy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Keep a rectangle fully inside the work area after a resize.
///
/// Collapsing near the right edge would otherwise push half the square off the
/// screen (the reshape keeps the right corner, so a smaller window fits), but
/// expanding near the bottom would run past the taskbar.
#[must_use]
pub fn clamp(rect: Rect, area: Area) -> Rect {
    let width = rect.width.min(area.right - area.left).max(1);
    let height = rect.height.min(area.bottom - area.top).max(1);
    let x = rect.x.clamp(area.left, (area.right - width).max(area.left));
    let y = rect.y.clamp(area.top, (area.bottom - height).max(area.top));
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn work_area(app: &AppHandle) -> Option<Area> {
    let monitor = app.primary_monitor().ok().flatten()?;
    let area = monitor.work_area();
    Some(Area {
        left: area.position.x,
        top: area.position.y,
        right: area.position.x + area.size.width as i32,
        bottom: area.position.y + area.size.height as i32,
    })
}

/// Run work on the UI thread.
///
/// Creating a webview window off the main thread is the kind of thing that works
/// in a debug run and takes the process down in a packaged one: on Windows the
/// window has to be built by the thread that owns the message loop. Everything
/// the overlay poller does to the window goes through here.
fn on_main(app: &AppHandle, what: &'static str, work: impl FnOnce(AppHandle) + Send + 'static) {
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || work(handle)) {
        crate::log::error(format!(
            "meetings: {what} could not be scheduled on the UI thread: {error}"
        ));
    }
}

/// Create the window if needed, then show it.
pub fn show(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    if let Some(window) = app.get_webview_window(WINDOW) {
        window.show()?;
        let _ = window.set_always_on_top(true);
        return Ok(window);
    }

    // `?preview=1` only when the debug hook asked for it: the page then draws a
    // sample state so its layout can be inspected with no recording running.
    let url = if std::env::var("ANVIL_MEETING_OVERLAY").as_deref() == Ok("always") {
        "overlay.html?preview=1"
    } else {
        "overlay.html"
    };
    crate::log::info("meetings: opening the floating window");
    let window = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App(url.into()))
        .title("Anvil")
        .inner_size(CARD_W, CARD_H)
        .min_inner_size(MIN, MIN)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .closable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .build()?;

    place(app, &window);
    window.show()?;
    crate::log::info("meetings: the floating window is up");
    Ok(window)
}

/// Hide without destroying: recreating a webview costs more than showing one.
pub fn hide(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW)
        && let Err(error) = window.hide()
    {
        crate::log::error(format!("meetings: the floating window could not hide: {error}"));
    }
}

/// Destroy the floating window when the host is really exiting.
///
/// Hiding is right while a meeting records, but a hidden second Tauri window
/// still counts as a live window and can keep the event loop from quitting after
/// the main window closes.
pub fn destroy(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW)
        && let Err(error) = window.destroy()
    {
        crate::log::error(format!(
            "meetings: the floating window could not be destroyed: {error}"
        ));
    }
}

/// Give the card a shape, animated from the one it has.
pub fn set_collapsed(app: &AppHandle, collapsed: bool) -> tauri::Result<()> {
    // Called from the page, which runs on the UI thread already; kept here so a
    // future caller cannot reshape the window from a worker.
    let Some(state) = app.try_state::<OverlayState>() else {
        return Ok(());
    };
    state.set_collapsed(collapsed);
    let Some(window) = app.get_webview_window(WINDOW) else {
        return Ok(());
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let position = window.outer_position().map_err(|error| {
        crate::log::error(format!("meetings: the float has no position: {error}"));
        error
    })?;
    let size = window.outer_size().map_err(|error| {
        crate::log::error(format!("meetings: the float has no size: {error}"));
        error
    })?;
    let from = Rect {
        x: position.x,
        y: position.y,
        width: size.width as i32,
        height: size.height as i32,
    };
    let (width, height) = size_of(collapsed, scale);
    let anchor = reshaped((from.x, from.y), (from.width, from.height), (width, height));
    let target = match work_area(app) {
        Some(area) => clamp(
            Rect {
                x: anchor.0,
                y: anchor.1,
                width,
                height,
            },
            area,
        ),
        None => Rect {
            x: anchor.0,
            y: anchor.1,
            width,
            height,
        },
    };
    animate(&window, from, target);
    let _ = app.emit_to(WINDOW, SHAPE_EVENT, serde_json::json!({ "collapsed": collapsed }));
    Ok(())
}

/// Resize and move in small steps so the change reads as movement, not a jump.
fn animate(window: &WebviewWindow, from: Rect, to: Rect) {
    for step in 1..=STEPS {
        let t = f64::from(step) / f64::from(STEPS);
        // Ease out: quick to start, settling at the end.
        let e = 1.0 - (1.0 - t).powi(3);
        let lerp = |a: i32, b: i32| (f64::from(a) + (f64::from(b) - f64::from(a)) * e).round() as i32;
        let _ = window.set_size(tauri::PhysicalSize::new(
            lerp(from.width, to.width).max(1) as u32,
            lerp(from.height, to.height).max(1) as u32,
        ));
        let _ = window.set_position(tauri::PhysicalPosition::new(
            lerp(from.x, to.x),
            lerp(from.y, to.y),
        ));
        std::thread::sleep(STEP);
    }
    // Land exactly: rounding must not leave a pixel of drift.
    let _ = window.set_size(tauri::PhysicalSize::new(to.width.max(1) as u32, to.height.max(1) as u32));
    let _ = window.set_position(tauri::PhysicalPosition::new(to.x, to.y));
}

/// Put the card in the bottom-right corner of the work area.
fn place(app: &AppHandle, window: &WebviewWindow) {
    let Some(area) = work_area(app) else {
        return;
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let (width, height) = size_of(false, scale);
    let margin = (MARGIN as f64 * scale) as i32;
    let x = (area.right - width - margin).max(area.left);
    let y = (area.bottom - height - margin).max(area.top);
    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
}

/// Bring the main window forward: a double click on either shape asks for it.
pub fn focus_main(app: &AppHandle) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
    let _ = app.emit_to(WINDOW, FOCUS_EVENT, serde_json::json!({}));

    // A double click on this frameless window is also a non-client double click,
    // which Windows answers by minimising it. Put it back: the reader asked to
    // see the meeting, not to lose the float.
    let handle = app.clone();
    std::thread::spawn(move || {
        // Twice, a moment apart: the platform's own handling of the double click
        // can land after the first attempt.
        for wait in [400_u64, 1_100] {
            std::thread::sleep(Duration::from_millis(wait));
            if let Some(window) = handle.get_webview_window(WINDOW) {
                let _ = window.unminimize();
                let _ = window.show();
            }
        }
    });
}

/// Start the policy poller. Runs for the life of the process.
pub fn spawn(app: AppHandle) {
    // Debug hook, the same shape as `ANVIL_WEBVIEW_ARGS`: `always` keeps the
    // card up with no recording so its layout can be inspected. Unset in normal
    // use, so it adds nothing to the shipped behaviour.
    let always = std::env::var("ANVIL_MEETING_OVERLAY").as_deref() == Ok("always");
    std::thread::Builder::new()
        .name("meeting-overlay".to_string())
        .spawn(move || {
            loop {
                std::thread::sleep(TICK);
                if always {
                    if app.get_webview_window(WINDOW).is_none() {
                        on_main(&app, "opening the floating window", |handle| {
                            if let Err(error) = show(&handle) {
                                crate::log::error(format!(
                                    "meetings: the floating window could not open: {error}"
                                ));
                            }
                        });
                    }
                    continue;
                }
                let Some(service) = app.try_state::<crate::meetings::service::MeetingService>()
                else {
                    continue;
                };
                let recording = service.active_recording().is_some();
                if !recording {
                    if app.get_webview_window(WINDOW).is_some() {
                        on_main(&app, "hiding the floating window", |handle| hide(&handle));
                    }
                    continue;
                }
                // "In front" is focus, not just geometry: a window covered by
                // another application is exactly when the float is worth having,
                // and asking the OS about occlusion is unreliable for webviews.
                // The poller runs on a worker; these getters block on the main
                // thread. A timed-out read skips this tick instead of hanging
                // the thread behind a busy or exiting event loop.
                let main_in_front = match app.get_webview_window("main") {
                    Some(main) => match crate::main_thread::run_on_main(
                        &app,
                        Duration::from_millis(500),
                        move || main.is_focused().ok(),
                    )
                    .flatten()
                    {
                        Some(focused) => focused,
                        None => continue,
                    },
                    None => false,
                };
                let pinned = app
                    .try_state::<OverlayState>()
                    .map(|state| state.pinned())
                    .unwrap_or(false);
                let visible = match app.get_webview_window(WINDOW) {
                    Some(window) => match crate::main_thread::run_on_main(
                        &app,
                        Duration::from_millis(500),
                        move || window.is_visible().ok(),
                    )
                    .flatten()
                    {
                        Some(visible) => visible,
                        None => continue,
                    },
                    None => false,
                };
                if should_show(recording, pinned, main_in_front) {
                    if !visible {
                        on_main(&app, "opening the floating window", |handle| {
                            if let Err(error) = show(&handle) {
                                crate::log::error(format!(
                                    "meetings: the floating window could not open: {error}"
                                ));
                            }
                        });
                    }
                } else if visible {
                    on_main(&app, "hiding the floating window", |handle| hide(&handle));
                }
            }
        })
        .expect("spawn the overlay poller");
}

/// How often the policy is re-evaluated.
const TICK: Duration = Duration::from_millis(500);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_shapes_are_the_card_and_a_square_plus_its_buttons() {
        let card = size_of(false, 1.0);
        let square = size_of(true, 1.0);
        assert_eq!(card, (288, 100));
        assert_eq!(square, (116, 116));
        // Collapsing must not make the window wider, or the reshape would push
        // it off the right edge for nothing.
        assert!(square.0 < card.0);
        assert!(square.0 == square.1, "a square, as the reader asked");
    }

    #[test]
    fn a_shape_change_keeps_the_top_right_corner_still() {
        // Collapsing: the square grows to the left and down, from the same
        // corner the button sits in.
        let origin = reshaped((100, 200), (320, 108), (120, 164));
        assert_eq!(origin, (100 + 320 - 120, 200));
        // Expanding puts it back where it came from.
        assert_eq!(reshaped(origin, (120, 164), (320, 108)), (100, 200));
    }

    #[test]
    fn a_resize_near_the_edge_stays_on_screen() {
        let area = Area {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        // The square, placed at the right corner: already fine.
        assert_eq!(
            clamp(
                Rect {
                    x: 1800,
                    y: 876,
                    width: SQUARE_W as i32,
                    height: SQUARE_H as i32
                },
                area
            ),
            Rect {
                x: 1800,
                y: 876,
                width: 116,
                height: 116
            }
        );
        // Expanded from there it would hang off the bottom-right; clamp pulls it in.
        let fixed = clamp(
            Rect {
                x: 1800,
                y: 876,
                width: 320,
                height: 108,
            },
            area,
        );
        assert_eq!(fixed.right(), 1920);
        assert!(fixed.bottom() <= area.bottom);
    }

    #[test]
    fn the_float_appears_when_it_is_asked_for() {
        // Pinned: stays up even while the meeting window is in front.
        assert!(should_show(true, true, true));
        // Not pinned: only once the meeting window is covered or behind.
        assert!(!should_show(true, false, true));
        assert!(should_show(true, false, false));
        // Nothing recording, nothing to show.
        assert!(!should_show(false, true, false));
    }
}
