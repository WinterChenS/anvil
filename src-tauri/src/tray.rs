//! System tray / menu-bar control and the close-to-background window helpers.
//!
//! Closing Anvil's main window hides it instead of ending the host: scheduled
//! runs, background workers and an active recording keep running. The tray
//! menu is the way back in on Windows and Linux; clicking the Dock icon does the
//! same on macOS. `closeToBackground` in preferences.json controls whether the
//! close button hides or really closes the app.

use tauri::{AppHandle, Manager};

/// Tray icon id.
pub const TRAY_ID: &str = "anvil-tray";
/// Menu-item ids; kept stable so a language refresh can rebuild the menu.
const MENU_SHOW: &str = "anvil-tray-show";
const MENU_NEW: &str = "anvil-tray-new";
const MENU_SETTINGS: &str = "anvil-tray-settings";
const MENU_HIDE: &str = "anvil-tray-hide";
const MENU_QUIT: &str = "anvil-tray-quit";
/// Event telling the page to start a blank conversation (tray "New chat").
pub const NEW_SESSION_EVENT: &str = "anvil://tray-new-session";
/// Event telling the page to open settings (tray "Settings").
pub const OPEN_SETTINGS_EVENT: &str = "anvil://tray-open-settings";

/// Show, unminimize and focus the main window.
pub fn show_main_window(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.show();
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        // The browser pane is a child webview, not DOM: after a hide/show the
        // pane's first bounds report should place it again.
        crate::browser::settle_later(app);
    }
}

/// Hide the main window without destroying it or stopping background work.
pub fn hide_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
mod native {
    use super::*;
    use tauri::image::Image;
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use tauri::{AppHandle, Emitter};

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

    fn build_menu(app: &AppHandle, language: &str) -> tauri::Result<Menu<tauri::Wry>> {
        let labels = labels(language);
        let show = MenuItem::with_id(app, MENU_SHOW, labels.show, true, None::<&str>)?;
        let new_chat = MenuItem::with_id(app, MENU_NEW, labels.new_chat, true, None::<&str>)?;
        let settings = MenuItem::with_id(app, MENU_SETTINGS, labels.settings, true, None::<&str>)?;
        let hide = MenuItem::with_id(app, MENU_HIDE, labels.hide, true, None::<&str>)?;
        let separator = PredefinedMenuItem::separator(app)?;
        let quit = MenuItem::with_id(app, MENU_QUIT, labels.quit, true, None::<&str>)?;
        Menu::with_items(
            app,
            &[&show, &new_chat, &settings, &hide, &separator, &quit],
        )
    }

    pub fn setup(app: &tauri::App, language: &str) -> tauri::Result<()> {
        let handle = app.handle();
        let menu = build_menu(handle, language)?;
        // Raw RGBA avoids pulling in PNG decoding just for one 32x32 icon; it
        // is generated from icons/32x32.png and kept beside the other icons.
        let icon = Image::new(include_bytes!("../icons/tray-32.rgba"), 32, 32);
        TrayIconBuilder::with_id(TRAY_ID)
            .menu(&menu)
            .icon(icon)
            .tooltip("Anvil")
            .show_menu_on_left_click(false)
            .on_menu_event(|app, event| match event.id().as_ref() {
                MENU_SHOW => show_main_window(app),
                MENU_NEW => {
                    show_main_window(app);
                    let _ = app.emit(NEW_SESSION_EVENT, ());
                }
                MENU_SETTINGS => {
                    show_main_window(app);
                    let _ = app.emit(OPEN_SETTINGS_EVENT, ());
                }
                MENU_HIDE => hide_main_window(app),
                MENU_QUIT => app.exit(0),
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
                } => show_main_window(tray.app_handle()),
                _ => {}
            })
            .build(app)?;
        Ok(())
    }

    pub fn refresh_language(app: &AppHandle, language: &str) {
        let app = app.clone();
        let language = language.to_string();
        // Menu construction hops to the main thread; do it from a worker so a
        // sync preference command never waits on the event loop it may be on.
        std::thread::spawn(move || {
            if let Some(tray) = app.tray_by_id(TRAY_ID)
                && let Ok(menu) = build_menu(&app, &language)
            {
                let _ = tray.set_menu(Some(menu));
            }
        });
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn tray_menu_labels_follow_the_ui_language() {
            let zh = labels("zh-CN");
            assert_eq!(zh.show, "打开 Anvil");
            assert_eq!(zh.new_chat, "新建会话");
            assert_eq!(zh.hide, "隐藏到后台");
            assert_eq!(zh.quit, "退出 Anvil");
            let en = labels("en-US");
            assert_eq!(en.show, "Open Anvil");
            assert_eq!(en.new_chat, "New conversation");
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
