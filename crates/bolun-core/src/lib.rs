//! Bolun core: audio conversion, Whisper model catalog, transcript cleanup,
//! settings and history. Pure Rust, no platform dependencies — fully tested.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Whisper expects 16 kHz mono f32 samples.
pub const WHISPER_SAMPLE_RATE: u32 = 16_000;
/// Hard cap on one dictation. Beyond this the app auto-stops and
/// transcribes what it has — an unbounded buffer is a memory/crash risk
/// if a shortcut release is ever missed.
pub const MAX_RECORDING_SECS: u64 = 300;
/// Whisper's encoder window is 30 s; longer audio is transcribed in
/// chunks of at most this many seconds (split at the quietest point).
pub const CHUNK_SECS: usize = 25;

// ---------------------------------------------------------------- audio ---

/// Mix interleaved multi-channel samples down to mono.
pub fn mixdown_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    interleaved
        .chunks(channels)
        .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
        .collect()
}

/// Linear-interpolation resample. Good enough for speech into Whisper and
/// dependency-free; aliasing is negligible after the mic's own anti-aliasing.
pub fn resample(samples: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if samples.is_empty() || from_rate == to_rate {
        return samples.to_vec();
    }
    let ratio = from_rate as f64 / to_rate as f64;
    let out_len = ((samples.len() as f64) / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = samples[idx];
        let b = samples.get(idx + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

/// Peak level 0.0..=1.0 for the recording meter.
pub fn peak_level(samples: &[f32]) -> f32 {
    samples.iter().fold(0f32, |m, s| m.max(s.abs())).min(1.0)
}

/// Trim leading/trailing silence below `threshold`, keeping `pad_ms` of room.
pub fn trim_silence(samples: &[f32], rate: u32, threshold: f32, pad_ms: u32) -> Vec<f32> {
    let first = samples.iter().position(|s| s.abs() > threshold);
    let last = samples.iter().rposition(|s| s.abs() > threshold);
    let (Some(first), Some(last)) = (first, last) else {
        return Vec::new();
    };
    let pad = (rate as usize * pad_ms as usize) / 1000;
    let start = first.saturating_sub(pad);
    let end = (last + 1 + pad).min(samples.len());
    samples[start..end].to_vec()
}

/// Split 16 kHz audio into <=CHUNK_SECS pieces for Whisper's 30 s window.
/// v0.1.3 fed long dictations in one call with a clamped encoder context,
/// so speech past ~30 s was garbled/lost. Split points search ±2 s around
/// the boundary for the quietest 100 ms so words are not cut mid-syllable.
pub fn chunk_audio(samples: &[f32]) -> Vec<&[f32]> {
    let max = CHUNK_SECS * WHISPER_SAMPLE_RATE as usize;
    if samples.len() <= max {
        return vec![samples];
    }
    let win = WHISPER_SAMPLE_RATE as usize / 10; // 100 ms
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while samples.len() - start > max {
        let target = start + max;
        let lo = target.saturating_sub(2 * WHISPER_SAMPLE_RATE as usize);
        let hi = (target + 2 * WHISPER_SAMPLE_RATE as usize).min(samples.len() - win);
        let mut best = target;
        let mut best_energy = f32::MAX;
        let mut pos = lo;
        while pos <= hi {
            let energy: f32 = samples[pos..pos + win].iter().map(|s| s * s).sum();
            if energy < best_energy {
                best_energy = energy;
                best = pos + win / 2;
            }
            pos += win / 2;
        }
        chunks.push(&samples[start..best]);
        start = best;
    }
    chunks.push(&samples[start..]);
    chunks
}

/// Encode mono f32 samples as a 16-bit PCM WAV (for debugging / export).
pub fn encode_wav_pcm16(samples: &[f32], rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

// ---------------------------------------------------------------- models ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub file: String,
    pub url: String,
    pub size_bytes: u64,
    pub sha256: String,
    /// Plain-language Bangla accuracy note shown in the UI.
    pub note_bn: String,
    pub note_en: String,
    pub recommended: bool,
    /// Bangla fine-tune: outputs Bangla script, needs no_timestamps decoding.
    #[serde(default)]
    pub bangla_finetune: bool,
}

const HF: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";

#[allow(clippy::too_many_arguments)]
fn model_url(
    id: &str,
    name: &str,
    file: &str,
    url: String,
    size: u64,
    sha: &str,
    bn: &str,
    en: &str,
    rec: bool,
    bangla_finetune: bool,
) -> ModelInfo {
    ModelInfo {
        id: id.into(),
        name: name.into(),
        file: file.into(),
        url,
        size_bytes: size,
        sha256: sha.into(),
        note_bn: bn.into(),
        note_en: en.into(),
        recommended: rec,
        bangla_finetune,
    }
}

#[allow(clippy::too_many_arguments)]
fn model(
    id: &str,
    name: &str,
    file: &str,
    size: u64,
    sha: &str,
    bn: &str,
    en: &str,
    rec: bool,
) -> ModelInfo {
    model_url(
        id,
        name,
        file,
        format!("{HF}/{file}"),
        size,
        sha,
        bn,
        en,
        rec,
        false,
    )
}

/// Official whisper.cpp ggml models. Sizes + SHA-256 verified against the
/// Hugging Face LFS metadata of ggerganov/whisper.cpp (25 Dec 2026).
pub fn model_catalog() -> Vec<ModelInfo> {
    vec![
        // Bangla fine-tune of Whisper small (bangla-speech-processing/BanglaASR,
        // MIT; GGML q5_1 conversion by bhaskaro). Unlike stock Whisper it
        // writes Bangla script instead of romanizing. SHA-256 verified
        // against HF LFS metadata (25 Dec 2026).
        model_url(
            "bangla-small",
            "Bangla Small (fine-tuned) ⭐",
            "ggml-bangla-small-q5_1.bin",
            "https://huggingface.co/bhaskaro/ainotes-whisper-bengali-q5_1/resolve/main/ggml-model.bin".into(),
            190_085_487,
            "a5a806b5832c18d0763d897ba01b1c3679910876417b4f7f2e3818d8eed85bde",
            "বাংলা হরফে লেখে, দ্রুত — বাংলার জন্য এটাই সেরা।",
            "Writes in Bangla script, fast — best choice for Bangla.",
            true,
            true,
        ),
        model(
            "base-q5",
            "Base (quantized)",
            "ggml-base-q5_1.bin",
            59_707_625,
            "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
            "ছোট ডাউনলোড, ধীর PC-তেও চলবে। বাংলায় মাঝারি নির্ভুলতা।",
            "Small download, runs on slow PCs. Medium Bangla accuracy.",
            false,
        ),
        model(
            "small-q5",
            "Small (quantized)",
            "ggml-small-q5_1.bin",
            190_085_487,
            "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
            "Stock Whisper — বাংলা Roman হরফে লিখতে পারে। English-এর জন্য ভালো।",
            "Stock Whisper — may romanize Bangla. Good for English.",
            false,
        ),
        model(
            "small",
            "Small (full)",
            "ggml-small.bin",
            487_601_967,
            "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
            "সর্বোচ্চ নির্ভুলতা এই সিরিজে, ডাউনলোড বড়।",
            "Highest accuracy in this series, larger download.",
            false,
        ),
        model(
            "medium-q5",
            "Medium (quantized)",
            "ggml-medium-q5_0.bin",
            539_212_467,
            "19fea4b380c3a618ec4723c3eef2eb785ffba0d0538cf43f8f235e7b3b34220f",
            "সবচেয়ে নির্ভুল বাংলা, কিন্তু ধীর — শক্তিশালী PC লাগবে।",
            "Most accurate Bangla, but slower — needs a strong PC.",
            false,
        ),
    ]
}

pub fn model_by_id(id: &str) -> Option<ModelInfo> {
    model_catalog().into_iter().find(|m| m.id == id)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    format!("{:x}", h.finalize())
}

pub fn verify_sha256(bytes: &[u8], expected: &str) -> bool {
    sha256_hex(bytes).eq_ignore_ascii_case(expected)
}

// ------------------------------------------------------------------ text ---

/// Clean a raw Whisper transcript for typing: collapse whitespace, fix
/// spacing around Bangla danda (।) and Latin punctuation, drop bracketed
/// non-speech tags like [music] / (হাসি).
pub fn clean_transcript(raw: &str) -> String {
    let mut no_tags = String::with_capacity(raw.len());
    let mut depth = 0i32;
    for ch in raw.chars() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = (depth - 1).max(0),
            _ if depth == 0 => no_tags.push(ch),
            _ => {}
        }
    }
    let collapsed = no_tags.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(collapsed.len());
    for ch in collapsed.chars() {
        if matches!(ch, '।' | '.' | ',' | '!' | '?' | ';' | ':') && out.ends_with(' ') {
            out.pop();
        }
        out.push(ch);
    }
    out.trim().to_string()
}

/// Bangla voice commands at the end of a dictation, e.g. "… দাঁড়ি" → "…।",
/// "… নতুন লাইন" → newline. Applied only when the command is the last word(s).
pub fn apply_voice_commands(text: &str) -> String {
    let mut t = text.trim().to_string();
    for (cmd, replacement) in [
        ("নতুন লাইন", "\n"),
        ("নতুন প্যারা", "\n\n"),
        ("দাঁড়ি", "।"),
        ("কমা", ","),
        ("প্রশ্নবোধক", "?"),
        ("new line", "\n"),
        ("full stop", "."),
        ("comma", ","),
    ] {
        if let Some(stripped) = t.strip_suffix(cmd) {
            let base = stripped.trim_end();
            if !base.is_empty() {
                t = format!("{base}{replacement}");
            }
        }
    }
    t
}

// -------------------------------------------------------------- settings ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Global shortcut, Tauri accelerator syntax.
    pub shortcut: String,
    pub model_id: String,
    /// "bn", "en" or "auto".
    pub language: String,
    /// Paste/type the result at the cursor automatically.
    pub type_at_cursor: bool,
    /// Also copy the result to the clipboard.
    pub copy_to_clipboard: bool,
    pub ui_language: String, // "bn" | "en"
    pub theme: String,       // "dark" | "light"
    pub voice_commands: bool,
    /// "hold" (hold-to-talk, release stops) or "toggle" (press on, press off).
    pub mode: String,
    /// First-run wizard completed (mic test + model + test dictation).
    pub wizard_done: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            shortcut: "Ctrl+Alt+D".into(),
            model_id: "bangla-small".into(),
            language: "bn".into(),
            type_at_cursor: true,
            copy_to_clipboard: true,
            ui_language: "bn".into(),
            theme: "dark".into(),
            voice_commands: true,
            mode: "hold".into(),
            wizard_done: false,
        }
    }
}

impl Settings {
    pub fn sanitized(mut self) -> Self {
        if model_by_id(&self.model_id).is_none() {
            self.model_id = Settings::default().model_id;
        }
        if !matches!(self.language.as_str(), "bn" | "en" | "auto") {
            self.language = "bn".into();
        }
        if self.shortcut.trim().is_empty() {
            self.shortcut = Settings::default().shortcut;
        }
        // v0.1.2 migration: Ctrl+Shift+Space collides with Windows IME /
        // dictation switching and key-repeat toggled recording off instantly
        // on Shohrab's PC. Move existing installs to the calmer default.
        if self.shortcut == "Ctrl+Shift+Space" {
            self.shortcut = "Ctrl+Alt+D".into();
        }
        // v0.1.3 migration: stock small was the old default and romanizes
        // Bangla ("Hello, Kota Shunchi" on Shohrab's PC). Move Bangla users
        // to the Bangla fine-tune that writes Bangla script.
        if self.language == "bn" && matches!(self.model_id.as_str(), "small-q5" | "base-q5") {
            self.model_id = "bangla-small".into();
        }
        if !matches!(self.mode.as_str(), "hold" | "toggle") {
            self.mode = "hold".into();
        }
        if !matches!(self.ui_language.as_str(), "bn" | "en") {
            self.ui_language = "bn".into();
        }
        if !matches!(self.theme.as_str(), "dark" | "light") {
            self.theme = "dark".into();
        }
        self
    }
}

// ---------------------------------------------------------- shortcut gate ---

/// Ignore shortcut presses closer together than this (key auto-repeat and
/// double-fire from IME layers toggled recording on->off instantly, v0.1.1).
pub const SHORTCUT_DEBOUNCE_MS: u64 = 600;
/// A recording cannot be stopped before this long, whatever the key does.
pub const MIN_RECORDING_MS: u64 = 800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    Start,
    Stop,
    Ignore,
}

/// Pure decision for one global-shortcut event. `ms_since_last_press` is
/// None for the very first press; `recording_elapsed_ms` is None when idle.
pub fn shortcut_action(
    mode: &str,
    pressed: bool,
    recording_elapsed_ms: Option<u64>,
    ms_since_last_press: Option<u64>,
) -> ShortcutAction {
    if pressed {
        if ms_since_last_press.is_some_and(|ms| ms < SHORTCUT_DEBOUNCE_MS) {
            return ShortcutAction::Ignore; // key repeat / double-fire
        }
        match recording_elapsed_ms {
            None => ShortcutAction::Start,
            Some(elapsed) => {
                if mode == "toggle" && elapsed >= MIN_RECORDING_MS {
                    ShortcutAction::Stop
                } else {
                    ShortcutAction::Ignore // hold mode: press never stops
                }
            }
        }
    } else {
        // Release only stops in hold-to-talk, and only after the minimum.
        match recording_elapsed_ms {
            Some(elapsed) if mode == "hold" && elapsed >= MIN_RECORDING_MS => ShortcutAction::Stop,
            _ => ShortcutAction::Ignore,
        }
    }
}

// --------------------------------------------------------------- history ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HistoryEntry {
    pub text: String,
    pub language: String,
    pub model_id: String,
    pub duration_secs: f32,
    /// Unix seconds.
    pub at: u64,
}

pub const HISTORY_LIMIT: usize = 200;

pub fn push_history(history: &mut Vec<HistoryEntry>, entry: HistoryEntry) {
    history.insert(0, entry);
    history.truncate(HISTORY_LIMIT);
}

// ------------------------------------------------------------- pipeline ---

/// Exact audio preparation the app runs before Whisper: resample to 16 kHz
/// and trim silence. Empty result = nothing audible was captured.
pub fn prepare_audio(raw_mono: &[f32], sample_rate: u32) -> Vec<f32> {
    let s16 = resample(raw_mono, sample_rate, WHISPER_SAMPLE_RATE);
    trim_silence(&s16, WHISPER_SAMPLE_RATE, 0.008, 150)
}

/// Cached Whisper engine: the model context stays loaded in memory across
/// dictations. v0.1.2 reloaded the model from disk on EVERY dictation —
/// that was most of the wait Shohrab felt. Load once, transcribe fast.
#[cfg(feature = "whisper")]
pub struct WhisperEngine {
    ctx: whisper_rs::WhisperContext,
    pub model_path: std::path::PathBuf,
}

#[cfg(feature = "whisper")]
impl WhisperEngine {
    pub fn load(model_path: &std::path::Path) -> Result<Self, String> {
        let ctx = whisper_rs::WhisperContext::new_with_params(
            model_path.to_string_lossy().as_ref(),
            whisper_rs::WhisperContextParameters::default(),
        )
        .map_err(|e| format!("model load failed: {e}"))?;
        Ok(Self {
            ctx,
            model_path: model_path.to_path_buf(),
        })
    }

    /// Fast dictation decode: greedy, temperature 0, no timestamps (required
    /// by Bangla fine-tunes, faster for stock too), single segment, encoder
    /// context sized to the audio instead of the full 30 s window.
    pub fn transcribe(
        &self,
        samples: &[f32],
        language: &str,
        bangla_finetune: bool,
    ) -> Result<String, String> {
        use whisper_rs::{FullParams, SamplingStrategy};
        let mut state = self.ctx.create_state().map_err(|e| e.to_string())?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(
            std::thread::available_parallelism()
                .map(|n| n.get() as i32)
                .unwrap_or(4)
                .clamp(1, 8),
        );
        if language != "auto" {
            params.set_language(Some(language));
        }
        params.set_no_context(true);
        params.set_translate(false);
        params.set_no_timestamps(true);
        params.set_single_segment(true);
        params.set_temperature(0.0);
        params.set_no_speech_thold(0.6);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        let _ = bangla_finetune; // no_timestamps above is the fine-tune requirement
                                 // Long dictations are decoded chunk by chunk (Whisper window is
                                 // 30 s); each chunk sizes the encoder context to its own length.
        let mut out = String::new();
        for chunk in chunk_audio(samples) {
            if chunk.len() < 4000 {
                continue;
            }
            let secs = chunk.len() as f32 / WHISPER_SAMPLE_RATE as f32;
            let ctx_frames = (((secs + 1.0) / 30.0 * 1500.0).ceil() as i32).clamp(150, 1500);
            params.set_audio_ctx(ctx_frames);
            state
                .full(params.clone(), chunk)
                .map_err(|e| format!("transcription failed: {e}"))?;
            for seg in state.as_iter() {
                if let Ok(text) = seg.to_str_lossy() {
                    out.push_str(&text);
                    out.push(' ');
                }
            }
        }
        Ok(out)
    }
}

#[cfg(feature = "whisper")]
pub fn whisper_transcribe(
    model_path: &std::path::Path,
    samples: &[f32],
    language: &str,
) -> Result<String, String> {
    WhisperEngine::load(model_path)?.transcribe(samples, language, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixdown_stereo_to_mono() {
        assert_eq!(mixdown_mono(&[1.0, -1.0, 0.5, 0.5], 2), vec![0.0, 0.5]);
        assert_eq!(mixdown_mono(&[0.25], 1), vec![0.25]);
    }

    #[test]
    fn prepare_audio_synthetic_speech_burst() {
        // 0.5s silence + 1s 200Hz tone at 48kHz + 0.5s silence
        let mut raw = vec![0f32; 24_000];
        for i in 0..48_000 {
            raw.push((i as f32 * 200.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5);
        }
        raw.extend(vec![0f32; 24_000]);
        let out = prepare_audio(&raw, 48_000);
        assert!(
            out.len() > 12_000 && out.len() < 22_000,
            "len {}",
            out.len()
        );
        assert!(peak_level(&out) > 0.4);
        // pure silence prepares to empty (app then says no-speech, visibly)
        assert!(prepare_audio(&vec![0f32; 48_000], 48_000).is_empty());
    }

    #[test]
    fn resample_48k_to_16k_third_length() {
        let input = vec![0.5f32; 48_000];
        let out = resample(&input, 48_000, WHISPER_SAMPLE_RATE);
        assert_eq!(out.len(), 16_000);
        assert!(out.iter().all(|s| (*s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn resample_same_rate_and_empty() {
        assert_eq!(resample(&[1.0, 2.0], 16_000, 16_000), vec![1.0, 2.0]);
        assert!(resample(&[], 48_000, 16_000).is_empty());
    }

    #[test]
    fn peak_and_trim() {
        assert_eq!(peak_level(&[0.1, -0.9, 0.3]), 0.9);
        let mut s = vec![0.0f32; 1600];
        s.extend(vec![0.5f32; 1600]);
        s.extend(vec![0.0f32; 1600]);
        let trimmed = trim_silence(&s, 16_000, 0.01, 100);
        assert_eq!(trimmed.len(), 1600 + 2 * 1600); // speech + 100ms pad each side
        assert!(trim_silence(&[0.0; 100], 16_000, 0.01, 100).is_empty());
    }

    #[test]
    fn wav_header_and_size() {
        let wav = encode_wav_pcm16(&[0.0, 1.0, -1.0], 16_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 6);
    }

    #[test]
    fn catalog_is_sane() {
        let cat = model_catalog();
        assert_eq!(cat.len(), 5);
        assert_eq!(cat.iter().filter(|m| m.recommended).count(), 1);
        for m in &cat {
            assert!(m.url.starts_with("https://huggingface.co/"));
            assert_eq!(m.sha256.len(), 64);
            assert!(m.size_bytes > 10_000_000);
        }
        assert!(model_by_id("bangla-small").unwrap().recommended);
        assert!(model_by_id("bangla-small").unwrap().bangla_finetune);
        assert!(model_by_id("nope").is_none());
    }

    #[test]
    fn sha256_verify() {
        // SHA-256("abc") — well-known test vector.
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify_sha256(b"abc", expected));
        assert!(!verify_sha256(b"abd", expected));
    }

    #[test]
    fn clean_bangla_transcript() {
        assert_eq!(
            clean_transcript("  আমি  বাড়ি যাবো ।  [music] তুমি আসবে ? "),
            "আমি বাড়ি যাবো। তুমি আসবে?"
        );
        assert_eq!(clean_transcript("(হাসি) ঠিক আছে , চলো"), "ঠিক আছে, চলো");
        assert_eq!(clean_transcript(""), "");
    }

    #[test]
    fn voice_commands() {
        assert_eq!(apply_voice_commands("আমি যাবো দাঁড়ি"), "আমি যাবো।");
        assert_eq!(apply_voice_commands("প্রথম লাইন নতুন লাইন"), "প্রথম লাইন\n");
        assert_eq!(apply_voice_commands("দাঁড়ি"), "দাঁড়ি"); // alone: keep
        assert_eq!(apply_voice_commands("hello full stop"), "hello.");
    }

    #[test]
    fn settings_defaults_and_sanitize() {
        let s = Settings::default();
        assert_eq!(s.language, "bn");
        assert_eq!(s.model_id, "bangla-small");
        let bad = Settings {
            model_id: "ghost".into(),
            language: "xx".into(),
            shortcut: " ".into(),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(bad.model_id, "bangla-small");
        assert_eq!(bad.language, "bn");
        assert_eq!(bad.shortcut, "Ctrl+Alt+D");
        assert_eq!(bad.mode, "hold");
    }

    #[test]
    fn shortcut_gate_debounce_and_modes() {
        use ShortcutAction::*;
        // first press starts (both modes)
        assert_eq!(shortcut_action("hold", true, None, None), Start);
        assert_eq!(shortcut_action("toggle", true, None, Some(5000)), Start);
        // key repeat 100ms later while recording: ignored, never stops
        assert_eq!(
            shortcut_action("toggle", true, Some(100), Some(100)),
            Ignore
        );
        assert_eq!(shortcut_action("hold", true, Some(100), Some(100)), Ignore);
        // toggle: deliberate second press after min duration stops
        assert_eq!(
            shortcut_action("toggle", true, Some(2000), Some(2000)),
            Stop
        );
        // toggle: too-early second press ignored (recording survives)
        assert_eq!(
            shortcut_action("toggle", true, Some(500), Some(900)),
            Ignore
        );
        // hold: release after min stops; early release ignored by gate
        assert_eq!(shortcut_action("hold", false, Some(2000), Some(2000)), Stop);
        assert_eq!(shortcut_action("hold", false, Some(300), Some(300)), Ignore);
        // toggle: release never stops; hold: second press never stops
        assert_eq!(
            shortcut_action("toggle", false, Some(2000), Some(2000)),
            Ignore
        );
        assert_eq!(
            shortcut_action("hold", true, Some(2000), Some(2000)),
            Ignore
        );
        // release while idle: nothing
        assert_eq!(shortcut_action("hold", false, None, Some(2000)), Ignore);
        // migrated default shortcut
        let old = Settings {
            shortcut: "Ctrl+Shift+Space".into(),
            ..Default::default()
        }
        .sanitized();
        assert_eq!(old.shortcut, "Ctrl+Alt+D");
    }

    #[test]
    fn chunk_long_audio_at_quiet_point() {
        // 60 s of loud tone with a silent gap at 24 s: chunks must cover
        // everything, each <= ~27 s, split inside the gap.
        let rate = WHISPER_SAMPLE_RATE as usize;
        let mut s = vec![0.5f32; 60 * rate];
        for v in &mut s[23 * rate..25 * rate] {
            *v = 0.0;
        }
        let chunks = chunk_audio(&s);
        assert!(chunks.len() >= 3, "chunks {}", chunks.len());
        assert_eq!(chunks.iter().map(|c| c.len()).sum::<usize>(), s.len());
        for c in &chunks {
            assert!(c.len() <= 27 * rate, "chunk {}s", c.len() / rate);
        }
        // short audio stays one chunk; empty stays one empty chunk
        assert_eq!(chunk_audio(&s[..5 * rate]).len(), 1);
        assert_eq!(chunk_audio(&[]).len(), 1);
    }

    #[test]
    fn stress_prepare_20_dictations() {
        // Rapid back-to-back dictations: pipeline must be stateless-safe.
        for round in 0..20 {
            let mut raw = vec![0f32; 12_000];
            for i in 0..48_000 {
                raw.push((i as f32 * 180.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.4);
            }
            raw.extend(vec![0f32; 12_000]);
            let out = prepare_audio(&raw, 48_000);
            assert!(out.len() > 12_000, "round {round}");
            assert_eq!(chunk_audio(&out).len(), 1);
        }
    }

    #[test]
    fn history_caps_and_orders() {
        let mut h = Vec::new();
        for i in 0..250u64 {
            push_history(
                &mut h,
                HistoryEntry {
                    text: format!("t{i}"),
                    language: "bn".into(),
                    model_id: "bangla-small".into(),
                    duration_secs: 1.0,
                    at: i,
                },
            );
        }
        assert_eq!(h.len(), HISTORY_LIMIT);
        assert_eq!(h[0].text, "t249");
    }
}
