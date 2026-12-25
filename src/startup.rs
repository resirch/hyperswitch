use std::io;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::thread::{self, JoinHandle};

const TASK_NAME: &str = "Hyperswitch";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The most recent background sync, joined by the next one and on exit.
static BACKGROUND: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Like [`sync`], without blocking the caller. `schtasks` takes around 100 ms
/// per call, and the UI thread also runs the global input hooks, so waiting
/// there delays the hotkey at launch and all keyboard and mouse input later.
/// Requests are applied in the order they were made.
pub fn sync_in_background(enabled: bool) {
    let Ok(mut last) = BACKGROUND.lock() else {
        return;
    };
    let previous = last.take();
    *last = thread::Builder::new()
        .name("startup-task".into())
        .spawn(move || {
            if let Some(previous) = previous {
                let _ = previous.join();
            }
            let _ = sync(enabled);
        })
        .ok();
}

/// Let a pending background sync finish before the process exits.
pub fn wait_for_background() {
    let last = BACKGROUND.lock().ok().and_then(|mut last| last.take());
    if let Some(last) = last {
        let _ = last.join();
    }
}

/// Create or remove the logon scheduled task so it matches `enabled`.
pub fn sync(enabled: bool) -> io::Result<()> {
    if enabled {
        if !is_enabled()? {
            enable()?;
        } else {
            // Refresh the task path if the exe moved.
            enable()?;
        }
    } else if is_enabled()? {
        disable()?;
    }
    Ok(())
}

pub fn is_enabled() -> io::Result<bool> {
    Ok(Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .status()?
        .success())
}

fn enable() -> io::Result<()> {
    let exe = current_exe()?;
    let tr = format!("\"{}\"", exe.display());
    let ok = Command::new("schtasks")
        .args([
            "/Create",
            "/TN",
            TASK_NAME,
            "/TR",
            &tr,
            "/SC",
            "ONLOGON",
            "/RL",
            "HIGHEST",
            "/F",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .status()?
        .success();
    if ok {
        Ok(())
    } else {
        Err(io::Error::other("schtasks /Create failed"))
    }
}

fn disable() -> io::Result<()> {
    let ok = Command::new("schtasks")
        .args(["/Delete", "/TN", TASK_NAME, "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()?
        .success();
    if ok {
        Ok(())
    } else {
        Err(io::Error::other("schtasks /Delete failed"))
    }
}

fn current_exe() -> io::Result<PathBuf> {
    std::env::current_exe()
}
