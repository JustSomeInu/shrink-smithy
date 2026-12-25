//! Why the queue waits: the user paused it, or the computer runs on battery and
//! the settings say to wait for mains power. The two are kept apart, so power
//! coming back never ends a pause the user made. A queue left from the last time
//! waits as well, until the user starts it.

use std::path::PathBuf;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::process::Child;
use tokio::sync::{watch, Notify};

use crate::{power, queue, AppState};

pub const EVT_HOLD: &str = "hold-updated";
const POLL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Reason {
    Restored,
    User,
    Battery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hold {
    /// The jobs are from before a restart, and the user has not started them.
    restored: bool,
    user: bool,
    /// On battery, with the setting on.
    battery: bool,
    /// The user wants to encode on battery, until mains power is back.
    carry_on: bool,
}

impl Hold {
    pub fn reason(&self) -> Option<Reason> {
        if self.restored {
            Some(Reason::Restored)
        } else if self.user {
            Some(Reason::User)
        } else if self.battery && !self.carry_on {
            Some(Reason::Battery)
        } else {
            None
        }
    }

    fn set_battery(&mut self, battery: bool) {
        self.battery = battery;
        self.carry_on &= battery;
    }
}

/// What the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HoldStatus {
    pub reason: Option<Reason>,
    /// Encoding on battery because the user said so.
    pub carry_on: bool,
}

pub struct HoldState {
    hold: watch::Sender<Hold>,
    wake: Notify,
    /// Folder with the power supplies on Linux.
    supplies: PathBuf,
}

impl Default for HoldState {
    fn default() -> Self {
        Self::new(power::SUPPLIES.into())
    }
}

impl HoldState {
    pub fn new(supplies: PathBuf) -> Self {
        HoldState { hold: watch::Sender::new(Hold::default()), wake: Notify::new(), supplies }
    }

    pub fn reason(&self) -> Option<Reason> {
        self.hold.borrow().reason()
    }

    pub fn status(&self) -> HoldStatus {
        let h = *self.hold.borrow();
        HoldStatus { reason: h.reason(), carry_on: h.carry_on }
    }

    pub fn subscribe(&self) -> watch::Receiver<Hold> {
        self.hold.subscribe()
    }

    /// Makes everyone who waits look again, for example after a cancel.
    pub fn poke(&self) {
        self.hold.send_modify(|_| {});
    }

    /// Reads the power state now rather than at the next poll.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Returns whether anything changed.
    fn change(&self, f: impl FnOnce(&mut Hold)) -> bool {
        self.hold.send_if_modified(|h| {
            let before = *h;
            f(h);
            *h != before
        })
    }

    /// A pause ends with the run of the queue it was made for.
    pub fn end_of_run(&self) -> bool {
        self.change(|h| (h.user, h.restored) = (false, false))
    }

    pub fn park(&self) {
        self.change(|h| h.restored = true);
    }

    pub fn unpark(&self) -> bool {
        self.change(|h| h.restored = false)
    }
}

pub fn announce<R: Runtime>(app: &AppHandle<R>) {
    queue::show_window_progress(app);
    let _ = app.emit(EVT_HOLD, app.state::<AppState>().hold.status());
}

/// The Pause and Resume buttons. An idle queue has nothing to pause.
pub fn set_paused<R: Runtime>(app: &AppHandle<R>, paused: bool) {
    let state = app.state::<AppState>();
    let changed = {
        let q = state.queue.lock().unwrap(); // so that the run cannot end in between
        (q.is_busy() || !paused) && state.hold.change(|h| h.user = paused)
    };
    if changed {
        announce(app);
    }
}

/// Encodes on battery after all. Counts until mains power is back.
pub fn carry_on<R: Runtime>(app: &AppHandle<R>) {
    if app.state::<AppState>().hold.change(|h| h.carry_on = h.battery) {
        announce(app);
    }
}

/// Reads the power state if the setting asks for it.
pub async fn refresh<R: Runtime>(app: &AppHandle<R>) {
    let state = app.state::<AppState>();
    let enabled = || state.config.lock().unwrap().pause_on_battery;
    // Asked again afterwards: the setting may have changed meanwhile.
    let battery = enabled() && power::on_battery(&state.hold.supplies).await && enabled();
    if state.hold.change(|h| h.set_battery(battery)) {
        announce(app);
    }
}

pub fn start<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            refresh(&app).await;
            let _ = tokio::time::timeout(POLL, app.state::<AppState>().hold.wake.notified()).await;
        }
    });
}

/// Whether `set_encode_paused` works in every phase of an encode. HandBrakeCLI's
/// own pause command does not: it crashes when it is given before the encode is
/// under way, and one that arrives just as the encode ends loses the result.
pub const PAUSES_ANY_TIME: bool = cfg!(windows);

/// Pauses or continues a running HandBrakeCLI, which reads commands from its
/// standard input. Its own pause also lets a Mac go to sleep meanwhile.
#[cfg(not(windows))]
pub async fn set_encode_paused(child: &mut Child, paused: bool) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let stdin = child.stdin.as_mut().ok_or(std::io::ErrorKind::BrokenPipe)?;
    stdin.write_all(if paused { b"p\n" } else { b"r\n" }).await?;
    stdin.flush().await
}

/// HandBrakeCLI only takes commands from a console on Windows, so the process is
/// suspended as a whole.
#[cfg(windows)]
pub async fn set_encode_paused(child: &mut Child, paused: bool) -> std::io::Result<()> {
    use std::os::windows::io::RawHandle;
    #[link(name = "ntdll")]
    extern "system" {
        fn NtSuspendProcess(process: RawHandle) -> i32;
        fn NtResumeProcess(process: RawHandle) -> i32;
    }
    let process = child.raw_handle().ok_or(std::io::ErrorKind::NotFound)?;
    let status = unsafe { if paused { NtSuspendProcess(process) } else { NtResumeProcess(process) } };
    if status < 0 {
        return Err(std::io::Error::other(format!("NTSTATUS {status:#x}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_only_ends_its_own_pause() {
        let mut h = Hold::default();
        assert_eq!(h.reason(), None);
        h.set_battery(true);
        assert_eq!(h.reason(), Some(Reason::Battery));
        // Paused by the user on top: that is what counts, and what stays.
        h.user = true;
        assert_eq!(h.reason(), Some(Reason::User));
        h.set_battery(false);
        assert_eq!(h.reason(), Some(Reason::User));
        h.user = false;
        assert_eq!(h.reason(), None);
        // The other way round, resuming does not hide that the power is still out.
        h.user = true;
        h.set_battery(true);
        h.user = false;
        assert_eq!(h.reason(), Some(Reason::Battery));
    }

    #[test]
    fn a_restored_queue_waits_for_the_user_and_then_for_power() {
        let state = HoldState::default();
        state.park();
        state.change(|h| h.set_battery(true));
        state.change(|h| h.set_battery(false));
        assert_eq!(state.reason(), Some(Reason::Restored), "power changes do not start it");
        state.change(|h| h.set_battery(true));
        assert!(state.unpark());
        assert_eq!(state.reason(), Some(Reason::Battery));
    }

    #[test]
    fn carrying_on_counts_until_mains_power_is_back() {
        let state = HoldState::default();
        assert!(!state.change(|h| h.carry_on = h.battery), "nothing to carry on from");
        assert!(state.change(|h| h.set_battery(true)));
        assert!(state.change(|h| h.carry_on = h.battery));
        assert_eq!(state.status(), HoldStatus { reason: None, carry_on: true });
        assert!(!state.change(|h| h.set_battery(true)), "still on battery");
        assert_eq!(state.reason(), None);
        state.change(|h| h.set_battery(false));
        state.change(|h| h.set_battery(true));
        assert_eq!(state.reason(), Some(Reason::Battery), "the next power cut counts again");
    }
}
