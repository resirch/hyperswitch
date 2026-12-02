use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    ClipCursor, GetClipCursor, GetForegroundWindow, GetSystemMetrics, LoadCursorW, SetCursor,
    SetWindowPos, ShowCursor, HWND_TOPMOST, IDC_ARROW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
};

use crate::focus;

fn is_cursor_clipped(clip: RECT, virtual_screen: RECT) -> bool {
    if virtual_screen.right <= virtual_screen.left || virtual_screen.bottom <= virtual_screen.top {
        return true;
    }
    clip.left > virtual_screen.left
        || clip.top > virtual_screen.top
        || clip.right < virtual_screen.right
        || clip.bottom < virtual_screen.bottom
}

unsafe fn virtual_screen_rect() -> RECT {
    let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
    let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
    let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

/// Ensure the cursor is not confined to a sub-rectangle of the virtual desktop.
/// Cheap to call from high-frequency paths (`WM_MOUSEMOVE` / watchdog timer)
/// because it only calls `ClipCursor(None)` when a clip rect is actually active.
pub unsafe fn ensure_cursor_unclipped() {
    let mut clip = RECT::default();
    if GetClipCursor(&mut clip).is_err() || is_cursor_clipped(clip, virtual_screen_rect()) {
        let _ = ClipCursor(None);
    }
}

/// Ensure our thread's cursor display counter is >= 0 without inflating it on
/// repeated calls.
pub unsafe fn ensure_cursor_visible() {
    let mut count = ShowCursor(true);
    if count > 0 {
        ShowCursor(false);
    } else {
        while count < 0 {
            count = ShowCursor(true);
        }
    }
}

/// Display the standard arrow cursor on the current thread.
pub unsafe fn set_arrow_cursor() {
    if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
        SetCursor(Some(arrow));
    }
}

/// Fast, hook-safe initial unlock called when the switcher activates so any
/// existing cursor confinement is dropped before `WM_HS_SHOW` completes.
pub unsafe fn unlock_cursor() {
    let _ = ClipCursor(None);
    ensure_cursor_visible();
}

/// Unlock and keep the cursor freely movable and visible across the entire
/// virtual desktop while the overlay is active.
///
/// Capturing mouse input on the foreground overlay does NOT restrict cursor
/// movement; it routes mouse/cursor messages to our thread so underlying games
/// cannot hide the cursor via `WM_SETCURSOR -> SetCursor(NULL)` or their own
/// `ShowCursor(FALSE)` display counter when the pointer moves off the overlay.
pub unsafe fn unlock_cursor_for_overlay(hwnd: HWND) {
    let _ = ClipCursor(None);
    ensure_cursor_visible();
    if GetForegroundWindow() == hwnd {
        let _ = SetCapture(hwnd);
    }
    set_arrow_cursor();
}

/// Re-assert cursor freedom while the overlay remains visible in case a game
/// frame in flight re-clips the cursor or reclaims foreground focus.
pub unsafe fn maintain_overlay_cursor(hwnd: HWND, previous_foreground: Option<HWND>) {
    ensure_cursor_unclipped();
    if let Some(prev) = previous_foreground {
        if !prev.0.is_null() && prev != hwnd && GetForegroundWindow() == prev {
            focus::activate_overlay(hwnd);
            raise_overlay(hwnd);
        }
    }
    if GetForegroundWindow() == hwnd {
        if GetCapture() != hwnd {
            let _ = SetCapture(hwnd);
        }
        ensure_cursor_visible();
        set_arrow_cursor();
    }
}

/// Release overlay mouse capture before hiding or handing focus to another window.
pub unsafe fn release_overlay_cursor(hwnd: HWND) {
    if GetCapture() == hwnd {
        let _ = ReleaseCapture();
    }
}

/// Keep the overlay above borderless and many fullscreen windows without
/// changing activation state.
pub unsafe fn raise_overlay(hwnd: HWND) {
    let _ = SetWindowPos(
        hwnd,
        Some(HWND_TOPMOST),
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
    );
    // Re-assert topmost after any competing fullscreen HWND may have claimed Z-order.
    let _ = SetWindowPos(
        hwnd,
        Some(HWND_TOPMOST),
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_confined_cursor_rects() {
        let desktop = RECT {
            left: -1920,
            top: 0,
            right: 2560,
            bottom: 1440,
        };
        assert!(!is_cursor_clipped(desktop, desktop));
        // 1x1 center lock used by FPS games.
        assert!(is_cursor_clipped(
            RECT {
                left: 960,
                top: 540,
                right: 961,
                bottom: 541,
            },
            desktop
        ));
        // Single-monitor clip on a multi-monitor setup.
        assert!(is_cursor_clipped(
            RECT {
                left: 0,
                top: 0,
                right: 2560,
                bottom: 1440,
            },
            desktop
        ));
    }

    #[test]
    fn empty_virtual_screen_defaults_to_clipped() {
        let empty = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        assert!(is_cursor_clipped(empty, empty));
    }

    #[test]
    fn ensure_cursor_visible_does_not_inflate_display_counter() {
        unsafe {
            ensure_cursor_visible();
            let baseline = ShowCursor(true);
            ShowCursor(false);

            for _ in 0..5 {
                ensure_cursor_visible();
            }

            let after = ShowCursor(true);
            ShowCursor(false);
            assert_eq!(after, baseline);
            assert!(baseline >= 1);
        }
    }
}