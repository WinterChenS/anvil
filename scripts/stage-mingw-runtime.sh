#!/usr/bin/env bash
# Stage the MinGW runtime DLLs a windows-gnu package needs next to the exe.
#
# Why this exists: whisper.cpp is C++ and is compiled by MinGW on this host, so
# `anvil.exe` imports libstdc++-6.dll (which in turn needs libgcc_s_seh-1.dll and
# libwinpthread-1.dll). A dev shell has them on PATH; an installed app does not,
# and Windows refuses to start with "cannot find libstdc++-6.dll".
#
# The DLLs are staged rather than committed: the repository ignores *.dll, and an
# MSVC build (the release CI) links the C++ runtime statically and must not ship
# these. `--config src-tauri/tauri.gnu.conf.json` is the packaging switch that
# adds them to the bundle.
set -euo pipefail

case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*) ;;
  *)
    # Windows packaging only. Other platforms build the same code: the live
    # transcript simply reports that the voice-activity runtime is missing and
    # the rest of the app — recording, transcription, notes — is unaffected.
    echo "$0: $(basename "$0") stages a Windows DLL; nothing to do on $(uname -s)" >&2
    exit 0
    ;;
esac

here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mingw="${MINGW_ROOT:-/d/tools/mingw64}"
out="$here/src-tauri/bundle-runtime/mingw"

mkdir -p "$out"
for dll in libstdc++-6.dll libgcc_s_seh-1.dll libwinpthread-1.dll; do
  if [[ ! -f "$mingw/bin/$dll" ]]; then
    echo "stage-mingw-runtime: missing $mingw/bin/$dll" >&2
    exit 1
  fi
  cp "$mingw/bin/$dll" "$out/$dll"
done
ls -l "$out"
