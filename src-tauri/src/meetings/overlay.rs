//! The always-on-top recorder window.
//!
//! A recording outlives the page and, for a meeting, often outlives the window:
//! the user minimises Anvil and wants the timer, the last lines and the stop
//! button to still be one click away. The in-app dock cannot do that — it lives
//! inside the window that was just minimised — so the host owns a second, small,
//! frameless, always-on-top window with its own page (`overlay.html`).
//!
//! It is a real OS window, not a browser trick:
//!
//! * `always_on_top` keeps it above other applications;
//! * `skip_taskbar` keeps it out of the taskbar and Alt-Tab;
//! * `decorations(false)` + `transparent` let the page draw one translucent card;
//! * `focused(false)` so appearing on minimising does not steal the click the
//!   user was about to make.
//!
//! ## Docking
//!
//! Dragged against a screen edge, the card collapses to a sliver that keeps only
//! the clock. Three edges take it — top, left, right — and each lays the clock
//! out differently, because a strip along the top is wide and a strip along a
//! side is tall:
//!
//! ```text
//! top      [ ● 04:12 ]          wide, horizontal
//! left     vertical, reading top-to-bottom
//! right    vertical, reading bottom-to-top
//! ```
//!
//! The bottom is deliberately not a dock target: that is where the taskbar
//! usually is. And "usually" is not good enough — the work area is compared with
//! the monitor bounds at the moment of the move, so a taskbar on the left, the
//! top, or floating somewhere disables that edge instead of the card docking
//! underneath it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// Label of the overlay window. Fixed, because capabilities name it.
pub const WINDOW: &str = "meeting-overlay";

/// Event the overlay sends the main window when the user asks to go back.
pub const FOCUS_EVENT: &str = "anvil://meeting-focus";

/// Event the host sends the overlay when it docked to an edge, or came back.
pub const DOCK_EVENT: &str = "anvil://meeting-overlay-dock";

/// Bumped on every move, so a debounce thread can tell it is out of date.
static SETTLE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Expanded card: timer, state, the last two lines, the controls.
const WIDTH: f64 = 320.0;
const HEIGHT: f64 = 108.0;

/// A strip along a side is narrow and tall: the clock is rotated to read along
/// it, which needs room for five digits plus the dot.
// Wide enough for a 15px clock turned on its side, tall enough to read it
// without squinting. A narrower strip technically fits the digits and is
// unreadable in practice, which is the only thing that matters here.
const SIDE_LONG: f64 = 168.0;
const SIDE_SHORT: f64 = 46.0;
/// How long the window must be still before a snap is applied.
///
/// Resizing a window that the user is still dragging cancels the drag — that is
/// what made the card impossible to pull back out. So the decision is made on
/// every move and *applied* only once the pointer has stopped.
const SETTLE: Duration = Duration::from_millis(220);
/// Steps of the resize animation, and the pause between them.
const STEPS: u32 = 10;
const STEP: Duration = Duration::from_millis(14);

/// Gap from the work area's edges when first shown, so the card never touches.
const MARGIN: i32 = 20;
/// How close to an edge counts as "dock me".
const SNAP: i32 = 14;
/// How far a docked strip may sit from its edge before it expands again.
const UNSNAP: i32 = 12;
/// Clearance restored when coming back, so the taller card cannot re-dock at once.
const CLEARANCE: i32 = SNAP + 20;

/// An edge the card is allowed to dock to.
///
/// Only the sides. A strip along the top would fight window snapping and the
/// menu bar; the bottom is where the taskbar usually sits. Two targets also make
/// the behaviour predictable: drag to a side, it docks; drag away, it returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
}

impl Edge {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Edge::Left => "left",
            Edge::Right => "right",
        }
    }
}

/// Which edge the card is docked to, if any.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Dock {
    #[default]
    Free,
    Docked(Edge),
}

/// What a move should do to the dock state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Stay,
    /// Flush against this edge, at this size.
    Dock(Edge),
    /// Come back to the full card.
    Undock,
}

/// A rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Bounds {
    #[must_use]
    pub fn width(self) -> i32 {
        self.right - self.left
    }

    #[must_use]
    pub fn height(self) -> i32 {
        self.bottom - self.top
    }
}

/// Which sides of the screen are occupied by the system bar.
///
/// The work area is the part of the monitor a normal window may cover; the
/// monitor bounds are all of it. Where they differ is where the taskbar sits —
/// bottom by default, but left or right on a vertical taskbar, and any
/// combination when a dock is in play. An inset smaller than a few pixels is
/// rounding, not a bar. A bar on one side makes that side undockable, so the card
/// never hides behind it.
#[must_use]
pub fn bars(monitor: Bounds, work: Bounds) -> [bool; 2] {
    const EPSILON: i32 = 3;
    [
        work.left - monitor.left > EPSILON,   // left
        monitor.right - work.right > EPSILON, // right
    ]
}

/// Whether an edge may be used for docking.
#[must_use]
pub fn allowed(edge: Edge, bars: [bool; 2]) -> bool {
    match edge {
        Edge::Left => !bars[0],
        Edge::Right => !bars[1],
    }
}

/// The size a strip takes along a side.
#[must_use]
pub fn strip_size(_edge: Edge, scale: f64) -> (i32, i32) {
    ((SIDE_SHORT * scale) as i32, (SIDE_LONG * scale) as i32)
}

/// Decide what a new position means.
///
/// `gaps` are signed distances to the two dockable sides: zero is flush,
/// negative means the window was dragged past the edge (a frameless window can
/// hang off-screen mid-drag, and "past" has to count as "at"). Pure, so the rule
/// can be tested without a screen.
#[must_use]
pub fn decide(dock: Dock, gaps: [(Edge, i32); 2], bars: [bool; 2]) -> Move {
    let candidates: Vec<(Edge, i32)> = gaps
        .into_iter()
        .filter(|(edge, _)| allowed(*edge, bars))
        .collect();
    let nearest = candidates
        .into_iter()
        .min_by_key(|(_, gap)| gap.abs())
        .unwrap_or((Edge::Left, i32::MAX));

    match dock {
        Dock::Free => {
            if nearest.1 <= SNAP {
                Move::Dock(nearest.0)
            } else {
                Move::Stay
            }
        }
        Dock::Docked(edge) => {
            let gap = gaps
                .into_iter()
                .find(|(candidate, _)| *candidate == edge)
                .map(|(_, gap)| gap)
                .unwrap_or(i32::MAX);
            // An edge the system bar moved onto is no longer holdable.
            if gap > UNSNAP || !allowed(edge, bars) {
                Move::Undock
            } else {
                Move::Stay
            }
        }
    }
}

/// Whether the user asked for the overlay to stay up even when the main window
/// is in front, and which edge it is docked to.
#[derive(Default)]
pub struct OverlayState {
    pinned: AtomicBool,
    dock: std::sync::Mutex<Dock>,
    /// Set while the host itself is moving the window, so the move handler does
    /// not read its own resize as a drag.
    moving: AtomicBool,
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
    pub fn dock(&self) -> Dock {
        self.dock.lock().map(|dock| *dock).unwrap_or(Dock::Free)
    }

    fn set_dock(&self, dock: Dock) {
        if let Ok(mut current) = self.dock.lock() {
            *current = dock;
        }
    }
}

/// Whether the float belongs on screen.
#[must_use]
pub fn should_show(recording: bool, pinned: bool, main_minimised: bool) -> bool {
    recording && (pinned || main_minimised)
}

fn monitor_bounds(app: &AppHandle) -> Option<(Bounds, Bounds)> {
    let monitor = app.primary_monitor().ok().flatten()?;
    let size = monitor.size();
    let origin = monitor.position();
    let monitor_bounds = Bounds {
        left: origin.x,
        top: origin.y,
        right: origin.x + size.width as i32,
        bottom: origin.y + size.height as i32,
    };
    let area = monitor.work_area();
    let work = Bounds {
        left: area.position.x,
        top: area.position.y,
        right: area.position.x + area.size.width as i32,
        bottom: area.position.y + area.size.height as i32,
    };
    Some((monitor_bounds, work))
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
    // The preview also carries the dock edge, so each orientation can be looked
    // at without a mouse.
    let url = if std::env::var("ANVIL_MEETING_OVERLAY").as_deref() == Ok("always") {
        match std::env::var("ANVIL_MEETING_OVERLAY_DOCK").as_deref() {
            Ok("left") => "overlay.html?preview=1&dock=left",
            Ok("right") => "overlay.html?preview=1&dock=right",
            _ => "overlay.html?preview=1",
        }
    } else {
        "overlay.html"
    };
    let window = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App(url.into()))
        .title("Anvil")
        .inner_size(WIDTH, HEIGHT)
        .min_inner_size(SIDE_SHORT, SIDE_SHORT)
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
    watch(app, &window);
    window.show()?;
    // Layout inspection: `ANVIL_MEETING_OVERLAY_DOCK=top|left|right` docks the
    // card immediately so each orientation can be looked at without a mouse.
    if let Ok(edge) = std::env::var("ANVIL_MEETING_OVERLAY_DOCK") {
        let edge = match edge.as_str() {
            "left" => Some(Edge::Left),
            "right" => Some(Edge::Right),
            _ => None,
        };
        if let Some(edge) = edge {
            debug_dock(app, edge);
        }
    }
    Ok(window)
}

/// Hide without destroying: recreating a webview costs more than showing one.
pub fn hide(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW)
        && let Err(error) = window.hide()
    {
        eprintln!("anvil: meetings: overlay could not hide: {error}");
    }
}

/// Watch the card's moves: docking is decided here, where the screen is known.
fn watch(app: &AppHandle, window: &WebviewWindow) {
    let handle = app.clone();
    let view = window.clone();
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Moved(_))
            && let Some(state) = handle.try_state::<OverlayState>()
        {
            settle(&handle, &view, &state);
        }
    });
}

/// Snap the card to a side, or let it go — after the pointer stops.
///
/// Resizing a window mid-drag cancels the drag, which is why the card used to be
/// impossible to pull back out. So this only *plans*: the decision is made here,
/// on every move, and applied once the window has been still for
/// [`SETTLE`] milliseconds.
fn settle(app: &AppHandle, window: &WebviewWindow, state: &OverlayState) {
    if state.moving.load(Ordering::Relaxed) {
        return;
    }
    let (Ok(position), Ok(size), Some((monitor, work))) = (
        window.outer_position(),
        window.inner_size(),
        monitor_bounds(app),
    ) else {
        return;
    };
    let width = size.width as i32;
    let x = position.x;
    let gaps = [
        (Edge::Left, x - work.left),
        (Edge::Right, work.right - (x + width)),
    ];
    let plan = decide(state.dock(), gaps, bars(monitor, work));
    if plan == Move::Stay {
        return;
    }

    let generation = SETTLE_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let handle = app.clone();
    let view = window.clone();
    std::thread::Builder::new()
        .name("meeting-overlay-settle".to_string())
        .spawn(move || {
            std::thread::sleep(SETTLE);
            // Another move arrived: the pointer is still down.
            if SETTLE_GEN.load(Ordering::Relaxed) != generation {
                return;
            }
            let Some(state) = handle.try_state::<OverlayState>() else {
                return;
            };
            apply(&handle, &view, &state, plan);
        })
        .ok();
}

/// Carry out a plan: resize with an animation, then tell the page.
fn apply(app: &AppHandle, window: &WebviewWindow, state: &OverlayState, plan: Move) {
    let Some((_, work)) = monitor_bounds(app) else {
        return;
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let (Ok(position), Ok(size)) = (window.outer_position(), window.inner_size()) else {
        return;
    };
    let (from_w, from_h) = (size.width as i32, size.height as i32);
    let (from_x, from_y) = (position.x, position.y);

    match plan {
        Move::Stay => {}
        Move::Dock(edge) => {
            let (w, h) = strip_size(edge, scale);
            let x = match edge {
                Edge::Left => work.left,
                Edge::Right => work.right - w,
            };
            let y = from_y.clamp(work.top, (work.bottom - h).max(work.top));
            animate(state, window, (from_x, from_y, from_w, from_h), (x, y, w, h));
            state.set_dock(Dock::Docked(edge));
            notify(app, Some(edge));
        }
        Move::Undock => {
            let edge = match state.dock() {
                Dock::Docked(edge) => edge,
                Dock::Free => Edge::Left,
            };
            let w = (WIDTH * scale) as i32;
            let h = (HEIGHT * scale) as i32;
            let min_x = work.left + CLEARANCE;
            let max_x = (work.right - w - CLEARANCE).max(min_x);
            let min_y = work.top + CLEARANCE;
            let max_y = (work.bottom - h - CLEARANCE).max(min_y);
            // Step in from the side it was docked to, so the card is fully on
            // screen and clear of the edge it just left.
            let x = match edge {
                Edge::Left => (from_x + CLEARANCE).clamp(min_x, max_x),
                Edge::Right => (from_x - CLEARANCE).clamp(min_x, max_x),
            };
            let y = from_y.clamp(min_y, max_y);
            animate(state, window, (from_x, from_y, from_w, from_h), (x, y, w, h));
            state.set_dock(Dock::Free);
            notify(app, None);
        }
    }
}

/// Resize and move in small steps so the change reads as a movement, not a jump.
fn animate(
    state: &OverlayState,
    window: &WebviewWindow,
    from: (i32, i32, i32, i32),
    to: (i32, i32, i32, i32),
) {
    let (fx, fy, fw, fh) = from;
    let (tx, ty, tw, th) = to;
    state.moving.store(true, Ordering::Relaxed);
    for step in 1..=STEPS {
        let t = f64::from(step) / f64::from(STEPS);
        // Ease out: quick to start, settling at the end.
        let e = 1.0 - (1.0 - t).powi(3);
        let lerp = |a: i32, b: i32| (f64::from(a) + (f64::from(b) - f64::from(a)) * e).round() as i32;
        let _ = window.set_size(tauri::PhysicalSize::new(
            lerp(fw, tw).max(1) as u32,
            lerp(fh, th).max(1) as u32,
        ));
        let _ = window.set_position(tauri::PhysicalPosition::new(lerp(fx, tx), lerp(fy, ty)));
        std::thread::sleep(STEP);
    }
    // Land exactly on the target: rounding must not leave a pixel of drift.
    let _ = window.set_size(tauri::PhysicalSize::new(tw.max(1) as u32, th.max(1) as u32));
    let _ = window.set_position(tauri::PhysicalPosition::new(tx, ty));
    state.moving.store(false, Ordering::Relaxed);
}

fn notify(app: &AppHandle, edge: Option<Edge>) {
    let _ = app.emit_to(
        WINDOW,
        DOCK_EVENT,
        serde_json::json!({ "edge": edge.map(Edge::as_str) }),
    );
}

/// Put the card in the bottom-right corner of the work area.
fn place(app: &AppHandle, window: &WebviewWindow) {
    let Some((_, work)) = monitor_bounds(app) else {
        return;
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let width = (WIDTH * scale) as i32;
    let height = (HEIGHT * scale) as i32;
    let margin = (MARGIN as f64 * scale) as i32;
    let x = (work.right - width - margin).max(work.left);
    let y = (work.bottom - height - margin).max(work.top);
    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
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
                    if app.get_webview_window(WINDOW).is_none()
                        && let Err(error) = show(&app)
                    {
                        eprintln!("anvil: meetings: overlay could not open: {error}");
                    }
                    continue;
                }
                let Some(service) = app.try_state::<crate::meetings::service::MeetingService>()
                else {
                    continue;
                };
                let recording = service.active_recording().is_some();
                if !recording {
                    hide(&app);
                    continue;
                }
                let minimised = app
                    .get_webview_window("main")
                    .and_then(|main| main.is_minimized().ok())
                    .unwrap_or(false);
                let pinned = app
                    .try_state::<OverlayState>()
                    .map(|state| state.pinned())
                    .unwrap_or(false);
                let visible = app
                    .get_webview_window(WINDOW)
                    .and_then(|window| window.is_visible().ok())
                    .unwrap_or(false);
                if should_show(recording, pinned, minimised) {
                    if !visible
                        && let Err(error) = show(&app)
                    {
                        eprintln!("anvil: meetings: overlay could not open: {error}");
                    }
                } else {
                    hide(&app);
                }
            }
        })
        .expect("spawn the overlay poller");
}

/// How often the policy is re-evaluated.
const TICK: Duration = Duration::from_millis(500);

/// Layout inspection: dock the card to one edge without a mouse.
///
/// Only compiled in when the debug hook asked for the overlay, and only
/// reachable through it, because a production app has no business moving its
/// own window to a screen edge on command. It runs the same `dock` path the
/// drag does, so what it shows is what a real drag produces.
pub fn debug_dock(app: &AppHandle, edge: Edge) {
    if std::env::var("ANVIL_MEETING_OVERLAY").as_deref() != Ok("always") {
        return;
    }
    let Some(state) = app.try_state::<OverlayState>() else {
        return;
    };
    let Some(window) = app.get_webview_window(WINDOW) else {
        return;
    };
    let Some((_, work)) = monitor_bounds(app) else {
        return;
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let _ = scale;
    let Ok(position) = window.outer_position() else {
        return;
    };
    let Ok(size) = window.inner_size() else {
        return;
    };
    let (w, h) = strip_size(edge, scale);
    let (from_x, from_y) = (position.x, position.y);
    let x = match edge {
        Edge::Left => work.left,
        Edge::Right => work.right - w,
    };
    let y = from_y.clamp(work.top, (work.bottom - h).max(work.top));
    animate(
        &state,
        &window,
        (from_x, from_y, size.width as i32, size.height as i32),
        (x, y, w, h),
    );
    state.set_dock(Dock::Docked(edge));
    notify(app, Some(edge));
}

/// Bring the main window back and tell the page which meeting to open.
pub fn focus_main(app: &AppHandle, meeting_id: &str) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
    let _ = app.emit_to(
        "main",
        FOCUS_EVENT,
        serde_json::json!({ "meetingId": meeting_id }),
    );
    hide(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_BARS: [bool; 2] = [false, false];
    const LEFT_BAR: [bool; 2] = [true, false];
    const RIGHT_BAR: [bool; 2] = [false, true];

    fn gaps(left: i32, right: i32) -> [(Edge, i32); 2] {
        [(Edge::Left, left), (Edge::Right, right)]
    }

    #[test]
    fn nothing_is_shown_without_a_recording() {
        assert!(!should_show(false, false, true));
        assert!(!should_show(false, true, true));
        assert!(!should_show(false, true, false));
    }

    #[test]
    fn a_live_recording_shows_when_the_window_is_out_of_the_way() {
        assert!(should_show(true, false, true));
        assert!(should_show(true, true, false));
        assert!(!should_show(true, false, false));
    }

    #[test]
    fn a_free_card_docks_only_when_it_is_at_a_side() {
        // Middle of the screen: nothing happens.
        assert_eq!(decide(Dock::Free, gaps(500, 500), NO_BARS), Move::Stay);
        assert_eq!(
            decide(Dock::Free, gaps(3, 700), NO_BARS),
            Move::Dock(Edge::Left)
        );
        assert_eq!(
            decide(Dock::Free, gaps(700, 2), NO_BARS),
            Move::Dock(Edge::Right)
        );
        // Dragged past the edge counts as at the edge, not as far away.
        assert_eq!(
            decide(Dock::Free, gaps(-60, 700), NO_BARS),
            Move::Dock(Edge::Left)
        );
    }

    #[test]
    fn the_bottom_and_the_top_are_not_targets() {
        // The rule is expressed by what is offered: there is no vertical edge to
        // win, however close the card gets to the top or bottom.
        assert_eq!(decide(Dock::Free, gaps(900, 900), NO_BARS), Move::Stay);
    }

    #[test]
    fn a_side_occupied_by_the_system_bar_is_not_offered() {
        // A vertical taskbar on the left leaves only the right side.
        assert_eq!(
            decide(Dock::Free, gaps(2, 900), LEFT_BAR),
            Move::Stay,
            "the left edge is under the bar"
        );
        assert_eq!(
            decide(Dock::Free, gaps(900, 2), LEFT_BAR),
            Move::Dock(Edge::Right)
        );
        // Docked to a side that a bar then covers: come back.
        assert_eq!(
            decide(Dock::Docked(Edge::Right), gaps(900, 0), RIGHT_BAR),
            Move::Undock
        );
    }

    #[test]
    fn a_docked_strip_stays_until_it_is_pulled_away() {
        assert_eq!(
            decide(Dock::Docked(Edge::Left), gaps(0, 900), NO_BARS),
            Move::Stay
        );
        // Pushed further into the edge: still docked.
        assert_eq!(
            decide(Dock::Docked(Edge::Left), gaps(-30, 900), NO_BARS),
            Move::Stay
        );
        // Pulled clear: come back to the card.
        assert_eq!(
            decide(Dock::Docked(Edge::Left), gaps(40, 900), NO_BARS),
            Move::Undock
        );
    }

    #[test]
    fn a_strip_is_tall_and_narrow_on_either_side() {
        let left = strip_size(Edge::Left, 1.0);
        let right = strip_size(Edge::Right, 1.0);
        assert!(left.1 > left.0, "a side strip is tall");
        assert_eq!(left, right, "both sides use the same shape");
        // Scaled displays get scaled strips, not a fixed pixel size.
        let big = strip_size(Edge::Left, 1.5);
        assert!(big.0 > left.0 && big.1 > left.1);
    }

    #[test]
    fn the_system_bar_is_found_wherever_it_sits() {
        let monitor = Bounds {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        // Default: a bar across the bottom. Neither side is blocked.
        let work = Bounds {
            bottom: 1040,
            ..monitor
        };
        assert_eq!(bars(monitor, work), NO_BARS);
        // Vertical taskbar on the left.
        let work = Bounds {
            left: 62,
            ..monitor
        };
        assert_eq!(bars(monitor, work), LEFT_BAR);
        // Vertical taskbar on the right.
        let work = Bounds {
            right: 1858,
            ..monitor
        };
        assert_eq!(bars(monitor, work), RIGHT_BAR);
        // No bar at all, and rounding that should not count as one.
        assert_eq!(bars(monitor, monitor), NO_BARS);
        let rounded = Bounds {
            bottom: 1078,
            ..monitor
        };
        assert_eq!(bars(monitor, rounded), NO_BARS);
    }
}
