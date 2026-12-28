mod advanced;
#[allow(dead_code)] // the same file in all apps of the suite, which use different parts
mod captions;
mod cli;
mod config;
mod edit;
mod failure;
mod finish;
mod fit;
mod frame;
mod hardware;
mod hold;
mod jsonblock;
#[cfg(test)]
mod language_tests;
#[cfg(target_os = "linux")]
mod linux_gpu;
mod open;
mod power;
mod presets;
mod process;
mod queue;
mod report;
mod sample;
mod saved;
mod savings;
mod space;
mod subtitles;
#[allow(dead_code)] // the same file in every app, which use different parts
mod suite;
mod update;
mod watch;
mod window;

use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use config::Config;
use edit::SourceEdit;
use hardware::HardwareInfo;

#[derive(Default)]
pub struct AppState {
    pub config: Mutex<Config>,
    pub queue: queue::SharedQueue,
    pub samples: sample::SharedSamples,
    pub watch: watch::WatchState,
    pub frame: frame::SharedFrame,
    pub hold: hold::HoldState,
    pub opened: open::Opened,
    pub saved: saved::Store,
    pub countdown: finish::Countdown,
    pub model: subtitles::SharedDownload,
    pub texts: Mutex<Texts>,
    /// Cached detection result; tokio mutex so concurrent callers wait for one probe.
    pub hardware: tokio::sync::Mutex<Option<HardwareInfo>>,
    pub hb_presets: tokio::sync::Mutex<Option<Vec<advanced::PresetEntry>>>,
    pub encoder_opts: tokio::sync::Mutex<HashMap<String, cli::EncoderOptions>>,
}

impl AppState {
    pub async fn hardware(&self, refresh: bool) -> Result<HardwareInfo, String> {
        let mut hw = self.hardware.lock().await;
        if refresh || hw.is_none() {
            *hw = Some(hardware::detect().await?);
        }
        Ok(hw.clone().unwrap())
    }

    pub async fn encoder_choice(&self, cfg: &Config) -> Result<presets::EncoderChoice, String> {
        let hw = self.hardware(false).await?;
        Ok(presets::EncoderChoice::new(
            &hw.h265_encoder,
            &hw.h264_encoder,
            cfg.encoder_override.as_deref(),
            hw.available_encoders,
        ))
    }
}

/// Texts shown outside the page, in its language (`i18n.js`).
#[derive(Clone, Deserialize)]
pub struct Texts {
    pub paused: String,
    pub videos: String,
    pub presets: String,
    pub subtitles: String,
}

impl Default for Texts {
    fn default() -> Self {
        let [paused, videos, presets, subtitles] = ["Paused", "Videos", "HandBrake presets", "Subtitles"].map(String::from);
        Self { paused, videos, presets, subtitles }
    }
}

/// The newest release, if it is newer than this app.
#[tauri::command]
async fn newer_version(app: tauri::AppHandle) -> Option<String> {
    let current = app.package_info().version.to_string();
    tauri::async_runtime::spawn_blocking(move || update::check("shrink-smithy", &current)).await.ok().flatten()
}

#[tauri::command]
fn open_download_page() {
    update::open_page("shrink-smithy", suite_dir());
}

#[tauri::command]
fn set_texts(app: AppHandle, state: State<'_, AppState>, texts: Texts) {
    *state.texts.lock().unwrap() = texts;
    queue::show_window_progress(&app);
}

#[tauri::command]
async fn detect_hardware(state: State<'_, AppState>, refresh: Option<bool>) -> Result<HardwareInfo, String> {
    state.hardware(refresh.unwrap_or(false)).await
}

#[tauri::command]
fn get_config(state: State<'_, AppState>) -> Config {
    state.config.lock().unwrap().clone()
}

#[tauri::command]
fn save_config(state: State<'_, AppState>, config: Config) -> Result<Config, String> {
    presets::find(&config.preset).ok_or_else(|| format!("unknown preset '{}'", config.preset))?;
    if !["simple", "advanced"].contains(&config.mode.as_str()) {
        return Err(format!("unknown mode '{}'", config.mode));
    }
    if config.suffix.contains(['/', '\\']) {
        return Err("suffix cannot contain path separators".into());
    }
    config::validate_user_presets(&config.user_presets)?;
    watch::validate(&config.watch)?;
    config::validate_fit(config.fit_mb)?;
    config.captions.validate()?;
    if !["auto", "en", "de"].contains(&config.language.as_str()) {
        return Err(format!("unknown language '{}'", config.language));
    }
    config::save(&config)?;
    let (watch_changed, battery_changed) = {
        let mut current = state.config.lock().unwrap();
        let changed =
            (current.watch != config.watch, current.pause_on_battery != config.pause_on_battery);
        *current = config.clone();
        changed
    };
    if battery_changed {
        state.hold.wake();
    }
    if watch_changed {
        state.watch.wake();
    }
    Ok(config)
}

#[tauri::command]
fn get_watch_status(state: State<'_, AppState>) -> watch::WatchStatus {
    state.watch.status()
}

#[tauri::command]
fn list_presets() -> Vec<presets::PresetInfo> {
    presets::PRESETS.to_vec()
}

#[tauri::command]
fn expand_paths(paths: Vec<String>) -> Vec<String> {
    cli::expand_paths(&paths)
}

/// Files opened with this app since the last call.
#[tauri::command]
fn take_opened(state: State<'_, AppState>) -> Vec<String> {
    open::take(&state.opened)
}

#[tauri::command]
async fn scan_file(path: String) -> Result<cli::MediaInfo, String> {
    let cli_path = cli::require_cli()?;
    cli::scan(&cli_path, &path).await
}

/// Native picker for source videos (files, or a folder that is walked for videos).
#[tauri::command]
async fn pick_sources(window: tauri::WebviewWindow, state: State<'_, AppState>, folder: bool, title: String) -> Result<Vec<String>, String> {
    let d = window.dialog().file().set_parent(&window).set_title(title);
    let videos = state.texts.lock().unwrap().videos.clone();
    let picked: Vec<String> = if folder {
        d.blocking_pick_folder()
            .and_then(|p| p.into_path().ok())
            .map(|p| vec![p.to_string_lossy().into_owned()])
            .unwrap_or_default()
    } else {
        d.add_filter(videos, cli::VIDEO_EXTS)
            .blocking_pick_files()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| p.into_path().ok())
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    };
    Ok(cli::expand_paths(&picked))
}

#[tauri::command]
async fn pick_folder(
    window: tauri::WebviewWindow,
    from: Option<std::path::PathBuf>,
    title: String,
) -> Result<Option<String>, String> {
    let mut dialog = window.dialog().file().set_parent(&window).set_title(title);
    if let Some(dir) = from.filter(|d| d.is_dir()) {
        dialog = dialog.set_directory(dir);
    }
    Ok(dialog
        .blocking_pick_folder()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned()))
}

#[tauri::command]
fn enqueue(
    app: AppHandle,
    paths: Vec<String>,
    preset: String,
    advanced: Option<advanced::AdvancedSettings>,
    edits: Option<HashMap<String, SourceEdit>>,
    durations: Option<HashMap<String, f64>>,
) -> Result<Vec<queue::Job>, String> {
    let jobs = queue::enqueue(&app, paths, preset, advanced, edits.unwrap_or_default(), &durations.unwrap_or_default())?;
    // The user wants to encode now, so jobs from the last time need not wait either.
    let _ = queue::start_restored(&app);
    Ok(jobs)
}

/// Starts the jobs that were left when the app last ended.
#[tauri::command]
fn start_queue(app: AppHandle) -> Result<(), String> {
    queue::start_restored(&app)
}

/// Drives that will probably run out of room for the queue, and for the queue plus
/// `sources` encoded with the current settings. None when they cannot be read.
#[tauri::command]
async fn disk_space(
    state: State<'_, AppState>,
    sources: Vec<space::Source>,
    advanced: Option<advanced::AdvancedSettings>,
) -> Result<Option<space::Report>, String> {
    let cfg = state.config.lock().unwrap().clone();
    let jobs = state.queue.lock().unwrap().jobs.clone();
    Ok(space::check(cfg, jobs, sources, advanced).await)
}

// ── Crop and trim view ─────────────────────────────────

/// A still of the source as a WebP image; empty when a newer request replaced it.
#[tauri::command]
async fn source_frame(app: AppHandle, path: String, at: f64) -> Result<tauri::ipc::Response, String> {
    Ok(tauri::ipc::Response::new(frame::grab(&app, &path, at).await?.unwrap_or_default()))
}

/// A moment of a test clip and the source around it (see `frame::compare`), packed;
/// empty when a newer request replaced it.
#[tauri::command]
async fn compare_frames(app: AppHandle, id: String, at: f64, fps: f64) -> Result<tauri::ipc::Response, String> {
    let found = frame::compare(&app, &id, at, fps).await?.unwrap_or_default();
    Ok(tauri::ipc::Response::new(frame::pack(&found)))
}

#[tauri::command]
fn cancel_frame(state: State<'_, AppState>) {
    frame::cancel(&state.frame);
}

// ── Test encodes ───────────────────────────────────────

/// Encodes a short clip with the current settings; None when cancelled.
#[tauri::command]
async fn test_encode(
    app: AppHandle,
    path: String,
    duration_secs: f64,
    preset: String,
    advanced: Option<advanced::AdvancedSettings>,
    edit: Option<SourceEdit>,
) -> Result<Option<sample::TestResult>, String> {
    sample::run(&app, path, duration_secs, preset, advanced, edit.unwrap_or_default()).await
}

#[tauri::command]
fn cancel_test(state: State<'_, AppState>) {
    sample::cancel(&state.samples);
}

#[tauri::command]
async fn open_test(state: State<'_, AppState>, id: String) -> Result<(), String> {
    sample::open(&state.samples, &id).await
}

#[tauri::command]
fn discard_tests(state: State<'_, AppState>, ids: Vec<String>) {
    sample::discard(&state.samples, &ids);
}

/// Encodes short pieces of some of the videos to tell what the whole list would save;
/// `cancel_test` ends it. Returns what went wrong with single videos.
#[tauri::command]
async fn measure_savings(
    app: AppHandle,
    sources: Vec<savings::Source>,
    preset: String,
    advanced: Option<advanced::AdvancedSettings>,
) -> Result<Vec<String>, String> {
    savings::run(&app, sources, preset, advanced).await
}

/// What the whole list would come to, from what was measured so far.
#[tauri::command]
fn savings_total(state: State<'_, AppState>, sources: Vec<savings::Source>) -> Option<savings::Total> {
    let most = state.config.lock().unwrap().fit_mb.map(|mb| mb * fit::MB);
    savings::total(&sources, most)
}

// ── Advanced Mode ──────────────────────────────────────

#[tauri::command]
async fn list_hb_presets(state: State<'_, AppState>) -> Result<Vec<advanced::PresetEntry>, String> {
    let mut cache = state.hb_presets.lock().await;
    if cache.is_none() {
        *cache = Some(cli::builtin_presets(&cli::require_cli()?).await?);
    }
    Ok(cache.clone().unwrap())
}

#[derive(Serialize)]
struct ImportedPresets {
    file: String,
    presets: Vec<advanced::PresetEntry>,
}

/// Lets the user pick a HandBrake preset `.json` and lists the presets inside.
#[tauri::command]
async fn import_preset_file(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    title: String,
) -> Result<Option<ImportedPresets>, String> {
    let name = state.texts.lock().unwrap().presets.clone();
    let Some(path) = window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title(title)
        .add_filter(name, &["json"])
        .blocking_pick_file()
        .and_then(|p| p.into_path().ok())
    else {
        return Ok(None);
    };
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("not a preset file: {e}"))?;
    let presets = advanced::preset_names_in_file(&v);
    if presets.is_empty() {
        return Err("no presets found in that file".into());
    }
    Ok(Some(ImportedPresets { file: path.to_string_lossy().into_owned(), presets }))
}

/// Loads a HandBrake preset and maps it onto Advanced settings (keeping audio
/// and subtitle track picks the preset does not describe).
#[tauri::command]
async fn load_hb_preset(
    name: String,
    import_file: Option<String>,
    current: advanced::AdvancedSettings,
) -> Result<advanced::AdvancedSettings, String> {
    let cli_path = cli::require_cli()?;
    let preset = cli::export_preset(&cli_path, &name, import_file.as_deref()).await?;
    let mut s = advanced::settings_from_preset(&preset, current);
    s.base_preset = Some(advanced::BasePreset { name, import_file });
    Ok(s)
}

#[tauri::command]
async fn encoder_options(state: State<'_, AppState>, encoder: String) -> Result<cli::EncoderOptions, String> {
    if let Some(o) = state.encoder_opts.lock().await.get(&encoder) {
        return Ok(o.clone());
    }
    let o = cli::encoder_options(&cli::require_cli()?, &encoder).await?;
    state.encoder_opts.lock().await.insert(encoder, o.clone());
    Ok(o)
}

#[tauri::command]
async fn pick_srt_files(
    window: tauri::WebviewWindow,
    state: State<'_, AppState>,
    title: String,
) -> Result<Vec<String>, String> {
    let name = state.texts.lock().unwrap().subtitles.clone();
    Ok(window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title(title)
        .add_filter(name, &["srt"])
        .blocking_pick_files()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect())
}

// ── Captions ───────────────────────────────────────────

/// Whether captions work here, the speech models and the languages.
#[tauri::command]
fn caption_info() -> subtitles::Info {
    subtitles::info()
}

/// Downloads a speech model the user agreed to; false when cancelled.
#[tauri::command]
async fn download_model(app: AppHandle, id: String) -> Result<bool, String> {
    subtitles::download(&app, &id).await
}

#[tauri::command]
fn cancel_model_download(state: State<'_, AppState>) {
    subtitles::cancel_download(&state.model);
}

#[derive(Deserialize)]
struct Fitting {
    media: cli::MediaInfo,
    #[serde(default)]
    edit: Option<SourceEdit>,
}

/// How each source would come out under the size limit, before anything is encoded.
#[tauri::command]
async fn check_fit(
    state: State<'_, AppState>,
    sources: Vec<Fitting>,
    preset: String,
    advanced: Option<advanced::AdvancedSettings>,
) -> Result<Vec<Result<fit::Plan, String>>, String> {
    let cfg = state.config.lock().unwrap().clone();
    let Some(mb) = cfg.fit_mb else { return Ok(vec![]) };
    let mut plans = Vec::new();
    for s in &sources {
        let edit = s.edit.clone().unwrap_or_default();
        let how = queue::How { cfg: &cfg, preset: &preset, advanced: advanced.as_ref(), edit: &edit, software: false };
        let limit = Some(((mb * fit::MB) as u64, fit::Try::First, &s.media));
        let plan = how.args(&state, &s.media.path, std::path::Path::new("out"), limit).await;
        plans.push(plan.and_then(|(_, plan)| plan.ok_or_else(|| "no size limit".into())));
    }
    Ok(plans)
}

#[derive(Serialize)]
struct CommandPreview {
    args: Vec<String>,
    /// Shell-quoted, copy-pasteable command line.
    display: String,
    error: Option<String>,
}

/// The exact command the queue would run for `input` with the current settings.
#[tauri::command]
async fn preview_command(
    state: State<'_, AppState>,
    input: Option<String>,
    preset: String,
    advanced: Option<advanced::AdvancedSettings>,
    edit: Option<SourceEdit>,
    // What the scan found out about `input`, needed for a size limit.
    media: Option<cli::MediaInfo>,
) -> Result<CommandPreview, String> {
    let cfg = state.config.lock().unwrap().clone();
    let program = cli::resolve_cli()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "HandBrakeCLI".into());
    let input = input.unwrap_or_else(|| "<source>".into());
    let edit = edit.unwrap_or_default();
    let how = queue::How { cfg: &cfg, preset: &preset, advanced: advanced.as_ref(), edit: &edit, software: false };
    let limit = cfg.fit_mb.zip(media.as_ref()).map(|(mb, m)| ((mb * fit::MB) as u64, fit::Try::First, m));
    let built = match cfg.captions.for_job(advanced.as_ref()).and_then(|_| how.extension()) {
        Ok(ext) => how.args(&state, &input, &queue::output_path(&input, cfg.output_dir.as_deref(), &cfg.suffix, ext), limit).await,
        Err(e) => Err(e),
    };
    let built = built.map(|(args, _)| args);
    Ok(match built {
        Ok(args) => {
            let display = std::iter::once(program.as_str())
                .chain(args.iter().map(String::as_str))
                .map(advanced::shell_quote)
                .collect::<Vec<_>>()
                .join(" ");
            CommandPreview { args, display, error: None }
        }
        Err(e) => CommandPreview { args: vec![], display: String::new(), error: Some(e) },
    })
}

#[tauri::command]
fn default_advanced(state: State<'_, AppState>) -> advanced::AdvancedSettings {
    // Start Advanced Mode from what the Simple "Balanced" goal would use.
    let hw = state.hardware.try_lock().ok().and_then(|h| h.clone());
    let mut s = advanced::AdvancedSettings::default();
    if let Some(hw) = hw {
        s.encoder = hw.h265_encoder.clone();
        if hw.h265_encoder.starts_with("vt_") {
            s.quality = 58.0;
        }
    }
    s
}

#[tauri::command]
fn get_queue(state: State<'_, AppState>) -> Vec<queue::Job> {
    state.queue.lock().unwrap().jobs.clone()
}

#[tauri::command]
fn cancel_job(app: AppHandle, id: String) {
    queue::cancel(&app, Some(&id));
}

#[tauri::command]
fn cancel_all(app: AppHandle) {
    queue::cancel(&app, None);
}

#[tauri::command]
fn remove_job(app: AppHandle, id: String) {
    queue::remove(&app, &id);
}

/// Reorders a waiting job; `to_end` jumps to the front or back of the waiting jobs.
#[tauri::command]
fn move_job(app: AppHandle, id: String, up: bool, to_end: bool) {
    queue::move_job(&app, &id, up, to_end);
}

#[tauri::command]
fn clear_finished(app: AppHandle) {
    queue::clear_finished(&app);
}

/// Keeps the computer awake after all.
#[tauri::command]
fn cancel_sleep(app: AppHandle) {
    finish::stop(&app);
}

/// Apps finished videos can be sent to.
const SEND_TO: &[&str] = &["cut-forge"];

/// The output of a finished job, the only files that may be sent on.
fn finished_output(state: &AppState, id: &str) -> Result<std::path::PathBuf, String> {
    let q = state.queue.lock().unwrap();
    let job = q.jobs.iter().find(|j| j.id == id && j.status == queue::Status::Done);
    job.and_then(|j| j.output.clone()).map(Into::into).ok_or_else(|| "this file is not finished".into())
}

#[derive(Serialize)]
struct Target {
    id: String,
    name: String,
}

fn targets_in(dir: &std::path::Path, file: std::path::PathBuf) -> Vec<Target> {
    let found = suite::targets(dir, APP_ID, &[file]).into_iter();
    found.filter(|e| SEND_TO.contains(&e.id.as_str())).map(|e| Target { id: e.id, name: e.name }).collect()
}

/// Installed apps that can go on with the output of a finished job.
#[tauri::command]
fn send_targets(state: State<'_, AppState>, id: String) -> Result<Vec<Target>, String> {
    let file = finished_output(&state, &id)?;
    Ok(suite_dir().map(|d| targets_in(&d, file)).unwrap_or_default())
}

#[tauri::command]
fn send_to(state: State<'_, AppState>, id: String, target: String) -> Result<(), String> {
    let file = finished_output(&state, &id)?;
    if !SEND_TO.contains(&target.as_str()) {
        return Err("that app cannot be used here".into());
    }
    let dir = suite_dir().ok_or("no config directory on this system")?;
    suite::send(&dir, APP_ID, &target, &[file]).map_err(|e| e.to_string())
}

/// What HandBrakeCLI wrote about a job, so far or to the end.
#[tauri::command]
fn job_log(state: State<'_, AppState>, id: String) -> Option<String> {
    state.queue.lock().unwrap().log(&id)
}

/// The text of the error report for a failed job, or for any other error.
#[tauri::command]
async fn error_report(state: State<'_, AppState>, error: String, job: Option<String>) -> Result<String, String> {
    let hw = state.hardware.lock().await.clone();
    let cfg = state.config.lock().unwrap().clone();
    let (job, log) = {
        let q = state.queue.lock().unwrap();
        let job = job.and_then(|id| q.jobs.iter().find(|j| j.id == id).cloned());
        let log = job.as_ref().and_then(|j| q.log(&j.id));
        (job, log)
    };
    let mut context = vec![
        ("Hardware", hw.as_ref().map(|h| h.label.clone()).unwrap_or_default()),
        ("HandBrakeCLI", hw.map(|h| h.cli_path).unwrap_or_else(|| "not found".into())),
        ("Mode", cfg.mode),
    ];
    let mut files = vec![];
    if let Some(j) = &job {
        context.push(("Settings", j.preset.clone()));
        context.push(("Encoder", j.encoder.clone().unwrap_or_default()));
        context.push(("Details", j.detail.clone().unwrap_or_default()));
        // The output is often named after the source, so it goes first.
        files.extend(j.output.as_deref().map(|o| (o, "<output>")));
        files.push((j.input.as_str(), "<source>"));
        files.extend(j.advanced.iter().flat_map(|a| &a.srt_files).map(|f| (f.path.as_str(), "<subtitles>")));
    }
    let r = report::Report {
        app: "Shrink Smithy",
        version: env!("CARGO_PKG_VERSION"),
        context,
        error: job.as_ref().and_then(|j| j.error.as_deref()).unwrap_or(&error),
        log: log.as_deref(),
        files,
    };
    Ok(r.text())
}

/// Pauses or resumes the queue, the running encode included.
#[tauri::command]
fn set_paused(app: AppHandle, paused: bool) {
    hold::set_paused(&app, paused);
}

/// Encodes on battery until mains power is back, whatever the setting says.
#[tauri::command]
fn continue_on_battery(app: AppHandle) {
    hold::carry_on(&app);
}

#[tauri::command]
fn get_hold(state: State<'_, AppState>) -> hold::HoldStatus {
    state.hold.status()
}

#[derive(Serialize)]
struct AppInfo {
    config_path: Option<String>,
    video_exts: &'static [&'static str],
}

#[tauri::command]
fn app_info() -> AppInfo {
    AppInfo {
        config_path: config::path().map(|p| p.to_string_lossy().into_owned()),
        video_exts: cli::VIDEO_EXTS,
    }
}

/// Ends everything that runs and takes the window away.
fn end_work(window: &tauri::Window) {
    // First, so that nothing below can keep the app open.
    queue::close_for_sure(window.app_handle().clone(), CLOSE_WITHIN);
    let state = window.state::<AppState>();
    state.config.lock().unwrap().watch.enabled = false; // in memory only
    queue::shut_down(window.app_handle());
    sample::cancel(&state.samples);
    frame::cancel(&state.frame);
    subtitles::cancel_download(&state.model);
    // Gone at once, even if a graphics driver takes its time to let go of it.
    let _ = window.hide();
}

/// Quits from inside the page. On some Linux desktops a click on the X of the title bar
/// does not reach the app, so this must not depend on the window being asked to close.
#[tauri::command]
fn quit(window: tauri::Window) {
    end_work(&window);
    window.app_handle().exit(0);
}

/// Name of this app among the others of the suite.
const APP_ID: &str = "handbrake-gui";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        // First, so that a second copy ends before it does anything else.
        .plugin(tauri_plugin_single_instance::init(|app, args, cwd| open::second_copy(app, &args, &cwd)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri::plugin::Builder::<tauri::Wry>::new("language").js_init_script(suite::language_script(suite_dir())).build())
        .plugin(window::check_saved())
        .plugin(window::state())
        .manage(AppState {
            config: Mutex::new(config::load()),
            countdown: finish::Countdown::new(std::time::Duration::from_secs(1), suite::sleep_now),
            ..Default::default()
        })
        .setup(|app| {
            window::show(app.handle());
            open::first_copy(app.handle());
            register();
            if let Some(path) = saved::path() {
                saved::restore(app.handle(), path);
            }
            subtitles::tidy();
            watch::start(app.handle());
            hold::start(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            newer_version,
            open_download_page,
            set_texts,
            detect_hardware,
            get_config,
            save_config,
            get_watch_status,
            list_presets,
            expand_paths,
            take_opened,
            scan_file,
            pick_sources,
            pick_folder,
            enqueue,
            start_queue,
            disk_space,
            source_frame,
            compare_frames,
            cancel_frame,
            get_queue,
            cancel_job,
            cancel_all,
            remove_job,
            move_job,
            clear_finished,
            cancel_sleep,
            send_targets,
            send_to,
            job_log,
            error_report,
            set_paused,
            continue_on_battery,
            get_hold,
            test_encode,
            cancel_test,
            open_test,
            discard_tests,
            measure_savings,
            savings_total,
            app_info,
            list_hb_presets,
            import_preset_file,
            load_hb_preset,
            encoder_options,
            pick_srt_files,
            preview_command,
            check_fit,
            default_advanced,
            caption_info,
            download_model,
            cancel_model_download,
            quit,
        ])
        .on_window_event(|window, event| {
            // End any running encode when the window closes (kill_on_drop alone
            // would not fire if the runtime is torn down abruptly).
            if let tauri::WindowEvent::CloseRequested { .. } = event {
                end_work(window);
            }
        })
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| match event {
            tauri::RunEvent::Exit => {
                // Quitting from the macOS menu does not close the window first.
                queue::shut_down(app);
                subtitles::cancel_download(&app.state::<AppState>().model);
                queue::wait_for_encoder(app);
                sample::cleanup(&app.state::<AppState>().samples);
            }
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Opened { urls } => {
                open::add(app, urls.iter().filter_map(|u| u.to_file_path().ok()).collect());
                window::to_front(app);
            }
            _ => {}
        });
}

/// Closing takes about a second; whatever still hangs after this is cut off.
const CLOSE_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// Folder where the apps of the suite find each other.
fn suite_dir() -> Option<std::path::PathBuf> {
    dirs::config_dir().map(|d| d.join(suite::DIR))
}

/// Lets the other apps offer to send videos here.
fn register() {
    if let Some(dir) = suite_dir().filter(|_| !cfg!(debug_assertions)) {
        let _ = suite::register(&dir, APP_ID, "Shrink Smithy", env!("CARGO_PKG_VERSION"), cli::VIDEO_EXTS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_finished_outputs_go_to_the_apps_meant_for_them() {
        let tmp = tempfile::tempdir().unwrap();
        for id in ["cut-forge", "audio-editor", "handbrake-gui"] {
            suite::register(tmp.path(), id, id, "1.0.0", &["mp4"]).unwrap();
        }
        let ids = |f: &str| targets_in(tmp.path(), f.into()).into_iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids("/v/a.mp4"), ["cut-forge"]);
        assert!(ids("/v/a.webm").is_empty(), "it does not open that");

        let app = tauri::test::mock_builder()
            .manage(AppState::default())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let state = app.state::<AppState>();
        state.hold.park();
        let jobs = queue::enqueue(app.handle(), vec!["/v/a.mkv".into()], "compact".into(), None, HashMap::new(), &HashMap::new()).unwrap();
        assert!(finished_output(&state, &jobs[0].id).is_err(), "still waiting");
        {
            let mut q = state.queue.lock().unwrap();
            q.jobs[0].status = queue::Status::Done;
            q.jobs[0].output = Some("/v/a_hb.mp4".into());
        }
        assert_eq!(finished_output(&state, &jobs[0].id).unwrap(), std::path::Path::new("/v/a_hb.mp4"));
        assert!(finished_output(&state, "/etc/passwd").is_err());
    }

    /// Files from the watch folder go through `enqueue` as well.
    #[test]
    fn jobs_keep_the_captions_option_they_were_added_with() {
        let on = subtitles::CaptionSettings { enabled: true, language: Some("de".into()), ..Default::default() };
        let app = tauri::test::mock_builder()
            .manage(AppState { config: Mutex::new(Config { captions: on.clone(), ..Config::default() }), ..Default::default() })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let state = app.state::<AppState>();
        state.hold.park();
        let add = |f: &str| queue::enqueue(app.handle(), vec![f.into()], "compact".into(), None, HashMap::new(), &HashMap::new()).unwrap();
        add("/v/a.mkv");
        state.config.lock().unwrap().captions.enabled = false;
        add("/v/b.mkv");
        let text = serde_json::to_string(&state.queue.lock().unwrap().unfinished()).unwrap();
        let mut back: Vec<saved::SavedJob> = serde_json::from_str(&text).unwrap();
        assert_eq!(back.remove(0).captions, Some(on));
        assert_eq!(back.remove(0).captions, None);
        // A queue saved before there were captions.
        let old = r#"{"id":"a","input":"/v/a.mkv","preset":"compact"}"#;
        assert_eq!(serde_json::from_str::<saved::SavedJob>(old).unwrap().captions, None);
    }
}

/// End-to-end checks against a real HandBrakeCLI. Opt-in:
/// `HB_SAMPLE=/path/clip.mp4 cargo test -- --ignored`
#[cfg(test)]
mod e2e {
    use super::*;
    use tokio::io::AsyncBufReadExt;

    fn sample() -> String {
        std::env::var("HB_SAMPLE").expect("set HB_SAMPLE to a short video file")
    }

    #[tokio::test]
    #[ignore]
    async fn detect_scan_and_encode_every_preset() {
        let hw = hardware::detect().await.expect("detect");
        println!("hardware: {} -> {} / {}", hw.label, hw.h265_encoder, hw.h264_encoder);
        let cli_path = cli::require_cli().unwrap();
        let info = cli::scan(&cli_path, &sample()).await.expect("scan");
        assert!(info.width > 0 && info.duration_secs > 0.0);

        let enc = presets::EncoderChoice::new(&hw.h265_encoder, &hw.h264_encoder, None, hw.available_encoders.clone());
        let dir = std::env::temp_dir().join(format!("hbgui-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for p in presets::PRESETS {
            let out = queue::output_path(&sample(), dir.to_str(), "_e2e", p.container);
            let args = presets::build_args(p.id, &sample(), out.to_str().unwrap(), &enc).unwrap();
            let mut child = cli::command(&cli_path)
                .args(&args)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let mut lines = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
            let mut parser = jsonblock::JsonBlockParser::new();
            let (mut progress_blocks, mut work_error) = (0, None);
            while let Some(l) = lines.next_line().await.unwrap() {
                for b in parser.push_line(&l) {
                    if b.label == "Progress" {
                        progress_blocks += 1;
                        if b.value["State"] == "WORKDONE" {
                            work_error = b.value["WorkDone"]["Error"].as_i64();
                        }
                    }
                }
            }
            let status = child.wait().await.unwrap();
            println!("{}: {:?} progress_blocks={progress_blocks} -> {}", p.id, status, out.display());
            assert!(status.success(), "{} failed: {args:?}", p.id);
            assert_eq!(work_error, Some(0), "{}", p.id);
            assert!(progress_blocks > 0);
            let scanned = cli::scan(&cli_path, out.to_str().unwrap()).await.expect("rescan output");
            assert!(scanned.width > 0);
        }

        // Cancellation: start a long encode and kill it.
        let out = dir.join("cancel.mp4");
        let mut child = cli::command(&cli_path)
            .args(presets::build_args("archive", &sample(), out.to_str().unwrap(), &enc).unwrap())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        child.kill().await.unwrap();
        assert!(child.try_wait().unwrap().is_some(), "child reaped after kill");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Drives the real queue worker on Tauri's mock runtime: progress events
    /// arrive, cancelling the running job kills it and removes the partial file,
    /// and the next job then runs to completion.
    #[test]
    #[ignore]
    fn queue_progress_cancel_and_continue() {
        use std::sync::{Arc, Mutex as StdMutex};
        use tauri::Listener;

        let dir = std::env::temp_dir().join(format!("hbgui-q-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = tauri::test::mock_builder()
            .manage(AppState {
                config: Mutex::new(Config {
                    output_dir: Some(dir.to_string_lossy().into_owned()),
                    ..Config::default()
                }),
                ..Default::default()
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let handle = app.handle().clone();

        let progress: Arc<StdMutex<Vec<queue::Progress>>> = Default::default();
        let p2 = progress.clone();
        handle.listen_any(queue::EVT_PROGRESS, move |e| {
            let v: serde_json::Value = serde_json::from_str(e.payload()).unwrap();
            p2.lock().unwrap().push(queue::Progress {
                id: v["id"].as_str().unwrap().into(),
                phase: v["phase"].as_str().unwrap().into(),
                progress: v["progress"].as_f64().unwrap(),
                fps: v["fps"].as_f64().unwrap(),
                avg_fps: v["avg_fps"].as_f64().unwrap(),
                eta_secs: v["eta_secs"].as_u64(),
                pass: 1,
                pass_count: 1,
            });
        });

        // Distinct second source so its output name differs from the cancelled one.
        let second_src = dir.join("second.mov");
        std::fs::copy(sample(), &second_src).unwrap();
        let src2 = second_src.to_string_lossy().into_owned();
        let jobs = queue::enqueue(&handle, vec![sample(), src2], "archive".into(), None, HashMap::new(), &HashMap::new()).unwrap();
        let (first, second) = (jobs[0].id.clone(), jobs[1].id.clone());
        let snapshot = |h: &tauri::AppHandle<tauri::test::MockRuntime>| {
            h.state::<AppState>().queue.lock().unwrap().jobs.clone()
        };
        let wait = |cond: &dyn Fn() -> bool, what: &str| {
            let t = std::time::Instant::now();
            while !cond() {
                assert!(t.elapsed().as_secs() < 120, "timed out waiting for {what}");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        };

        wait(&|| progress.lock().unwrap().iter().any(|p| p.id == first && p.progress > 0.0), "first progress");
        let partial = snapshot(&handle)[0].output.clone().unwrap();
        queue::cancel(&handle, Some(&first));
        wait(&|| snapshot(&handle)[1].status == queue::Status::Done, "second job done");

        let jobs = snapshot(&handle);
        assert_eq!(jobs[0].status, queue::Status::Cancelled);
        assert!(!std::path::Path::new(&partial).exists(), "partial output removed");
        let out = jobs[1].output.clone().unwrap();
        assert!(std::path::Path::new(&out).exists());
        assert!(progress.lock().unwrap().iter().any(|p| p.id == second && p.fps > 0.0));
        println!("cancelled {partial}\ncompleted {out}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Captions from real speech. Needs the small speech model in its place and
    /// `HB_SPEECH`, a German video of a few seconds:
    /// `HB_SPEECH=/path/de.mp4 cargo test captions_from_speech -- --ignored`
    #[test]
    #[ignore]
    fn captions_from_speech() {
        use subtitles::CaptionSettings;
        let dir = tempfile::tempdir().unwrap();
        let speech = std::env::var("HB_SPEECH").expect("set HB_SPEECH to a short German video");
        let on = CaptionSettings { enabled: true, ..Default::default() };
        let run = |name: &str, preset: &str, captions: &CaptionSettings, settings: Option<advanced::AdvancedSettings>, edit: SourceEdit, fit_mb: Option<f64>| {
            let folder = dir.path().join(name);
            let cfg = Config { output_dir: Some(folder.to_string_lossy().into_owned()), captions: captions.clone(), fit_mb, ..Config::default() };
            let job = run_job(cfg, &speech, preset, settings, edit);
            println!("{name}: {:?} {:?} {:?}", job.status, job.caption_note, job.output);
            assert_eq!(job.status, queue::Status::Done, "{name}: {:?}", job.detail);
            job
        };
        let bytes = |job: &queue::Job| std::fs::read(job.output.as_deref().unwrap()).unwrap();
        let has = |job: &queue::Job, text: &str| bytes(job).windows(text.len()).any(|w| w == text.as_bytes());
        let trimmed = SourceEdit { start: Some(4.0), end: Some(12.0), ..Default::default() };

        for (name, preset, edit, fit_mb) in [
            ("mp4", "compact", SourceEdit::default(), None),
            ("mkv", "archive", SourceEdit::default(), None),
            ("trimmed", "compact", trimmed, None),
            ("small", "compact", SourceEdit::default(), Some(1.0)),
        ] {
            let job = run(name, preset, &on, None, edit, fit_mb);
            assert_eq!(job.caption_note, None);
            assert!(name == "trimmed" || (has(&job, "Größe") && has(&job, "Straßen")), "{name}: umlauts and ß");
            let size = job.output_size.unwrap();
            assert!(!job.over && fit_mb.is_none_or(|mb| size as f64 <= mb * fit::MB), "{size}");
        }

        let adv = |container: &str| advanced::AdvancedSettings {
            container: container.into(),
            encoder: if container == "av_webm" { "VP9" } else { "x264" }.into(),
            audio: vec![],
            ..Default::default()
        };
        let burnt = run("burnt", "", &CaptionSettings { burn: true, ..on.clone() }, Some(adv("av_mp4")), Default::default(), None);
        assert!(!has(&burnt, "Straßen"), "in the picture, not in a track");
        let cfg = Config { output_dir: Some(dir.path().to_string_lossy().into_owned()), captions: on.clone(), ..Config::default() };
        let mute = run_job(cfg, burnt.output.as_deref().unwrap(), "compact", None, Default::default());
        assert_eq!(mute.status, queue::Status::Done);
        assert!(!mute.caption_failed && mute.caption_note.unwrap().contains("no sound"));
        // WebM holds no such track. A file that is there already stays.
        let stem = std::path::Path::new(&speech).file_stem().unwrap().to_string_lossy().into_owned();
        std::fs::create_dir_all(dir.path().join("webm")).unwrap();
        let mine = dir.path().join("webm").join(format!("{stem}_hb.srt"));
        std::fs::write(&mine, "mine").unwrap();
        let webm = run("webm", "", &on, Some(adv("av_webm")), Default::default(), None);
        assert!(webm.caption_note.is_some() && !webm.caption_failed);
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine");
        assert!(std::fs::read_to_string(mine.with_file_name(format!("{stem}_hb (2).srt"))).unwrap().contains("Straßen"));

        // A model that is not there costs the captions, not the encode.
        let job = run("without", "compact", &CaptionSettings { model: "medium".into(), ..on.clone() }, None, Default::default(), None);
        assert!(job.caption_failed && job.caption_note.unwrap().contains("speech model"));
        let left = || std::fs::read_dir(std::env::temp_dir()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("handbrake-gui-captions-")).count();
        assert_eq!(left(), 0, "temporary files");

        // Closing the app in the middle ends the work at once; the job is kept with its option.
        for phase in ["sound", "captions"] {
            use tauri::Listener;
            let app = tauri::test::mock_builder()
                .manage(AppState { config: Mutex::new(Config { captions: on.clone(), output_dir: Some(dir.path().to_string_lossy().into_owned()), ..Config::default() }), ..Default::default() })
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            app.listen_any(queue::EVT_PROGRESS, move |e| {
                let v: serde_json::Value = serde_json::from_str(e.payload()).unwrap();
                let _ = tx.send(v["phase"].as_str().unwrap().to_string());
            });
            queue::enqueue(app.handle(), vec![speech.clone()], "compact".into(), None, HashMap::new(), &HashMap::new()).unwrap();
            while rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap() != phase {}
            std::thread::sleep(std::time::Duration::from_millis(if phase == "captions" { 700 } else { 0 }));
            let since = std::time::Instant::now();
            queue::shut_down(app.handle());
            queue::wait_for_encoder(app.handle());
            let saved = app.state::<AppState>().queue.lock().unwrap().unfinished();
            assert_eq!(saved[0].captions, Some(on.clone()));
            // The language of a piece is found out in one go, which a busy computer needs
            // a while for. The app does not wait for it (`close_for_sure`).
            while left() > 0 {
                assert!(since.elapsed().as_secs() < 90, "still at work");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            println!("closed during {phase} within {:?}", since.elapsed());
        }
    }

    /// Closing the app in the middle of an encode removes the unfinished file and
    /// keeps the job; after the next start it waits, then runs to the end.
    #[test]
    #[ignore]
    fn closing_during_an_encode_keeps_the_job_for_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("queue.json");
        let config = Config { output_dir: Some(dir.path().join("out").to_string_lossy().into_owned()), ..Config::default() };
        let app = || {
            tauri::test::mock_builder()
                .manage(AppState { config: Mutex::new(config.clone()), ..Default::default() })
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .unwrap()
        };
        let job = |app: &tauri::App<tauri::test::MockRuntime>| app.state::<AppState>().queue.lock().unwrap().jobs[0].clone();
        let wait = |cond: &dyn Fn() -> bool, what: &str| {
            let t = std::time::Instant::now();
            while !cond() {
                assert!(t.elapsed().as_secs() < 120, "timed out waiting for {what}");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let first = app();
        saved::restore(first.handle(), file.clone());
        let edit = SourceEdit { start: Some(1.0), end: Some(9.0), ..Default::default() };
        queue::enqueue(first.handle(), vec![sample()], "compact".into(), None, [(sample(), edit)].into(), &HashMap::new()).unwrap();
        wait(&|| job(&first).progress > 1.0, "progress");
        let partial = job(&first).output.unwrap();
        assert!(std::path::Path::new(&partial).exists());
        queue::shut_down(first.handle());
        queue::wait_for_encoder(first.handle());
        assert!(!std::path::Path::new(&partial).exists());
        wait(&|| std::fs::read_to_string(&file).unwrap().contains("\"partials\": []"), "saved");

        // The writer was this very process, which would count as another running copy.
        let text = std::fs::read_to_string(&file).unwrap().replace("\"started\": \"", "\"started\": \"old-");
        std::fs::write(&file, text).unwrap();
        let second = app();
        saved::restore(second.handle(), file.clone());
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(job(&second).status, queue::Status::Queued);
        queue::start_restored(second.handle()).unwrap();
        wait(&|| job(&second).status == queue::Status::Done, "restored job done");
        let out = tauri::async_runtime::block_on(cli::scan(&cli::require_cli().unwrap(), &job(&second).output.unwrap())).unwrap();
        assert!((out.duration_secs - 8.0).abs() < 1.0, "trim kept: {}", out.duration_secs);
        wait(&|| std::fs::read_to_string(&file).unwrap().contains("\"jobs\": []"), "nothing left to do");
    }

    /// A broken source and an encoder this computer lacks fail with a clear reason
    /// and a full log, and the next job is not held up.
    /// Runs one job to its end and returns it.
    fn run_job(cfg: Config, input: &str, preset: &str, settings: Option<advanced::AdvancedSettings>, edit: SourceEdit) -> queue::Job {
        let app = tauri::test::mock_builder()
            .manage(AppState { config: Mutex::new(cfg), ..Default::default() })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let edits = HashMap::from([(input.to_string(), edit)]);
        queue::enqueue(app.handle(), vec![input.into()], preset.into(), settings, edits, &HashMap::new()).unwrap();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let q = app.state::<AppState>().queue.lock().unwrap().jobs[0].clone();
            if !matches!(q.status, queue::Status::Queued | queue::Status::Running) {
                return q;
            }
        }
    }

    #[test]
    #[ignore]
    fn results_are_no_larger_than_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let own = |encoder: &str, container: &str, audio: &str| {
            let mut s = advanced::AdvancedSettings { encoder: encoder.into(), container: format!("av_{container}"), ..Default::default() };
            s.encoder_preset = if encoder == "svt_av1" { "10".into() } else { String::new() };
            s.audio[0].encoder = audio.into();
            Some(s)
        };
        let half = SourceEdit { start: Some(5.0), end: Some(12.5), ..Default::default() };
        let cases = [
            (100.0, "compact", None, SourceEdit::default()),
            (10.0, "compact", None, SourceEdit::default()),
            (3.0, "balanced", None, SourceEdit::default()),
            (0.8, "smallest", None, SourceEdit::default()),
            (1.0, "compact", None, SourceEdit::default()),
            (0.4, "compact", None, SourceEdit::default()),
            (1.5, "archive", None, half.clone()),
            (0.7, "h264_1080p", None, half),
            // Looks as if it would fit at this quality, but does not: takes a second try.
            (5.0, "", own("x264", "mp4", "av_aac").map(|s| advanced::AdvancedSettings { quality: 12.0, ..s }), SourceEdit::default()),
            (0.8, "", own("x265_10bit", "mkv", "copy"), SourceEdit::default()),
            (0.8, "", own("svt_av1", "webm", "opus"), SourceEdit::default()),
            (0.8, "", own("VP9", "webm", "opus"), SourceEdit::default()),
            (0.8, "", own("mpeg4", "mp4", "av_aac"), SourceEdit::default()),
        ];
        for (i, (mb, preset, settings, edit)) in cases.into_iter().enumerate() {
            let cfg = Config {
                output_dir: Some(dir.path().to_string_lossy().into()),
                suffix: format!("_{i}"),
                fit_mb: Some(mb),
                ..Default::default()
            };
            let begun = std::time::Instant::now();
            let name = settings.as_ref().map_or(preset.to_string(), |s| s.encoder.clone());
            let j = run_job(cfg, &sample(), preset, settings, edit);
            let size = j.output_size.unwrap_or(0) as f64 / fit::MB;
            println!("{mb:>5} MB {name:<11} {:?} {size:.3} MB ({:.0}%) in {:.0?} {:?}", j.status, size / mb * 100.0, begun.elapsed(), j.error);
            assert_eq!(j.status, queue::Status::Done, "{:?}", j.error);
            assert!(!j.over && size <= mb && size > 0.0);
        }
        let cfg = Config { output_dir: Some(dir.path().to_string_lossy().into()), fit_mb: Some(0.05), ..Default::default() };
        let j = run_job(cfg, &sample(), "compact", None, Default::default());
        println!("{:?}", j.error);
        assert!(j.status == queue::Status::Failed && j.error.unwrap().starts_with("too long to fit under 0.05 MB"));
    }

    #[test]
    #[ignore]
    fn failures_are_explained_and_logged() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.mp4").to_string_lossy().into_owned();
        std::fs::write(&bad, vec![7u8; 200_000]).unwrap();
        let app = tauri::test::mock_builder()
            .manage(AppState {
                config: Mutex::new(Config { output_dir: Some(dir.path().join("out").to_string_lossy().into_owned()), ..Config::default() }),
                ..Default::default()
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let h = app.handle();
        let gone = dir.path().join("gone.mp4").to_string_lossy().into_owned();
        let missing = advanced::AdvancedSettings { encoder: "vt_h265".into(), ..Default::default() };
        queue::enqueue(h, vec![bad, gone], "compact".into(), None, HashMap::new(), &HashMap::new()).unwrap();
        queue::enqueue(h, vec![sample()], String::new(), Some(missing), HashMap::new(), &HashMap::new()).unwrap();
        let state = app.state::<AppState>();
        while state.queue.lock().unwrap().is_busy() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let jobs = state.queue.lock().unwrap().jobs.clone();
        let errors: Vec<_> = jobs.iter().map(|j| j.error.clone().unwrap()).collect();
        println!("{errors:#?} {:#?}", jobs.iter().map(|j| &j.detail).collect::<Vec<_>>());
        assert!(errors[0].starts_with("The source cannot be read"));
        assert!(errors[1].starts_with("The source file is no longer there"));
        assert!(errors[2].starts_with("The encoder vt_h265 does not work"));
        let log = state.queue.lock().unwrap().log(&jobs[2].id).unwrap();
        assert!(log.contains("-e vt_h265") && log.contains("Unknown video codec"));
        let report = tauri::async_runtime::block_on(error_report(app.state(), String::new(), Some(jobs[0].id.clone()))).unwrap();
        println!("{report}");
        assert!(report.contains("Error: The source cannot be read") && !report.contains("bad"));
        queue::clear_finished(h);
        assert!(state.queue.lock().unwrap().log(&jobs[2].id).is_none());
    }

    /// A test encode reports a projection, keeps its clip until it is discarded,
    /// can be cancelled, and leaves nothing behind.
    #[tokio::test]
    #[ignore]
    async fn test_encode_projects_cancels_and_cleans_up() {
        let app = tauri::test::mock_builder()
            .manage(AppState::default())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let handle = app.handle().clone();
        let state = handle.state::<AppState>();
        let secs = cli::scan(&cli::require_cli().unwrap(), &sample()).await.unwrap().duration_secs;
        let run = || sample::run(&handle, sample(), secs, "compact".into(), None, SourceEdit::default());

        let r = run().await.unwrap().expect("not cancelled");
        println!("{r:?}");
        assert!(r.label.starts_with("x264"));
        assert!(r.clip_secs <= 30.0 && r.clip_size > 0 && r.est_size >= r.clip_size);
        let clip = state.samples.lock().unwrap().clip(&r.id).unwrap();
        assert!(clip.exists());
        sample::discard(&state.samples, &[r.id]);
        assert!(!clip.exists());

        let (second, busy, _) = tokio::join!(run(), run(), async {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            sample::cancel(&state.samples);
        });
        assert!(second.unwrap().is_none(), "cancelled");
        assert!(busy.is_err(), "one test encode at a time");
        let dir = clip.parent().unwrap();
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0, "cancelled clip removed");
        sample::cleanup(&state.samples);
        assert!(!dir.exists());
    }

    /// The pictures to compare have the crop of the test clip and the size of the
    /// source. `HB_KEEP=/some/dir` keeps them to look at.
    #[tokio::test]
    #[ignore]
    async fn a_test_clip_can_be_compared_with_its_source() {
        let app = tauri::test::mock_builder()
            .manage(AppState::default())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let handle = app.handle().clone();
        let state = handle.state::<AppState>();
        let info = cli::scan(&cli::require_cli().unwrap(), &sample()).await.unwrap();
        let edit = SourceEdit { crop: Some([40, 60, 32, 64]), start: Some(1.37), end: Some(9.0) };
        let size = |p: &[u8]| [26, 28].map(|i| u64::from(u16::from_le_bytes([p[i], p[i + 1]]) & 0x3fff));
        for (n, edit) in [SourceEdit::default(), edit].into_iter().enumerate() {
            let r = sample::run(&handle, sample(), info.duration_secs, "compact".into(), None, edit.clone()).await.unwrap().unwrap();
            let [t, b, l, r_] = edit.crop.unwrap_or(info.crop);
            for at in [0.0, r.clip_secs / 2.0, r.clip_secs - 0.2] {
                let begun = std::time::Instant::now();
                let found = frame::compare(&handle, &r.id, at, info.fps).await.unwrap().unwrap();
                println!("{n} at {at}: {} pictures in {:.1?}, {:?} from {:?}", found.len() - 1, begun.elapsed(), size(&found[1]), size(&found[0]));
                assert!(found.len() > 3);
                assert_eq!(size(&found[1]), [info.width - u64::from(l + r_), info.height - u64::from(t + b)]);
                if let Some(dir) = std::env::var_os("HB_KEEP") {
                    let dir = std::path::PathBuf::from(dir);
                    for (i, p) in found.iter().enumerate() {
                        std::fs::write(dir.join(format!("{n}-{at:.1}-{i}.webp")), p).unwrap();
                    }
                }
            }
            let (one, two) = tokio::join!(frame::compare(&handle, &r.id, 1.0, info.fps), frame::compare(&handle, &r.id, 2.0, info.fps));
            assert!(one.unwrap().is_none() && two.unwrap().is_some(), "replaced by the newer request");
            sample::discard(&state.samples, std::slice::from_ref(&r.id));
            assert!(frame::compare(&handle, &r.id, 1.0, info.fps).await.is_err());
        }
        sample::cleanup(&state.samples);
    }

    /// Stills come out as WebP, and a crop and range picked per file reach the output.
    #[test]
    #[ignore]
    fn frames_and_per_file_edits() {
        let dir = std::env::temp_dir().join(format!("hbgui-edit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = tauri::test::mock_builder()
            .manage(AppState {
                config: Mutex::new(Config {
                    output_dir: Some(dir.to_string_lossy().into_owned()),
                    ..Config::default()
                }),
                ..Default::default()
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let handle = app.handle().clone();
        let grab = |at: f64| tauri::async_runtime::block_on(frame::grab(&handle, &sample(), at));
        let scan = |p: &str| tauri::async_runtime::block_on(cli::scan(&cli::require_cli().unwrap(), p)).unwrap();
        let still = grab(2.0).unwrap().unwrap();
        assert_eq!((&still[..4], &still[8..16]), (&b"RIFF"[..], &b"WEBPVP8 "[..]));
        assert!(grab(1e6).is_err(), "past the end");
        let src = sample();
        let (old, new) = tauri::async_runtime::block_on(async {
            tokio::join!(frame::grab(&handle, &src, 1.0), frame::grab(&handle, &src, 2.0))
        });
        assert!(old.unwrap().is_none(), "replaced by the newer request");
        assert_eq!(new.unwrap().unwrap(), still);

        let info = scan(&sample());
        let edit = SourceEdit { crop: Some([100, 60, 32, 64]), start: Some(1.0), end: Some(3.5) };
        let edits = HashMap::from([(sample(), edit)]);
        queue::enqueue(&handle, vec![sample()], "h264_1080p".into(), None, edits, &HashMap::new()).unwrap();
        let job = loop {
            let job = handle.state::<AppState>().queue.lock().unwrap().jobs[0].clone();
            if !matches!(job.status, queue::Status::Queued | queue::Status::Running) {
                break job;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        assert_eq!(job.status, queue::Status::Done, "{:?}", job.error);
        let o = scan(&job.output.unwrap());
        assert_eq!((o.width, o.height), (info.width - 96, info.height - 160));
        assert!((o.duration_secs - 2.5).abs() <= 1.0, "{}", o.duration_secs);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Watches a real folder that is also the output folder, with no filename
    /// suffix: the hardest case for telling outputs from new videos.
    #[test]
    #[ignore]
    fn watch_folder_takes_finished_files_once_and_survives_a_missing_folder() {
        use std::io::Write;
        use std::time::Duration;

        let root = std::env::temp_dir().join(format!("hbgui-w-{}", uuid::Uuid::new_v4()));
        let dir = root.join("in");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(sample(), dir.join("old.mp4")).unwrap();
        let app = tauri::test::mock_builder()
            .manage(AppState {
                config: Mutex::new(Config {
                    preset: "compact".into(),
                    suffix: String::new(),
                    watch: watch::WatchConfig {
                        enabled: true,
                        dir: Some(dir.to_string_lossy().into_owned()),
                        auto_start: true,
                    },
                    ..Config::default()
                }),
                ..Default::default()
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let handle = app.handle().clone();
        let state = handle.state::<AppState>();
        watch::start(&handle);

        let status = || state.watch.status();
        let jobs = || state.queue.lock().unwrap().jobs.clone();
        let wait = |cond: &dyn Fn() -> bool, what: &str| {
            let t = std::time::Instant::now();
            while !cond() {
                assert!(t.elapsed().as_secs() < 120, "timed out waiting for {what}: {:?}", status());
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        wait(&|| status().state == "watching", "watching");

        // Copy slowly, with a pause shorter than the settling time.
        let data = std::fs::read(sample()).unwrap();
        let mut f = std::fs::File::create(dir.join("new.mp4")).unwrap();
        for chunk in data.chunks(data.len() / 4 + 1) {
            f.write_all(chunk).unwrap();
            f.sync_all().unwrap();
            std::thread::sleep(Duration::from_secs(4));
            assert!(jobs().is_empty(), "not before it is complete");
        }
        drop(f);
        assert_eq!(status().copying, ["new.mp4"]);
        // Half a file that stops growing is not a video.
        std::fs::write(dir.join("broken.mp4"), &data[..data.len() / 2]).unwrap();
        wait(&|| jobs().iter().any(|j| j.status == queue::Status::Done), "first encode");
        wait(&|| status().unreadable == ["broken.mp4"], "broken file reported");
        let out = jobs()[0].output.clone().unwrap();
        assert_eq!(out, dir.join("new (1).mp4").to_string_lossy());
        queue::clear_finished(&handle);
        std::thread::sleep(Duration::from_secs(20));
        assert!(jobs().is_empty(), "the output is not taken");
        assert_eq!(std::fs::read(dir.join("new.mp4")).unwrap(), data, "source untouched");

        // The folder disappears and returns with one more video in it.
        let away = root.join("away");
        std::fs::rename(&dir, &away).unwrap();
        wait(&|| status().state == "missing", "missing");
        std::fs::copy(sample(), away.join("later.mp4")).unwrap();
        std::fs::rename(&away, &dir).unwrap();
        wait(&|| status().added == 2, "second video");
        assert_eq!(jobs().iter().map(|j| j.name.clone()).collect::<Vec<_>>(), ["later.mp4"]);

        // Turned off, nothing is taken any more.
        state.config.lock().unwrap().watch.enabled = false;
        state.watch.wake();
        wait(&|| status().state == "off", "off");
        wait(&|| jobs().iter().all(|j| j.status == queue::Status::Done), "second encode");
        std::fs::copy(sample(), dir.join("ignored.mp4")).unwrap();
        std::thread::sleep(Duration::from_secs(14));
        assert_eq!(jobs().len(), 1);
        let mut names: Vec<_> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        println!("{names:?}");
        assert_eq!(names.len(), 7);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Pulls and plugs a made-up power cable around real encodes. Set HB_KEEP to a
    /// folder to keep the finished files.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn queue_waits_for_mains_power_and_honours_the_users_pause() {
        use std::time::{Duration, Instant};

        let root = std::env::temp_dir().join(format!("hbgui-hold-{}", uuid::Uuid::new_v4()));
        let supplies = root.join("power_supply");
        let dir = std::env::var_os("HB_KEEP").map_or(root.join("out"), Into::into);
        let plug = |online: bool| {
            let status = if online { "Charging" } else { "Discharging" };
            power::tests::supply(&supplies, "BAT0", &[("type", "Battery"), ("status", status)]);
            power::tests::supply(&supplies, "AC", &[("type", "Mains"), ("online", if online { "1" } else { "0" })]);
        };
        plug(false);
        let app = tauri::test::mock_builder()
            .manage(AppState {
                config: Mutex::new(Config {
                    output_dir: Some(dir.to_string_lossy().into_owned()),
                    pause_on_battery: true,
                    ..Config::default()
                }),
                hold: hold::HoldState::new(supplies.clone()),
                ..Default::default()
            })
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        let handle = app.handle().clone();
        let state = handle.state::<AppState>();
        hold::start(&handle);

        let jobs = || state.queue.lock().unwrap().jobs.clone();
        let reason = || state.hold.reason();
        let rest = |secs: u64| std::thread::sleep(Duration::from_secs(secs));
        let wait = |cond: &dyn Fn() -> bool, what: &str| {
            let t = Instant::now();
            while !cond() {
                assert!(t.elapsed().as_secs() < 180, "timed out waiting for {what}: {:?}", jobs());
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let add = |n: usize| {
            let inputs = vec![sample(); n];
            queue::enqueue(&handle, inputs, "archive".into(), None, HashMap::new(), &HashMap::new()).unwrap();
        };
        let running = |i: usize| jobs()[i].status == queue::Status::Running;
        // Nothing moves: neither the reported progress nor the file.
        let assert_still = |i: usize| {
            rest(2); // what was in flight gets written
            let look = || (jobs()[i].progress, std::fs::metadata(jobs()[i].output.clone().unwrap()).unwrap().len());
            let before = look();
            rest(3);
            assert_eq!(look(), before);
            assert!(jobs()[i].paused && running(i));
        };

        // On battery from the start, nothing begins.
        add(2);
        rest(7);
        assert_eq!(reason(), Some(hold::Reason::Battery));
        assert!(jobs().iter().all(|j| j.status == queue::Status::Queued));
        // Power returns: it begins by itself, and pauses when power goes again.
        plug(true);
        wait(&|| jobs()[0].progress > 2.0, "first encode");
        plug(false);
        wait(&|| jobs()[0].paused, "pause on battery");
        assert_still(0);
        // The user pauses as well, so power alone does not continue it.
        hold::set_paused(&handle, true);
        plug(true);
        rest(7);
        assert_eq!(reason(), Some(hold::Reason::User));
        assert_still(0);
        hold::set_paused(&handle, false);
        wait(&|| !jobs()[0].paused, "resumed");
        wait(&|| jobs()[0].status == queue::Status::Done, "first encode done");
        let scan = |p: &str| tauri::async_runtime::block_on(cli::scan(&cli::require_cli().unwrap(), p)).unwrap();
        let (src, out) = (scan(&sample()), scan(&jobs()[0].output.clone().unwrap()));
        assert!((src.duration_secs - out.duration_secs).abs() < 0.2, "{} {}", src.duration_secs, out.duration_secs);

        // Pausing at the first moment waits until HandBrake can take it; then cancel.
        wait(&|| running(1), "second encode");
        hold::set_paused(&handle, true);
        wait(&|| jobs()[1].paused, "early pause");
        assert_still(1);
        let partial = jobs()[1].output.clone().unwrap();
        queue::cancel(&handle, None);
        wait(&|| jobs()[1].status == queue::Status::Cancelled, "cancelled while paused");
        wait(&|| !state.queue.lock().unwrap().is_busy(), "idle");
        assert!(!std::path::Path::new(&partial).exists());
        assert_eq!(reason(), None, "the pause ended with the run");
        hold::set_paused(&handle, true);
        assert_eq!(reason(), None, "nothing to pause");

        // On battery again: cancelled while waiting, then encoded anyway.
        plug(false);
        add(1);
        rest(1);
        assert_eq!(jobs()[2].status, queue::Status::Queued);
        queue::cancel(&handle, None);
        wait(&|| !state.queue.lock().unwrap().is_busy(), "idle again");
        add(1);
        rest(1);
        hold::carry_on(&handle);
        wait(&|| running(3), "encoding on battery");
        rest(7);
        assert_eq!(state.hold.status(), hold::HoldStatus { reason: None, carry_on: true });
        assert!(!jobs()[3].paused);
        // The setting itself switched off and on again.
        state.config.lock().unwrap().pause_on_battery = false;
        state.hold.wake();
        wait(&|| !state.hold.status().carry_on, "setting off");
        state.config.lock().unwrap().pause_on_battery = true;
        state.hold.wake();
        wait(&|| jobs()[3].paused, "setting on");
        std::fs::remove_dir_all(&supplies).unwrap(); // unreadable = mains power
        wait(&|| jobs()[3].status == queue::Status::Done, "last encode");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn advanced_settings_encode_and_preset_roundtrip() {
        let cli_path = cli::require_cli().unwrap();
        let list = cli::builtin_presets(&cli_path).await.unwrap();
        assert!(list.len() > 20, "built-in presets: {}", list.len());
        assert!(list.iter().any(|p| p.name == "Fast 1080p30"));
        let opts = cli::encoder_options(&cli_path, "x265").await.unwrap();
        assert!(opts.presets.contains(&"slow".to_string()) && opts.levels.len() > 3);

        let dir = std::env::temp_dir().join(format!("hbgui-adv-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let srt = dir.join("subs en.srt");
        std::fs::write(&srt, "1\n00:00:00,500 --> 00:00:03,000\nHello\n").unwrap();

        // 1) Preset export -> settings mapping -> encode.
        let exported = cli::export_preset(&cli_path, "Fast 720p30", None).await.unwrap();
        let mut s = advanced::settings_from_preset(&exported, advanced::AdvancedSettings::default());
        s.base_preset = Some(advanced::BasePreset { name: "Fast 720p30".into(), import_file: None });
        assert_eq!(s.max_res, "720");

        // 2) Dense manual overrides on top.
        s.container = "av_mkv".into();
        s.crop_mode = "custom".into();
        s.crop = [8, 8, 16, 16];
        s.decomb = true;
        s.denoise = "nlmeans".into();
        s.denoise_strength = "light".into();
        s.sharpen = "lapsharp".into();
        s.sharpen_strength = "medium".into();
        s.encoder = "vt_h265".into();
        s.rate_control = "bitrate".into();
        s.bitrate = 2500;
        s.encoder_preset = "quality".into();
        s.encoder_tune = String::new();
        s.encoder_profile = "main".into();
        s.encoder_level = String::new();
        s.framerate = "24".into();
        s.framerate_mode = "cfr".into();
        s.audio = vec![
            advanced::AudioOut { track: 1, encoder: "copy".into(), ..Default::default() },
            advanced::AudioOut { track: 1, encoder: "opus".into(), bitrate: 96, mixdown: "mono".into(), samplerate: "48".into() },
        ];
        s.srt_files = vec![advanced::SrtIn { path: srt.to_string_lossy().into(), burn: true, default: false }];
        s.extra_flags = "--keep-display-aspect".into();

        let out = dir.join("adv.mkv");
        let args = advanced::build_args(&s, &sample(), out.to_str().unwrap()).unwrap();
        println!("args: {}", args.iter().map(|a| advanced::shell_quote(a)).collect::<Vec<_>>().join(" "));
        let res = cli::command(&cli_path).args(&args).output().await.unwrap();
        let stderr = String::from_utf8_lossy(&res.stderr);
        assert!(res.status.success(), "advanced encode failed: {}", stderr.lines().rev().take(15).collect::<Vec<_>>().join("\n"));
        let info = cli::scan(&cli_path, out.to_str().unwrap()).await.unwrap();
        println!("out: {}x{} {:.2}fps {} audio={:?}", info.width, info.height, info.fps, info.video_codec,
            info.audio_tracks.iter().map(|a| &a.codec).collect::<Vec<_>>());
        assert!(info.height <= 720, "max res applied");
        assert!((info.fps - 24.0).abs() < 0.01, "cfr 24 applied");
        assert_eq!(info.audio_tracks.len(), 2);
        assert!(info.video_codec.contains("hevc") || info.video_codec.contains("h265"));
        assert!(stderr.contains("nlmeans") || stderr.contains("NLMeans") || stderr.contains("Denoise"), "denoise filter active");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
