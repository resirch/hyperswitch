use std::cell::Cell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::focus;
use crate::input;
use crate::settings;
use crate::state::{self, AppState, ModKind};
use crate::windows_enum::{self, close_window};

thread_local! {
    static HOOK: Cell<HHOOK> = const { Cell::new(HHOOK(std::ptr::null_mut())) };
    static MOUSE_HOOK: Cell<HHOOK> = const { Cell::new(HHOOK(std::ptr::null_mut())) };
}

/// Install the low-level keyboard and mouse hooks on the current thread.
pub fn install() -> windows::core::Result<()> {
    unsafe {
        let h = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0)?;
        HOOK.with(|c| c.set(h));
        let m = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0)?;
        MOUSE_HOOK.with(|c| c.set(m));
        Ok(())
    }
}

/// Remove the hooks (best effort).
pub fn uninstall() {
    for cell in [&HOOK, &MOUSE_HOOK] {
        cell.with(|c| {
            let h = c.get();
            if !h.0.is_null() {
                unsafe {
                    let _ = UnhookWindowsHookEx(h);
                }
                c.set(HHOOK(std::ptr::null_mut()));
            }
        });
    }
}

extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            if kb.dwExtraInfo == focus::SYNTHETIC_KEY_EXTRA_INFO {
                return CallNextHookEx(None, code, wparam, lparam);
            }
            let vk = kb.vkCode;
            let msg = wparam.0 as u32;
            let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
            let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;

            if (is_down || is_up)
                && (settings::on_key(vk, is_down) || handle_key(vk, is_down, is_up))
            {
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let ms = &*(lparam.0 as *const MSLLHOOKSTRUCT);
            if handle_mouse(wparam.0 as u32, ms.pt) {
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

/// Mouse handling while the overlay is visible. Returns true to swallow the
/// event. Clicking outside the icon row cancels the switch; left-clicking an
/// icon selects and commits it; middle-clicking an icon closes that window.
fn handle_mouse(msg: u32, pt: POINT) -> bool {
    state::try_with(|st| {
        if !st.visible {
            return false;
        }
        let overlay = st.overlay;
        let hit = crate::overlay::item_index_at(
            overlay,
            st.config.icon_size,
            st.windows.len(),
            st.overlay_dpi,
            pt,
        );

        match msg {
            WM_LBUTTONDOWN => {
                if let Some(idx) = hit {
                    st.selected = idx;
                    st.pending_commit = st.windows.get(idx).map(|w| w.hwnd);
                    st.visible = false;
                    st.restore_previous_on_hide = false;
                    post(overlay, state::WM_HS_COMMIT);
                } else {
                    st.pending_commit = None;
                    st.visible = false;
                    st.restore_previous_on_hide = true;
                    post(overlay, state::WM_HS_HIDE);
                }
                true
            }
            WM_RBUTTONDOWN => {
                // Any right click cancels.
                st.pending_commit = None;
                st.visible = false;
                st.restore_previous_on_hide = true;
                post(overlay, state::WM_HS_HIDE);
                true
            }
            WM_MOUSEMOVE => {
                // Keep the cursor free if a background game frame re-clipped it.
                unsafe {
                    input::ensure_cursor_unclipped();
                }
                // Hover-to-select. Never swallow movement so the cursor keeps
                // moving normally; commit still happens on modifier release.
                if let Some(idx) = hit {
                    if st.selected != idx {
                        st.selected = idx;
                        post(overlay, state::WM_HS_UPDATE);
                    }
                }
                false
            }
            WM_MBUTTONDOWN => {
                if let Some(idx) = hit {
                    let removed = st.windows[idx].clone();
                    let target = removed.hwnd;
                    close_window(target);
                    if st.previous_foreground.map(|h| h.0) == Some(target.0) {
                        st.previous_foreground = None;
                    }
                    st.windows.remove(idx);
                    st.all_windows.retain(|w| w.hwnd.0 != target.0);
                    st.release_window_icon(&removed);
                    st.recent_hwnds.retain(|h| h.0 != target.0);
                    if st.windows.is_empty() {
                        st.pending_commit = None;
                        st.visible = false;
                        st.restore_previous_on_hide = true;
                        post(overlay, state::WM_HS_HIDE);
                    } else {
                        if st.selected > idx {
                            st.selected -= 1;
                        }
                        if st.selected >= st.windows.len() {
                            st.selected = st.windows.len() - 1;
                        }
                        // Resize for the new count and repaint without re-enumerating
                        // the window that was just sent WM_CLOSE asynchronously.
                        post(overlay, state::WM_HS_UPDATE);
                    }
                } else {
                    st.pending_commit = None;
                    st.visible = false;
                    st.restore_previous_on_hide = true;
                    post(overlay, state::WM_HS_HIDE);
                }
                true
            }
            _ => false,
        }
    })
    .unwrap_or(false)
}

/// Core state machine. Returns true if the key should be swallowed.
fn handle_key(vk: u32, is_down: bool, is_up: bool) -> bool {
    state::try_with(|st| {
        // Reconcile tracked modifiers with Windows' authoritative live key
        // state, then apply this in-flight event (GetAsyncKeyState has not
        // yet updated for `vk` while WH_KEYBOARD_LL is running).
        sync_modifiers_from_os(st);
        update_modifier(st, vk, is_down);

        let overlay = st.overlay;
        let cycle = st.config.cycle_vk().0 as u32;

        // Cycle / activate key.
        if is_down && vk == cycle {
            if !st.visible {
                if st.all_hold_mods_down() {
                    let fg = unsafe { GetForegroundWindow() };
                    if windows_enum::is_switchable_window(fg) {
                        st.touch_recent(fg);
                    }
                    st.previous_foreground = if !fg.0.is_null() && fg != overlay {
                        Some(fg)
                    } else {
                        None
                    };
                    st.restore_previous_on_hide = false;
                    // Keep WH_KEYBOARD_LL fast (<1ms): use the cached MRU list
                    // immediately and let WM_HS_SHOW refresh asynchronously off
                    // the hook path.
                    st.prepare_cached_windows();
                    st.pending_commit = None;
                    st.selected = if st.windows.len() > 1 { 1 } else { 0 };
                    st.visible = true;
                    focus::mask_modifier_tap();
                    unsafe {
                        input::unlock_cursor();
                    }
                    post(overlay, state::WM_HS_SHOW);
                    return true;
                }
                return false;
            } else {
                if st.reverse_held() {
                    st.select_prev();
                } else {
                    st.select_next();
                }
                post(overlay, state::WM_HS_UPDATE);
                return true;
            }
        }

        // Navigation / cancel while visible.
        if st.visible && is_down {
            let key = VIRTUAL_KEY(vk as u16);
            let mut swallow = true;
            match key {
                VK_TAB => {
                    if st.shift() {
                        st.select_prev();
                    } else {
                        st.select_next();
                    }
                    post(overlay, state::WM_HS_UPDATE);
                }
                VK_RIGHT | VK_DOWN => {
                    st.select_next();
                    post(overlay, state::WM_HS_UPDATE);
                }
                VK_LEFT | VK_UP => {
                    st.select_prev();
                    post(overlay, state::WM_HS_UPDATE);
                }
                VK_ESCAPE => {
                    st.pending_commit = None;
                    st.visible = false;
                    st.restore_previous_on_hide = true;
                    post(overlay, state::WM_HS_HIDE);
                }
                _ => swallow = false,
            }
            if swallow {
                return true;
            }
        }

        // Another shortcut while the overlay is open (e.g. hyper+Space for an app
        // launcher): cancel without committing and let the key through.
        if st.visible && is_down && should_cancel_on_other_key(st, vk, cycle) {
            st.pending_commit = None;
            st.visible = false;
            st.restore_previous_on_hide = false;
            post(overlay, state::WM_HS_HIDE);
            return false;
        }

        // Commit as soon as no configured hold-modifier remains held (checked on
        // any key-up so even a missed modifier-up followed by cycle-key-up still
        // commits immediately).
        if is_up && st.visible && !st.any_hold_mod_held() {
            st.pending_commit = st.windows.get(st.selected).map(|w| w.hwnd);
            st.visible = false;
            post(overlay, state::WM_HS_COMMIT);
        }

        false
    })
    .unwrap_or(false)
}

fn post(hwnd: HWND, msg: u32) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
    }
}

unsafe fn async_key_down(vk: VIRTUAL_KEY) -> bool {
    (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0
}

/// Sync all tracked modifier flags directly from Windows' authoritative live
/// async key state so a missed key-up (UAC, lock screen, exclusive fullscreen
/// transition, or hook timeout) can never leave a modifier stuck down.
pub fn sync_modifiers_from_os(st: &mut AppState) {
    unsafe {
        st.lctrl = async_key_down(VK_LCONTROL);
        st.rctrl = async_key_down(VK_RCONTROL);
        st.gctrl = !st.lctrl && !st.rctrl && async_key_down(VK_CONTROL);

        st.lalt = async_key_down(VK_LMENU);
        st.ralt = async_key_down(VK_RMENU);
        st.galt = !st.lalt && !st.ralt && async_key_down(VK_MENU);

        st.lwin = async_key_down(VK_LWIN);
        st.rwin = async_key_down(VK_RWIN);

        st.lshift = async_key_down(VK_LSHIFT);
        st.rshift = async_key_down(VK_RSHIFT);
        st.gshift = !st.lshift && !st.rshift && async_key_down(VK_SHIFT);

        st.hold_key_down = st.config.hold_vk().is_some_and(|vk| async_key_down(vk));
    }
}

fn update_modifier(st: &mut AppState, vk: u32, is_down: bool) {
    let key = VIRTUAL_KEY(vk as u16);
    if st.config.hold_vk() == Some(key) {
        st.hold_key_down = is_down;
    }
    match key {
        VK_LCONTROL => {
            st.lctrl = is_down;
            if !is_down {
                st.gctrl = false;
            }
        }
        VK_RCONTROL => {
            st.rctrl = is_down;
            if !is_down {
                st.gctrl = false;
            }
        }
        VK_CONTROL => {
            if is_down {
                st.gctrl = true;
            } else {
                st.lctrl = false;
                st.rctrl = false;
                st.gctrl = false;
            }
        }
        VK_LMENU => {
            st.lalt = is_down;
            if !is_down {
                st.galt = false;
            }
        }
        VK_RMENU => {
            st.ralt = is_down;
            if !is_down {
                st.galt = false;
            }
        }
        VK_MENU => {
            if is_down {
                st.galt = true;
            } else {
                st.lalt = false;
                st.ralt = false;
                st.galt = false;
            }
        }
        VK_LWIN => st.lwin = is_down,
        VK_RWIN => st.rwin = is_down,
        VK_LSHIFT => {
            st.lshift = is_down;
            if !is_down {
                st.gshift = false;
            }
        }
        VK_RSHIFT => {
            st.rshift = is_down;
            if !is_down {
                st.gshift = false;
            }
        }
        VK_SHIFT => {
            if is_down {
                st.gshift = true;
            } else {
                st.lshift = false;
                st.rshift = false;
                st.gshift = false;
            }
        }
        _ => {}
    }
}

/// True when a key down should dismiss the overlay without committing so another
/// hyperkey chord can run (cycle/navigation/modifier keys are excluded,
/// and so is the hold key, which auto-repeats while it is held).
fn should_cancel_on_other_key(st: &AppState, vk: u32, cycle: u32) -> bool {
    let is_hold_key = st.config.hold_vk().is_some_and(|k| k.0 as u32 == vk);
    if vk == cycle || is_hold_key || ModKind::from_vk(vk).is_some() {
        return false;
    }
    !matches!(
        VIRTUAL_KEY(vk as u16),
        VK_TAB | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_ESCAPE
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn test_state() -> AppState {
        AppState::new(HWND(std::ptr::null_mut()), Config::default())
    }

    /// State with Ctrl+Alt+Win as the hold modifiers.
    fn hyperkey_state() -> AppState {
        let config = Config {
            hold_ctrl: true,
            hold_alt: true,
            hold_win: true,
            ..Config::default()
        };
        AppState::new(HWND(std::ptr::null_mut()), config)
    }

    #[test]
    fn default_shortcut_is_alt_tab() {
        let mut st = test_state();
        assert_eq!(st.config.cycle_vk(), VK_TAB);
        assert!(!st.all_hold_mods_down());

        update_modifier(&mut st, VK_LMENU.0 as u32, true);
        assert!(st.all_hold_mods_down());

        update_modifier(&mut st, VK_LMENU.0 as u32, false);
        assert!(!st.any_hold_mod_held());
    }

    #[test]
    fn generic_alt_down_does_not_stick_right_alt_after_left_alt_release() {
        let mut st = test_state();
        update_modifier(&mut st, VK_MENU.0 as u32, true);
        assert!(st.alt());
        assert!(!st.ralt);

        update_modifier(&mut st, VK_LMENU.0 as u32, false);
        assert!(!st.alt());
        assert!(!st.any_hold_mod_held());
    }

    #[test]
    fn left_and_right_modifiers_release_independently() {
        let mut st = hyperkey_state();
        update_modifier(&mut st, VK_LCONTROL.0 as u32, true);
        update_modifier(&mut st, VK_RCONTROL.0 as u32, true);
        update_modifier(&mut st, VK_LMENU.0 as u32, true);
        update_modifier(&mut st, VK_LWIN.0 as u32, true);
        assert!(st.all_hold_mods_down());

        update_modifier(&mut st, VK_LCONTROL.0 as u32, false);
        update_modifier(&mut st, VK_LMENU.0 as u32, false);
        update_modifier(&mut st, VK_LWIN.0 as u32, false);
        // Right control is still held.
        assert!(st.any_hold_mod_held());

        update_modifier(&mut st, VK_RCONTROL.0 as u32, false);
        assert!(!st.any_hold_mod_held());
    }

    #[test]
    fn generic_modifiers_activate_and_release_cleanly() {
        let mut st = hyperkey_state();
        update_modifier(&mut st, VK_CONTROL.0 as u32, true);
        update_modifier(&mut st, VK_MENU.0 as u32, true);
        update_modifier(&mut st, VK_LWIN.0 as u32, true);
        assert!(st.all_hold_mods_down());

        update_modifier(&mut st, VK_CONTROL.0 as u32, false);
        update_modifier(&mut st, VK_MENU.0 as u32, false);
        update_modifier(&mut st, VK_LWIN.0 as u32, false);
        assert!(!st.any_hold_mod_held());
    }

    #[test]
    fn the_hold_key_works_without_modifiers_and_its_repeat_does_not_cancel() {
        const F24: u32 = 0x87;
        let mut st = test_state();
        update_modifier(&mut st, F24, true);
        assert!(!st.all_hold_mods_down(), "off until configured");

        st.config.hold_key = "F24".to_string();
        update_modifier(&mut st, F24, true);
        assert!(st.all_hold_mods_down());
        assert!(st.any_hold_mod_held());
        let cycle = VK_C.0 as u32;
        assert!(!should_cancel_on_other_key(&st, F24, cycle));
        assert!(should_cancel_on_other_key(&st, VK_T.0 as u32, cycle));

        update_modifier(&mut st, F24, false);
        assert!(!st.any_hold_mod_held());

        // The modifiers still work next to it.
        for vk in [VK_LCONTROL, VK_LMENU, VK_LWIN] {
            update_modifier(&mut st, vk.0 as u32, true);
        }
        assert!(st.all_hold_mods_down());
    }
}
