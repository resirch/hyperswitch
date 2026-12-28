# Hyperswitch

A minimal, fast Windows 11 Alt+Tab-style app switcher written in Rust. It runs
in the background, replaces the built-in Alt+Tab switcher with its own overlay,
and focuses the selected window when you release `Alt`. The shortcut is
configurable.

## Install

Download and run `hyperswitch-setup.exe` from the [latest release](https://github.com/resirch/hyperswitch/releases/latest).

Setup installs Hyperswitch to Program Files, creates a Start Menu shortcut, and
optionally registers sign-in startup. Hyperswitch runs with administrator
privileges so it can switch away from elevated windows such as Task Manager.

## Usage

Only one instance runs at a time. Double-click the tray icon, or right-click it
and choose **Settings...**, to change the keys and other options: click a key box
and press the key(s) you want. The same menu has **Show title**, **Current monitor
only** and **Run on startup** (saved to the config file), **Reload config** and
**Exit**.

Default controls:

- Hold `Alt` and tap `Tab` to show the overlay and move forward through windows.
- With the overlay open, hold `Shift` while tapping `Tab` to move backward.
- Arrow keys also cycle while the overlay is visible.
- `Esc` cancels without changing focus.
- Press any other key while the overlay is open to cancel without switching; the
  key is passed through.
- Release `Alt` to commit and focus the selected window.

A quick tap-and-release jumps to the previously focused window.

The built-in Windows switcher comes back when you exit Hyperswitch or
[choose another shortcut](#changing-the-shortcut).

### Mouse (while the overlay is visible)

- Hover an icon to select it; release `Alt` to switch to it.
- Left-click an icon to select and switch to that window immediately.
- Middle-click an icon to close that window (the overlay stays open so you can
  close several in a row).
- Click anywhere outside the icons, or right-click, to cancel without switching.

## Run on startup

Enable **Start Hyperswitch automatically at sign-in** during setup, or toggle
**Run on startup** from the tray menu (or set `run_on_startup = true` in
`config.toml`).

Because Hyperswitch requires administrator privileges, Windows only allows
automatic sign-in without a UAC prompt via a logon scheduled task. Hyperswitch
creates and removes that task automatically, and uninstalling cleans it up.

Note: launching `hyperswitch.exe` manually still shows a UAC prompt; only
sign-in startup avoids it.

## Configuration

On first run, a config file is created at:

```
%APPDATA%\hyperswitch\config.toml
```

Options:

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `hold_ctrl` | bool | false | Require Ctrl as part of the activation modifiers. |
| `hold_alt` | bool | true | Require Alt as part of the activation modifiers. |
| `hold_win` | bool | false | Require Win as part of the activation modifiers. |
| `hold_shift` | bool | false | Require Shift as part of the activation modifiers. |
| `hold_key` | string | "" | One key that can be held instead of the modifiers, for example `F13`. |
| `cycle_key` | string | "Tab" | Key that advances the selection. |
| `reverse_modifier` | string | "Shift" | Modifier that reverses cycling direction. |
| `opacity` | int | 235 | Background translucency, 0 - 255 (icons stay sharp). |
| `icon_size` | int | 64 | Icon edge length in pixels (clamped to 16-256). |
| `current_monitor_only` | bool | true | Only show windows on the monitor under the cursor. |
| `show_title` | bool | true | Draw the selected window's title below the icons. |
| `run_on_startup` | bool | false | Start Hyperswitch at sign-in (managed logon task). |
| `auto_check_updates` | bool | true | Check GitHub releases on launch and prompt to update. |

`cycle_key` and `hold_key` accept a single letter or digit, `F1` to `F24`, or one
of: `Tab`, `Space`, `Backspace`, `Left`, `Right`, `Up`, `Down`, `Grave`.

### Changing the shortcut

Use **Settings...** in the tray menu, or set the `hold_*` modifiers and `cycle_key`
in the config file. For example, `Ctrl+Alt+Win+C`, which was the default up to
version 0.2.2:

```toml
hold_ctrl = true
hold_alt = true
hold_win = true
cycle_key = "C"
```

Updating Hyperswitch keeps the shortcut in your existing config file. To switch
an older install to Alt+Tab, set `hold_ctrl = false`, `hold_win = false` and
`cycle_key = "Tab"`.

The overlay is always centered on the monitor under the mouse cursor. With
`current_monitor_only = true`, the window list is additionally limited to
windows on that same monitor.

The settings window covers all of these. After editing the file by
hand, use the tray menu **Reload config** (no restart needed).
If the file has a mistake, Hyperswitch says so and leaves the file and the sign-in
task alone.

## Build from source

Requirements: Rust (stable) with the `x86_64-pc-windows-msvc` target (and
[Inno Setup 6](https://jrsoftware.org/isinfo.php) to build the installer).

```powershell
cargo test
cargo build --release
iscc installer\hyperswitch.iss
```

The executable is written to `target\release\hyperswitch.exe` and the installer
to `dist\hyperswitch-setup.exe`.
