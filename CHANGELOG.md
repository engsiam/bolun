# Changelog

## v0.1.4 — 27 Dec 2026
- **Never dies silently:** panics in transcription/paste/download/shortcut handling are caught, logged and shown on the pill; poison-proof locks; last-resort panic log. A failed job can no longer leave the app stuck on "busy".
- **Dictation queue:** recording is always allowed — rapid back-to-back dictations queue and transcribe in order instead of being rejected while the previous one processes.
- **Pill cannot steal focus:** non-focusable window (WS_EX_NOACTIVATE), paste releases held Ctrl/Alt first (Ctrl+Alt+V is not paste), transcript always lands in history + clipboard + pill Copy even if paste fails.
- **Long dictations:** audio over ~25 s is transcribed in chunks split at quiet points (Whisper's 30 s window no longer garbles the tail); 5-minute auto-stop cap.
- **Mic unplug mid-recording** finalizes what was captured instead of hanging; audio-thread errors never touch UI.
- **Model download** resumes interrupted downloads (Range), has timeouts, Windows-safe replace; settings/history saved atomically with .bak recovery.
- Test gate expanded: core 15/15, Playwright rapid-20/long/error/queued states, real-model Bangla audio E2E, smoke.

## v0.1.3 — 25 Dec 2026
- **Bangla script at last:** default model is now a Bangla fine-tune of Whisper small (bangla-speech-processing/BanglaASR, MIT; GGML by bhaskaro) that writes বাংলা হরফ instead of romanizing ("Hello, Kota Shunchi" → বাংলা). Existing Bangla installs migrate automatically; wizard downloads it (190 MB, SHA-256 verified).
- **Much faster:** model context stays loaded in RAM (preloaded at startup/after download) instead of reloading from disk every dictation; greedy temperature-0 decode, no timestamps, single segment, encoder context sized to the audio. Measured on 5.2 s Bangla speech (1.5 vCPU container): stock small 23–33 s garbage vs Bangla model 4.6–7.5 s exact transcript — a normal PC is far faster than this container.
- Audio E2E gate now asserts Bangla-script output.

## v0.1.2 — 25 Dec 2026

- Fix recording closing instantly on shortcut press: 600 ms key-repeat debounce, 800 ms minimum recording, stop only on deliberate release/second press.
- New default shortcut `Ctrl+Alt+D` (old `Ctrl+Shift+Space` auto-migrates — it collides with Windows IME switching); in-app shortcut recorder.
- Hold-to-talk mode (default) + toggle mode option.
- Pill: elapsed timer, live level, transcript preview with Copy button staying 8 s (paste is a bonus, never the only path); pill never auto-closes while recording.
- First-run wizard: mic test → model download → test dictation, each step visibly verified.
- Test gate: Playwright UI E2E (19 checks), core tests 13/13 incl. shortcut-gate, real-model audio E2E, `scripts/smoke.sh`; E2E runs in CI.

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
