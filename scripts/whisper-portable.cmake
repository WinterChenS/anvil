# A portable baseline for ggml, injected before its options are declared.
#
# `GGML_NATIVE=ON` is ggml's default: it compiles with `-march=native`, i.e. for
# the CPU of the machine that builds the binary. Anvil is built on a workstation
# with AVX-512 and installed on laptops without it, so the first transcription
# executed an instruction the target CPU does not have and Windows terminated the
# process with `0xC000001D` (illegal instruction). That is not a crash a user can
# report: the app simply disappears when a meeting is transcribed.
#
# So the ISA is pinned instead:
#
# * native off — nothing is inferred from the build machine;
# * AVX2 + FMA + F16C on — the 2013+ baseline every x86-64 CPU Anvil supports
#   has, and what ggml needs to be reasonably fast;
# * AVX-512 family explicitly off — it is a per-model option, and a laptop that
#   lacks it would crash exactly as this one did.
#
# Only for x86-64: on Apple Silicon and arm64 Linux, `-march=native` is fine
# because those builds are not shipped to a different CPU, and forcing x86 flags
# there would break the build.
if (CMAKE_SYSTEM_PROCESSOR MATCHES "^(x86_64|AMD64|amd64)$")
    set(GGML_NATIVE  OFF CACHE BOOL "portable baseline, not the build machine" FORCE)
    set(GGML_AVX     ON  CACHE BOOL "" FORCE)
    set(GGML_AVX2    ON  CACHE BOOL "" FORCE)
    set(GGML_FMA     ON  CACHE BOOL "" FORCE)
    set(GGML_F16C    ON  CACHE BOOL "" FORCE)
    set(GGML_AVX512        OFF CACHE BOOL "" FORCE)
    set(GGML_AVX512_VBMI   OFF CACHE BOOL "" FORCE)
    set(GGML_AVX512_VNNI   OFF CACHE BOOL "" FORCE)
    set(GGML_AVX512_BF16   OFF CACHE BOOL "" FORCE)
    set(GGML_AMX_TILE      OFF CACHE BOOL "" FORCE)
    set(GGML_AMX_INT8      OFF CACHE BOOL "" FORCE)
    set(GGML_AMX_BF16      OFF CACHE BOOL "" FORCE)
endif()
