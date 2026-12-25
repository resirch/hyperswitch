use std::time::{Duration, Instant};

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, TRUE, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    SHGetFileInfoW, SHGetImageList, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SYSICONINDEX,
    SHIL_EXTRALARGE, SHIL_JUMBO,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::icon_draw::IconArtCache;

/// One enumerated, alt-tab-able top-level window.
#[derive(Clone, Default)]
pub struct WindowInfo {
    pub hwnd: HWND,
    /// Thread and process that created `hwnd`. Windows recycles handles, so
    /// these tell a known window apart from a new one with the same handle.
    pub owner: (u32, u32),
    /// When `icon` was fetched; None while it still has to be.
    pub icon_loaded: Option<Instant>,
    pub title: String,
    pub icon: HICON,
    /// True when this process owns `icon` and must call `DestroyIcon` on drop.
    pub icon_owned: bool,
    /// Display-ready icon pixels, filled in the first time the icon is drawn.
    pub art: IconArtCache,
}

/// Release icons created by shell APIs (`SHGetFileInfo`, image list, etc.).
pub fn free_window_icons(windows: &[WindowInfo]) {
    unsafe {
        for w in windows {
            if w.icon_owned && !w.icon.0.is_null() {
                let _ = DestroyIcon(w.icon);
            }
        }
    }
}

struct Enumeration<'a> {
    known: &'a [WindowId],
    list: Vec<WindowInfo>,
}

/// Identity of a window: its handle plus the thread and process that own it.
pub type WindowId = (HWND, (u32, u32));

impl WindowInfo {
    pub fn id(&self) -> WindowId {
        (self.hwnd, self.owner)
    }
}

/// Enumerate all alt-tab-able windows in top-to-bottom Z-order. Asking the
/// shell for an icon takes milliseconds, so windows in `known` come back
/// without one and the caller moves over the icon it already has.
pub fn enumerate_windows(known: &[WindowId]) -> Vec<WindowInfo> {
    let mut state = Enumeration {
        known,
        list: Vec::new(),
    };
    let ptr = &mut state as *mut Enumeration as isize;
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(ptr));
    }
    state.list
}

/// How long an icon is kept before the shell is asked again, so an updated app
/// or a one-off bad answer does not stick until its window closes.
const ICON_MAX_AGE: Duration = Duration::from_secs(10 * 60);

/// Windows whose icon can be kept by the next refresh. Icons that belong to the
/// window itself are left out, as the app may change or destroy them. At most
/// one outdated icon is left out too, so reloading never adds up to a stall.
pub fn windows_with_reusable_icons(windows: &[WindowInfo], now: Instant) -> Vec<WindowId> {
    let age = |w: &WindowInfo| w.icon_loaded.map(|t| now.saturating_duration_since(t));
    let outdated = windows
        .iter()
        .filter(|w| w.icon_owned && age(w) > Some(ICON_MAX_AGE))
        .max_by_key(|w| age(w))
        .map(WindowInfo::id);
    windows
        .iter()
        .filter(|w| w.icon_owned)
        .map(WindowInfo::id)
        .filter(|id| Some(*id) != outdated)
        .collect()
}

/// Give each window in `fresh` the icon its entry in `old` already owns. What
/// is left in `old` is no longer listed and can be freed. Returns false when a
/// `known` window lost its old entry in the meantime and is left without one.
pub fn reuse_icons(
    fresh: &mut [WindowInfo],
    old: &mut Vec<WindowInfo>,
    known: &[WindowId],
) -> bool {
    let mut complete = true;
    for w in fresh.iter_mut().filter(|w| w.icon.0.is_null()) {
        if let Some(pos) = old.iter().position(|o| o.icon_owned && o.id() == w.id()) {
            let title = std::mem::take(&mut w.title);
            *w = WindowInfo {
                title,
                ..old.swap_remove(pos)
            };
        } else if known.contains(&w.id()) {
            complete = false;
        }
    }
    complete
}

extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        if is_alt_tab_window(hwnd) {
            let state = &mut *(lparam.0 as *mut Enumeration);
            let title = get_window_title(hwnd);
            if !title.is_empty() {
                let owner = window_owner(hwnd);
                let (icon, icon_owned) = if state.known.contains(&(hwnd, owner)) {
                    (HICON::default(), false)
                } else {
                    get_window_icon_with_ownership(hwnd)
                };
                state.list.push(WindowInfo {
                    hwnd,
                    owner,
                    icon_loaded: (!icon.0.is_null()).then(Instant::now),
                    title,
                    icon,
                    icon_owned,
                    art: IconArtCache::default(),
                });
            }
        }
    }
    TRUE
}

unsafe fn window_owner(hwnd: HWND) -> (u32, u32) {
    let mut pid = 0;
    let tid = GetWindowThreadProcessId(hwnd, Some(&mut pid));
    (tid, pid)
}

/// Return true when `hwnd` is a normal alt-tab target (visible, titled, etc.).
pub fn is_switchable_window(hwnd: HWND) -> bool {
    unsafe { is_alt_tab_window(hwnd) }
}

/// Standard "is this in the Alt+Tab list" test plus DWM-cloak filtering.
unsafe fn is_alt_tab_window(hwnd: HWND) -> bool {
    if !IsWindowVisible(hwnd).as_bool() {
        return false;
    }

    // Resolve to the root owner, then to its last visible popup. If that is
    // not this window, it isn't the alt-tab representative.
    let mut walk = GetAncestor(hwnd, GA_ROOTOWNER);
    loop {
        let try_hwnd = last_active_popup(walk);
        if try_hwnd == walk {
            break;
        }
        if IsWindowVisible(try_hwnd).as_bool() {
            break;
        }
        walk = try_hwnd;
    }
    if walk != hwnd {
        return false;
    }

    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
        return false;
    }

    if is_cloaked(hwnd) {
        return false;
    }

    true
}

unsafe fn last_active_popup(hwnd: HWND) -> HWND {
    let popup = GetLastActivePopup(hwnd);
    if popup.0.is_null() {
        hwnd
    } else {
        popup
    }
}

unsafe fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let res = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        std::mem::size_of::<u32>() as u32,
    );
    res.is_ok() && cloaked != 0
}

/// Read a window's title via GetWindowTextW.
pub fn get_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

/// Best-effort icon retrieval. Prefers a high-resolution source (jumbo/extra
/// large system image-list icon for the owning exe) so the icon stays sharp
/// when drawn scaled down. Falls back to the window's own icon, the class icon,
/// and finally the standard large exe icon.
fn get_window_icon_with_ownership(hwnd: HWND) -> (HICON, bool) {
    unsafe {
        // 1. High-res icon from the system image list (256px jumbo / 48px
        //    extra-large), downscaled cleanly by DrawIconEx.
        if let Some(icon) = exe_icon_with(hwnd, jumbo_exe_icon) {
            return (icon, true);
        }

        // 2. The window's own icon (big, then small variants).
        for icon_type in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
            let mut result: usize = 0;
            let sent = SendMessageTimeoutW(
                hwnd,
                WM_GETICON,
                WPARAM(icon_type as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                WM_GETICON_TIMEOUT_MS,
                Some(&mut result as *mut usize),
            );
            if sent.0 == 0 {
                break;
            }
            if result != 0 {
                return (HICON(result as *mut _), false);
            }
        }

        // 3. The window class icon.
        for idx in [GCLP_HICON, GCLP_HICONSM] {
            let handle = GetClassLongPtrW(hwnd, idx);
            if handle != 0 {
                return (HICON(handle as *mut _), false);
            }
        }

        // 4. The standard large process executable icon.
        if let Some(icon) = exe_icon_with(hwnd, exe_icon) {
            return (icon, true);
        }

        (HICON::default(), false)
    }
}

const WM_GETICON_TIMEOUT_MS: u32 = 30;

/// Prefer the window's own icon for display. Safe to call outside of
/// `EnumWindows` (e.g. while painting the overlay). SendMessage during
/// enumeration caused intermittent startup crashes.
pub fn get_window_icon_for_display(hwnd: HWND) -> HICON {
    unsafe {
        for icon_type in [ICON_BIG, ICON_SMALL2, ICON_SMALL] {
            let mut result: usize = 0;
            let sent = SendMessageTimeoutW(
                hwnd,
                WM_GETICON,
                WPARAM(icon_type as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                WM_GETICON_TIMEOUT_MS,
                Some(&mut result as *mut usize),
            );
            if sent.0 == 0 {
                break;
            }
            if result != 0 {
                return HICON(result as *mut _);
            }
        }
        HICON::default()
    }
}

const ICON_SMALL: i32 = 0;
const ICON_BIG: i32 = 1;
const ICON_SMALL2: i32 = 2;

/// Resolve the owning process's full image path into `buf`, returning its
/// length in UTF-16 code units (0 on failure).
unsafe fn process_image_path(hwnd: HWND, buf: &mut [u16]) -> u32 {
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == 0 {
        return 0;
    }
    let process = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
        Ok(p) => p,
        Err(_) => return 0,
    };
    let mut size = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(
        process,
        PROCESS_NAME_FORMAT(0),
        PWSTR(buf.as_mut_ptr()),
        &mut size,
    );
    let _ = CloseHandle(process);
    if ok.is_err() {
        0
    } else {
        size
    }
}

/// Null-terminated exe path, as the shell icon functions expect it.
type ExePath = [u16; 1024];

/// Run a shell icon lookup for the window's exe. When the server of a network
/// share is gone the shell can block for tens of seconds, and this thread also
/// runs the global input hooks, so those lookups get a thread and a time limit.
unsafe fn exe_icon_with(hwnd: HWND, lookup: unsafe fn(&ExePath) -> Option<HICON>) -> Option<HICON> {
    let mut path = [0u16; 1024];
    if process_image_path(hwnd, &mut path) == 0 {
        return None;
    }
    if crate::network_icon::is_network_path(&path) {
        let limit = crate::network_icon::TIMEOUT;
        crate::network_icon::with_time_limit(limit, move || lookup(&path))
    } else {
        lookup(&path)
    }
}

/// Fetch the largest available icon for the window's exe from the shell system
/// image list (jumbo 256px, then extra-large 48px).
unsafe fn jumbo_exe_icon(path: &ExePath) -> Option<HICON> {
    let mut info = SHFILEINFOW::default();
    let res = SHGetFileInfoW(
        windows::core::PCWSTR(path.as_ptr()),
        FILE_FLAGS_AND_ATTRIBUTES(0),
        Some(&mut info),
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_SYSICONINDEX,
    );
    if res == 0 {
        return None;
    }
    let index = info.iIcon;

    for shil in [SHIL_JUMBO, SHIL_EXTRALARGE] {
        if let Ok(list) = SHGetImageList::<IImageList>(shil as i32) {
            if let Ok(icon) = list.GetIcon(index, ILD_TRANSPARENT.0) {
                if !icon.0.is_null() {
                    return Some(icon);
                }
            }
        }
    }
    None
}

unsafe fn exe_icon(path: &ExePath) -> Option<HICON> {
    let mut info = SHFILEINFOW::default();
    let res = SHGetFileInfoW(
        windows::core::PCWSTR(path.as_ptr()),
        FILE_FLAGS_AND_ATTRIBUTES(0),
        Some(&mut info),
        std::mem::size_of::<SHFILEINFOW>() as u32,
        SHGFI_ICON | SHGFI_LARGEICON,
    );
    if res != 0 && !info.hIcon.0.is_null() {
        Some(info.hIcon)
    } else {
        None
    }
}

/// Ask a window to close gracefully (posts WM_CLOSE so the app can run its own
/// shutdown / save prompts).
pub fn close_window(hwnd: HWND) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// The monitor currently containing the mouse cursor.
pub fn cursor_monitor() -> HMONITOR {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
    }
}

/// The monitor that a window is (mostly) on.
pub fn window_monitor(hwnd: HWND) -> HMONITOR {
    unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(hwnd: usize, pid: u32, title: &str, icon: usize) -> WindowInfo {
        let mut w = WindowInfo::default();
        w.hwnd = HWND(hwnd as *mut _);
        w.owner = (1, pid);
        w.title = title.into();
        w.icon = HICON(icon as *mut _);
        w.icon_owned = icon != 0;
        w.icon_loaded = w.icon_owned.then(Instant::now);
        w
    }

    #[test]
    fn known_windows_keep_their_icon_and_take_the_new_title() {
        let mut old = vec![window(1, 10, "old", 100), window(2, 20, "closed", 200)];
        let mut fresh = vec![window(3, 30, "new", 300), window(1, 10, "renamed", 0)];
        let known = [old[0].id(), old[1].id()];
        assert!(reuse_icons(&mut fresh, &mut old, &known));

        assert_eq!(fresh[0].icon.0 as usize, 300);
        assert_eq!(fresh[1].icon.0 as usize, 100);
        assert!(fresh[1].icon_owned);
        assert_eq!(fresh[1].title, "renamed");
        // Only the closed window is left for the caller to free.
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].icon.0 as usize, 200);
    }

    #[test]
    fn a_recycled_handle_does_not_inherit_the_old_icon() {
        let mut old = vec![window(1, 10, "old", 100)];
        let mut fresh = vec![window(1, 11, "other app", 0)];
        reuse_icons(&mut fresh, &mut old, &[]);
        assert!(fresh[0].icon.0.is_null());
        assert_eq!(old.len(), 1);
    }

    #[test]
    fn an_entry_removed_during_the_refresh_is_reported() {
        let known = [window(1, 10, "app", 100).id()];
        let mut fresh = vec![window(1, 10, "app", 0)];
        assert!(!reuse_icons(&mut fresh, &mut Vec::new(), &known));
    }

    #[test]
    fn one_outdated_icon_is_reloaded_per_refresh() {
        let mut windows: Vec<_> = (1..=4).map(|i| window(i, 10, "app", i)).collect();
        windows[3].icon_owned = false;
        let now = Instant::now();
        assert_eq!(windows_with_reusable_icons(&windows, now).len(), 3);

        let later = now + ICON_MAX_AGE * 2;
        assert_eq!(windows_with_reusable_icons(&windows, later).len(), 2);
    }
}
