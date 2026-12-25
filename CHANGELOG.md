# Changelog

## 0.1.1 — 2026-12-25
- Fix silent failure: shortcut registration failure is now visible with automatic fallback (Ctrl+Alt+Space / Ctrl+Shift+D) and a diagnostics panel showing shortcut/model/mic status.
- Pill always shows state: no-model, busy, mic errors, no-sound warning, done preview, plain-language errors.
- First-run download prompt; in-app 3-second test; debug log file + Open logs.
- Level meter works for all mic formats; paste/clipboard errors surfaced.
- Real audio E2E gate: Bangla speech through the exact pipeline produces recognisable text (Base model may romanize Bangla; Small/Medium recommended for Bangla script).

## v0.1.0 — 25 Dec 2026

First release 🎙

- Global shortcut dictation (`Ctrl+Shift+Space`) into any app
- Offline Whisper transcription, Bangla-first UI (বাংলা/English, dark/light)
- Floating recording pill with live waveform
- Voice model manager: 4 ggml models, SHA-256 verified downloads
- Voice commands: দাঁড়ি / কমা / নতুন লাইন / full stop…
- Type-at-cursor + clipboard, history, system tray
- Windows / macOS / Linux installers
