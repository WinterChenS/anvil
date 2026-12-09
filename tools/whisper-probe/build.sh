#!/usr/bin/env bash
# 探针的构建入口。把三个真实踩过的坑固定下来，避免每次手敲：
#
# 1. whisper-rs-sys 用 bindgen 生成 FFI，需要 libclang。没有系统 LLVM 时，
#    PyPI 的 `libclang` wheel 就够（约 28 MB），路径由下面自动探测。
# 2. bindgen 默认按 MSVC target 找头文件，windows-gnu 下会找不到 stdbool.h。
#    必须显式给 --target=x86_64-w64-mingw32 和 MinGW 的 include 目录。
# 3. whisper.cpp 的 ggml 在 Windows 上读注册表，whisper-rs-sys 不替 gnu 链
#    advapi32；探针的 build.rs 已用 rustc-link-arg 补上。
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [[ -z "${MINGW_ROOT:-}" ]]; then
  gxx="$(command -v g++ || true)"
  if [[ -z "$gxx" ]]; then
    echo "g++ not found; need a MinGW-w64 toolchain (windows-gnu host)" >&2
    exit 1
  fi
  # .../mingw64/bin/g++ -> .../mingw64
  MINGW_ROOT="$(cd "$(dirname "$gxx")/.." && pwd)"
fi
echo "MINGW_ROOT=$MINGW_ROOT"
# clang 是原生 Windows 程序，不认 MSYS 的 /c/... 路径；cargo 和 gcc 都能吃
# 混合分隔符，所以统一用 cygpath -m 的形式传给 bindgen。
MINGW_WIN="$(cygpath -m "$MINGW_ROOT")"

gcc_include="$(ls -d "$MINGW_ROOT"/lib/gcc/x86_64-w64-mingw32/*/include | head -1)"
if [[ -z "$gcc_include" ]]; then
  echo "gcc include dir not found under $MINGW_ROOT" >&2
  exit 1
fi

if [[ -z "${LIBCLANG_PATH:-}" ]]; then
  LIBCLANG_PATH="$(python -c "import clang, os; print(os.path.join(os.path.dirname(clang.__file__), 'native'))" 2>/dev/null || true)"
fi
if [[ -z "$LIBCLANG_PATH" || ! -f "$LIBCLANG_PATH/libclang.dll" ]]; then
  echo "libclang.dll not found; set LIBCLANG_PATH or: python -m pip install --user libclang" >&2
  exit 1
fi
echo "LIBCLANG_PATH=$LIBCLANG_PATH"

export PATH="$MINGW_ROOT/bin:$PATH"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-D:/anvil-target-whisper}"
export LIBCLANG_PATH
gcc_version="$(basename "$(dirname "$gcc_include")")"
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_pc_windows_gnu="--target=x86_64-w64-mingw32 -isystem $MINGW_WIN/x86_64-w64-mingw32/include -isystem $MINGW_WIN/lib/gcc/x86_64-w64-mingw32/$gcc_version/include"

cd "$here"
cargo build --release "$@"
echo "binary: $CARGO_TARGET_DIR/release/whisper-probe.exe"
