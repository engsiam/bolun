use bolun_core::{
    apply_voice_commands, clean_transcript, mixdown_mono, model_by_id, model_catalog, peak_level,
    prepare_audio, push_history, shortcut_action, HistoryEntry, ModelInfo, Settings,
    ShortcutAction, WhisperEngine, MAX_RECORDING_SECS, MIN_RECORDING_MS,
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Condvar;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

// ----------------------------------------------------------------- state ---

struct Recording {
    samples: Arc<Mutex<Vec<f32>>>,
    sample_rate: u32,
    started: Instant,
    // cpal::Stream is not Send on some platforms; keep it in a Mutex and
    // only touch it from commands. It lives until stop/cancel drops it.
    _stream: cpal::Stream,
}

// SAFETY: the stream is only created/dropped while holding the state lock;
// cpal streams are internally thread-safe handles on Windows/macOS/Linux.
unsafe impl Send for Recording {}

/// 5 minutes at 48 kHz mono — beyond this the callback drops audio and
/// the ticker auto-stops; memory stays bounded whatever happens.
const MAX_SAMPLES: usize = 48_000 * MAX_RECORDING_SECS as usize;

struct Job {
    raw: Vec<f32>,
    sample_rate: u32,
    duration: f32,
    test: bool,
}

#[derive(Default)]
struct AppState {
    settings: Mutex<Settings>,
    history: Mutex<Vec<HistoryEntry>>,
    recording: Mutex<Option<Recording>>,
    /// Model download in progress (separate from transcription: v0.1.3
    /// shared one `busy` flag, so a stuck/failed job blocked everything
    /// and dictations during transcription were rejected as "busy").
    downloading: AtomicBool,
    /// Dictations waiting for transcription. Recording is always allowed;
    /// jobs are transcribed one by one by a single worker thread.
    queue: Mutex<VecDeque<Job>>,
    queue_cv: Condvar,
    worker_started: AtomicBool,
    /// Bumped on every pill show; stale auto-hide timers check it so an
    /// old timer can never hide a newer recording/done pill.
    pill_gen: AtomicU64,
    /// Set by the cpal error callback (audio thread must not touch UI).
    mic_error: AtomicBool,
    level_bits: AtomicU32,
    max_level_bits: AtomicU32,
    shortcut_ok: AtomicBool,
    active_shortcut: Mutex<String>,
    last_error: Mutex<String>,
    test_mode: AtomicBool,
    mic_test_mode: AtomicBool,
    last_shortcut_press: Mutex<Option<Instant>>,
    data_dir: Mutex<PathBuf>,
    /// Cached Whisper context — model stays in RAM across dictations
    /// (v0.1.2 reloaded from disk every time; that was the slowness).
    engine: Mutex<Option<WhisperEngine>>,
}

#[derive(Serialize, Clone)]
struct StatusPayload {
    state: String, // idle | recording | transcribing | done | error | downloading
    message: String,
    text: Option<String>,
    level: f32,
}

fn emit_status(app: &AppHandle, state: &str, message: &str, text: Option<String>) {
    let _ = app.emit(
        "bolun://status",
        StatusPayload {
            state: state.into(),
            message: message.into(),
            text,
            level: 0.0,
        },
    );
}

static LOG_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn log_line(app: &AppHandle, msg: &str) {
    let dir = data_dir(app);
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("bolun.log"))
    {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

/// Every failure goes through here: logged, remembered for diagnostics,
/// and shown on the pill (never silent, even if main window is in tray).
fn emit_error(app: &AppHandle, code: &str) {
    log_line(app, &format!("ERROR {code}"));
    *app.state::<AppState>()
        .last_error
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = code.to_string();
    let gen = show_pill(app);
    emit_status(app, "error", code, None);
    let app2 = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(4000));
        let st = app2.state::<AppState>();
        if st.pill_gen.load(Ordering::SeqCst) == gen
            && st
                .recording
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
        {
            hide_pill(&app2);
            emit_status(&app2, "idle", "", None);
        }
    });
}

/// Run a closure that must never take the app down. A panic in whisper,
/// enigo or cpal glue is caught, logged and shown on the pill — the app
/// stays alive in the tray (v0.1.3: a panicking transcribe thread left
/// `busy` set forever and the app looked dead).
fn guard<T>(app: &AppHandle, what: &str, f: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(v) => Some(v),
        Err(_) => {
            log_line(app, &format!("PANIC caught in {what}"));
            emit_error(app, "internal-error");
            None
        }
    }
}

fn data_dir(app: &AppHandle) -> PathBuf {
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from(".bolun"))
}

fn models_dir(app: &AppHandle) -> PathBuf {
    data_dir(app).join("models")
}

fn model_path(app: &AppHandle, model: &ModelInfo) -> PathBuf {
    models_dir(app).join(&model.file)
}

/// Load (or reuse) the cached engine for the active model, in background.
fn preload_engine(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let settings = state
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(model) = model_by_id(&settings.model_id) else {
            return;
        };
        let path = model_path(&app, &model);
        if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) != model.size_bytes {
            return;
        }
        let mut engine_guard = state.engine.lock().unwrap_or_else(|e| e.into_inner());
        if engine_guard.as_ref().map(|e| &e.model_path) == Some(&path) {
            return;
        }
        let t = Instant::now();
        match guard(&app, "model-preload", || WhisperEngine::load(&path)) {
            Some(Ok(e)) => {
                *engine_guard = Some(e);
                log_line(
                    &app,
                    &format!("model preloaded in {}ms", t.elapsed().as_millis()),
                );
            }
            Some(Err(e)) => log_line(&app, &format!("model preload failed: {e}")),
            None => {}
        }
    });
}

fn load_json<T: serde::de::DeserializeOwned + Default>(path: &PathBuf) -> T {
    // Corrupt main file (crash mid-write in old versions) falls back to
    // the .bak copy instead of silently resetting everything.
    for candidate in [path.clone(), path.with_extension("json.bak")] {
        if let Ok(s) = std::fs::read_to_string(&candidate) {
            if let Ok(v) = serde_json::from_str(&s) {
                return v;
            }
        }
    }
    T::default()
}

fn save_json<T: Serialize>(path: &PathBuf, value: &T) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(s) = serde_json::to_string_pretty(value) {
        // Atomic: write temp, keep previous as .bak, rename over.
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &s).is_ok() {
            let _ = std::fs::copy(path, path.with_extension("json.bak"));
            if std::fs::rename(&tmp, path).is_err() {
                // Windows rename cannot replace an existing file in some
                // cases; fall back to direct write.
                let _ = std::fs::write(path, &s);
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

// -------------------------------------------------------------- commands ---

#[derive(Serialize)]
struct ModelStatus {
    #[serde(flatten)]
    info: ModelInfo,
    downloaded: bool,
    size_on_disk: u64,
}

#[derive(Serialize)]
struct AppInfo {
    settings: Settings,
    models: Vec<ModelStatus>,
    history: Vec<HistoryEntry>,
    version: String,
    mic_name: Option<String>,
    shortcut_ok: bool,
    active_shortcut: String,
    last_error: String,
}

#[tauri::command]
fn get_info(app: AppHandle, state: State<'_, AppState>) -> AppInfo {
    let models = model_catalog()
        .into_iter()
        .map(|info| {
            let path = model_path(&app, &info);
            let size_on_disk = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            ModelStatus {
                downloaded: size_on_disk == info.size_bytes,
                size_on_disk,
                info,
            }
        })
        .collect();
    let mic_name = cpal::default_host()
        .default_input_device()
        .and_then(|d| d.name().ok());
    AppInfo {
        settings: state
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
        models,
        history: state
            .history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
        version: env!("CARGO_PKG_VERSION").into(),
        mic_name,
        shortcut_ok: state.shortcut_ok.load(Ordering::SeqCst),
        active_shortcut: state
            .active_shortcut
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
        last_error: state
            .last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
    }
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: Settings,
) -> Result<Settings, String> {
    let settings = settings.sanitized();
    let old_shortcut = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .shortcut
        .clone();
    if old_shortcut != settings.shortcut {
        let gs = app.global_shortcut();
        let _ = gs.unregister(old_shortcut.as_str());
        if let Err(e) = register_shortcut(&app, &settings.shortcut) {
            // Restore the working shortcut; never leave none registered.
            let _ = register_shortcut(&app, &old_shortcut);
            return Err(e);
        }
        let st = app.state::<AppState>();
        st.shortcut_ok.store(true, Ordering::SeqCst);
        *st.active_shortcut.lock().unwrap_or_else(|e| e.into_inner()) = settings.shortcut.clone();
    }
    save_json(&data_dir(&app).join("settings.json"), &settings);
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = settings.clone();
    Ok(settings)
}

#[tauri::command]
fn clear_history(app: AppHandle, state: State<'_, AppState>) {
    state
        .history
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    save_json(
        &data_dir(&app).join("history.json"),
        &Vec::<HistoryEntry>::new(),
    );
}

#[tauri::command]
fn copy_text(text: String) -> Result<(), String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    cb.set_text(text).map_err(|e| e.to_string())
}

#[tauri::command]
fn download_model(app: AppHandle, state: State<'_, AppState>, model_id: String) {
    if state.downloading.swap(true, Ordering::SeqCst) {
        emit_error(&app, "busy");
        return;
    }
    std::thread::spawn(move || {
        let result = guard(&app, "download", || {
            download_model_blocking(&app, &model_id)
        })
        .unwrap_or_else(|| Err("internal-error".into()));
        app.state::<AppState>()
            .downloading
            .store(false, Ordering::SeqCst);
        match result {
            Ok(()) => {
                // Downloaded model becomes active, otherwise wizard test
                // would still look for the (missing) previous model.
                let st = app.state::<AppState>();
                let mut settings = st
                    .settings
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                settings.model_id = model_id.clone();
                save_json(&data_dir(&app).join("settings.json"), &settings);
                *st.settings.lock().unwrap_or_else(|e| e.into_inner()) = settings;
                log_line(&app, "model download ok, set active");
                preload_engine(&app);
                emit_status(&app, "idle", "model-ready", None)
            }
            Err(e) => emit_error(&app, &e),
        }
    });
}

fn download_model_blocking(app: &AppHandle, model_id: &str) -> Result<(), String> {
    let model = model_by_id(model_id).ok_or("unknown model")?;
    let dir = models_dir(app);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = model_path(app, &model);
    if std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0) == model.size_bytes {
        return Ok(());
    }
    let tmp = dest.with_extension("part");
    // Resume an interrupted download when the server allows it; the
    // final SHA-256 check still guarantees integrity either way.
    let existing = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .build();
    let mut req = agent.get(&model.url);
    if existing > 0 && existing < model.size_bytes {
        req = req.set("Range", &format!("bytes={existing}-"));
    }
    let resp = req.call().map_err(|e| format!("download failed: {e}"))?;
    let resumed = existing > 0 && resp.status() == 206;
    let mut reader = resp.into_reader();
    let mut hasher = Sha256::new();
    let mut done: u64 = 0;
    let mut file = if resumed {
        // Hash the already-downloaded prefix so the digest covers all.
        let mut prefix = std::fs::File::open(&tmp).map_err(|e| e.to_string())?;
        let mut pbuf = [0u8; 128 * 1024];
        loop {
            let n = prefix.read(&mut pbuf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            hasher.update(&pbuf[..n]);
            done += n as u64;
        }
        drop(prefix);
        log_line(app, &format!("resuming model download at {done} bytes"));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&tmp)
            .map_err(|e| e.to_string())?
    } else {
        std::fs::File::create(&tmp).map_err(|e| e.to_string())?
    };
    let mut buf = [0u8; 128 * 1024];
    let mut last_emit = Instant::now();
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        hasher.update(&buf[..n]);
        done += n as u64;
        if last_emit.elapsed() > Duration::from_millis(200) {
            last_emit = Instant::now();
            let pct = done as f64 * 100.0 / model.size_bytes as f64;
            emit_status(
                app,
                "downloading",
                &format!("{pct:.0}"),
                Some(model.id.clone()),
            );
        }
    }
    drop(file);
    let digest = format!("{:x}", hasher.finalize());
    if done != model.size_bytes || !digest.eq_ignore_ascii_case(&model.sha256) {
        let _ = std::fs::remove_file(&tmp);
        return Err("checksum mismatch — download corrupted, please retry".into());
    }
    let _ = std::fs::remove_file(&dest); // Windows rename won't replace
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    Ok(())
}

// ------------------------------------------------------------- recording ---

fn start_recording(app: &AppHandle) -> Result<(), String> {
    start_recording_inner(app, true)
}

fn start_recording_inner(app: &AppHandle, require_model: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state
        .recording
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
    {
        return Ok(());
    }
    // Recording is always allowed, even while a previous dictation is
    // still transcribing — finished recordings queue up (v0.1.3 rejected
    // them as "busy" and the words were lost).
    let settings = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let model = model_by_id(&settings.model_id).ok_or("unknown model")?;
    if require_model
        && std::fs::metadata(model_path(app, &model))
            .map(|m| m.len())
            .unwrap_or(0)
            != model.size_bytes
    {
        show_main(app);
        emit_error(app, "model-missing");
        return Err("model-missing".into());
    }
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "no-mic".to_string())?;
    let config = device.default_input_config().map_err(|e| e.to_string())?;
    let channels = config.channels() as usize;
    let sample_rate = config.sample_rate().0;
    let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
    let sink = samples.clone();
    let app2 = app.clone();
    let app3 = app.clone();
    let app4 = app.clone();
    // Audio-thread error callback (mic unplugged / format change): only
    // set a flag + log. The level ticker notices and finalizes cleanly —
    // touching UI/windows from the audio thread can deadlock or crash.
    state.mic_error.store(false, Ordering::SeqCst);
    let mk_err = |a: AppHandle| {
        move |e| {
            log_line(&a, &format!("mic stream error: {e}"));
            a.state::<AppState>()
                .mic_error
                .store(true, Ordering::SeqCst);
        }
    };
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            &config.into(),
            move |data: &[f32], _| {
                let mono = mixdown_mono(data, channels);
                push_level(&app2, peak_level(&mono));
                if let Ok(mut guard) = sink.try_lock() {
                    if guard.len() < MAX_SAMPLES {
                        guard.extend_from_slice(&mono);
                    }
                }
            },
            mk_err(app.clone()),
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream(
            &config.into(),
            move |data: &[i16], _| {
                let floats: Vec<f32> = data.iter().map(|s| *s as f32 / i16::MAX as f32).collect();
                let mono = mixdown_mono(&floats, channels);
                push_level(&app3, peak_level(&mono));
                if let Ok(mut guard) = sink.try_lock() {
                    if guard.len() < MAX_SAMPLES {
                        guard.extend_from_slice(&mono);
                    }
                }
            },
            mk_err(app.clone()),
            None,
        ),
        cpal::SampleFormat::U16 => device.build_input_stream(
            &config.into(),
            move |data: &[u16], _| {
                let floats: Vec<f32> = data
                    .iter()
                    .map(|s| (*s as f32 - 32768.0) / 32768.0)
                    .collect();
                let mono = mixdown_mono(&floats, channels);
                push_level(&app4, peak_level(&mono));
                if let Ok(mut guard) = sink.try_lock() {
                    if guard.len() < MAX_SAMPLES {
                        guard.extend_from_slice(&mono);
                    }
                }
            },
            mk_err(app.clone()),
            None,
        ),
        other => return Err(format!("unsupported mic format: {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    state.level_bits.store(0, Ordering::Relaxed);
    state.max_level_bits.store(0, Ordering::Relaxed);
    log_line(
        app,
        &format!("recording started rate={sample_rate} ch={channels}"),
    );
    *state.recording.lock().unwrap_or_else(|e| e.into_inner()) = Some(Recording {
        samples,
        sample_rate,
        started: Instant::now(),
        _stream: stream,
    });
    show_pill(app);
    emit_status(app, "recording", "", None);
    spawn_level_ticker(app.clone());
    Ok(())
}

fn push_level(app: &AppHandle, lvl: f32) {
    let st = app.state::<AppState>();
    st.level_bits.store(lvl.to_bits(), Ordering::Relaxed);
    let cur = f32::from_bits(st.max_level_bits.load(Ordering::Relaxed));
    if lvl > cur {
        st.max_level_bits.store(lvl.to_bits(), Ordering::Relaxed);
    }
}

fn spawn_level_ticker(app: AppHandle) {
    std::thread::spawn(move || {
        let started = Instant::now();
        let mut warned = false;
        loop {
            let state = app.state::<AppState>();
            if state
                .recording
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none()
            {
                break;
            }
            if state.mic_error.swap(false, Ordering::SeqCst) {
                // Mic unplugged / device died mid-recording: keep whatever
                // was captured and transcribe it, or cancel if nothing.
                log_line(&app, "mic error during recording - finalizing");
                stop_and_transcribe(&app);
                break;
            }
            if started.elapsed() > Duration::from_secs(MAX_RECORDING_SECS) {
                log_line(&app, "max recording length reached - auto stop");
                emit_status(&app, "recording", "max-length", None);
                stop_and_transcribe(&app);
                break;
            }
            let level = f32::from_bits(state.level_bits.load(Ordering::Relaxed));
            // decay so the meter falls when speech stops
            state
                .level_bits
                .store((level * 0.82).to_bits(), Ordering::Relaxed);
            let max = f32::from_bits(state.max_level_bits.load(Ordering::Relaxed));
            if !warned && started.elapsed() > Duration::from_secs(2) && max < 0.01 {
                warned = true;
                log_line(&app, "no sound detected after 2s (max level < 0.01)");
                emit_status(&app, "recording", "no-sound", None);
            }
            let _ = app.emit(
                "bolun://level",
                StatusPayload {
                    state: "recording".into(),
                    message: format!("{:.1}", started.elapsed().as_secs_f32()),
                    text: None,
                    level,
                },
            );
            std::thread::sleep(Duration::from_millis(80));
        }
    });
}

fn cancel_recording(app: &AppHandle) {
    let state = app.state::<AppState>();
    *state.recording.lock().unwrap_or_else(|e| e.into_inner()) = None;
    hide_pill(app);
    emit_status(app, "idle", "", None);
}

fn stop_and_transcribe(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Some(rec) = state
        .recording
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    else {
        return;
    };
    let duration = rec.started.elapsed().as_secs_f32();
    let sample_rate = rec.sample_rate;
    let raw = rec
        .samples
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    drop(rec);
    if state.mic_test_mode.swap(false, Ordering::SeqCst) {
        let max = f32::from_bits(state.max_level_bits.load(Ordering::Relaxed));
        log_line(app, &format!("mic test done max_level={max:.3}"));
        if max >= 0.01 {
            show_pill(app);
            emit_status(app, "done", "mic-ok", Some("mic-ok".into()));
        } else {
            emit_error(app, "no-sound");
        }
        return;
    }
    let test = state.test_mode.swap(false, Ordering::SeqCst);
    log_line(
        app,
        &format!(
            "stop: {:.1}s raw_samples={} rate={sample_rate} queued",
            duration,
            raw.len()
        ),
    );
    // Queue instead of rejecting: rapid back-to-back dictations all get
    // transcribed, in order, by one worker. Words are never dropped
    // because a previous dictation was still processing.
    {
        let mut q = state.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.push_back(Job {
            raw,
            sample_rate,
            duration,
            test,
        });
        let waiting = q.len();
        if waiting > 1 {
            emit_status(app, "transcribing", &format!("queued:{waiting}"), None);
        } else {
            emit_status(app, "transcribing", "", None);
        }
    }
    state.queue_cv.notify_one();
    ensure_worker(app);
}

fn ensure_worker(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.worker_started.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || loop {
        let job = {
            let st = app.state::<AppState>();
            let mut q = st.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(job) = q.pop_front() {
                    break job;
                }
                q = st.queue_cv.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        // A panic in one job must not kill the worker or the app.
        let app2 = app.clone();
        let _ = guard(&app, "transcribe-job", move || process_job(&app2, job));
    });
}

fn process_job(app: &AppHandle, job: Job) {
    let st = app.state::<AppState>();
    let result = transcribe(app, &job.raw, job.sample_rate, job.duration);
    match result {
        Ok(text) if !text.is_empty() => {
            log_line(app, &format!("transcribed {} chars", text.chars().count()));
            let settings = st
                .settings
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let mut note = String::new();
            // Clipboard first, always: even if paste fails, the text is
            // in history + clipboard and on the pill with a Copy button.
            if !job.test && (settings.copy_to_clipboard || settings.type_at_cursor) {
                if let Err(e) = copy_text(text.clone()) {
                    log_line(app, &format!("clipboard failed: {e}"));
                    note = "clipboard-failed".into();
                }
            }
            if !job.test && settings.type_at_cursor && note.is_empty() {
                // Pill is non-focusable, but hide it and give the target
                // app a moment to be the unambiguous focus owner.
                hide_pill(app);
                std::thread::sleep(Duration::from_millis(250));
                match guard(app, "paste", paste_at_cursor) {
                    Some(Ok(())) => {}
                    Some(Err(e)) => {
                        log_line(app, &format!("paste failed: {e}"));
                        note = "paste-failed".into();
                    }
                    None => note = "paste-failed".into(),
                }
            }
            let gen = show_pill(app);
            emit_status(app, "done", &note, Some(text));
            // Preview stays 8 s unless a newer dictation takes the pill.
            // Separate thread: never block the transcription queue.
            let app2 = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(8000));
                let st = app2.state::<AppState>();
                if st.pill_gen.load(Ordering::SeqCst) == gen
                    && st
                        .recording
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_none()
                {
                    hide_pill(&app2);
                    emit_status(&app2, "idle", "", None);
                }
            });
        }
        Ok(_) => emit_error(app, "no-speech"),
        Err(e) => emit_error(app, &e),
    }
}

fn transcribe(
    app: &AppHandle,
    raw: &[f32],
    sample_rate: u32,
    duration: f32,
) -> Result<String, String> {
    let state = app.state::<AppState>();
    let settings = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let model = model_by_id(&settings.model_id).ok_or("unknown model")?;
    let path = model_path(app, &model);
    let trimmed = prepare_audio(raw, sample_rate);
    log_line(
        app,
        &format!("prepared {} samples for whisper", trimmed.len()),
    );
    if trimmed.len() < 4000 {
        return Ok(String::new());
    }
    let t = Instant::now();
    let text = {
        let mut guard = state.engine.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().map(|e| &e.model_path) != Some(&path) {
            *guard = Some(WhisperEngine::load(&path)?);
            log_line(
                app,
                &format!("model loaded (cold) in {}ms", t.elapsed().as_millis()),
            );
        }
        guard.as_ref().ok_or("model not loaded")?.transcribe(
            &trimmed,
            &settings.language,
            model.bangla_finetune,
        )?
    };
    log_line(
        app,
        &format!("transcribe total {}ms", t.elapsed().as_millis()),
    );
    let mut text = clean_transcript(&text);
    if settings.voice_commands {
        text = apply_voice_commands(&text);
    }
    if !text.is_empty() {
        let entry = HistoryEntry {
            text: text.clone(),
            language: settings.language.clone(),
            model_id: settings.model_id.clone(),
            duration_secs: duration,
            at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        };
        let mut history = state.history.lock().unwrap_or_else(|e| e.into_inner());
        push_history(&mut history, entry);
        save_json(&data_dir(app).join("history.json"), &*history);
    }
    Ok(text)
}

fn paste_at_cursor() -> Result<(), String> {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings as EnigoSettings};
    let mut enigo = Enigo::new(&EnigoSettings::default()).map_err(|e| e.to_string())?;
    // The user may still be holding Ctrl+Alt from the dictation shortcut;
    // Ctrl+Alt+V in the target app is NOT paste (it can trigger app
    // shortcuts / close things). Release modifiers before pasting.
    for k in [Key::Alt, Key::Shift, Key::Meta] {
        let _ = enigo.key(k, Direction::Release);
    }
    std::thread::sleep(Duration::from_millis(60));
    #[cfg(target_os = "macos")]
    let modifier = Key::Meta;
    #[cfg(not(target_os = "macos"))]
    let modifier = Key::Control;
    enigo
        .key(modifier, Direction::Press)
        .map_err(|e| e.to_string())?;
    let r = enigo.key(Key::Unicode('v'), Direction::Click);
    let _ = enigo.key(modifier, Direction::Release);
    r.map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- windows ---

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn show_pill(app: &AppHandle) -> u64 {
    let gen = app
        .state::<AppState>()
        .pill_gen
        .fetch_add(1, Ordering::SeqCst)
        + 1;
    if let Some(w) = app.get_webview_window("pill") {
        // Bottom-centre of the primary monitor.
        if let Ok(Some(monitor)) = w.primary_monitor() {
            let size = monitor.size();
            let scale = monitor.scale_factor();
            let pill_w = 360.0 * scale;
            let x = (size.width as f64 - pill_w) / 2.0;
            let y = size.height as f64 - 140.0 * scale;
            let _ = w.set_position(tauri::PhysicalPosition::new(x as i32, y as i32));
        }
        // Never activate: pill is configured focusable=false
        // (WS_EX_NOACTIVATE on Windows) so showing it cannot steal
        // keyboard focus from the app the user is dictating into.
        let _ = w.show();
    }
    gen
}

fn hide_pill(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("pill") {
        let _ = w.hide();
    }
}

fn toggle_dictation(app: &AppHandle) {
    let state = app.state::<AppState>();
    let elapsed = state
        .recording
        .lock()
        .unwrap()
        .as_ref()
        .map(|r| r.started.elapsed().as_millis() as u64);
    match elapsed {
        Some(ms) if ms >= MIN_RECORDING_MS => stop_and_transcribe(app),
        Some(ms) => {
            // Deliberate-stop guard: an accidental double press in the
            // first moments must not kill the recording.
            log_line(app, &format!("stop ignored: only {ms}ms recorded"));
            emit_status(app, "recording", "keep-talking", None);
        }
        None => {
            if let Err(e) = start_recording(app) {
                if e != "model-missing" {
                    emit_error(app, &e);
                }
            }
        }
    }
}

/// Global-shortcut events go through the tested core gate: debounce
/// key-repeat, hold-to-talk release stops, toggle second press stops,
/// nothing stops a recording younger than MIN_RECORDING_MS.
fn handle_shortcut(app: &AppHandle, pressed: bool) {
    let state = app.state::<AppState>();
    let mode = state
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .mode
        .clone();
    let elapsed = state
        .recording
        .lock()
        .unwrap()
        .as_ref()
        .map(|r| r.started.elapsed().as_millis() as u64);
    let since_last = state
        .last_shortcut_press
        .lock()
        .unwrap()
        .map(|t| t.elapsed().as_millis() as u64);
    let action = shortcut_action(&mode, pressed, elapsed, since_last);
    log_line(
        app,
        &format!("shortcut pressed={pressed} mode={mode} elapsed={elapsed:?} since_last={since_last:?} -> {action:?}"),
    );
    if pressed && action != ShortcutAction::Ignore {
        *state
            .last_shortcut_press
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
    match action {
        ShortcutAction::Start => {
            if let Err(e) = start_recording(app) {
                if e != "model-missing" {
                    emit_error(app, &e);
                }
            }
        }
        ShortcutAction::Stop => stop_and_transcribe(app),
        ShortcutAction::Ignore => {
            // Hold mode, released too early: stop once the minimum passes
            // so a quick tap still produces a short dictation, not a hang.
            if !pressed && mode == "hold" {
                if let Some(ms) = elapsed {
                    if ms < MIN_RECORDING_MS {
                        let app2 = app.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(MIN_RECORDING_MS - ms));
                            let st = app2.state::<AppState>();
                            if st
                                .recording
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .is_some()
                            {
                                stop_and_transcribe(&app2);
                            }
                        });
                    }
                }
            }
        }
    }
}

#[tauri::command]
fn toggle(app: AppHandle) {
    toggle_dictation(&app);
}

#[tauri::command]
fn cancel(app: AppHandle) {
    cancel_recording(&app);
}

/// Self-test: record 3 seconds, transcribe, show result in window (no paste).
#[tauri::command]
fn test_dictation(app: AppHandle) {
    let state = app.state::<AppState>();
    state.test_mode.store(true, Ordering::SeqCst);
    match start_recording(&app) {
        Ok(()) => {
            let app2 = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(3));
                stop_and_transcribe(&app2);
            });
        }
        Err(e) => {
            state.test_mode.store(false, Ordering::SeqCst);
            if e != "model-missing" {
                emit_error(&app, &e);
            }
        }
    }
}

/// Wizard step 1: record 2s without a model, report whether sound arrived.
#[tauri::command]
fn mic_test(app: AppHandle) {
    let state = app.state::<AppState>();
    state.mic_test_mode.store(true, Ordering::SeqCst);
    match start_recording_inner(&app, false) {
        Ok(()) => {
            let app2 = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                stop_and_transcribe(&app2);
            });
        }
        Err(e) => {
            state.mic_test_mode.store(false, Ordering::SeqCst);
            emit_error(&app, &e);
        }
    }
}

#[tauri::command]
fn open_logs(app: AppHandle) -> Result<String, String> {
    let path = data_dir(&app).join("bolun.log");
    if !path.exists() {
        log_line(&app, "log opened (created)");
    }
    #[cfg(target_os = "windows")]
    let cmd = ("notepad.exe", vec![path.to_string_lossy().to_string()]);
    #[cfg(target_os = "macos")]
    let cmd = ("open", vec![path.to_string_lossy().to_string()]);
    #[cfg(target_os = "linux")]
    let cmd = ("xdg-open", vec![path.to_string_lossy().to_string()]);
    std::process::Command::new(cmd.0)
        .args(&cmd.1)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

fn register_shortcut(app: &AppHandle, shortcut: &str) -> Result<(), String> {
    let app2 = app.clone();
    app.global_shortcut()
        .on_shortcut(shortcut, move |_app, _sc, event| {
            let pressed = event.state == ShortcutState::Pressed;
            let a = app2.clone();
            let _ = guard(&app2, "shortcut", move || handle_shortcut(&a, pressed));
        })
        .map_err(|e| format!("shortcut registration failed: {e}"))
}

// -------------------------------------------------------------------- run ---

pub fn run() {
    // Last-resort panic log: even an uncaught panic leaves a trace in
    // bolun.log instead of the app vanishing without explanation.
    std::panic::set_hook(Box::new(|info| {
        if let Some(dir) = LOG_DIR.get() {
            let _ = std::fs::create_dir_all(dir);
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("bolun.log"))
            {
                let _ = writeln!(f, "PANIC: {info}");
            }
        }
        eprintln!("PANIC: {info}");
    }));
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main(app);
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            get_info,
            save_settings,
            clear_history,
            copy_text,
            download_model,
            toggle,
            cancel,
            test_dictation,
            mic_test,
            open_logs
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let dir = data_dir(&handle);
            let _ = LOG_DIR.set(dir.clone());
            let _ = std::fs::create_dir_all(models_dir(&handle));
            let state = handle.state::<AppState>();
            let settings: Settings = load_json(&dir.join("settings.json"));
            let settings = settings.sanitized();
            *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = settings.clone();
            *state.history.lock().unwrap_or_else(|e| e.into_inner()) =
                load_json(&dir.join("history.json"));
            *state.data_dir.lock().unwrap_or_else(|e| e.into_inner()) = dir;
            // Shortcut: primary, then fallback — never silent.
            let mut active = String::new();
            match register_shortcut(&handle, &settings.shortcut) {
                Ok(()) => active = settings.shortcut.clone(),
                Err(e) => {
                    log_line(
                        &handle,
                        &format!("shortcut {} failed: {e}", settings.shortcut),
                    );
                    for fb in ["Ctrl+Shift+D", "Ctrl+Alt+Space"] {
                        if fb != settings.shortcut && register_shortcut(&handle, fb).is_ok() {
                            active = fb.to_string();
                            log_line(&handle, &format!("fallback shortcut active: {fb}"));
                            break;
                        }
                    }
                }
            }
            let st = handle.state::<AppState>();
            st.shortcut_ok.store(!active.is_empty(), Ordering::SeqCst);
            *st.active_shortcut.lock().unwrap_or_else(|e| e.into_inner()) = active.clone();
            if active.is_empty() {
                *st.last_error.lock().unwrap_or_else(|e| e.into_inner()) = "shortcut-failed".into();
                log_line(&handle, "ERROR no shortcut could be registered");
            }
            log_line(
                &handle,
                &format!("Bolun started, active shortcut: {active}"),
            );
            // First run / no model: main window is visible by default and
            // the UI shows the download prompt; log it for diagnostics.
            let model = model_by_id(&settings.model_id);
            let have_model = model
                .map(|m| {
                    std::fs::metadata(model_path(&handle, &m))
                        .map(|x| x.len())
                        .unwrap_or(0)
                        == m.size_bytes
                })
                .unwrap_or(false);
            if !have_model {
                log_line(&handle, "no model downloaded yet - showing download prompt");
                show_main(&handle);
            } else {
                preload_engine(&handle);
            }
            // Tray: dictation must be reachable without the main window.
            let toggle_item =
                MenuItem::with_id(app, "toggle", "🎙 Dictate / বলুন", true, None::<&str>)?;
            let show_item = MenuItem::with_id(app, "show", "Open Bolun", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&toggle_item, &show_item, &quit_item])?;
            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().cloned().unwrap())
                .menu(&menu)
                .tooltip("Bolun — Bangla offline dictation")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "toggle" => toggle_dictation(app),
                    "show" => show_main(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the main window hides to tray instead of quitting.
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running Bolun");
}
