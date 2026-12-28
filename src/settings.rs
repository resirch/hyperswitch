//! Settings window, opened from the tray menu. Keys are recorded through the
//! global keyboard hook, so keys Windows would normally act on work too.

use std::cell::RefCell;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DeleteObject, GetMonitorInfoW, GetSysColorBrush, MonitorFromPoint,
    COLOR_BTNFACE, HFONT, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    CheckDlgButton, IsDlgButtonChecked, BST_CHECKED, BST_UNCHECKED, EM_SETLIMITTEXT,
};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VIRTUAL_KEY, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{key_name_to_vk, vk_to_key_name, Config};
use crate::state::{self, ModKind};

const CLASS_NAME: PCWSTR = w!("HyperswitchSettings");
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0);
/// Posted by the keyboard hook when recording changed something on screen.
const WM_RECORDING_CHANGED: u32 = WM_APP + 20;

const CLIENT_WIDTH: i32 = 440;
const CLIENT_HEIGHT: i32 = 366;

// Enter and Esc arrive as IDOK (1) and IDCANCEL (2).
const ID_SAVE: i32 = 1;
const ID_CANCEL: i32 = 2;
const ID_DEFAULTS: i32 = 3;
const ID_STATUS: i32 = 4;
const ID_HOLD: i32 = 10;
const ID_HOLD_CLEAR: i32 = 11;
const ID_HOLD_KEY: i32 = 12;
const ID_HOLD_KEY_CLEAR: i32 = 13;
const ID_CYCLE: i32 = 14;
const ID_REVERSE: i32 = 15;
const ID_ICON_SIZE: i32 = 20;
const ID_OPACITY: i32 = 21;
const ID_SHOW_TITLE: i32 = 30;
const ID_CURRENT_MONITOR: i32 = 31;
const ID_STARTUP: i32 = 32;
const ID_UPDATES: i32 = 33;
const ID_FIRST_LABEL: i32 = 100;

const HINT: &str = "Hold the first key(s), or the single key, then tap the switch key.";

/// One control: id, window class, text, style, and x, y, width, height at 96 DPI.
type Control = (i32, PCWSTR, PCWSTR, i32, [i32; 4]);

const fn button(id: i32, text: PCWSTR, rect: [i32; 4]) -> Control {
    (id, w!("BUTTON"), text, BS_PUSHBUTTON | WS_TABSTOP.0 as i32, rect)
}

const fn checkbox(id: i32, text: PCWSTR, rect: [i32; 4]) -> Control {
    (id, w!("BUTTON"), text, BS_AUTOCHECKBOX | WS_TABSTOP.0 as i32, rect)
}

const fn number(id: i32, rect: [i32; 4]) -> Control {
    let style = ES_NUMBER | WS_TABSTOP.0 as i32 | WS_BORDER.0 as i32;
    (id, w!("EDIT"), w!(""), style, rect)
}

const fn label(index: i32, text: PCWSTR, rect: [i32; 4]) -> Control {
    (ID_FIRST_LABEL + index, w!("STATIC"), text, 0, rect)
}

const CONTROLS: &[Control] = &[
    label(0, w!("Click a box, then press the key(s) you want. Esc cancels."), [16, 14, 408, 20]),
    label(1, w!("Hold key(s)"), [16, 50, 126, 20]),
    button(ID_HOLD, w!(""), [146, 46, 230, 26]),
    button(ID_HOLD_CLEAR, w!("Clr"), [384, 46, 40, 26]),
    label(2, w!("Or hold one key"), [16, 84, 126, 20]),
    button(ID_HOLD_KEY, w!(""), [146, 80, 230, 26]),
    button(ID_HOLD_KEY_CLEAR, w!("Clr"), [384, 80, 40, 26]),
    label(3, w!("Switch key"), [16, 118, 126, 20]),
    button(ID_CYCLE, w!(""), [146, 114, 278, 26]),
    label(4, w!("Go backwards with"), [16, 152, 126, 20]),
    button(ID_REVERSE, w!(""), [146, 148, 278, 26]),
    label(5, w!("Icon size (16-256)"), [16, 189, 126, 20]),
    number(ID_ICON_SIZE, [146, 186, 56, 23]),
    label(6, w!("Opacity (0-255)"), [226, 189, 130, 20]),
    number(ID_OPACITY, [368, 186, 56, 23]),
    checkbox(ID_SHOW_TITLE, w!("Show title"), [16, 222, 200, 22]),
    checkbox(ID_CURRENT_MONITOR, w!("Current monitor only"), [226, 222, 198, 22]),
    checkbox(ID_STARTUP, w!("Run on startup"), [16, 248, 200, 22]),
    checkbox(ID_UPDATES, w!("Check for updates"), [226, 248, 198, 22]),
    (ID_STATUS, w!("STATIC"), w!(""), 0, [16, 280, 408, 34]),
    button(ID_DEFAULTS, w!("Defaults"), [16, 322, 82, 28]),
    (ID_SAVE, w!("BUTTON"), w!("Save"), BS_DEFPUSHBUTTON | WS_TABSTOP.0 as i32, [254, 322, 82, 28]),
    button(ID_CANCEL, w!("Cancel"), [342, 322, 82, 28]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Hold,
    HoldKey,
    Cycle,
    Reverse,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    /// Not part of the recording; let the key through.
    Ignored,
    Recording,
    Done,
    Cancelled,
}

/// Collects keys until all of them are released again.
struct Recorder {
    field: Field,
    held: Vec<u32>,
    pressed: Vec<u32>,
}

impl Recorder {
    fn new(field: Field) -> Self {
        Recorder { field, held: Vec::new(), pressed: Vec::new() }
    }

    fn key(&mut self, vk: u32, is_down: bool) -> Step {
        if is_down {
            if vk == VK_ESCAPE.0 as u32 && self.pressed.is_empty() {
                return Step::Cancelled;
            }
            for keys in [&mut self.held, &mut self.pressed] {
                if !keys.contains(&vk) {
                    keys.push(vk);
                }
            }
            return Step::Recording;
        }
        let Some(pos) = self.held.iter().position(|&held| held == vk) else {
            return Step::Ignored;
        };
        self.held.remove(pos);
        if self.held.is_empty() {
            Step::Done
        } else {
            Step::Recording
        }
    }
}

struct Ui {
    hwnd: HWND,
    font: HFONT,
    draft: Config,
    recorder: Option<Recorder>,
    /// Shown instead of the hint until the next change.
    message: Option<&'static str>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
}

/// Never hold this across a Win32 call that can send messages back to us.
fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|ui| ui.try_borrow_mut().ok().and_then(|mut ui| ui.as_mut().map(f)))
}

fn modifier_name(kind: ModKind) -> &'static str {
    match kind {
        ModKind::Ctrl => "Ctrl",
        ModKind::Alt => "Alt",
        ModKind::Win => "Win",
        ModKind::Shift => "Shift",
    }
}

fn hold_text(config: &Config) -> String {
    let names: Vec<&str> = [
        (config.hold_ctrl, "Ctrl"),
        (config.hold_win, "Win"),
        (config.hold_alt, "Alt"),
        (config.hold_shift, "Shift"),
    ]
    .iter()
    .filter_map(|&(on, name)| on.then_some(name))
    .collect();
    if names.is_empty() {
        "(None)".to_string()
    } else {
        names.join(" + ")
    }
}

fn key_text(name: &str) -> String {
    key_name_to_vk(name).and_then(vk_to_key_name).unwrap_or_else(|| "(None)".to_string())
}

fn reverse_text(config: &Config) -> String {
    let kind = ModKind::from_name(&config.reverse_modifier);
    kind.map_or("(None)", modifier_name).to_string()
}

/// Put the recorded keys into `draft`, or explain why they do not fit.
fn apply_recording(draft: &mut Config, field: Field, pressed: &[u32]) -> Result<(), &'static str> {
    let kinds: Vec<Option<ModKind>> = pressed.iter().map(|&vk| ModKind::from_vk(vk)).collect();
    let last = pressed.last().map(|&vk| VIRTUAL_KEY(vk as u16));
    match field {
        Field::Hold => {
            if kinds.contains(&None) {
                return Err("Only Ctrl, Win, Alt and Shift work here. Use \"Or hold one key\" for any other key.");
            }
            draft.hold_ctrl = kinds.contains(&Some(ModKind::Ctrl));
            draft.hold_win = kinds.contains(&Some(ModKind::Win));
            draft.hold_alt = kinds.contains(&Some(ModKind::Alt));
            draft.hold_shift = kinds.contains(&Some(ModKind::Shift));
        }
        Field::HoldKey | Field::Cycle => {
            let name = last
                .and_then(vk_to_key_name)
                .ok_or("That key can't be used here. Try a letter, a number or F1 to F24.")?;
            if field == Field::HoldKey {
                draft.hold_key = name;
            } else {
                draft.cycle_key = name;
            }
        }
        Field::Reverse => {
            let kind = kinds.last().copied().flatten();
            let kind = kind.ok_or("Only Ctrl, Win, Alt and Shift can go backwards.")?;
            draft.reverse_modifier = modifier_name(kind).to_string();
        }
    }
    Ok(())
}

/// Check the draft together with the typed numbers before it is saved.
fn finish_draft(draft: &mut Config, icon_size: &str, opacity: &str) -> Result<(), &'static str> {
    draft.icon_size = icon_size
        .parse()
        .ok()
        .filter(|size| (16..=256).contains(size))
        .ok_or("The icon size must be 16 to 256.")?;
    draft.opacity = opacity.parse().map_err(|_| "The opacity must be 0 to 255.")?;

    let modifiers = draft.hold_ctrl || draft.hold_win || draft.hold_alt || draft.hold_shift;
    if !modifiers && draft.hold_vk().is_none() {
        return Err("Set at least one key to hold.");
    }
    if draft.hold_vk() == Some(draft.cycle_vk()) {
        return Err("The held key and the switch key must be different.");
    }
    let reverse_is_held = match ModKind::from_name(&draft.reverse_modifier) {
        Some(ModKind::Ctrl) => draft.hold_ctrl,
        Some(ModKind::Alt) => draft.hold_alt,
        Some(ModKind::Win) => draft.hold_win,
        Some(ModKind::Shift) => draft.hold_shift,
        None => false,
    };
    if reverse_is_held {
        return Err("The key to go backwards can't also be a held key.");
    }
    Ok(())
}

/// Called by the keyboard hook. Returns true when the key was recorded and
/// must not reach anything else.
pub fn on_key(vk: u32, is_down: bool) -> bool {
    with_ui(|ui| {
        let Some(recorder) = ui.recorder.as_mut() else {
            return false;
        };
        let step = recorder.key(vk, is_down);
        match step {
            Step::Ignored => return false,
            Step::Recording => {}
            Step::Cancelled => ui.recorder = None,
            Step::Done => {
                if let Some(done) = ui.recorder.take() {
                    ui.message = apply_recording(&mut ui.draft, done.field, &done.pressed).err();
                }
            }
        }
        unsafe {
            let _ = PostMessageW(Some(ui.hwnd), WM_RECORDING_CHANGED, WPARAM(0), LPARAM(0));
        }
        true
    })
    .unwrap_or(false)
}

/// Tab, Enter and Esc handling for the message loop.
pub fn handle_dialog_message(msg: &MSG) -> bool {
    with_ui(|ui| ui.hwnd).is_some_and(|hwnd| unsafe { IsDialogMessageW(hwnd, msg).as_bool() })
}

pub fn open() {
    if let Some(hwnd) = with_ui(|ui| ui.hwnd) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
        return;
    }
    let Some(config) = state::with(|st| st.config.clone()) else {
        return;
    };
    if let Ok(hwnd) = create(config) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

pub fn close() {
    if let Some(hwnd) = with_ui(|ui| ui.hwnd) {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Create the window, hidden, centred on the monitor with the cursor.
fn create(config: Config) -> windows::core::Result<HWND> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: CLASS_NAME,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(windows::core::Error::from_thread());
        }

        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY), &mut monitor);
        let area = monitor.rcWork;

        // Created on the target monitor so that it starts with that DPI.
        let hwnd = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            CLASS_NAME,
            w!("Hyperswitch Settings"),
            STYLE,
            area.left,
            area.top,
            0,
            0,
            None,
            None,
            Some(hinstance.into()),
            None,
        )?;
        crate::set_window_icons(hwnd);

        for &(id, class, text, style, _) in CONTROLS {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                text,
                WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style as u32),
                0,
                0,
                0,
                0,
                Some(hwnd),
                Some(HMENU(id as isize as *mut _)),
                None,
                None,
            )?;
        }
        for id in [ID_ICON_SIZE, ID_OPACITY] {
            SendDlgItemMessageW(hwnd, id, EM_SETLIMITTEXT, WPARAM(3), LPARAM(0));
        }

        UI.with(|ui| {
            *ui.borrow_mut() = Some(Ui {
                hwnd,
                font: HFONT::default(),
                draft: config,
                recorder: None,
                message: None,
            });
        });

        let dpi = GetDpiForWindow(hwnd);
        let (width, height) = window_size(dpi);
        let x = area.left + (area.right - area.left - width) / 2;
        let y = area.top + (area.bottom - area.top - height) / 2;
        let _ = SetWindowPos(hwnd, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
        layout(hwnd, dpi);
        show_values(hwnd);
        show_keys(hwnd);
        Ok(hwnd)
    }
}

fn scale(value: i32, dpi: u32) -> i32 {
    (value * dpi as i32 + 48) / 96
}

fn window_size(dpi: u32) -> (i32, i32) {
    let mut rect = RECT {
        right: scale(CLIENT_WIDTH, dpi),
        bottom: scale(CLIENT_HEIGHT, dpi),
        ..Default::default()
    };
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut rect, STYLE, false, WS_EX_CONTROLPARENT, dpi);
    }
    (rect.right - rect.left, rect.bottom - rect.top)
}

/// Place every control and set the message font for `dpi`.
fn layout(hwnd: HWND, dpi: u32) {
    unsafe {
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        let _ = SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS.0,
            metrics.cbSize,
            Some(&mut metrics as *mut _ as *mut _),
            0,
            dpi,
        );
        let font = CreateFontIndirectW(&metrics.lfMessageFont);
        for &(id, _, _, _, [x, y, width, height]) in CONTROLS {
            let Ok(control) = GetDlgItem(Some(hwnd), id) else {
                continue;
            };
            let [x, y, width, height] = [x, y, width, height].map(|v| scale(v, dpi));
            let _ = SetWindowPos(control, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
            SendMessageW(control, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        }
        if let Some(old) = with_ui(|ui| std::mem::replace(&mut ui.font, font)) {
            let _ = DeleteObject(old.into());
        }
    }
}

fn set_text(hwnd: HWND, id: i32, text: &str) {
    unsafe {
        let _ = SetDlgItemTextW(hwnd, id, &HSTRING::from(text));
    }
}

fn get_text(hwnd: HWND, id: i32) -> String {
    let mut buffer = [0u16; 64];
    let len = unsafe { GetDlgItemTextW(hwnd, id, &mut buffer) } as usize;
    String::from_utf16_lossy(&buffer[..len])
}

fn is_checked(hwnd: HWND, id: i32) -> bool {
    unsafe { IsDlgButtonChecked(hwnd, id) == BST_CHECKED.0 }
}

/// Fill in the numbers and checkboxes from the draft.
fn show_values(hwnd: HWND) {
    let Some(draft) = with_ui(|ui| ui.draft.clone()) else {
        return;
    };
    set_text(hwnd, ID_ICON_SIZE, &draft.icon_size.to_string());
    set_text(hwnd, ID_OPACITY, &draft.opacity.to_string());
    for (id, on) in [
        (ID_SHOW_TITLE, draft.show_title),
        (ID_CURRENT_MONITOR, draft.current_monitor_only),
        (ID_STARTUP, draft.run_on_startup),
        (ID_UPDATES, draft.auto_check_updates),
    ] {
        unsafe {
            let _ = CheckDlgButton(hwnd, id, if on { BST_CHECKED } else { BST_UNCHECKED });
        }
    }
}

/// Refresh the key boxes and the status line.
fn show_keys(hwnd: HWND) {
    let Some((draft, recording, message)) =
        with_ui(|ui| (ui.draft.clone(), ui.recorder.as_ref().map(|r| r.field), ui.message))
    else {
        return;
    };
    for (id, field, text) in [
        (ID_HOLD, Field::Hold, hold_text(&draft)),
        (ID_HOLD_KEY, Field::HoldKey, key_text(&draft.hold_key)),
        (ID_CYCLE, Field::Cycle, key_text(&draft.cycle_key)),
        (ID_REVERSE, Field::Reverse, reverse_text(&draft)),
    ] {
        let recording = recording == Some(field);
        set_text(hwnd, id, if recording { "Press key(s)..." } else { &text });
    }
    for (id, on) in [
        (ID_HOLD_CLEAR, draft.hold_ctrl || draft.hold_win || draft.hold_alt || draft.hold_shift),
        (ID_HOLD_KEY_CLEAR, !draft.hold_key.is_empty()),
    ] {
        if let Ok(control) = unsafe { GetDlgItem(Some(hwnd), id) } {
            let _ = unsafe { EnableWindow(control, on) };
        }
    }
    set_text(hwnd, ID_STATUS, message.unwrap_or(HINT));
}

fn stop_recording() {
    with_ui(|ui| ui.recorder = None);
}

/// Start recording into `field`, or stop if it is already being recorded.
fn toggle_recording(hwnd: HWND, field: Field) {
    // Off the button, so Space or Enter cannot press it again afterwards.
    let _ = unsafe { SetFocus(Some(hwnd)) };
    with_ui(|ui| {
        let same = ui.recorder.as_ref().is_some_and(|r| r.field == field);
        ui.recorder = (!same).then(|| Recorder::new(field));
        ui.message = None;
    });
}

fn save(hwnd: HWND) {
    let Some(mut draft) = with_ui(|ui| ui.draft.clone()) else {
        return;
    };
    draft.show_title = is_checked(hwnd, ID_SHOW_TITLE);
    draft.current_monitor_only = is_checked(hwnd, ID_CURRENT_MONITOR);
    draft.run_on_startup = is_checked(hwnd, ID_STARTUP);
    draft.auto_check_updates = is_checked(hwnd, ID_UPDATES);

    let icon_size = get_text(hwnd, ID_ICON_SIZE);
    let opacity = get_text(hwnd, ID_OPACITY);
    if let Err(message) = finish_draft(&mut draft, &icon_size, &opacity) {
        with_ui(|ui| ui.message = Some(message));
        show_keys(hwnd);
        return;
    }
    // Keeps the window open, with the changes in it, if saving failed.
    if crate::apply_settings(draft) {
        close();
    }
}

fn command(hwnd: HWND, id: i32) {
    if id != ID_HOLD && id != ID_HOLD_KEY && id != ID_CYCLE && id != ID_REVERSE {
        stop_recording();
    }
    match id {
        ID_HOLD => toggle_recording(hwnd, Field::Hold),
        ID_HOLD_KEY => toggle_recording(hwnd, Field::HoldKey),
        ID_CYCLE => toggle_recording(hwnd, Field::Cycle),
        ID_REVERSE => toggle_recording(hwnd, Field::Reverse),
        ID_HOLD_CLEAR => {
            with_ui(|ui| {
                let draft = &mut ui.draft;
                (draft.hold_ctrl, draft.hold_win) = (false, false);
                (draft.hold_alt, draft.hold_shift) = (false, false);
                ui.message = None;
            });
        }
        ID_HOLD_KEY_CLEAR => {
            with_ui(|ui| {
                ui.draft.hold_key.clear();
                ui.message = None;
            });
        }
        ID_DEFAULTS => {
            // Whether it starts with Windows was chosen in setup, not here.
            let run_on_startup = is_checked(hwnd, ID_STARTUP);
            with_ui(|ui| {
                ui.draft = Config { run_on_startup, ..Config::default() };
                ui.message = None;
            });
            show_values(hwnd);
        }
        ID_SAVE => return save(hwnd),
        ID_CANCEL => return close(),
        _ => return,
    }
    show_keys(hwnd);
}

extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_COMMAND if (wparam.0 >> 16) as u32 & 0xFFFF == BN_CLICKED => {
                command(hwnd, (wparam.0 & 0xFFFF) as i32);
                LRESULT(0)
            }
            WM_RECORDING_CHANGED => {
                show_keys(hwnd);
                LRESULT(0)
            }
            WM_ACTIVATE if wparam.0 as u32 & 0xFFFF == WA_INACTIVE => {
                stop_recording();
                show_keys(hwnd);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DPICHANGED => {
                let rect = *(lparam.0 as *const RECT);
                let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                let _ = SetWindowPos(hwnd, None, rect.left, rect.top, width, height, flags);
                layout(hwnd, (wparam.0 & 0xFFFF) as u32);
                LRESULT(0)
            }
            WM_CLOSE => {
                close();
                LRESULT(0)
            }
            WM_DESTROY => {
                if let Some(ui) = UI.with(|ui| ui.borrow_mut().take()) {
                    let _ = DeleteObject(ui.font.into());
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;

    const F24: u32 = 0x87;

    fn record(draft: &mut Config, field: Field, keys: &[VIRTUAL_KEY]) -> Result<(), &'static str> {
        let mut recorder = Recorder::new(field);
        for key in keys {
            assert_eq!(recorder.key(key.0 as u32, true), Step::Recording);
        }
        for (i, key) in keys.iter().enumerate() {
            let last = i + 1 == keys.len();
            let expected = if last { Step::Done } else { Step::Recording };
            assert_eq!(recorder.key(key.0 as u32, false), expected);
        }
        apply_recording(draft, field, &recorder.pressed)
    }

    #[test]
    fn records_each_kind_of_key() {
        let mut draft = Config::default();
        record(&mut draft, Field::Hold, &[VK_LCONTROL, VK_LSHIFT]).unwrap();
        assert_eq!(hold_text(&draft), "Ctrl + Shift");
        record(&mut draft, Field::HoldKey, &[VIRTUAL_KEY(F24 as u16)]).unwrap();
        assert_eq!(draft.hold_key, "F24");
        // A keyboard macro that types the whole chord still picks the letter.
        record(&mut draft, Field::Cycle, &[VK_LCONTROL, VK_LMENU, VK_LWIN, VK_T]).unwrap();
        assert_eq!(draft.cycle_key, "T");
        record(&mut draft, Field::Reverse, &[VK_RMENU]).unwrap();
        assert_eq!(draft.reverse_modifier, "Alt");
    }

    #[test]
    fn keys_that_do_not_fit_leave_the_setting_alone() {
        let mut draft = Config::default();
        assert!(record(&mut draft, Field::Hold, &[VK_LCONTROL, VK_F5]).is_err());
        assert!(record(&mut draft, Field::HoldKey, &[VK_LCONTROL]).is_err());
        assert!(record(&mut draft, Field::Cycle, &[VK_VOLUME_UP]).is_err());
        assert!(record(&mut draft, Field::Reverse, &[VK_C]).is_err());
        assert_eq!(hold_text(&draft), "Alt");
        assert_eq!((draft.hold_key.as_str(), draft.cycle_key.as_str()), ("", "Tab"));
        assert_eq!(draft.reverse_modifier, "Shift");
    }

    #[test]
    fn recording_ignores_auto_repeat_and_earlier_keys_and_esc_cancels() {
        let mut recorder = Recorder::new(Field::HoldKey);
        assert_eq!(recorder.key(VK_SPACE.0 as u32, false), Step::Ignored);
        assert_eq!(recorder.key(F24, true), Step::Recording);
        assert_eq!(recorder.key(F24, true), Step::Recording);
        assert_eq!(recorder.key(F24, false), Step::Done);
        assert_eq!(recorder.pressed, [F24]);
        let mut recorder = Recorder::new(Field::HoldKey);
        assert_eq!(recorder.key(VK_ESCAPE.0 as u32, true), Step::Cancelled);
    }

    #[test]
    fn a_setup_that_could_not_work_is_refused() {
        let check = |change: fn(&mut Config), size: &str, opacity: &str| {
            let mut draft = Config::default();
            change(&mut draft);
            finish_draft(&mut draft, size, opacity).map(|()| draft.icon_size)
        };
        assert_eq!(check(|_| {}, "96", "200"), Ok(96));
        assert!(check(|_| {}, "15", "200").is_err());
        assert!(check(|_| {}, "", "200").is_err());
        assert!(check(|_| {}, "64", "256").is_err());
        assert!(check(|c| c.hold_shift = true, "64", "200").is_err());
        assert!(check(|c| c.hold_key = "Tab".into(), "64", "200").is_err());
        let only_key = |c: &mut Config| {
            (c.hold_ctrl, c.hold_alt, c.hold_win) = (false, false, false);
        };
        assert!(check(only_key, "64", "200").is_err());
        let mut draft = Config { hold_key: "F24".into(), ..Config::default() };
        only_key(&mut draft);
        assert!(finish_draft(&mut draft, "64", "200").is_ok());
    }

    #[test]
    fn the_window_opens_with_the_current_settings() {
        let config = Config { hold_key: "f24".into(), icon_size: 80, ..Config::default() };
        let hwnd = create(config).unwrap();
        assert_eq!(get_text(hwnd, ID_HOLD), "Alt");
        assert_eq!(get_text(hwnd, ID_HOLD_KEY), "F24");
        assert_eq!(get_text(hwnd, ID_CYCLE), "Tab");
        assert_eq!(get_text(hwnd, ID_REVERSE), "Shift");
        assert_eq!(get_text(hwnd, ID_ICON_SIZE), "80");

        command(hwnd, ID_HOLD_KEY);
        assert!(get_text(hwnd, ID_HOLD_KEY).starts_with("Press"));
        assert!(on_key(VK_F13.0 as u32, true) && on_key(VK_F13.0 as u32, false));
        assert!(!on_key(VK_A.0 as u32, true), "typing is left alone when not recording");
        show_keys(hwnd);
        assert_eq!(get_text(hwnd, ID_HOLD_KEY), "F13");

        close();
        assert!(with_ui(|_| ()).is_none());
    }
}
