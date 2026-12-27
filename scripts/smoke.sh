#!/usr/bin/env bash
# Bolun release smoke gate — every check must pass before tagging.
# Usage: bash scripts/smoke.sh [--audio]   (--audio also runs real-model E2E)
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"

echo "== fmt =="
cargo fmt --all -- --check
echo "== core tests =="
cargo test -p bolun-core
echo "== clippy =="
cargo clippy -p bolun-core --all-targets -- -D warnings
echo "== frontend build =="
npm run build
echo "== Playwright UI E2E =="
node tests/e2e.mjs
if [[ "${1:-}" == "--audio" ]]; then
  echo "== audio E2E (real Whisper model, Bangla speech) =="
  cargo run -q --release -p bolun-core --features whisper --example e2e_transcribe -- \
    e2e/ggml-bangla-small-q5_1.bin e2e/bn-clean.wav bn require-bangla
fi
echo "SMOKE PASS"
