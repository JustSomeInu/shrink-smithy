//! Captions for a job: HandBrakeCLI writes the sound to a temporary file, `captions`
//! turns it into text on this computer, and the encode takes that in as a subtitle
//! track. Also the download of speech models, which only the user starts.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_FLAC};
use symphonia::core::errors::Error as SoundError;
use symphonia::core::formats::FormatReader;
use symphonia::core::io::MediaSourceStream;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tokio::sync::Notify;

use crate::advanced::AdvancedSettings;
use crate::captions::{self, Cancel, Captions, Error, Options};
use crate::edit::{self, SourceEdit};
use crate::queue::{self, Outcome, Progress};
use crate::{failure, process, saved, watch, AppState};

/// Progress of a model download: the id of the model and the bytes that are here.
const EVT_MODEL: &str = "model-progress";

/// The captions option, for the app and as taken over by a job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptionSettings {
    pub enabled: bool,
    /// Two-letter code of the spoken language; None = find out.
    pub language: Option<String>,
    /// Id of one of `captions::MODELS`.
    pub model: String,
    /// English captions whatever is spoken.
    pub translate: bool,
    /// Draw them into the picture instead of adding a track.
    pub burn: bool,
}

impl Default for CaptionSettings {
    fn default() -> Self {
        Self { enabled: false, language: None, model: captions::DEFAULT_MODEL.into(), translate: false, burn: false }
    }
}

impl CaptionSettings {
    pub fn validate(&self) -> Result<(), String> {
        let model = captions::model(&self.model).ok_or_else(|| format!("unknown speech model '{}'", self.model))?;
        if let Some(l) = self.language.as_deref().filter(|l| !captions::languages().iter().any(|(code, _)| code == l)) {
            return Err(format!("unknown language '{l}'"));
        }
        if self.translate && !model.translates {
            return Err("this speech model cannot translate".into());
        }
        Ok(())
    }

    /// What applies to a job with these settings; None if it gets no captions.
    /// Simple Mode does not show `translate` and `burn`, so they do nothing there.
    pub fn for_job(&self, advanced: Option<&AdvancedSettings>) -> Result<Option<Self>, String> {
        if !self.enabled {
            return Ok(None);
        }
        self.validate()?;
        let Some(s) = advanced else {
            return Ok(Some(Self { translate: false, burn: false, ..self.clone() }));
        };
        // The text would not match what such a flag picks.
        edit::check_no_range_flags(&s.extra_flags, "captions")?;
        if self.burn && (s.subtitles.iter().any(|t| t.burn) || s.srt_files.iter().any(|t| t.burn)) {
            return Err("only one subtitle track can be burned in".into());
        }
        Ok(Some(self.clone()))
    }
}

// ── Speech models ──────────────────────────────────────

/// The model download that is running.
pub type SharedDownload = Mutex<Option<Cancel>>;

#[derive(Serialize)]
pub struct ModelInfo {
    #[serde(flatten)]
    model: &'static captions::Model,
    installed: bool,
}

#[derive(Serialize)]
pub struct Info {
    /// Why this computer cannot make captions.
    problem: Option<String>,
    models: Vec<ModelInfo>,
    /// Code and English name.
    languages: Vec<(&'static str, String)>,
}

fn model_file(id: &str) -> Option<PathBuf> {
    captions::installed(&captions::model_dir()?, captions::model(id)?)
}

pub fn info() -> Info {
    Info {
        problem: captions::supported().err().map(|e| e.to_string()),
        models: captions::MODELS.iter().map(|m| ModelInfo { model: m, installed: model_file(m.id).is_some() }).collect(),
        languages: captions::languages(),
    }
}

/// Downloads a speech model; false if it was cancelled. What is there by then stays
/// under another name, and the next download goes on from it.
pub async fn download<R: Runtime>(app: &AppHandle<R>, id: &str) -> Result<bool, String> {
    let model = captions::model(id).ok_or_else(|| format!("unknown speech model '{id}'"))?;
    let dir = captions::model_dir().ok_or("no folder for downloads on this system")?;
    let state = app.state::<AppState>();
    let cancel = Cancel::default();
    {
        let mut running = state.model.lock().unwrap();
        if running.is_some() {
            return Err("a speech model is already being downloaded".into());
        }
        *running = Some(cancel.clone());
    }
    let app2 = app.clone();
    let done = tauri::async_runtime::spawn_blocking(move || {
        let mut last: Option<Instant> = None;
        captions::download(&dir, model, &cancel, |bytes| {
            if bytes >= model.size || last.is_none_or(|t| t.elapsed() >= Duration::from_millis(200)) {
                last = Some(Instant::now());
                let _ = app2.emit(EVT_MODEL, (model.id, bytes));
            }
        })
    })
    .await;
    *state.model.lock().unwrap() = None;
    match done.map_err(|e| e.to_string())? {
        Ok(_) => Ok(true),
        Err(Error::Cancelled) => Ok(false),
        Err(Error::Failed(e)) => Err(e),
    }
}

pub fn cancel_download(download: &SharedDownload) {
    if let Some(cancel) = &*download.lock().unwrap() {
        cancel.store(true, Ordering::Relaxed);
    }
}

// ── Captions of one job ────────────────────────────────

/// Captions that are ready, with the file for HandBrakeCLI. It goes when this is dropped.
pub struct Track {
    captions: Captions,
    file: PathBuf,
    burn: bool,
    _dir: Folder,
}

/// How the caption step of a job ended. `Without` and `Failed` say why there are none.
pub enum Step {
    Ready(Track),
    Without(String),
    Failed(String),
    Cancelled,
}

const FOLDER: &str = "captions-";

/// A folder of our own for temporary files.
struct Folder(PathBuf);

impl Folder {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("{}{FOLDER}{}", watch::TEMP_PREFIX, uuid::Uuid::new_v4()));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut make = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        make.create(&path)?;
        Ok(Folder(path))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Removes what a crash left behind.
pub fn tidy() {
    let prefix = format!("{}{FOLDER}", watch::TEMP_PREFIX);
    for e in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(&prefix) && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Makes the captions for a job. Whatever goes wrong here must not cost the encode.
#[allow(clippy::too_many_arguments)]
pub async fn make<R: Runtime>(
    app: &AppHandle<R>,
    id: &str,
    input: &str,
    settings: &CaptionSettings,
    advanced: Option<&AdvancedSettings>,
    edit: &SourceEdit,
    cli: &Path,
    cancel: &Notify,
) -> Step {
    match try_make(app, id, input, settings, advanced, edit, cli, cancel).await {
        Ok(step) => step,
        Err(e) => Step::Failed(e),
    }
}

#[allow(clippy::too_many_arguments)]
async fn try_make<R: Runtime>(
    app: &AppHandle<R>,
    id: &str,
    input: &str,
    settings: &CaptionSettings,
    advanced: Option<&AdvancedSettings>,
    edit: &SourceEdit,
    cli: &Path,
    cancel: &Notify,
) -> Result<Step, String> {
    captions::supported().map_err(|e| e.to_string())?;
    let model = model_file(&settings.model).ok_or("The speech model is not on this computer")?;
    let state = app.state::<AppState>();
    let dir = Folder::new().map_err(|e| failure::no_folder(&e))?;

    // ── The sound
    let sound = dir.0.join("sound.mkv");
    // Captions follow the track that comes first in the result.
    let track = advanced.and_then(|s| s.audio.first()).map_or(1, |t| t.track);
    let mut last = Instant::now() - Duration::from_secs(1);
    let mut paused = false;
    let log = failure::SharedLog::default();
    let on_start = |pid: Option<u32>| {
        state.queue.lock().unwrap().encoder = pid.and_then(process::identify);
        saved::save(app);
    };
    let args = sound_args(input, &sound.to_string_lossy(), track, edit);
    let outcome = queue::run_encode(cli, &args, &sound, id, cancel, &log, Some(state.hold.subscribe()), on_start, |p| {
        let was = std::mem::replace(&mut paused, p.phase == "paused");
        if was != paused || last.elapsed() >= Duration::from_millis(200) {
            last = Instant::now();
            report(app, id, if paused { "paused" } else { "sound" }, p.progress);
        }
    })
    .await?;
    state.queue.lock().unwrap().encoder = None;
    match outcome {
        Outcome::Done => {}
        Outcome::Cancelled => return Ok(Step::Cancelled),
        Outcome::Failed(e) => return Err(format!("the sound could not be read: {e}")),
    }

    // ── The text
    report(app, id, "captions", 0.0);
    let flag = Cancel::default();
    let options = Options { language: settings.language.clone(), translate: settings.translate };
    let (app2, id2, flag2, hold) = (app.clone(), id.to_string(), flag.clone(), state.hold.subscribe());
    let mut work = tokio::task::spawn_blocking(move || {
        let Some(samples) = read_sound(&sound)? else { return Ok(None) };
        let _ = std::fs::remove_file(&sound);
        captions::transcribe(&model, &samples, &options, &flag2, |done| {
            let percent = f64::from(done) * 100.0;
            // The recognition works through the sound piece by piece and rests here.
            if hold.borrow().reason().is_some() && done < 1.0 {
                report(&app2, &id2, "paused", percent);
                while hold.borrow().reason().is_some() && !flag2.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            report(&app2, &id2, "captions", percent);
        })
        .map(Some)
    });
    let done = tokio::select! {
        r = &mut work => r,
        _ = cancel.notified() => {
            flag.store(true, Ordering::Relaxed);
            let _ = work.await;
            return Ok(Step::Cancelled);
        }
    };
    let captions = match done.map_err(|e| e.to_string())? {
        Ok(Some(c)) => c,
        Ok(None) => return Ok(Step::Without("the video has no sound".into())),
        Err(Error::Cancelled) => return Ok(Step::Cancelled),
        Err(Error::Failed(e)) => return Err(e),
    };
    if captions.cues.is_empty() {
        return Ok(Step::Without("no speech was found".into()));
    }
    // HandBrakeCLI counts the times in the file from the start of the source.
    let mut shifted = captions.clone();
    let start = edit.start.unwrap_or(0.0);
    for c in &mut shifted.cues {
        (c.start, c.end) = (c.start + start, c.end + start);
    }
    let file = dir.0.join("captions.srt");
    std::fs::write(&file, shifted.to_srt()).map_err(|e| failure::no_folder(&e))?;
    Ok(Step::Ready(Track { captions, file, burn: settings.burn, _dir: dir }))
}

/// Progress of the caption step. The job's own progress stays that of the encode.
fn report<R: Runtime>(app: &AppHandle<R>, id: &str, phase: &str, progress: f64) {
    queue::show_progress(
        app,
        &Progress { id: id.into(), phase: phase.into(), progress, fps: 0.0, avg_fps: 0.0, eta_secs: None, pass: 1, pass_count: 1 },
    );
}

/// The arguments that write the sound as the recognition needs it: one channel of
/// 16 kHz without loss. HandBrakeCLI needs a picture as well, so it gets a tiny one.
fn sound_args(input: &str, out: &str, track: u32, edit: &SourceEdit) -> Vec<String> {
    let mut a: Vec<String> = ["-i", input, "-o", out, "--json", "-f", "av_mkv", "-e", "x264", "--encoder-preset", "ultrafast"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    a.extend("-q 51 -r 5 --cfr -w 64 -l 64 --crop-mode none --no-comb-detect --no-deinterlace --no-markers -s none".split(' ').map(String::from));
    a.extend(["-a".into(), track.to_string()]);
    a.extend("-E flac16 -6 mono -R 16".split(' ').map(String::from));
    let range = SourceEdit { crop: None, ..edit.clone() };
    range.apply(&mut a, "").expect("checked when the job was added");
    a
}

/// All samples of the sound in `file`; None if it has none.
fn read_sound(file: &Path) -> Result<Option<Vec<f32>>, Error> {
    let failed = |e: SoundError| Error::Failed(format!("the sound could not be read: {e}"));
    let stream = MediaSourceStream::new(Box::new(File::open(file)?), Default::default());
    let mut reader = symphonia::default::formats::MkvReader::try_new(stream, &Default::default()).map_err(failed)?;
    let Some(track) = reader.tracks().iter().find(|t| t.codec_params.codec == CODEC_TYPE_FLAC) else { return Ok(None) };
    let (id, params) = (track.id, track.codec_params.clone());
    if params.sample_rate.is_some_and(|r| r as usize != captions::RATE) {
        return Err(Error::Failed("the sound could not be read: wrong sample rate".into()));
    }
    let mut decoder = symphonia::default::get_codecs().make(&params, &DecoderOptions::default()).map_err(failed)?;
    let mut samples = Vec::new();
    loop {
        let packet = match reader.next_packet() {
            Ok(p) => p,
            // The reader reports the end of the file this way.
            Err(SoundError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(failed(e)),
        };
        if packet.track_id() != id {
            continue;
        }
        let part = decoder.decode(&packet).map_err(failed)?;
        let channels = part.spec().channels.count().max(1);
        let mut buffer = SampleBuffer::<f32>::new(part.capacity() as u64, *part.spec());
        buffer.copy_interleaved_ref(part);
        samples.extend(buffer.samples().iter().step_by(channels));
    }
    Ok(Some(samples))
}

impl Track {
    /// Bytes to leave for the track when a file has to fit under a size.
    pub fn room(&self) -> u64 {
        if self.burn {
            return 0;
        }
        self.captions.cues.iter().map(|c| c.text.len() as u64 + 120).sum()
    }

    /// WebM files hold no such track.
    pub fn beside(&self, extension: &str) -> bool {
        extension == "webm" && !self.burn
    }

    /// Saves the captions next to the finished video, under a name that is free.
    pub fn save_next_to(&self, video: &Path) -> Result<PathBuf, String> {
        self.captions.save_next_to(video).map_err(|e| e.to_string())
    }

    /// Adds the captions to a finished argument list, after any imported .srt files.
    pub fn apply(&self, args: &mut Vec<String>) -> Result<(), String> {
        add_track(args, &self.file.to_string_lossy(), &self.captions.language, self.burn)
    }
}

fn add_track(args: &mut Vec<String>, file: &str, language: &str, burn: bool) -> Result<(), String> {
    if file.contains(',') {
        return Err("the folder for temporary files must not have a comma in its name".into());
    }
    let language = Some(captions::track_language(language)).filter(|l| l.len() == 3).unwrap_or("und");
    let others = args.iter().rposition(|a| a == "--srt-file").map_or(0, |i| args[i + 1].split(',').count());
    // HandBrakeCLI matches these lists by position. What it takes for a missing entry
    // is written out for the files before this one.
    for (flag, missing, value) in [("--srt-file", "", file), ("--srt-codeset", "latin1", "UTF-8"), ("--srt-lang", "und", language)] {
        let own = args.iter().rposition(|a| a == flag);
        let mut list: Vec<String> = own.map(|i| args[i + 1].split(',').map(String::from).collect()).unwrap_or_default();
        list.resize(others, missing.into());
        list.push(value.into());
        match own {
            Some(i) => args[i + 1] = list.join(","),
            None => args.extend([flag.into(), list.join(",")]),
        }
    }
    let number = others + 1;
    if burn {
        args.push(format!("--srt-burn={number}"));
    } else if !args.iter().any(|a| a.starts_with("--subtitle-default") || a.starts_with("--srt-default")) {
        args.push(format!("--srt-default={number}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions_are_off_and_old_files_keep_working() {
        let c: CaptionSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(c, CaptionSettings::default());
        assert!(!c.enabled && c.for_job(None).unwrap().is_none());
        assert!(c.validate().is_ok());
    }

    #[test]
    fn simple_mode_leaves_out_what_it_does_not_show() {
        let c = CaptionSettings { enabled: true, language: Some("de".into()), translate: true, burn: true, ..Default::default() };
        let simple = c.for_job(None).unwrap().unwrap();
        assert_eq!((simple.translate, simple.burn, simple.language.as_deref()), (false, false, Some("de")));
        assert_eq!(c.for_job(Some(&AdvancedSettings::default())).unwrap(), Some(c));
    }

    #[test]
    fn settings_that_cannot_work_are_refused() {
        let on = CaptionSettings { enabled: true, ..Default::default() };
        for c in [
            CaptionSettings { model: "../x".into(), ..on.clone() },
            CaptionSettings { language: Some("xx".into()), ..on.clone() },
            CaptionSettings { model: "large".into(), translate: true, ..on.clone() },
        ] {
            assert!(c.validate().is_err(), "{c:?}");
        }
        let extra = AdvancedSettings { extra_flags: "--start-at seconds:5".into(), ..Default::default() };
        assert!(on.for_job(Some(&extra)).unwrap_err().contains("--start-at"));
        let mut s = AdvancedSettings::default();
        s.srt_files.push(crate::advanced::SrtIn { path: "/a.srt".into(), burn: true, default: false });
        assert!(on.for_job(Some(&s)).is_ok());
        assert!(CaptionSettings { burn: true, ..on }.for_job(Some(&s)).is_err());
    }

    fn with_track(args: &str, language: &str, burn: bool) -> String {
        let mut a: Vec<String> = args.split_whitespace().map(String::from).collect();
        add_track(&mut a, "/t/c.srt", language, burn).unwrap();
        a.join(" ")
    }

    #[test]
    fn the_track_joins_other_subtitles() {
        assert_eq!(with_track("", "de", false), "--srt-file /t/c.srt --srt-codeset UTF-8 --srt-lang deu --srt-default=1");
        assert_eq!(with_track("", "en", true), "--srt-file /t/c.srt --srt-codeset UTF-8 --srt-lang eng --srt-burn=1");
        assert_eq!(
            with_track("--srt-file a,b --srt-default=2 --srt-codeset UTF-8", "haw", false),
            "--srt-file a,b,/t/c.srt --srt-default=2 --srt-codeset UTF-8,latin1,UTF-8 --srt-lang und,und,haw"
        );
        assert!(add_track(&mut vec![], "/a,b/c.srt", "de", false).is_err());
    }

    #[test]
    fn the_sound_is_that_of_the_part_that_is_encoded() {
        let e = SourceEdit { crop: Some([1, 2, 3, 4]), start: Some(2.0), end: Some(5.0) };
        let a = sound_args("in.mov", "out.mkv", 3, &e).join(" ");
        assert!(a.contains("-a 3 -E flac16 -6 mono -R 16 --start-at pts:180000 --stop-at pts:270000"), "{a}");
        assert!(!a.contains("--crop "), "{a}");
    }
}
