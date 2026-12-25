# Contributing to Bolun

Thanks for helping Bangla speakers type by talking! 🇧🇩

## Setup

```bash
npm install
npm run tauri dev
```

Linux: `sudo apt install libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libssl-dev libxdo-dev libasound2-dev cmake clang`

## Rules

- `cargo test -p bolun-core` and `cargo clippy --workspace -- -D warnings` must pass.
- Core logic (audio, text, models, settings) lives in `crates/bolun-core` with tests.
- Bangla UI strings first, English second — every user-facing string needs both.
- No telemetry, no network calls except the explicit model download.
- Honest claims only: no accuracy/speed numbers without a measurement.

## Good first issues

- More voice commands (বিস্ময়বোধক, উদ্ধৃতি…)
- Per-app language memory
- Streaming/partial transcription in the pill
