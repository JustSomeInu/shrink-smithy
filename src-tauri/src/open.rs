//! Files the user opens with this app: from the file manager, the command line or
//! another app. They wait here until the window asks for them, so none is lost
//! while it is still starting.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::{cli, finish, suite, window, AppState};

/// Files are waiting; the window fetches them with `take_opened`.
pub const EVT_OPENED: &str = "files-opened";

pub type Opened = Mutex<Vec<String>>;

/// The videos in a command line that begins with the program itself.
fn videos(args: impl IntoIterator<Item = impl AsRef<OsStr>>, cwd: &Path) -> Vec<PathBuf> {
    suite::files_from_args(args.into_iter().skip(1), cwd, cli::VIDEO_EXTS)
}

/// Takes in the command line this copy was started with.
pub fn first_copy<R: Runtime>(app: &AppHandle<R>) {
    add(app, videos(std::env::args_os(), &std::env::current_dir().unwrap_or_default()));
}

pub fn add<R: Runtime>(app: &AppHandle<R>, files: Vec<PathBuf>) {
    let files: Vec<String> =
        files.into_iter().filter(|p| cli::is_video(p)).map(|p| p.to_string_lossy().into_owned()).collect();
    if files.is_empty() {
        return;
    }
    app.state::<AppState>().opened.lock().unwrap().extend(files);
    finish::stop(app); // the user is at the computer
    let _ = app.emit(EVT_OPENED, ());
}

pub fn take(opened: &Opened) -> Vec<String> {
    std::mem::take(&mut opened.lock().unwrap())
}

/// Another copy was started: it hands over its files and this window comes up.
pub fn second_copy<R: Runtime>(app: &AppHandle<R>, args: &[String], cwd: &str) {
    add(app, videos(args, Path::new(cwd)));
    window::to_front(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_wait_until_they_are_asked_for_and_are_handed_over_once() {
        let tmp = tempfile::tempdir().unwrap();
        for n in ["a b.MP4", "c.mts", "notes.txt"] {
            std::fs::write(tmp.path().join(n), "x").unwrap();
        }
        let app = tauri::test::mock_builder()
            .manage(AppState::default())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let args: Vec<String> =
            ["/bin/c.mts", "a b.MP4", "notes.txt", "gone.mkv", "--flag"].map(String::from).to_vec();
        second_copy(app.handle(), &args, tmp.path().to_str().unwrap());
        add(app.handle(), vec![tmp.path().join("c.mts"), tmp.path().join("notes.txt")]);
        let state = app.state::<AppState>();
        let full = |n: &str| tmp.path().join(n).to_string_lossy().into_owned();
        assert_eq!(take(&state.opened), [full("a b.MP4"), full("c.mts")]);
        assert!(take(&state.opened).is_empty());
    }

    /// The file types offered in the file manager are those the app takes.
    #[test]
    fn registered_file_types_match_what_is_accepted() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let mut exts: Vec<&str> = vec![];
        for a in conf["bundle"]["fileAssociations"].as_array().unwrap() {
            assert_eq!(a["rank"], "Alternate", "never the default app");
            exts.extend(a["ext"].as_array().unwrap().iter().map(|e| e.as_str().unwrap()));
        }
        exts.sort();
        let mut known = cli::VIDEO_EXTS.to_vec();
        known.sort();
        assert_eq!(exts, known);
    }
}
