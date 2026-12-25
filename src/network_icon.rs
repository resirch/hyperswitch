//! Icon lookups for apps that run from a network share, where the shell can
//! block for tens of seconds once the server is gone.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

/// How long to wait for the icon of an app that runs from a network share.
pub const TIMEOUT: Duration = Duration::from_millis(250);

/// An icon we own, destroyed if nobody takes it.
struct OwnedIcon(HICON);

// SAFETY: icon handles belong to the process, not to the thread that made them.
unsafe impl Send for OwnedIcon {}

impl OwnedIcon {
    fn into_raw(self) -> HICON {
        std::mem::ManuallyDrop::new(self).0
    }
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyIcon(self.0);
        }
    }
}

pub fn is_network_path(path: &[u16]) -> bool {
    path.starts_with(&[b'\\' as u16; 2])
}

/// Run `lookup` on its own thread and give up waiting after `limit`. While an
/// abandoned lookup is still stuck, later ones return None right away, so there
/// is never more than one extra thread and never more than one wait.
pub fn with_time_limit(
    limit: Duration,
    lookup: impl FnOnce() -> Option<HICON> + Send + 'static,
) -> Option<HICON> {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Ordering::AcqRel) {
        return None;
    }

    let (tx, rx) = mpsc::sync_channel(0);
    let spawned = std::thread::Builder::new()
        .name("network-icon".into())
        .spawn(move || {
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let icon = lookup().map(OwnedIcon);
            if com.is_ok() {
                unsafe { CoUninitialize() };
            }
            BUSY.store(false, Ordering::Release);
            // Fails when the caller gave up, which hands the icon back and frees it.
            let _ = tx.send(icon);
        });
    if spawned.is_err() {
        BUSY.store(false, Ordering::Release);
        return None;
    }
    rx.recv_timeout(limit)
        .ok()
        .flatten()
        .map(OwnedIcon::into_raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{CopyIcon, LoadIconW, IDI_APPLICATION};

    #[test]
    fn only_share_paths_count_as_network() {
        let wide = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        assert!(is_network_path(&wide(r"\\server\share\app.exe")));
        assert!(!is_network_path(&wide(r"C:\apps\app.exe")));
        assert!(!is_network_path(&[]));
    }

    #[test]
    fn a_stuck_lookup_is_abandoned_and_not_repeated() {
        let limit = Duration::from_millis(20);
        let (release, stuck) = mpsc::channel::<()>();
        let slow = with_time_limit(limit, move || {
            let _ = stuck.recv();
            None
        });
        assert!(slow.is_none());

        // Still stuck: the next lookup must not even start.
        assert!(with_time_limit(limit, || panic!("ran while stuck")).is_none());

        release.send(()).unwrap();
        let icon = || unsafe {
            let shared = LoadIconW(None, IDI_APPLICATION).unwrap();
            CopyIcon(shared).ok()
        };
        // Works again once the stuck lookup has returned.
        let recovered = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(5));
            with_time_limit(Duration::from_secs(5), icon)
                .map(|icon| unsafe { DestroyIcon(icon).unwrap() })
                .is_some()
        });
        assert!(recovered);
    }
}
