use std::io;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::thread::{self, JoinHandle};

use windows::core::BSTR;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::TaskScheduler::{
    ITaskService, TaskScheduler, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
};
use windows::Win32::System::Variant::VARIANT;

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
            // Refresh the path if the exe moved, and the time and battery
            // limits that older versions left on the task.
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
    let xml = task_xml(&current_exe()?.display().to_string());
    register_task(TASK_NAME, &xml)?;
    Ok(())
}

/// Definition of the logon task. `schtasks /Create` cannot set these limits:
/// its tasks stop after 72 hours and when the PC switches to battery power.
fn task_xml(exe: &str) -> String {
    let exe = exe.replace('&', "&amp;");
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger />
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>"{exe}"</Command>
    </Exec>
  </Actions>
</Task>"#
    )
}

/// Create the task, or replace it if it exists. The definition is passed in
/// memory because we run elevated: a temporary XML file could be swapped by
/// another program before `schtasks` reads it.
fn register_task(name: &str, xml: &str) -> windows::core::Result<()> {
    with_task_service(|service| unsafe {
        let none = VARIANT::default();
        service.GetFolder(&BSTR::from("\\"))?.RegisterTask(
            &BSTR::from(name),
            &BSTR::from(xml),
            TASK_CREATE_OR_UPDATE.0,
            &none,
            &none,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &none,
        )?;
        Ok(())
    })
}

fn with_task_service<R>(
    f: impl FnOnce(&ITaskService) -> windows::core::Result<R>,
) -> windows::core::Result<R> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let none = VARIANT::default();
        let result = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).and_then(
            |service: ITaskService| {
                service.Connect(&none, &none, &none, &none)?;
                f(&service)
            },
        );
        if com.is_ok() {
            CoUninitialize();
        }
        result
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::VARIANT_BOOL;

    /// Lets Task Scheduler parse the definition, without registering a task.
    #[test]
    fn startup_task_has_no_time_or_battery_limit() {
        let xml = task_xml(r"C:\Tools & Apps\hyperswitch.exe");
        with_task_service(|service| unsafe {
            let task = service.NewTask(0)?;
            task.SetXmlText(&BSTR::from(xml))?;
            let settings = task.Settings()?;

            let mut limit = BSTR::new();
            settings.ExecutionTimeLimit(&mut limit)?;
            assert_eq!(limit.to_string(), "PT0S");

            let mut on_battery = VARIANT_BOOL::from(true);
            settings.DisallowStartIfOnBatteries(&mut on_battery)?;
            assert!(!on_battery.as_bool());
            on_battery = VARIANT_BOOL::from(true);
            settings.StopIfGoingOnBatteries(&mut on_battery)?;
            assert!(!on_battery.as_bool());
            Ok(())
        })
        .unwrap();
    }
}
