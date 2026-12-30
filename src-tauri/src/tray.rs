//! System tray / menu-bar control and the close-to-background window helpers.
//!
//! Closing Anvil's main window hides it instead of ending the host: scheduled
//! runs, background workers and an active recording keep running. The tray
//! menu is the way back in on Windows and Linux; clicking the Dock icon does the
//! same on macOS. `closeToBackground` in preferences.json controls whether the
//! close button hides or really closes the app.

use std::sync::{Mutex, OnceLock};

use tauri::{AppHandle, Manager};

/// Tray icon id.
pub const TRAY_ID: &str = "anvil-tray";
/// Menu-item ids; kept stable so existing menu events survive a language refresh.
const MENU_SHOW: &str = "anvil-tray-show";
const MENU_NEW: &str = "anvil-tray-new";
const MENU_SETTINGS: &str = "anvil-tray-settings";
const MENU_HIDE: &str = "anvil-tray-hide";
const MENU_QUIT: &str = "anvil-tray-quit";
/// Event telling the page to start a blank conversation (tray "New chat").
pub const NEW_SESSION_EVENT: &str = "anvil://tray-new-session";
/// Event telling the page to open settings (tray "Settings").
pub const OPEN_SETTINGS_EVENT: &str = "anvil://tray-open-settings";

fn log_info(app: &AppHandle, message: impl Into<String>) {
    let message = message.into();
    if let Some(host) = app.try_state::<crate::state::HostState>() {
        host.config.log.info(&message);
    } else {
        crate::log::info(&message);
    }
}

fn log_error(app: &AppHandle, message: impl Into<String>) {
    let message = message.into();
    if let Some(host) = app.try_state::<crate::state::HostState>() {
        host.config.log.error(&message);
    } else {
        crate::log::error(&message);
    }
}

/// The main window handle for window-level calls (show, hide, focus, visibility).
///
/// Deliberately `get_window`, never `get_webview_window`: Tauri's
/// `get_webview_window("main")` answers `None` as soon as the main window owns a
/// second webview — every browser-pane tab is a child webview of that window —
/// because `Window::is_webview_window` requires all webviews of the window to
/// carry the window's own label. With a kept browser tab open that made a close
/// with `closeToBackground=true` log "the main window is unavailable to hide"
/// and leave the window on screen, and every reopen path equally dead. The plain
/// `Window` handle exists whenever the window does. Shared with the other
/// host modules that call window-level methods on the main window (dialogs,
/// meeting overlay focus and the focus poller).
pub(crate) fn main_window(app: &AppHandle) -> Option<tauri::Window> {
    app.get_window("main")
}

/// Show, unminimize and focus the main window.
///
/// Win32 window and focus calls (`ShowWindow`, `SetForegroundWindow`,
/// `AttachThreadInput`, `SetFocus`) are thread-affine: call this on the main
/// thread. Background retries marshal onto the main thread with
/// `AppHandle::run_on_main_thread` before calling here.
pub fn show_main_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.show();
    }
    let Some(window) = main_window(app) else {
        log_error(app, "tray: the main window is unavailable to show");
        return;
    };
    #[cfg(not(target_os = "windows"))]
    {
        if let Err(error) = window.unminimize() {
            log_error(app, format!("tray: main window unminimize failed: {error}"));
        }
        if let Err(error) = window.show() {
            log_error(app, format!("tray: main window show failed: {error}"));
        }
        if let Err(error) = window.set_focus() {
            log_error(app, format!("tray: main window focus failed: {error}"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        // First update tao's cached flags, then let Win32 restore the real
        // window state, then focus again through Tauri so the cache agrees.
        if let Err(error) = window.unminimize() {
            log_error(app, format!("tray: main window unminimize failed: {error}"));
        }
        if let Err(error) = window.show() {
            log_error(app, format!("tray: main window show failed: {error}"));
        }
        if let Err(error) = native::activate_window(app) {
            log_error(
                app,
                format!("tray: native window activation failed: {error}"),
            );
        }
        if let Err(error) = window.set_focus() {
            log_error(app, format!("tray: main window focus failed: {error}"));
        }
        // Windows can finish a minimize/restore animation after these calls
        // return. One delayed check catches that without stealing focus forever.
        native::schedule_retry(app);
    }
    // The browser pane is a child webview, not DOM: after a hide/show the
    // pane's first bounds report should place it again.
    crate::browser::settle_later(app);
}

/// Hide the main window without destroying it or stopping background work.
///
/// Returns `true` when the platform confirms the window is no longer visible.
/// Like [`show_main_window`], Win32 visibility calls are thread-affine, so
/// callers must be on the main thread; delayed retries marshal with
/// `AppHandle::run_on_main_thread` first.
pub fn hide_main_window(app: &AppHandle) -> bool {
    let Some(window) = main_window(app) else {
        log_error(app, "tray: the main window is unavailable to hide");
        return false;
    };
    let mut ok = true;
    #[cfg(target_os = "windows")]
    let hwnd = match window.hwnd() {
        Ok(raw) => {
            let hwnd = raw.0;
            // SAFETY: `hwnd` comes from the live main window. ShowWindow only
            // changes that window's visibility and is safe from this thread.
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                    hwnd,
                    windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
                );
            }
            Some(hwnd)
        }
        Err(error) => {
            ok = false;
            log_error(
                app,
                format!("tray: main window native handle failed: {error}"),
            );
            None
        }
    };
    if let Err(error) = window.hide() {
        ok = false;
        log_error(app, format!("tray: main window hide failed: {error}"));
    }
    #[cfg(target_os = "windows")]
    if let Some(hwnd) = hwnd {
        // SAFETY: same live window handle; verify the native window is really
        // hidden and fall back to a direct SW_HIDE if tao's call was lost.
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                IsWindowVisible, SW_HIDE, ShowWindow,
            };
            if IsWindowVisible(hwnd) != 0 {
                ShowWindow(hwnd, SW_HIDE);
                if IsWindowVisible(hwnd) != 0 {
                    ok = false;
                    log_error(app, "tray: main window is still visible after hide");
                }
            }
        }
    }
    ok
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
mod native {
    use super::*;
    use std::time::Duration;
    use tauri::image::Image;
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use tauri::{AppHandle, Emitter, Wry};

    struct Labels {
        show: &'static str,
        new_chat: &'static str,
        settings: &'static str,
        hide: &'static str,
        quit: &'static str,
    }

    fn labels(language: &str) -> Labels {
        if language == "en-US" {
            Labels {
                show: "Open Anvil",
                new_chat: "New conversation",
                settings: "Settings",
                hide: "Hide to background",
                quit: "Quit Anvil",
            }
        } else {
            Labels {
                show: "打开 Anvil",
                new_chat: "新建会话",
                settings: "设置",
                hide: "隐藏到后台",
                quit: "退出 Anvil",
            }
        }
    }

    /// Live handles to the one tray menu, updated in place on language change.
    /// Rebuilding the menu on every preference write could drop or race an open
    /// tray menu, which made menu actions appear to do nothing.
    struct TrayHandles {
        show: MenuItem<Wry>,
        new_chat: MenuItem<Wry>,
        settings: MenuItem<Wry>,
        hide: MenuItem<Wry>,
        quit: MenuItem<Wry>,
    }

    static HANDLES: OnceLock<Mutex<Option<TrayHandles>>> = OnceLock::new();

    fn handles() -> &'static Mutex<Option<TrayHandles>> {
        HANDLES.get_or_init(|| Mutex::new(None))
    }

    fn build_menu(app: &AppHandle, language: &str) -> tauri::Result<(Menu<Wry>, TrayHandles)> {
        let labels = labels(language);
        let show = MenuItem::with_id(app, MENU_SHOW, labels.show, true, None::<&str>)?;
        let new_chat = MenuItem::with_id(app, MENU_NEW, labels.new_chat, true, None::<&str>)?;
        let settings = MenuItem::with_id(app, MENU_SETTINGS, labels.settings, true, None::<&str>)?;
        let hide = MenuItem::with_id(app, MENU_HIDE, labels.hide, true, None::<&str>)?;
        let separator = PredefinedMenuItem::separator(app)?;
        let quit = MenuItem::with_id(app, MENU_QUIT, labels.quit, true, None::<&str>)?;
        let menu = Menu::with_items(
            app,
            &[&show, &new_chat, &settings, &hide, &separator, &quit],
        )?;
        Ok((
            menu,
            TrayHandles {
                show,
                new_chat,
                settings,
                hide,
                quit,
            },
        ))
    }

    /// Emit a page event only after the restored window has had a moment to
    /// become visible; WebView2 drops events delivered while it is minimised or
    /// hidden. Runs on a worker so the menu callback never blocks the loop, but
    /// every window call (visibility check and re-show) is marshalled onto the
    /// main thread because Win32 window state is thread-affine. The event
    /// itself is queued on the main thread after any re-show delay, and the
    /// main thread is never slept.
    fn emit_after_show(app: &AppHandle, event: &'static str, what: &'static str) {
        let worker = app.clone();
        let spawned = std::thread::Builder::new()
            .name("tray-menu-event".to_string())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(120));
                let (shown_tx, shown_rx) = std::sync::mpsc::channel();
                let dispatch = worker.clone();
                let handle = worker.clone();
                if let Err(error) = dispatch.run_on_main_thread(move || {
                    let app = handle;
                    let mut reshown = false;
                    if main_window(&app)
                        .and_then(|window| window.is_visible().ok())
                        == Some(false)
                    {
                        log_info(
                            &app,
                            format!("tray: main window not visible before {what}; re-showing"),
                        );
                        show_main_window(&app);
                        reshown = true;
                    }
                    let _ = shown_tx.send(reshown);
                }) {
                    log_error(
                        &worker,
                        format!(
                            "tray: {what} visibility check could not reach the main thread: {error}"
                        ),
                    );
                    return;
                }
                let reshown = shown_rx
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap_or_else(|_| {
                        log_error(
                            &worker,
                            format!("tray: {what} visibility check did not answer in time"),
                        );
                        false
                    });
                if reshown {
                    std::thread::sleep(Duration::from_millis(120));
                }
                let dispatch = worker.clone();
                let handle = worker.clone();
                if let Err(error) = dispatch.run_on_main_thread(move || {
                    if let Err(error) = handle.emit(event, ()) {
                        log_error(&handle, format!("tray: {what} event failed: {error}"));
                    }
                }) {
                    log_error(
                        &worker,
                        format!(
                            "tray: {what} event could not reach the main thread: {error}"
                        ),
                    );
                }
            });
        if let Err(error) = spawned {
            log_error(app, format!("tray: {what} event thread failed: {error}"));
        }
    }

    pub fn setup(app: &tauri::App, language: &str) -> tauri::Result<()> {
        let handle = app.handle();
        let (menu, tray_handles) = build_menu(handle, language)?;
        // Raw RGBA avoids pulling in PNG decoding just for one 32x32 icon.
        // Non-macOS platforms use the color icon generated from
        // icons/32x32.png; macOS uses the monochrome menu-bar template so the
        // system colors it for light and dark menu bars.
        #[cfg(target_os = "macos")]
        let icon = Image::new(include_bytes!("../icons/tray-template-32.rgba"), 32, 32);
        #[cfg(not(target_os = "macos"))]
        let icon = Image::new(include_bytes!("../icons/tray-32.rgba"), 32, 32);
        TrayIconBuilder::with_id(TRAY_ID)
            .menu(&menu)
            .icon(icon)
            .icon_as_template(cfg!(target_os = "macos"))
            .tooltip("Anvil")
            .show_menu_on_left_click(false)
            .on_menu_event(|app, event| match event.id().as_ref() {
                MENU_SHOW => {
                    log_info(app, format!("tray: menu {MENU_SHOW}"));
                    show_main_window(app);
                }
                MENU_NEW => {
                    log_info(app, format!("tray: menu {MENU_NEW}"));
                    show_main_window(app);
                    emit_after_show(app, NEW_SESSION_EVENT, "new session");
                }
                MENU_SETTINGS => {
                    log_info(app, format!("tray: menu {MENU_SETTINGS}"));
                    show_main_window(app);
                    emit_after_show(app, OPEN_SETTINGS_EVENT, "settings");
                }
                MENU_HIDE => {
                    log_info(app, format!("tray: menu {MENU_HIDE}"));
                    let _ = hide_main_window(app);
                }
                MENU_QUIT => {
                    log_info(app, format!("tray: menu {MENU_QUIT}"));
                    app.exit(0);
                }
                _ => {}
            })
            .on_tray_icon_event(|tray, event| match event {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => {
                    log_info(tray.app_handle(), "tray: icon restore");
                    show_main_window(tray.app_handle());
                }
                _ => {}
            })
            .build(app)?;
        match handles().lock() {
            Ok(mut slot) => *slot = Some(tray_handles),
            Err(_) => {
                log_error(handle, "tray: menu handles lock was poisoned");
            }
        }
        Ok(())
    }

    pub fn refresh_language(app: &AppHandle, language: &str) {
        let worker = app.clone();
        let language = language.to_string();
        // Updating menu items calls into the main thread and waits for it to
        // answer, so it must run on a worker: this is called from the sync
        // preference command, which itself runs on the main loop.
        let spawned = std::thread::Builder::new()
            .name("tray-language".to_string())
            .spawn(move || {
                let items = {
                    let guard = match handles().lock() {
                        Ok(guard) => guard,
                        Err(_) => {
                            log_error(
                                &worker,
                                "tray: language refresh skipped: menu handles lock poisoned",
                            );
                            return;
                        }
                    };
                    match guard.as_ref() {
                        Some(handles) => Some((
                            handles.show.clone(),
                            handles.new_chat.clone(),
                            handles.settings.clone(),
                            handles.hide.clone(),
                            handles.quit.clone(),
                        )),
                        None => None,
                    }
                };
                let Some((show, new_chat, settings, hide, quit)) = items else {
                    log_error(
                        &worker,
                        "tray: language refresh skipped: tray menu is not ready",
                    );
                    return;
                };
                let labels = labels(&language);
                for (name, item, text) in [
                    ("show", &show, labels.show),
                    ("new", &new_chat, labels.new_chat),
                    ("settings", &settings, labels.settings),
                    ("hide", &hide, labels.hide),
                    ("quit", &quit, labels.quit),
                ] {
                    if let Err(error) = item.set_text(text) {
                        log_error(
                            &worker,
                            format!("tray: could not update {name} menu label: {error}"),
                        );
                    }
                }
            });
        if let Err(error) = spawned {
            log_error(app, format!("tray: language refresh thread failed: {error}"));
        }
    }

    #[cfg(target_os = "windows")]
    mod win32 {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::Duration;

        use tauri::{AppHandle, Manager};
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic,
            IsWindowVisible, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        };

        use super::log_error;
        use crate::tray::main_window;

        static SHOW_GENERATION: AtomicU64 = AtomicU64::new(0);

        fn main_hwnd(app: &AppHandle) -> Result<HWND, String> {
            let window = main_window(app)
                .ok_or_else(|| "the main window is unavailable".to_string())?;
            let raw = window
                .hwnd()
                .map_err(|error| format!("main window handle: {error}"))?;
            Ok(raw.0)
        }

        fn needs_activation(hwnd: HWND) -> bool {
            // SAFETY: these queries only read the live window and desktop state.
            unsafe {
                IsIconic(hwnd) != 0 || IsWindowVisible(hwnd) == 0 || GetForegroundWindow() != hwnd
            }
        }

        /// Restore, show and foreground a window through Win32 rather than
        /// trusting tao's cached `minimized`/`visible` flags after a long run.
        pub fn activate_hwnd(hwnd: HWND) {
            // SAFETY: `hwnd` is the live main window handle; every call below
            // is a user32 window/thread-input call on that handle.
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                ShowWindow(hwnd, SW_SHOW);
                BringWindowToTop(hwnd);
                let focused = SetForegroundWindow(hwnd);
                let foreground = GetForegroundWindow();
                if focused == 0 || foreground != hwnd {
                    // Windows only lets the foreground process change focus.
                    // Attach our input queue to the foreground thread while we
                    // make the switch, then detach immediately.
                    let foreground_thread = if !foreground.is_null() {
                        GetWindowThreadProcessId(foreground, std::ptr::null_mut())
                    } else {
                        0
                    };
                    let current_thread = GetCurrentThreadId();
                    let attached = foreground_thread != 0
                        && foreground_thread != current_thread
                        && AttachThreadInput(foreground_thread, current_thread, 1) != 0;
                    BringWindowToTop(hwnd);
                    SetForegroundWindow(hwnd);
                    SetFocus(hwnd);
                    if attached {
                        AttachThreadInput(foreground_thread, current_thread, 0);
                    }
                }
                // A final restore in case the foreground switch happened while
                // the minimize animation was still settling.
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                    BringWindowToTop(hwnd);
                    SetForegroundWindow(hwnd);
                }
            }
        }

        pub fn activate_window(app: &AppHandle) -> Result<(), String> {
            let hwnd = main_hwnd(app)?;
            activate_hwnd(hwnd);
            if needs_activation(hwnd) {
                // One immediate second pass handles focus refusal without
                // waiting for the delayed retry.
                activate_hwnd(hwnd);
            }
            Ok(())
        }

        pub fn schedule_retry(app: &AppHandle) {
            let token = SHOW_GENERATION
                .fetch_add(1, Ordering::SeqCst)
                .wrapping_add(1);
            let worker = app.clone();
            let spawned = std::thread::Builder::new()
                .name("tray-show-retry".to_string())
                .spawn(move || {
                    std::thread::sleep(Duration::from_millis(120));
                    // The worker only sleeps. `main_hwnd`, tao window calls and
                    // every Win32 focus/visibility call must run on the main
                    // thread, so dispatch one closure that re-checks the
                    // generation token and state before touching the window.
                    let dispatch = worker.clone();
                    let handle = worker.clone();
                    if let Err(error) = dispatch.run_on_main_thread(move || {
                        let app = handle;
                        if SHOW_GENERATION.load(Ordering::SeqCst) != token {
                            return;
                        }
                        let hwnd = match main_hwnd(&app) {
                            Ok(hwnd) => hwnd,
                            Err(error) => {
                                log_error(&app, format!("tray: retry skipped: {error}"));
                                return;
                            }
                        };
                        if !needs_activation(hwnd) {
                            return;
                        }
                        if let Some(window) = main_window(&app) {
                            let _ = window.unminimize();
                            let _ = window.show();
                        }
                        activate_hwnd(hwnd);
                        if let Some(window) = main_window(&app) {
                            let _ = window.set_focus();
                        }
                        if needs_activation(hwnd) {
                            log_error(
                                &app,
                                "tray: main window is still not visible/foreground after retry",
                            );
                        }
                    }) {
                        log_error(
                            &worker,
                            format!("tray: show retry could not reach the main thread: {error}"),
                        );
                    }
                });
            if let Err(error) = spawned {
                log_error(app, format!("tray: show retry thread failed: {error}"));
            }
        }
    }

    #[cfg(target_os = "windows")]
    pub use win32::{activate_window, schedule_retry};

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn tray_icon_bytes_are_32px_rgba_and_the_template_differs() {
            let color = include_bytes!("../icons/tray-32.rgba");
            let template = include_bytes!("../icons/tray-template-32.rgba");
            assert_eq!(color.len(), 32 * 32 * 4);
            assert_eq!(template.len(), 32 * 32 * 4);
            assert_ne!(color.as_slice(), template.as_slice());
        }

        #[test]
        fn tray_menu_labels_follow_the_ui_language() {
            let zh = labels("zh-CN");
            assert_eq!(zh.show, "打开 Anvil");
            assert_eq!(zh.new_chat, "新建会话");
            assert_eq!(zh.settings, "设置");
            assert_eq!(zh.hide, "隐藏到后台");
            assert_eq!(zh.quit, "退出 Anvil");
            let en = labels("en-US");
            assert_eq!(en.show, "Open Anvil");
            assert_eq!(en.new_chat, "New conversation");
            assert_eq!(en.settings, "Settings");
            assert_eq!(en.hide, "Hide to background");
            assert_eq!(en.quit, "Quit Anvil");
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
mod native {
    use super::*;

    pub fn setup(_app: &tauri::App, _language: &str) -> tauri::Result<()> {
        Ok(())
    }

    pub fn refresh_language(_app: &AppHandle, _language: &str) {}
}

pub use native::{refresh_language, setup};
