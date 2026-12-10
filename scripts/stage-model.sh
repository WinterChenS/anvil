#!/usr/bin/env bash
# Put the Whisper weights where the bundler can pick them up.
#
# The model is 252 MiB of binary and does not belong in git, so the packaging
# step stages it instead: the installer then ships it, and a machine with no
# network still gets a working recorder on first launch.
#
#   scripts/stage-model.sh [/path/to/ggml-small-q8_0.bin]
#
# Lookup order is the argument, then ANVIL_WHISPER_MODEL, then the usual
# download directory. Nothing is fetched from the network here: a build script
# that silently downloads 252 MiB is a build script that fails in an office.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target="$root/vendor/models/ggml-small-q8_0.bin"
source="${1:-${ANVIL_WHISPER_MODEL:-}}"

if [ -z "$source" ]; then
  for candidate in "${LOCALAPPDATA:-}/Anvil/models/whisper/ggml-small-q8_0.bin" \
                   "/d/anvil-models/whisper/ggml-small-q8_0.bin"; do
    if [ -f "$candidate" ]; then source="$candidate"; break; fi
  done
fi

if [ -z "${source:-}" ] || [ ! -f "$source" ]; then
  echo "stage-model: no model found; the installer will ship without one" >&2
  echo "stage-model: pass a path or set ANVIL_WHISPER_MODEL" >&2
  exit 2
fi

mkdir -p "$(dirname "$target")"
# Hardlink when both live on the same volume: the file is identical and 252 MiB
# is not worth copying twice.
rm -f "$target"
if ! ln "$source" "$target" 2>/dev/null; then
  cp "$source" "$target"
fi
echo "stage-model: $(ls -l "$target" | awk '{print $5}') bytes at $target"
