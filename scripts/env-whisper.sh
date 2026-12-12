#!/usr/bin/env bash
# Whisper build environment for the Anvil host (windows-gnu).
#
# Source it before any cargo command that links `whisper-rs`:
#
#     . scripts/env-whisper.sh
#     cargo check -p anvil
#
# Three environment facts are not optional (measured 2026-12-09, see
# docs/evidence/mt00-whisper-probe.md):
#  1. bindgen needs libclang; the PyPI `libclang` wheel is enough.
#  2. bindgen must be told the MinGW target and header directories, because it
#     defaults to MSVC and then cannot find stdbool.h.
#  3. windows-gnu must link advapi32 after the rlibs; `src-tauri/build.rs` adds
#     that via rustc-link-arg, so nothing to do here.
#
# CI (windows-latest, MSVC) needs step 1 only: `pip install libclang` and
# `LIBCLANG_PATH`; the MinGW part is specific to this workstation's gnu host.
set -euo pipefail

if [[ -z "${MINGW_ROOT:-}" ]]; then
  gxx="$(command -v g++ || true)"
  if [[ -z "$gxx" ]]; then
    echo "env-whisper: need a MinGW-w64 toolchain on PATH (windows-gnu host)" >&2
    return 1 2>/dev/null || exit 1
  fi
  MINGW_ROOT="$(cd "$(dirname "$gxx")/.." && pwd)"
fi

# ONNX Runtime for the voice-activity model. `ort-sys` has no prebuilt package
# for windows-gnu, so it is told to use the import library the staging script
# generates, and the DLL is loaded at run time. These are set here rather than in
# `.cargo/config.toml` because that file is read by every target: a Windows DLL
# path must not leak into a Linux or macOS build.
# Pin ggml's instruction set to a portable baseline. Without this, ggml compiles
# with `-march=native` for this machine and the binary crashes with an illegal
# instruction (0xC000001D) on a laptop that lacks those extensions — see the
# comment in scripts/whisper-portable.cmake.
export CMAKE_PROJECT_INCLUDE="${CMAKE_PROJECT_INCLUDE:-$PWD/scripts/whisper-portable.cmake}"

export ORT_STRATEGY="${ORT_STRATEGY:-system}"
export ORT_LIB_LOCATION="${ORT_LIB_LOCATION:-$PWD/vendor/onnxruntime/lib}"
export ORT_DYLIB_PATH="${ORT_DYLIB_PATH:-$PWD/vendor/onnxruntime/lib/onnxruntime.dll}"

if [[ -z "${LIBCLANG_PATH:-}" ]]; then
  LIBCLANG_PATH="$(python -c "import clang, os; print(os.path.join(os.path.dirname(clang.__file__), 'native'))" 2>/dev/null || true)"
fi
if [[ -z "$LIBCLANG_PATH" || ! -f "$LIBCLANG_PATH/libclang.dll" ]]; then
  echo "env-whisper: libclang.dll not found; python -m pip install --user libclang" >&2
  return 1 2>/dev/null || exit 1
fi

gcc_include="$(ls -d "$MINGW_ROOT"/lib/gcc/x86_64-w64-mingw32/*/include 2>/dev/null | head -1)"
MINGW_WIN="$(cygpath -m "$MINGW_ROOT")"
gcc_version="$(basename "$(dirname "$gcc_include")")"

export PATH="$MINGW_ROOT/bin:$PATH"
export LIBCLANG_PATH
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_gnu="--target=x86_64-w64-mingw32 -isystem $MINGW_WIN/x86_64-w64-mingw32/include -isystem $MINGW_WIN/lib/gcc/x86_64-w64-mingw32/$gcc_version/include"

echo "env-whisper: libclang=$LIBCLANG_PATH mingw=$MINGW_ROOT"
