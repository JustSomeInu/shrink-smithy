//! What happens once the queue is done: a sound, the output folder opens, the
//! computer goes to sleep. Sleep comes after a countdown the user can stop, and
//! only when everything worked out and nothing new has begun.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::AppState;

/// The queue is done; the window plays the sound if it is asked to.
pub const EVT_FINISHED: &str = "queue-finished";
/// Seconds until the computer sleeps, or null when it no longer will.
pub const EVT_SLEEP: &str = "sleep-countdown";
const COUNTDOWN: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WhenFinished {
    pub sound: bool,
    pub open_folder: bool,
    pub sleep: bool,
}

/// How one run of the queue went.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tally {
    pub done: usize,
    pub failed: usize,
    pub cancelled: usize,
    /// Folder of the last finished file.
    pub folder: Option<PathBuf>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub sound: bool,
    pub folder: Option<PathBuf>,
    pub sleep: bool,
}

/// Decides what to do. A queue the user cancelled as a whole ends quietly.
pub fn plan(want: WhenFinished, t: &Tally) -> Plan {
    Plan {
        sound: want.sound && t.done + t.failed > 0,
        folder: t.folder.clone().filter(|_| want.open_folder && t.done > 0),
        sleep: want.sleep && t.done > 0 && t.failed == 0 && t.cancelled == 0,
    }
}

/// The countdown. Each start and stop raises the number, so that a countdown
/// that was replaced or stopped cannot come to its end.
pub struct Countdown {
    current: Mutex<u64>,
    second: Duration,
    sleep: fn() -> std::io::Result<()>,
}

/// Does nothing to the computer; the app itself puts in the real thing.
impl Default for Countdown {
    fn default() -> Self {
        Countdown::new(Duration::from_secs(1), || Ok(()))
    }
}

impl Countdown {
    pub fn new(second: Duration, sleep: fn() -> std::io::Result<()>) -> Self {
        Countdown { current: Mutex::new(0), second, sleep }
    }
}

/// Stops the countdown: the user said so, or there is something new to do.
pub fn stop<R: Runtime>(app: &AppHandle<R>) {
    *app.state::<AppState>().countdown.current.lock().unwrap() += 1;
    let _ = app.emit(EVT_SLEEP, None::<u32>);
}

pub fn queue_ended<R: Runtime>(app: &AppHandle<R>, tally: &Tally) {
    let state = app.state::<AppState>();
    let want = state.config.lock().unwrap().when_finished;
    let plan = plan(want, tally);
    let _ = app.emit(EVT_FINISHED, plan.sound);
    if let Some(folder) = plan.folder {
        tauri::async_runtime::spawn(async move { crate::sample::open_path(&folder).await });
    }
    if plan.sleep {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { count_down(app).await });
    }
}

async fn count_down<R: Runtime>(app: AppHandle<R>) {
    let state = app.state::<AppState>();
    let c = &state.countdown;
    let own = {
        let mut n = c.current.lock().unwrap();
        *n += 1;
        *n
    };
    for left in (1..=COUNTDOWN).rev() {
        if *c.current.lock().unwrap() != own {
            return;
        }
        let _ = app.emit(EVT_SLEEP, Some(left));
        tokio::time::sleep(c.second).await;
    }
    let idle = !state.queue.lock().unwrap().is_busy() && !state.samples.lock().unwrap().is_busy();
    if *c.current.lock().unwrap() != own {
        return;
    }
    let _ = app.emit(EVT_SLEEP, None::<u32>);
    if idle {
        let sleep = c.sleep;
        if let Ok(Err(e)) = tauri::async_runtime::spawn_blocking(sleep).await {
            let _ = app.emit("app-error", e.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const ALL: WhenFinished = WhenFinished { sound: true, open_folder: true, sleep: true };

    fn tally(done: usize, failed: usize, cancelled: usize) -> Tally {
        Tally { done, failed, cancelled, folder: (done > 0).then(|| "/out".into()) }
    }

    #[test]
    fn sleep_needs_a_run_without_failures_or_cancelled_jobs() {
        assert_eq!(plan(ALL, &tally(3, 0, 0)), Plan { sound: true, folder: Some("/out".into()), sleep: true });
        for t in [tally(3, 1, 0), tally(3, 0, 1), tally(0, 1, 0), tally(0, 0, 2), tally(0, 0, 0)] {
            assert!(!plan(ALL, &t).sleep, "{t:?}");
        }
        assert_eq!(plan(ALL, &tally(0, 0, 2)), Plan::default(), "all cancelled: silence");
        assert!(plan(ALL, &tally(0, 1, 0)).sound && plan(ALL, &tally(1, 1, 0)).folder.is_some());
        assert_eq!(plan(WhenFinished::default(), &tally(3, 0, 0)), Plan::default(), "off by default");
    }

    #[test]
    fn the_countdown_ends_in_sleep_only_if_nothing_stops_it() {
        static SLEPT: AtomicUsize = AtomicUsize::new(0);
        let count = || {
            SLEPT.fetch_add(1, Ordering::SeqCst);
            Ok(())
        };
        let app = tauri::test::mock_builder()
            .manage(AppState { countdown: Countdown::new(Duration::from_millis(10), count), ..Default::default() })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let h = app.handle();
        let rest = |ms| std::thread::sleep(Duration::from_millis(ms));
        let slept = || SLEPT.load(Ordering::SeqCst);
        queue_ended(h, &tally(1, 0, 0));
        rest(500);
        assert_eq!(slept(), 0, "not asked for");
        app.state::<AppState>().config.lock().unwrap().when_finished = WhenFinished { sleep: true, ..Default::default() };
        queue_ended(h, &tally(1, 0, 0));
        rest(100);
        stop(h);
        rest(600);
        assert_eq!(slept(), 0, "stopped");
        // New work in the meantime, here held back by a pause.
        queue_ended(h, &tally(1, 0, 0));
        rest(50);
        app.state::<AppState>().hold.park();
        crate::queue::enqueue(h, vec!["/a.mkv".into()], "compact".into(), None, Default::default(), &Default::default()).unwrap();
        rest(600);
        assert_eq!(slept(), 0, "new work");
        crate::queue::cancel(h, None);
        rest(100);
        queue_ended(h, &tally(1, 0, 0));
        queue_ended(h, &tally(1, 0, 0));
        rest(900);
        assert_eq!(slept(), 1, "once, even if two runs end");
    }
}
