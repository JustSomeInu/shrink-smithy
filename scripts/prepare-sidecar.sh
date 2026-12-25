#!/usr/bin/env bash
# Copies a HandBrakeCLI binary into src-tauri/binaries/ with the target-triple
# suffix Tauri's bundle.externalBin expects (e.g. HandBrakeCLI-aarch64-apple-darwin).
# Usage: scripts/prepare-sidecar.sh [path/to/HandBrakeCLI]
set -euo pipefail
cd "$(dirname "$0")/.."
SRC="${1:-$(command -v HandBrakeCLI || true)}"
if [[ -z "$SRC" || ! -x "$SRC" ]]; then
  echo "HandBrakeCLI not found. Install it (brew install handbrake) or pass its path." >&2
  exit 1
fi
TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"
EXT=""; [[ "$TRIPLE" == *windows* ]] && EXT=".exe"
DEST="src-tauri/binaries/HandBrakeCLI-${TRIPLE}${EXT}"
cp "$SRC" "$DEST"
chmod +x "$DEST"
echo "Sidecar ready: $DEST"
