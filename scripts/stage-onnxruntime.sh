#!/usr/bin/env bash
# Stage the ONNX Runtime the VAD runs on.
#
# Meetily ships onnxruntime.dll beside the app and points `ort` at it; this is
# the same artifact, pinned by the same size and hash. The Windows GNU toolchain
# has no prebuilt package for `ort-sys`, so the import library is generated here
# from the DLL with MinGW's own tools (the DLL exports one symbol, OrtGetApiBase).
#
#   scripts/stage-onnxruntime.sh
#
# Nothing is downloaded below this line unless the cache is missing.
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

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cache="${ANVIL_ORT_CACHE:-$root/vendor/onnxruntime}"
out="$cache/lib"
url="https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/onnxruntime-win-x64-1.22.0.zip"
dll_sha="579b636403983254346a5c1d80bd28f1519cd1e284cd204f8d4ff41f8d711559"
dll_bytes=12418080

mkdir -p "$out"

if [ ! -f "$out/onnxruntime.dll" ]; then
  tmp="${TMPDIR:-/tmp}/anvil-ort-$$"
  mkdir -p "$tmp"
  curl -sS -L --max-time 900 -o "$tmp/ort.zip" "$url"
  if command -v 7z >/dev/null 2>&1; then
    (cd "$tmp" && 7z x -y ort.zip 'onnxruntime-win-x64-1.22.0/lib/onnxruntime.dll' >/dev/null)
  else
    (cd "$tmp" && unzip -o -q ort.zip 'onnxruntime-win-x64-1.22.0/lib/onnxruntime.dll')
  fi
  cp "$tmp/onnxruntime-win-x64-1.22.0/lib/onnxruntime.dll" "$out/onnxruntime.dll"
  rm -rf "$tmp"
fi

actual=$(sha256sum "$out/onnxruntime.dll" | cut -d' ' -f1)
size=$(stat -c '%s' "$out/onnxruntime.dll")
if [ "$actual" != "$dll_sha" ] || [ "$size" != "$dll_bytes" ]; then
  echo "stage-onnxruntime: onnxruntime.dll is $size bytes / $actual, expected $dll_bytes / $dll_sha" >&2
  exit 1
fi

if [ ! -f "$out/libonnxruntime.dll.a" ]; then
  mingw="${MINGW_ROOT:-/d/tools/mingw64}"
  ( cd "$out" && PATH="$mingw/bin:$PATH" gendef onnxruntime.dll >/dev/null )
  ( cd "$out" && PATH="$mingw/bin:$PATH" dlltool -d onnxruntime.def -l libonnxruntime.dll.a )
fi

echo "stage-onnxruntime: $(ls -l "$out" | awk '/libonnxruntime/{print $5}') byte import library, $(ls -l "$out/onnxruntime.dll" | awk '{print $5}') byte runtime"
