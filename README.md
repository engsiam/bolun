<div align="center">

<img src="docs/icon-source.png" width="110" alt="Bolun icon" />

# Bolun · বলুন

**বাংলায় বলুন, লেখা হয়ে যাবে — internet ছাড়াই।**
Speak Bangla, get text at your cursor — fully offline.

[![Release](https://img.shields.io/github/v/release/engsiam/bolun)](https://github.com/engsiam/bolun/releases)
[![CI](https://github.com/engsiam/bolun/actions/workflows/ci.yml/badge.svg)](https://github.com/engsiam/bolun/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-amber.svg)](LICENSE)

[Download](#download) · [How it works](#how-it-works) · [Models](#voice-models) · [বাংলা](#বাংলা)

</div>

![Bolun main window](docs/screenshot.png)

## Why Bolun?

Bangla typing is slow for most people; Bangla *speaking* is not. Existing
dictation tools either don't support Bangla well or send your voice to a
cloud server. Bolun runs [Whisper](https://github.com/ggerganov/whisper.cpp)
**entirely on your computer** — press a shortcut in any app, speak Bangla,
press again, and the text lands at your cursor. No internet, no account,
your voice never leaves your PC.

## Features

- 🎙 **Global shortcut** (default hold `Ctrl+Alt+D`, hold-to-talk; toggle mode optional) — dictate into Word,
  browser, WhatsApp, VS Code, anywhere
- 🇧🇩 **Bangla first** — Bengali UI by default, English toggle, dark/light
- 🔒 **100% offline** after a one-time model download (SHA-256 verified)
- 💊 **Floating recording pill** with live waveform, stop/cancel
- 🗣 **Voice commands** — end with “দাঁড়ি”, “কমা”, “নতুন লাইন” (or “full stop”)
- 📋 Types at cursor **and/or** copies to clipboard
- 🕘 History of everything you dictated, one-click copy
- 🧠 Model choice: small download vs. maximum Bangla accuracy
- 🪶 Small native app (Rust + Tauri), system-tray resident

## Download

Grab the latest installer from
[**Releases**](https://github.com/engsiam/bolun/releases):

| OS | File |
| --- | --- |
| Windows | `Bolun_*_x64-setup.exe` (recommended) or `.msi` |
| macOS | `Bolun_*_universal.dmg` (Apple Silicon + Intel) |
| Linux | `Bolun_*_amd64.AppImage` or `.deb` |

> **Honest notes:** installers are not yet code-signed. Windows SmartScreen
> may warn — *More info → Run anyway*. On macOS, first launch:
> right-click the app → *Open*, and grant Microphone + Accessibility
> permission (Accessibility is needed to paste at the cursor).
> On Linux, paste-at-cursor needs X11/`xdotool`-compatible input; on
> Wayland the text is copied to the clipboard instead.

## How it works

1. First run: download a voice model (60–540 MB, one time).
2. Put your cursor anywhere, **hold `Ctrl+Alt+D`**, speak Bangla, release.
3. Press again — a second or two later the text is typed for you.

Under the hood: microphone capture (cpal) → resample to 16 kHz mono →
whisper.cpp (via whisper-rs) with language `bn` → transcript cleanup
(Bangla punctuation spacing, non-speech tag removal, voice commands) →
clipboard + simulated paste at the cursor.

## Voice models

Downloaded from Hugging Face, verified against pinned SHA-256 checksums.
The recommended model is a Bangla fine-tune of Whisper small
([bangla-speech-processing/BanglaASR](https://huggingface.co/bangla-speech-processing/BanglaASR),
MIT; GGML conversion by bhaskaro) — unlike stock Whisper it writes
**Bangla script**, not romanized Bangla:

| Model | Size | Bangla script | Speed |
| --- | --- | --- | --- |
| **Bangla Small (fine-tuned)** ⭐ | 190 MB | ✅ বাংলা হরফ | Fast |
| Base (quantized, stock) | 60 MB | ❌ romanizes | Fastest |
| Small (quantized, stock) | 190 MB | ❌ romanizes | Balanced |
| Small (full, stock) | 488 MB | ❌ romanizes | Slower |
| Medium (quantized, stock) | 539 MB | ⚠️ mostly | Slowest |

The model stays loaded in memory between dictations, so repeat use is
fast — no reload wait.

**Accuracy limits, honestly:** Whisper's Bangla is good for everyday
sentences but not perfect — names, English words mixed into Bangla, heavy
accents and noisy rooms will produce mistakes. The bigger the model, the
fewer mistakes. Always glance at the text before sending.

## Build from source

```bash
npm install
npm run tauri dev        # development
npm run tauri build      # installers for your OS
cargo test -p bolun-core # core tests
```

Linux build deps: `libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev
patchelf libssl-dev libxdo-dev libasound2-dev cmake clang`.

## বাংলা

**বলুন** হলো বাংলায় কথা বলে লেখার app। যেকোনো জায়গায়
`Ctrl+Alt+D` চেপে ধরে বাংলায় বলুন, ছাড়লেই লেখা বসে যাবে।
প্রথমবার বাংলা ভয়েস মডেল download করতে হবে (Bangla Small, 190 MB — বাংলা হরফেই লিখবে),
তারপর সম্পূর্ণ offline — আপনার কণ্ঠ কখনো internet-এ যাবে না।
শেষে “দাঁড়ি” বললে দাঁড়ি (।), “নতুন লাইন” বললে নতুন লাইন হবে।

## About

Built by **Md. Shohrab Hossain** ·
[INFINISOFT TECHNOLOGY](https://infinisoftech.com) ·
[GitHub @engsiam](https://github.com/engsiam) ·
[LinkedIn](https://www.linkedin.com/in/md-shohrab-hossain-dev)

Sister project: [**BoltArc**](https://github.com/engsiam/boltarc) — free
open-source archive manager.

MIT licensed. Issues and pull requests welcome — see
[CONTRIBUTING.md](CONTRIBUTING.md). If Bolun saves you typing, a ⭐ helps
other Bangla speakers find it.

## Troubleshooting

- **Shortcut does nothing:** another app may own the shortcut. Bolun auto-tries Ctrl+Shift+D, then Ctrl+Alt+Space — the Diagnostics panel shows which shortcut is active, and Settings has a shortcut recorder (⌨). You can also dictate from the mic button or tray menu.
- **Recording stops instantly:** fixed in v0.1.2 — key-repeat is debounced (600 ms), a recording cannot stop before 800 ms, and hold-to-talk is the default.
- **Nothing appears after speaking:** open the app → Diagnostics: model downloaded? microphone found? Use the 3-second test button. Errors now show on the floating pill and in the log (Open logs button).
- **No sound warning:** check Windows Settings → Privacy → Microphone allows desktop apps, and the correct input device is default.
