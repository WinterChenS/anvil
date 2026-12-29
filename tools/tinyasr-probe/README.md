# tinyasr-probe

Standalone probe for the vendored TinyASR crate (`third_party/tinyasr`). It
loads a real `.tzf` language pack, `silero_vad.onnx`, optional `tinypar.tpar`
and `tinylid.bin`, and runs either:

- `--mode file`: chunked `Transcription` over a 16 kHz mono PCM16 WAV, printing
  timestamped pieces, timings, RTF and peak RSS;
- `--mode stream`: live `Session` event stream, printing a summary of
  `Partial` / `Commit` / `Eou` / `Replace` events.

It is an independent Cargo workspace and is not part of the main application
workspace. It does not write application state and does not download models.

## Build

```bash
export RUSTUP_HOME=/Users/winterchen/.rustup
export CARGO_HOME=/Users/winterchen/.cargo
export PATH="$CARGO_HOME/bin:$PATH"
export CARGO_TARGET_DIR=/Volumes/work/anvil-target-tinyasr-probe

cd /Volumes/work/anvil-wt/tinyasr-meetings
cargo build --manifest-path tools/tinyasr-probe/Cargo.toml --release
```

The dependency line in `Cargo.toml` is a path dependency on the vendored
`../../third_party/tinyasr`; no git fetch of the ~1.3 GB upstream model
directory happens.

## Models and samples

Runtime model files used by the evidence run live outside the repository:

```bash
M=/Volumes/work/models/tinyasr
# zh.tzf, en-es-it-pt.tzf, silero_vad.onnx, tinylid.bin, tinypar.tpar
```

The compressed downloads (`*.gz`) are verified against
`docs/evidence/tinyasr-hf-model-index.tsv` (size + SHA-256) and gunzipped with
`gunzip -k` to the runtime files above.

Samples are generated with macOS `say` + `afconvert` and kept under the
gitignored `.tmp/tinyasr-evidence/` directory:

```bash
EV=/Volumes/work/anvil-wt/tinyasr-meetings/.tmp/tinyasr-evidence
mkdir -p "$EV"

say -v Tingting -o "$EV/zh-sample.aiff" \
  "大家好，欢迎参加今天的项目会议。今天我们主要讨论三个议题：产品进度、测试计划和下周的发布安排。请大家踊跃发言，我们开始吧。"
afconvert -f WAVE -d LEI16@16000 -c 1 "$EV/zh-sample.aiff" "$EV/zh-sample.wav"

say -v Samantha -o "$EV/en-sample.aiff" \
  "Good morning everyone, welcome to today's project meeting. Today we will discuss three topics: product progress, the test plan, and next week's release schedule. Please share your thoughts, and let's get started."
afconvert -f WAVE -d LEI16@16000 -c 1 "$EV/en-sample.aiff" "$EV/en-sample.wav"
```

## Exact invocations

```bash
BIN=/Volumes/work/anvil-target-tinyasr-probe/release/tinyasr-probe
M=/Volumes/work/models/tinyasr
EV=/Volumes/work/anvil-wt/tinyasr-meetings/.tmp/tinyasr-evidence

# Chinese file transcription
$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/zh-sample.wav" --lang zh --mode file

# English file transcription
$BIN --asr "$M/en-es-it-pt.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/en-sample.wav" --lang en --mode file

# Silence (expects zero segments)
$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/silence.8s.wav" --lang zh --mode file

# Language detection with tinylid (no --lang: falls back to the first model language if detection yields nothing)
$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" --lid "$M/tinylid.bin" \
  --detect --wav "$EV/zh-sample.wav" --mode file

# Streaming events summary
$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/zh-sample.wav" --lang zh --mode stream --chunk-ms 200

# Long file (7.15 min, 30 repeats of the Chinese sample)
$BIN --asr "$M/zh.tzf" --vad "$M/silero_vad.onnx" --par "$M/tinypar.tpar" \
  --wav "$EV/zh-long.wav" --lang zh --mode file
```

Run `$BIN --help` for all options. `--threads` defaults to the machine's
available parallelism, `--beam` defaults to `tinyasr::DEFAULT_BEAM` (4), and
`--chunk-ms` defaults to 1000.

## Output

One JSON object is printed to stdout:

- common: `tinyasrVersion`, `mode`, `inputs`, `audio`, `language`
  (`requested` / `detect` / `detected` / `confidence` / `used` / `fallback`),
  `modelLangs`, `threads`, `beam`, `chunkMs`, `timing`, `memory`;
- `timing`: `loadMs` (models + optional tinypar), `detectMs` (prefix read +
  tinylid load + detect), `inferenceMs` (transcription/session feed + finish),
  `totalMs`, `audioMs`, `rtf` = `inferenceMs / audioMs`, and
  `realtimeMultiple` = `audioMs / inferenceMs`;
- `memory.peakRssBytes`: process lifetime peak RSS (`getrusage` on Unix, a
  50 ms working-set sampler on Windows);
- file mode: `segments` (`id`, `startMs`, `endMs`, `text`, `wordCount`),
  `segmentCount`, `text`, `chunks`;
- stream mode: `events` (each event has `kind` and `atMs`, the audio time fed
  when the event was returned), `commits`, `chunks`, and `summary`
  (`partialCount`, `commitCount`, `eouCount`, `replaceCount`,
  `lastPartialText`, `committedText`, `replaceText`, `finalText`). Each
  `partial` event includes `previousText` and `replacesPrevious: true`.

## Limitations

- WAV input must be 16 kHz mono PCM16 (`WAVE_FORMAT_PCM` or extensible PCM);
  there is no resampling or channel mixing in the probe.
- `--lang` is required unless `--detect` is used. If `--detect` finds no
  language (for example on silence), it falls back to `--lang` if given,
  otherwise to the model's first language, and sets `language.fallback=true`.
- `atMs` in stream mode is chunk-granularity observation time, not the exact
  start time of the event's words; word/segment timestamps are in
  `startMs` / `endMs`.
- `--detect` reads the first 30 s up front, so the streaming event timeline for
  audio shorter than 30 s is replayed from that buffer in `--chunk-ms` chunks
  after detection.
- The timings in `docs/evidence/tinyasr-probe.md` are from a release build on
  macOS (arm64); Windows and Linux were not run.
