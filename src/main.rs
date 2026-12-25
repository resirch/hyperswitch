#![windows_subsystem = "windows"]

mod config;
mod focus;
mod hook;
mod icon_draw;
mod input;
mod network_icon;
mod overlay;
mod startup;
mod state;
mod updater;
mod windows_enum;
mod win_event;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use config::Config;
use state::AppState;

const TRAY_UID: u32 = 1;
const ID_TRAY_RELOAD: u32 = 1001;
const ID_TRAY_EXIT: u32 = 1002;
const ID_TRAY_SHOW_TITLE: u32 = 1003;
const ID_TRAY_CURRENT_MONITOR: u32 = 1004;
const ID_TRAY_STARTUP: u32 = 1005;

fn parse_startup_cli_arg<I, S>(args: I) -> Option<bool>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    for arg in args {
        match arg.as_ref() {
            "--enable-startup" => return Some(true),
            "--disable-startup" => return Some(false),
            _ => {}
        }
    }
    None
}

fn main() {
    if let Some(enabled) = parse_startup_cli_arg(std::env::args().skip(1)) {
        if let Ok(mut config) = Config::load_or_create() {
            config.run_on_startup = enabled;
            let _ = config.save();
        }
        let _ = startup::sync(enabled);
        return;
    }

    unsafe {
        // Use per-monitor-v2 DPI awareness so GetWindowRect, monitor metrics,
        // and WH_MOUSE_LL's physical cursor coordinates share one coordinate space.
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_err() {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
        }

        // Single instance guard. A non-elevated launch gets access denied, not
        // "already exists", when the running instance is elevated.
        let Ok(_mutex) = CreateMutexW(None, true, w!("Global\\HyperswitchSingleInstance")) else {
            return;
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }

        let config = match Config::load_or_create() {
            Ok(config) => {
                startup::sync_in_background(config.run_on_startup);
                config
            }
            // Leave the sign-in task alone: we do not know what the user wants.
            Err(e) => {
                show_config_error(&e);
                Config::default()
            }
        };
        let auto_check_updates = config.auto_check_updates;

        if overlay::register_class().is_err() {
            return;
        }
        let hwnd = match overlay::create_overlay() {
            Ok(h) => h,
            Err(_) => return,
        };
        set_window_icons(hwnd);

        state::init(AppState {
            overlay: hwnd,
            overlay_dpi: 96,
            visible: false,
            all_windows: Vec::new(),
            windows: Vec::new(),
            selected: 0,
            pending_commit: None,
            previous_foreground: None,
            restore_previous_on_hide: false,
            config,
            recent_hwnds: Vec::new(),
            refreshing: false,
            refresh_pending: false,
            rendering: false,
            stale_icons: Vec::new(),
            lctrl: false,
            rctrl: false,
            gctrl: false,
            lalt: false,
            ralt: false,
            galt: false,
            lwin: false,
            rwin: false,
            lshift: false,
            rshift: false,
            gshift: false,
        });

        if hook::install().is_err() {
            return;
        }
        if win_event::install().is_err() {
            return;
        }

        // Seed MRU and build the window list on the message loop thread so
        // hook/win-event callbacks never contend with startup enumeration.
        let fg = GetForegroundWindow();
        state::with(|st| {
            if windows_enum::is_switchable_window(fg) {
                st.touch_recent(fg);
            }
        });
        let _ = PostMessageW(Some(hwnd), state::WM_HS_INIT, WPARAM(0), LPARAM(0));

        add_tray_icon(hwnd);
        updater::spawn_update_check(auto_check_updates);

        // Standard message loop.
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Cleanup.
        remove_tray_icon(hwnd);
        hook::uninstall();
        win_event::uninstall();
        startup::wait_for_background();
    }
}

/// Resource id of the embedded application icon (see build.rs).
const APP_ICON_ID: PCWSTR = PCWSTR(1 as *const u16);

/// Load the embedded application icon (resource id 1) at the requested size.
/// Falls back to the stock application icon if the resource is missing.
pub fn load_app_icon(cx: i32, cy: i32) -> HICON {
    unsafe {
        let hinstance = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(_) => return LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
        };

        let try_image = |w: i32, h: i32, flags: IMAGE_FLAGS| -> Option<HICON> {
            LoadImageW(
                Some(hinstance.into()),
                APP_ICON_ID,
                IMAGE_ICON,
                w,
                h,
                flags,
            )
            .ok()
            .filter(|handle| !handle.0.is_null())
            .map(|handle| HICON(handle.0))
        };

        if cx > 0 && cy > 0 {
            if let Some(icon) = try_image(cx, cy, LR_DEFAULTCOLOR) {
                return icon;
            }
        }

        if let Some(icon) = try_image(0, 0, LR_DEFAULTCOLOR | LR_DEFAULTSIZE) {
            return icon;
        }

        for size in [256i32, 128, 64, 48, 32, 16] {
            if let Some(icon) = try_image(size, size, LR_DEFAULTCOLOR) {
                return icon;
            }
        }

        if let Ok(icon) = LoadIconW(Some(hinstance.into()), APP_ICON_ID) {
            if !icon.0.is_null() {
                return icon;
            }
        }

        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

/// Assign large and small icons to a window (Task Manager, Alt+Tab, etc.).
pub fn set_window_icons(hwnd: HWND) {
    unsafe {
        let big = load_app_icon(GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON));
        let small = load_app_icon(
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
        );
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_BIG as usize)),
            Some(LPARAM(big.0 as isize)),
        );
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            Some(WPARAM(ICON_SMALL as usize)),
            Some(LPARAM(small.0 as isize)),
        );
    }
}

fn add_tray_icon(hwnd: HWND) {
    unsafe {
        let hicon = load_app_icon(
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
        );
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: state::WM_HS_TRAY,
            hIcon: hicon,
            ..Default::default()
        };
        let tip = "Hyperswitch";
        for (i, c) in tip.encode_utf16().enumerate() {
            if i < nid.szTip.len() - 1 {
                nid.szTip[i] = c;
            }
        }
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

/// Show the tray right-click menu (Reload config / Exit).
pub fn show_tray_menu(hwnd: HWND) {
    unsafe {
        let menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return,
        };
        // Reflect current values so the checkmarks are accurate.
        let (show_title, current_monitor_only, run_on_startup) =
            state::with(|st| {
                (
                    st.config.show_title,
                    st.config.current_monitor_only,
                    st.config.run_on_startup,
                )
            })
            .unwrap_or((true, false, false));
        let check = |on: bool| if on { MF_CHECKED } else { MF_UNCHECKED };

        let _ = AppendMenuW(
            menu,
            MF_STRING | check(show_title),
            ID_TRAY_SHOW_TITLE as usize,
            w!("Show title"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING | check(current_monitor_only),
            ID_TRAY_CURRENT_MONITOR as usize,
            w!("Current monitor only"),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING | check(run_on_startup),
            ID_TRAY_STARTUP as usize,
            w!("Run on startup"),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_RELOAD as usize, w!("Reload config"));
        let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_EXIT as usize, w!("Exit"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);

        // Required by Win32 so TrackPopupMenu dismisses properly on outside clicks.
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
            pt.x,
            pt.y,
            Some(0),
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
    }
}

fn save_config(config: &Config) {
    if let Err(e) = config.save() {
        show_config_error(&e);
    }
}

/// Tell the user their config file has a problem. Shown from its own thread
/// because the caller's also runs the global input hooks.
fn show_config_error(error: &std::io::Error) {
    let text = format!(
        "Hyperswitch could not use {}.\n\n{error}\n\nThe file was not changed. Fix it, then choose Reload config from the tray menu.",
        Config::config_path().display()
    );
    let _ = std::thread::Builder::new()
        .name("config-error".into())
        .spawn(move || unsafe {
            MessageBoxW(
                None,
                &HSTRING::from(text),
                w!("Hyperswitch"),
                MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
            )
        });
}

/// Handle a WM_COMMAND from the tray menu.
pub fn handle_command(hwnd: HWND, id: u32) {
    match id {
        ID_TRAY_RELOAD => match Config::load_or_create() {
            Ok(cfg) => {
                startup::sync_in_background(cfg.run_on_startup);
                state::with(|st| st.config = cfg);
            }
            Err(e) => show_config_error(&e),
        },
        ID_TRAY_SHOW_TITLE => {
            state::with(|st| {
                st.config.show_title = !st.config.show_title;
                save_config(&st.config);
            });
        }
        ID_TRAY_CURRENT_MONITOR => {
            state::with(|st| {
                st.config.current_monitor_only = !st.config.current_monitor_only;
                save_config(&st.config);
            });
        }
        ID_TRAY_STARTUP => {
            state::with(|st| {
                st.config.run_on_startup = !st.config.run_on_startup;
                save_config(&st.config);
                startup::sync_in_background(st.config.run_on_startup);
            });
        }
        ID_TRAY_EXIT => unsafe {
            let _ = DestroyWindow(hwnd);
        },
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::parse_startup_cli_arg;

    #[test]
    fn parses_startup_cli_flags() {
        assert_eq!(parse_startup_cli_arg(["--enable-startup"]), Some(true));
        assert_eq!(parse_startup_cli_arg(["--disable-startup"]), Some(false));
        assert_eq!(parse_startup_cli_arg(["--other"]), None);
        assert_eq!(parse_startup_cli_arg::<_, &str>([]), None);
    }
}
