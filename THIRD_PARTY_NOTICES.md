# Third-Party Notices

Anvil itself is distributed under the Apache License 2.0 (see `LICENSE`).
Anvil's meetings feature integrates third-party components whose licenses are
reproduced or referenced below. When distributing Anvil with TinyASR included or
with TinyASR models downloaded, the GPL-3.0-or-later obligations described in
this file apply to that combination.

## TinyASR

- **Project**: tinyasr — <https://github.com/dkaraush/tinyasr>
- **Pinned upstream commit**: `8bdecc4d2bdd3eb53f3c7961372f8b102ea86dd0`
- **Vendored source**: `third_party/tinyasr/` (source only; upstream `models/`
  weights are not stored in this repository)
- **License**: GNU General Public License v3.0 or later
  ([GPL-3.0-or-later](https://www.gnu.org/licenses/gpl-3.0.html))
- **License texts**: `third_party/tinyasr/LICENSE` and
  `third_party/tinyasr/LICENSE-EXCEPTION.md`

TinyASR is licensed under GPL-3.0-or-later with an additional permission under
GNU GPL version 3 section 7 for distribution through app stores or similar
digital distribution platforms (`LICENSE-EXCEPTION.md`). The exception applies
only if the GPL is complied with in all other respects, including providing the
Corresponding Source and license text to recipients. The Corresponding Source
for the integrated TinyASR library is the vendored snapshot at
`third_party/tinyasr/` as used by this repository, together with the pinned
upstream commit above.

### TinyASR models

- **Source**: `TelegramMessenger/TinyASR` on Hugging Face —
  <https://huggingface.co/TelegramMessenger/TinyASR>
- **Files**: the 38 language packs (`*.tzf.gz`) and the shared assets
  (`silero_vad.onnx.gz`, `tinylid.bin.gz`, `tinypar.tpar.gz`), downloaded by the
  app on demand and verified against the pinned sizes and SHA-256 digests in
  `docs/evidence/tinyasr-hf-model-index.tsv`.
- **License**: GPL-3.0-or-later with the same app store exception as the
  TinyASR library (upstream states that `tinyasr`, including the model files in
  `models/`, is licensed under GPL-3.0-or-later with the additional permission
  in `LICENSE-EXCEPTION.md`).

### Training data and voice activity attribution

- TinyASR models were trained primarily on
  [YODAS v3](https://huggingface.co/datasets/espnet/yodas3) (ESPnet),
  licensed under [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).
  See the dataset card for per-source attribution.
- Voice activity detection uses
  [Silero VAD](https://github.com/snakers4/silero-vad), licensed under the MIT
  License.

### Bundled source note

`third_party/tinyasr/` contains the upstream crate sources only. The models are
not redistributed in this repository or in the source tree; they are fetched
from the model publisher at install time and remain under the TinyASR
GPL-3.0-or-later terms.
