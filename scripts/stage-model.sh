#!/usr/bin/env bash
# Put the Whisper weights where the bundler can pick them up.
#
# The weights are hundreds of megabytes of binary and do not belong in git, so
# the packaging step stages them instead: the installer then ships them, and a
# machine with no network still gets a working recorder on first launch.
#
#   scripts/stage-model.sh [path/to/ggml-large-v3-turbo-q5_0.bin] [path/to/ggml-base-q5_1.bin]
#
# Lookup order per file is the argument, then ANVIL_WHISPER_MODEL, then the usual
# download directories. Nothing is fetched from the network: a build script that
# silently downloads 550 MiB is a build script that fails in an office.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
vendor="$root/vendor/models"
mkdir -p "$vendor"

# Two models, one reason: the accurate one cannot keep up with a live meeting on
# a laptop, and the fast one is not accurate enough for the final transcript.
stage() {
  local file="$1" arg="${2:-}" target="$vendor/$1" source=""

  if [ -n "$arg" ] && [ -f "$arg" ]; then
    source="$arg"
  elif [ -n "${ANVIL_WHISPER_MODEL:-}" ] && [ "$(basename "$ANVIL_WHISPER_MODEL")" = "$file" ]; then
    source="$ANVIL_WHISPER_MODEL"
  else
    # `vendor/models` is the staging directory itself: if the file is already
    # there, there is nothing to do (and nothing to fail on).
    for dir in "${LOCALAPPDATA:-}/Anvil/models/whisper" "/d/anvil-models/whisper" "$vendor"; do
      if [ -f "$dir/$file" ]; then source="$dir/$file"; break; fi
    done
  fi

  if [ -z "$source" ]; then
    echo "stage-model: $file not found; the installer will ship without it" >&2
    return 1
  fi

  # Hardlink when both live on the same volume: the file is identical and
  # hundreds of megabytes is not worth copying twice.
  if [ "$source" = "$target" ] && [ -f "$target" ]; then
    echo "stage-model: $file already staged ($(stat -c '%s' "$target") bytes)"
    return 0
  fi
  rm -f "$target"
  if ! ln "$source" "$target" 2>/dev/null; then
    cp "$source" "$target"
  fi
  echo "stage-model: $file $(stat -c '%s' "$target") bytes"
}

stage "ggml-large-v3-turbo-q5_0.bin" "${1:-}"
stage "ggml-base-q5_1.bin" "${2:-}"
