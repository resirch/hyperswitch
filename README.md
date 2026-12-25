# Hyperswitch

A minimal, fast Windows 11 Alt+Tab-style app switcher written in Rust. It runs
in the background, shows an overlay when you hold configurable modifiers and
press the cycle key, and focuses the selected window when those modifiers are
released.

## Install

Download and run `hyperswitch-setup.exe` from the [latest release](https://github.com/resirch/hyperswitch/releases/latest).

Setup installs Hyperswitch to Program Files, creates a Start Menu shortcut, and
optionally registers sign-in startup. Hyperswitch runs with administrator
privileges so it can switch away from elevated windows such as Task Manager.

## Usage

Only one instance runs at a time. Right-click the tray icon to toggle **Show
title**, **Current monitor only**, and **Run on startup** (saved to the config
file), or to **Reload config** and **Exit**.

Default controls:

- Hold your modifiers (default `Ctrl+Alt+Win`) and tap `C` to show the overlay
  and move forward through windows.
- Hold `Shift` while tapping `C` to move backward.
- `Tab` and arrow keys also cycle while the overlay is visible.
- `Esc` cancels without changing focus.
- Press any other key while the overlay is open (for example `Space` for another
  hyperkey shortcut) to cancel without switching; the key is passed through.
- Release the held modifiers to commit and focus the selected window.

A quick tap-and-release behaves like classic Alt+Tab, jumping to the previously
focused window.

### Mouse (while the overlay is visible)

- Hover an icon to select it; release the held modifiers to switch to it.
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
| `hold_ctrl` | bool | true | Require Ctrl as part of the activation modifiers. |
| `hold_alt` | bool | true | Require Alt as part of the activation modifiers. |
| `hold_win` | bool | true | Require Win as part of the activation modifiers. |
| `hold_shift` | bool | false | Require Shift as part of the activation modifiers. |
| `cycle_key` | string | "C" | Key that advances the selection. |
| `reverse_modifier` | string | "Shift" | Modifier that reverses cycling direction. |
| `opacity` | int | 235 | Background translucency, 0 - 255 (icons stay sharp). |
| `icon_size` | int | 64 | Icon edge length in pixels (clamped to 16-256). |
| `current_monitor_only` | bool | true | Only show windows on the monitor under the cursor. |
| `show_title` | bool | true | Draw the selected window's title below the icons. |
| `run_on_startup` | bool | false | Start Hyperswitch at sign-in (managed logon task). |
| `auto_check_updates` | bool | true | Check GitHub releases on launch and prompt to update. |

`cycle_key` accepts a single letter or digit, or one of: `Tab`, `Space`,
`Backspace`, `Left`, `Right`, `Up`, `Down`, `Grave`.

The overlay is always centered on the monitor under the mouse cursor. With
`current_monitor_only = true`, the window list is additionally limited to
windows on that same monitor.

After editing the file, use the tray menu **Reload config** (no restart needed).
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
