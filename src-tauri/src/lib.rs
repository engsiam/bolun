use bolun_core::{
    apply_voice_commands, clean_transcript, mixdown_mono, model_by_id, model_catalog, peak_level,
    push_history, resample, trim_silence, HistoryEntry, ModelInfo, Settings, WHISPER_SAMPLE_RATE,
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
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

#[derive(Default)]
struct AppState {
    settings: Mutex<Settings>,
    history: Mutex<Vec<HistoryEntry>>,
    recording: Mutex<Option<Recording>>,
    busy: AtomicBool, // transcribing / downloading
    level_bits: AtomicU32,
    data_dir: Mutex<PathBuf>,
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

fn load_json<T: serde::de::DeserializeOwned + Default>(path: &PathBuf) -> T {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_json<T: Serialize>(path: &PathBuf, value: &T) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(s) = serde_json::to_string_pretty(value) {
        let _ = std::fs::write(path, s);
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
        settings: state.settings.lock().unwrap().clone(),
        models,
        history: state.history.lock().unwrap().clone(),
        version: env!("CARGO_PKG_VERSION").into(),
        mic_name,
    }
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    settings: Settings,
) -> Result<Settings, String> {
    let settings = settings.sanitized();
    let old_shortcut = state.settings.lock().unwrap().shortcut.clone();
    if old_shortcut != settings.shortcut {
        let gs = app.global_shortcut();
        let _ = gs.unregister(old_shortcut.as_str());
        register_shortcut(&app, &settings.shortcut)?;
    }
    save_json(&data_dir(&app).join("settings.json"), &settings);
    *state.settings.lock().unwrap() = settings.clone();
    Ok(settings)
}

#[tauri::command]
fn clear_history(app: AppHandle, state: State<'_, AppState>) {
    state.history.lock().unwrap().clear();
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
    if state.busy.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let result = download_model_blocking(&app, &model_id);
        app.state::<AppState>().busy.store(false, Ordering::SeqCst);
        match result {
            Ok(()) => emit_status(&app, "idle", "model-ready", None),
            Err(e) => emit_status(&app, "error", &e, None),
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
    let resp = ureq::get(&model.url)
        .call()
        .map_err(|e| format!("download failed: {e}"))?;
    let mut reader = resp.into_reader();
    let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 128 * 1024];
    let mut done: u64 = 0;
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
    std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    Ok(())
}

// ------------------------------------------------------------- recording ---

fn start_recording(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.recording.lock().unwrap().is_some() || state.busy.load(Ordering::SeqCst) {
        return Ok(());
    }
    let settings = state.settings.lock().unwrap().clone();
    let model = model_by_id(&settings.model_id).ok_or("unknown model")?;
    if std::fs::metadata(model_path(app, &model))
        .map(|m| m.len())
        .unwrap_or(0)
        != model.size_bytes
    {
        show_main(app);
        emit_status(app, "error", "model-missing", None);
        return Err("model-missing".into());
    }
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or("no microphone found")?;
    let config = device.default_input_config().map_err(|e| e.to_string())?;
    let channels = config.channels() as usize;
    let sample_rate = config.sample_rate().0;
    let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
    let sink = samples.clone();
    let app2 = app.clone();
    let err_fn = |e| eprintln!("bolun mic error: {e}");
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(
            &config.into(),
            move |data: &[f32], _| {
                let mono = mixdown_mono(data, channels);
                let lvl = peak_level(&mono);
                app2.state::<AppState>()
                    .level_bits
                    .store(lvl.to_bits(), Ordering::Relaxed);
                sink.lock().unwrap().extend_from_slice(&mono);
            },
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream(
            &config.into(),
            move |data: &[i16], _| {
                let floats: Vec<f32> = data.iter().map(|s| *s as f32 / i16::MAX as f32).collect();
                let mono = mixdown_mono(&floats, channels);
                sink.lock().unwrap().extend_from_slice(&mono);
            },
            err_fn,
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
                sink.lock().unwrap().extend_from_slice(&mono);
            },
            err_fn,
            None,
        ),
        other => return Err(format!("unsupported mic format: {other:?}")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    *state.recording.lock().unwrap() = Some(Recording {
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

fn spawn_level_ticker(app: AppHandle) {
    std::thread::spawn(move || loop {
        let state = app.state::<AppState>();
        if state.recording.lock().unwrap().is_none() {
            break;
        }
        let level = f32::from_bits(state.level_bits.load(Ordering::Relaxed));
        let _ = app.emit(
            "bolun://level",
            StatusPayload {
                state: "recording".into(),
                message: String::new(),
                text: None,
                level,
            },
        );
        std::thread::sleep(Duration::from_millis(80));
    });
}

fn cancel_recording(app: &AppHandle) {
    let state = app.state::<AppState>();
    *state.recording.lock().unwrap() = None;
    hide_pill(app);
    emit_status(app, "idle", "", None);
}

fn stop_and_transcribe(app: &AppHandle) {
    let state = app.state::<AppState>();
    let Some(rec) = state.recording.lock().unwrap().take() else {
        return;
    };
    let duration = rec.started.elapsed().as_secs_f32();
    let sample_rate = rec.sample_rate;
    let raw = rec.samples.lock().unwrap().clone();
    drop(rec);
    if state.busy.swap(true, Ordering::SeqCst) {
        return;
    }
    emit_status(app, "transcribing", "", None);
    let app = app.clone();
    std::thread::spawn(move || {
        let result = transcribe(&app, &raw, sample_rate, duration);
        let st = app.state::<AppState>();
        st.busy.store(false, Ordering::SeqCst);
        match result {
            Ok(text) if !text.is_empty() => {
                let settings = st.settings.lock().unwrap().clone();
                if settings.copy_to_clipboard || settings.type_at_cursor {
                    let _ = copy_text(text.clone());
                }
                if settings.type_at_cursor {
                    // Give the pill a moment to hide so focus returns to the
                    // target app, then paste.
                    hide_pill(&app);
                    std::thread::sleep(Duration::from_millis(180));
                    paste_at_cursor();
                }
                emit_status(&app, "done", "", Some(text));
                std::thread::sleep(Duration::from_millis(900));
                hide_pill(&app);
                emit_status(&app, "idle", "", None);
            }
            Ok(_) => {
                emit_status(&app, "error", "no-speech", None);
                std::thread::sleep(Duration::from_millis(1400));
                hide_pill(&app);
                emit_status(&app, "idle", "", None);
            }
            Err(e) => {
                emit_status(&app, "error", &e, None);
                std::thread::sleep(Duration::from_millis(2000));
                hide_pill(&app);
                emit_status(&app, "idle", "", None);
            }
        }
    });
}

fn transcribe(
    app: &AppHandle,
    raw: &[f32],
    sample_rate: u32,
    duration: f32,
) -> Result<String, String> {
    let state = app.state::<AppState>();
    let settings = state.settings.lock().unwrap().clone();
    let model = model_by_id(&settings.model_id).ok_or("unknown model")?;
    let path = model_path(app, &model);
    let samples16 = resample(raw, sample_rate, WHISPER_SAMPLE_RATE);
    let trimmed = trim_silence(&samples16, WHISPER_SAMPLE_RATE, 0.008, 150);
    if trimmed.len() < (WHISPER_SAMPLE_RATE as usize) / 4 {
        return Ok(String::new());
    }
    let text = whisper_transcribe(&path, &trimmed, &settings.language)?;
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
        let mut history = state.history.lock().unwrap();
        push_history(&mut history, entry);
        save_json(&data_dir(app).join("history.json"), &*history);
    }
    Ok(text)
}

fn whisper_transcribe(
    model_path: &PathBuf,
    samples: &[f32],
    language: &str,
) -> Result<String, String> {
    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};
    let ctx = WhisperContext::new_with_params(
        model_path.to_string_lossy().as_ref(),
        WhisperContextParameters::default(),
    )
    .map_err(|e| format!("model load failed: {e}"))?;
    let mut state = ctx.create_state().map_err(|e| e.to_string())?;
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(
        std::thread::available_parallelism()
            .map(|n| n.get() as i32)
            .unwrap_or(4)
            .min(8),
    );
    if language != "auto" {
        params.set_language(Some(language));
    }
    params.set_translate(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    state
        .full(params, samples)
        .map_err(|e| format!("transcription failed: {e}"))?;
    let mut out = String::new();
    for i in 0..state.full_n_segments() {
        if let Ok(seg) = state.full_get_segment_text(i) {
            out.push_str(&seg);
            out.push(' ');
        }
    }
    Ok(out)
}

fn paste_at_cursor() {
    use enigo::{Direction, Enigo, Key, Keyboard, Settings as EnigoSettings};
    if let Ok(mut enigo) = Enigo::new(&EnigoSettings::default()) {
        #[cfg(target_os = "macos")]
        let modifier = Key::Meta;
        #[cfg(not(target_os = "macos"))]
        let modifier = Key::Control;
        let _ = enigo.key(modifier, Direction::Press);
        let _ = enigo.key(Key::Unicode('v'), Direction::Click);
        let _ = enigo.key(modifier, Direction::Release);
    }
}

// ---------------------------------------------------------------- windows ---

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn show_pill(app: &AppHandle) {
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
        let _ = w.show();
    }
}

fn hide_pill(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("pill") {
        let _ = w.hide();
    }
}

fn toggle_dictation(app: &AppHandle) {
    let state = app.state::<AppState>();
    let recording = state.recording.lock().unwrap().is_some();
    if recording {
        stop_and_transcribe(app);
    } else if let Err(e) = start_recording(app) {
        emit_status(app, "error", &e, None);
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

fn register_shortcut(app: &AppHandle, shortcut: &str) -> Result<(), String> {
    let app2 = app.clone();
    app.global_shortcut()
        .on_shortcut(shortcut, move |_app, _sc, event| {
            if event.state == ShortcutState::Pressed {
                toggle_dictation(&app2);
            }
        })
        .map_err(|e| format!("shortcut registration failed: {e}"))
}

// -------------------------------------------------------------------- run ---

pub fn run() {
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
            cancel
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let dir = data_dir(&handle);
            let _ = std::fs::create_dir_all(models_dir(&handle));
            let state = handle.state::<AppState>();
            let settings: Settings = load_json(&dir.join("settings.json"));
            let settings = settings.sanitized();
            *state.settings.lock().unwrap() = settings.clone();
            *state.history.lock().unwrap() = load_json(&dir.join("history.json"));
            *state.data_dir.lock().unwrap() = dir;
            if let Err(e) = register_shortcut(&handle, &settings.shortcut) {
                eprintln!("bolun: {e}");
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
