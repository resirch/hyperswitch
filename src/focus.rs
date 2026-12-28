use windows::Win32::Foundation::HWND;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, GetAsyncKeyState, SetActiveWindow, SetFocus, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_LMENU, VK_MENU, VK_RMENU,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindow,
    SetForegroundWindow, ShowWindow, SW_RESTORE,
};

/// Tag passed in `dwExtraInfo` for our synthetic key events so the low-level
/// keyboard hook ignores our own injected events instead of mutating modifier
/// tracking.
pub const SYNTHETIC_KEY_EXTRA_INFO: usize = 0x4853_594E;

unsafe fn async_key_down(vk: VIRTUAL_KEY) -> bool {
    (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0
}

/// Virtual key code that Windows leaves unassigned, so no app reacts to it.
const VK_UNASSIGNED: u8 = 0xE8;

/// Tap a key that does nothing while the hold modifiers are down. The focused
/// app never sees the cycle key because the hook swallows it, so without this a
/// quick Alt+Tab looks like a lone Alt tap and opens the app's menu bar (or the
/// Start menu, when Win is the only modifier).
pub fn mask_modifier_tap() {
    unsafe {
        for flags in [KEYBD_EVENT_FLAGS(0), KEYEVENTF_KEYUP] {
            keybd_event(VK_UNASSIGNED, 0, flags, SYNTHETIC_KEY_EXTRA_INFO);
        }
    }
}

/// Relax Windows' foreground lock with a synthetic ALT event without clearing
/// a physically held Alt modifier (e.g. while the user is holding the hyperkey).
unsafe fn nudge_foreground_lock() {
    if async_key_down(VK_LMENU) {
        keybd_event(
            VK_LMENU.0 as u8,
            0,
            KEYBD_EVENT_FLAGS(0),
            SYNTHETIC_KEY_EXTRA_INFO,
        );
    } else if async_key_down(VK_RMENU) {
        keybd_event(
            VK_RMENU.0 as u8,
            0,
            KEYEVENTF_EXTENDEDKEY,
            SYNTHETIC_KEY_EXTRA_INFO,
        );
    } else {
        keybd_event(
            VK_MENU.0 as u8,
            0,
            KEYBD_EVENT_FLAGS(0),
            SYNTHETIC_KEY_EXTRA_INFO,
        );
        keybd_event(
            VK_MENU.0 as u8,
            0,
            KEYEVENTF_KEYUP,
            SYNTHETIC_KEY_EXTRA_INFO,
        );
    }
}

unsafe fn attach_and_focus(target: HWND) {
    let foreground = GetForegroundWindow();
    let our_thread = GetCurrentThreadId();
    let fg_thread = if foreground.0.is_null() {
        0
    } else {
        GetWindowThreadProcessId(foreground, None)
    };
    let target_thread = GetWindowThreadProcessId(target, None);

    let attached_fg = fg_thread != 0 && fg_thread != our_thread;
    let attached_tg =
        target_thread != 0 && target_thread != our_thread && target_thread != fg_thread;

    if attached_fg {
        let _ = AttachThreadInput(our_thread, fg_thread, true);
    }
    if attached_tg {
        let _ = AttachThreadInput(our_thread, target_thread, true);
    }

    let _ = BringWindowToTop(target);
    let _ = SetForegroundWindow(target);
    let _ = SetActiveWindow(target);
    let _ = SetFocus(Some(target));

    if attached_tg {
        let _ = AttachThreadInput(our_thread, target_thread, false);
    }
    if attached_fg {
        let _ = AttachThreadInput(our_thread, fg_thread, false);
    }
}

/// Reliably bring `target` to the foreground, trying a clean native handoff
/// first (which succeeds immediately while our overlay owns foreground) and
/// falling back to thread-input attachment and a safe ALT nudge if needed.
pub fn focus_window(target: HWND) {
    if target.0.is_null() {
        return;
    }

    unsafe {
        if !IsWindow(Some(target)).as_bool() {
            return;
        }

        // Restore if minimized.
        if IsIconic(target).as_bool() {
            let _ = ShowWindow(target, SW_RESTORE);
        }

        if GetForegroundWindow() == target {
            return;
        }

        let _ = BringWindowToTop(target);
        let _ = SetForegroundWindow(target);
        if GetForegroundWindow() == target {
            return;
        }

        attach_and_focus(target);
        if GetForegroundWindow() == target {
            return;
        }

        nudge_foreground_lock();
        attach_and_focus(target);
    }
}

/// Bring the switcher overlay itself to the foreground so fullscreen / FPS
/// games receive `WM_ACTIVATE(WA_INACTIVE)` / `WM_ACTIVATEAPP(FALSE)` and
/// release per-frame `SetCursorPos`, `ClipCursor`, DirectInput, and foreground
/// Raw Input locks.
pub unsafe fn activate_overlay(hwnd: HWND) -> bool {
    if hwnd.0.is_null() || !IsWindow(Some(hwnd)).as_bool() {
        return false;
    }
    if GetForegroundWindow() == hwnd {
        return true;
    }

    let _ = BringWindowToTop(hwnd);
    let _ = SetForegroundWindow(hwnd);
    if GetForegroundWindow() == hwnd {
        return true;
    }

    attach_and_focus(hwnd);
    if GetForegroundWindow() == hwnd {
        return true;
    }

    nudge_foreground_lock();
    attach_and_focus(hwnd);
    GetForegroundWindow() == hwnd
}
