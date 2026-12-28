use std::cell::RefCell;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL,
    VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, IsWindow, IsWindowVisible, PostMessageW, HICON, WM_APP,
};

use crate::config::Config;
use crate::windows_enum::WindowInfo;

// Custom window messages posted from the hook (which runs on the main/UI
// thread) so that all window creation/painting happens via the window proc.
pub const WM_HS_SHOW: u32 = WM_APP + 1;
pub const WM_HS_UPDATE: u32 = WM_APP + 2;
pub const WM_HS_HIDE: u32 = WM_APP + 3;
pub const WM_HS_COMMIT: u32 = WM_APP + 4;
pub const WM_HS_TRAY: u32 = WM_APP + 5;
pub const WM_HS_REFRESH: u32 = WM_APP + 7;

/// A modifier, without left and right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModKind {
    Ctrl,
    Alt,
    Win,
    Shift,
}

impl ModKind {
    pub fn from_name(name: &str) -> Option<ModKind> {
        match name.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => Some(ModKind::Ctrl),
            "alt" | "menu" => Some(ModKind::Alt),
            "win" | "windows" | "super" => Some(ModKind::Win),
            "shift" => Some(ModKind::Shift),
            _ => None,
        }
    }

    pub fn from_vk(vk: u32) -> Option<ModKind> {
        match VIRTUAL_KEY(vk as u16) {
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL => Some(ModKind::Ctrl),
            VK_MENU | VK_LMENU | VK_RMENU => Some(ModKind::Alt),
            VK_LWIN | VK_RWIN => Some(ModKind::Win),
            VK_SHIFT | VK_LSHIFT | VK_RSHIFT => Some(ModKind::Shift),
            _ => None,
        }
    }
}

/// All shared, single-threaded application state. The low-level keyboard hook
/// callback and the overlay window proc both run on the main thread, so a
/// thread-local is sufficient and avoids `Send`/`Sync` issues with raw HWNDs.
pub struct AppState {
    pub overlay: HWND,
    /// Effective DPI of the monitor where the overlay was last positioned.
    pub overlay_dpi: u32,
    pub visible: bool,
    /// Full MRU-sorted window list, kept current while the overlay is hidden.
    pub all_windows: Vec<WindowInfo>,
    /// Windows shown in the overlay (filtered view of `all_windows`).
    pub windows: Vec<WindowInfo>,
    pub selected: usize,
    /// Target window captured when a commit is triggered (consumed by WM_HS_COMMIT).
    pub pending_commit: Option<HWND>,
    /// Window that held foreground focus right before the overlay opened, so
    /// cancelling the overlay can return focus to it cleanly.
    pub previous_foreground: Option<HWND>,
    /// True when hiding the overlay should restore focus to `previous_foreground`
    /// (explicit cancel via Escape/outside click/right-click, not another hotkey).
    pub restore_previous_on_hide: bool,
    pub config: Config,

    /// Most-recently-used window order (front = most recent foreground).
    pub recent_hwnds: Vec<HWND>,

    /// Guards against re-entrant refresh while enumeration is in flight.
    pub refreshing: bool,
    /// Coalesces multiple foreground events into a single posted WM_HS_REFRESH.
    pub refresh_pending: bool,
    /// True while `draw_layered` is using a snapshot of `windows`; any icon
    /// removals during rendering are deferred to `stale_icons`.
    pub rendering: bool,
    pub stale_icons: Vec<HICON>,

    // Tracked modifier state (left/right/generic tracked separately and synced
    // against Windows' live async key state so a missed key-up can never stick
    // a modifier down).
    pub lctrl: bool,
    pub rctrl: bool,
    pub gctrl: bool,
    pub lalt: bool,
    pub ralt: bool,
    pub galt: bool,
    pub lwin: bool,
    pub rwin: bool,
    pub lshift: bool,
    pub rshift: bool,
    pub gshift: bool,
    /// The configured `hold_key` is held.
    pub hold_key_down: bool,
}

impl AppState {
    pub fn new(overlay: HWND, config: Config) -> Self {
        AppState {
            overlay,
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
            hold_key_down: false,
        }
    }

    pub fn ctrl(&self) -> bool {
        self.lctrl || self.rctrl || self.gctrl
    }
    pub fn alt(&self) -> bool {
        self.lalt || self.ralt || self.galt
    }
    pub fn win(&self) -> bool {
        self.lwin || self.rwin
    }
    pub fn shift(&self) -> bool {
        self.lshift || self.rshift || self.gshift
    }

    /// Are all configured hold-modifiers, or the hold key, currently held?
    pub fn all_hold_mods_down(&self) -> bool {
        let c = &self.config;
        self.hold_key_down
            || ((!c.hold_ctrl || self.ctrl())
                && (!c.hold_alt || self.alt())
                && (!c.hold_win || self.win())
                && (!c.hold_shift || self.shift())
                // at least one modifier must be configured to avoid accidental fire
                && (c.hold_ctrl || c.hold_alt || c.hold_win || c.hold_shift))
    }

    /// Do any of the configured hold-modifiers, or the hold key, remain held?
    pub fn any_hold_mod_held(&self) -> bool {
        let c = &self.config;
        self.hold_key_down
            || (c.hold_ctrl && self.ctrl())
            || (c.hold_alt && self.alt())
            || (c.hold_win && self.win())
            || (c.hold_shift && self.shift())
    }

    /// Is the configured reverse modifier currently held?
    pub fn reverse_held(&self) -> bool {
        match ModKind::from_name(&self.config.reverse_modifier) {
            Some(ModKind::Ctrl) => self.ctrl(),
            Some(ModKind::Alt) => self.alt(),
            Some(ModKind::Win) => self.win(),
            Some(ModKind::Shift) => self.shift(),
            None => false,
        }
    }

    /// Record that `hwnd` was just brought to the foreground.
    pub fn touch_recent(&mut self, hwnd: HWND) {
        if hwnd.0.is_null() {
            return;
        }
        self.recent_hwnds.retain(|h| h.0 != hwnd.0);
        self.recent_hwnds.insert(0, hwnd);
    }

    /// Destroy an owned icon immediately, or defer until `draw_layered` ends.
    pub fn release_window_icon(&mut self, w: &WindowInfo) {
        if w.icon_owned && !w.icon.0.is_null() {
            if self.rendering {
                self.stale_icons.push(w.icon);
            } else {
                unsafe {
                    let _ = DestroyIcon(w.icon);
                }
            }
        }
    }

    /// Fast, hook-safe refresh of the cached window list: prune dead/hidden
    /// HWNDs, re-sort by MRU, and apply the current monitor filter without
    /// performing cross-thread `SendMessage` or shell icon queries.
    pub fn prepare_cached_windows(&mut self) {
        let mut removed_icons = Vec::new();
        self.all_windows.retain(|w| {
            let alive = unsafe {
                IsWindow(Some(w.hwnd)).as_bool() && IsWindowVisible(w.hwnd).as_bool()
            };
            if !alive && w.icon_owned && !w.icon.0.is_null() {
                removed_icons.push(w.icon);
            }
            alive
        });
        if self.rendering {
            self.stale_icons.extend(removed_icons);
        } else {
            for icon in removed_icons {
                unsafe {
                    let _ = DestroyIcon(icon);
                }
            }
        }
        let recent = &self.recent_hwnds;
        self.all_windows.sort_by_key(|w| {
            recent
                .iter()
                .position(|h| h.0 == w.hwnd.0)
                .unwrap_or(usize::MAX)
        });
        self.apply_display_filter();
    }

    /// Build the overlay row from the cached list (optionally filtered to the
    /// cursor monitor). Cheap enough to call right before showing the overlay.
    pub fn apply_display_filter(&mut self) {
        if self.config.current_monitor_only {
            let cm = crate::windows_enum::cursor_monitor();
            self.windows = self
                .all_windows
                .iter()
                .filter(|w| crate::windows_enum::window_monitor(w.hwnd).0 == cm.0)
                .cloned()
                .collect();
        } else {
            self.windows.clone_from(&self.all_windows);
        }
    }

    /// Sort `fresh` by MRU order (most recently used first). Updates the tracked
    /// list to drop closed windows and append any newly seen ones.
    pub fn sort_by_recency(&mut self, fresh: Vec<WindowInfo>) -> Vec<WindowInfo> {
        let mut fresh = fresh;
        fresh.sort_by_key(|w| {
            self.recent_hwnds
                .iter()
                .position(|h| h.0 == w.hwnd.0)
                .unwrap_or(usize::MAX)
        });

        let open: std::collections::HashSet<isize> =
            fresh.iter().map(|w| w.hwnd.0 as isize).collect();
        self.recent_hwnds.retain(|h| open.contains(&(h.0 as isize)));
        for w in &fresh {
            if !self.recent_hwnds.iter().any(|h| h.0 == w.hwnd.0) {
                self.recent_hwnds.push(w.hwnd);
            }
        }
        fresh
    }

    pub fn select_next(&mut self) {
        if self.windows.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.windows.len();
    }

    pub fn select_prev(&mut self) {
        if self.windows.is_empty() {
            return;
        }
        self.selected = (self.selected + self.windows.len() - 1) % self.windows.len();
    }
}

thread_local! {
    static STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

pub fn init(state: AppState) {
    STATE.with(|s| *s.borrow_mut() = Some(state));
}

/// Run a closure with mutable access to the app state, if initialized.
pub fn with<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

/// Like [`with`], but returns `None` if state is already borrowed (e.g. during
/// a re-entrant win-event callback) instead of panicking.
pub fn try_with<R>(f: impl FnOnce(&mut AppState) -> R) -> Option<R> {
    STATE.with(|s| {
        s.try_borrow_mut()
            .ok()
            .and_then(|mut guard| guard.as_mut().map(f))
    })
}

/// Rebuild the cached window list from the live desktop without holding `STATE`
/// borrowed during `EnumWindows` / shell / `SendMessageTimeoutW` calls, so
/// re-entrant keyboard/mouse hook callbacks are never dropped.
pub fn refresh_all_windows_unlocked() {
    // Copy identities rather than handles, as a re-entrant hook can close a
    // window and free its icon while we enumerate.
    let known = try_with(|st| {
        if st.refreshing {
            return None;
        }
        st.refreshing = true;
        Some(crate::windows_enum::windows_with_reusable_icons(
            &st.all_windows,
            std::time::Instant::now(),
        ))
    })
    .flatten();
    let Some(known) = known else {
        return;
    };

    let mut fresh = crate::windows_enum::enumerate_windows(&known);

    let old_to_free = with(|st| {
        let prev_selected_hwnd = if st.visible {
            st.windows.get(st.selected).map(|w| w.hwnd)
        } else {
            None
        };
        let was_empty = st.windows.is_empty();
        let mut old = std::mem::take(&mut st.all_windows);
        if !crate::windows_enum::reuse_icons(&mut fresh, &mut old, &known) && !st.refresh_pending {
            // That window is no longer known, so the next refresh loads its icon.
            st.refresh_pending = true;
            unsafe {
                let _ = PostMessageW(Some(st.overlay), WM_HS_REFRESH, WPARAM(0), LPARAM(0));
            }
        }
        st.all_windows = st.sort_by_recency(fresh);
        st.apply_display_filter();
        if st.visible {
            if st.windows.is_empty() {
                st.selected = 0;
            } else if was_empty {
                st.selected = if st.windows.len() > 1 { 1 } else { 0 };
            } else if let Some(sel_hwnd) = prev_selected_hwnd {
                if let Some(pos) = st.windows.iter().position(|w| w.hwnd.0 == sel_hwnd.0) {
                    st.selected = pos;
                } else if st.selected >= st.windows.len() {
                    st.selected = st.windows.len() - 1;
                }
            } else if st.selected >= st.windows.len() {
                st.selected = st.windows.len() - 1;
            }
        }
        st.refreshing = false;
        if st.rendering {
            for w in &old {
                if w.icon_owned && !w.icon.0.is_null() {
                    st.stale_icons.push(w.icon);
                }
            }
            Vec::new()
        } else {
            old
        }
    })
    .unwrap_or_default();

    crate::windows_enum::free_window_icons(&old_to_free);
}
