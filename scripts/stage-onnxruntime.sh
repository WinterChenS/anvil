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

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cache="${ANVIL_ORT_CACHE:-$root/vendor/onnxruntime}"
out="$cache/lib"

# --- macOS ----------------------------------------------------------------
#
# `ort` uses `dlopen`, so there is no import library to build: the dylib only
# has to sit in the bundle (src-tauri/tauri.macos.conf.json) and the host points
# the loader at it by absolute path.
#
# This exists because its absence is not harmless on macOS. Without the dylib
# `ort` *panics* the moment the VAD is built, and both transcription passes build
# it before the first decode — so the live transcript never opened, and the batch
# job died with its row still `running`, which the page polls forever. Shipping
# the runtime is what makes the feature work; the host still turns a build that
# goes out without it into a reported error instead of a panic.
if [ "$(uname -s)" = "Darwin" ]; then
  arch="${ANVIL_ORT_ARCH:-$(uname -m)}"
  case "$arch" in
    arm64)
      dylib_sha="2b885992d3d6fa4130d39ec84a80d7504ff52750027c547bb22c86165f19406a"
      dylib_bytes=33481272
      ;;
    x86_64)
      dylib_sha="283e595e61cf65df7a6b1d59a1616cbd35c8b6399dd90d799d99b71a3ff83160"
      dylib_bytes=37411816
      ;;
    *)
      echo "stage-onnxruntime: no ONNX Runtime for macOS $arch" >&2
      exit 1
      ;;
  esac
  tarball="onnxruntime-osx-$arch-1.22.0.tgz"
  url="https://github.com/microsoft/onnxruntime/releases/download/v1.22.0/$tarball"
  mkdir -p "$out"
  if [ ! -f "$out/libonnxruntime.dylib" ]; then
    tmp="${TMPDIR:-/tmp}/anvil-ort-$$"
    mkdir -p "$tmp"
    curl -sS -L --max-time 900 -o "$tmp/ort.tgz" "$url"
    tar xzf "$tmp/ort.tgz" -C "$tmp" \
      "onnxruntime-osx-$arch-1.22.0/lib/libonnxruntime.1.22.0.dylib"
    # Copied under the unversioned name so the host has one path to look for.
    cp "$tmp/onnxruntime-osx-$arch-1.22.0/lib/libonnxruntime.1.22.0.dylib" \
      "$out/libonnxruntime.dylib"
    rm -rf "$tmp"
  fi
  actual=$(shasum -a 256 "$out/libonnxruntime.dylib" | cut -d' ' -f1)
  size=$(stat -f '%z' "$out/libonnxruntime.dylib")
  if [ "$actual" != "$dylib_sha" ] || [ "$size" != "$dylib_bytes" ]; then
    echo "stage-onnxruntime: libonnxruntime.dylib is $size bytes / $actual, expected $dylib_bytes / $dylib_sha" >&2
    exit 1
  fi
  echo "stage-onnxruntime: macOS $arch, $size byte libonnxruntime.dylib"
  exit 0
fi

# --- Windows --------------------------------------------------------------
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*) ;;
  *)
    # No other platform is a packaging target for the DLL. Linux builds the same
    # code and reports the voice-activity runtime as missing.
    echo "$0: $(basename "$0") stages a Windows DLL; nothing to do on $(uname -s)" >&2
    exit 0
    ;;
esac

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

# The import library is only useful to a build that links ONNX Runtime at link
# time. Anvil uses `load-dynamic`, so it is never linked: nothing in the build
# reads this file. It is generated when the MinGW tools are present (the
# developer machine this script started on), and skipped otherwise — a release
# run does not carry `gendef`.
if [ ! -f "$out/libonnxruntime.dll.a" ] \
  && { command -v gendef >/dev/null 2>&1 || [ -x "${MINGW_ROOT:-/d/tools/mingw64}/bin/gendef" ]; }; then
  mingw="${MINGW_ROOT:-/d/tools/mingw64}"
  ( cd "$out" && PATH="$mingw/bin:$PATH" gendef onnxruntime.dll >/dev/null )
  ( cd "$out" && PATH="$mingw/bin:$PATH" dlltool -d onnxruntime.def -l libonnxruntime.dll.a )
fi

echo "stage-onnxruntime: $(ls -l "$out" | awk '/libonnxruntime.dll.a/{print $5 + 0}') byte import library, $(ls -l "$out/onnxruntime.dll" | awk '{print $5}') byte runtime"
