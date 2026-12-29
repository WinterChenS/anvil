# APP-ICON-01 — Apply the Anvil cross-platform app icon kit

Date: 2026-12-29 (local time) · Worktree: `/Volumes/work/anvil-wt/anvil-icon-kit` · Branch: `feature/anvil-icon-kit` · Base commit: `b2f867caefb01668aac0f8d1e99f2d163331418a` (`[CHAT-ACTIVITY-SIMPLIFY-01][CHAT-ERROR-SURFACE-01] Record desktop acceptance and rebuilt DMG`).

Host: macOS 15.4.1 (24E263) arm64, `rustc 1.95.0`, `cargo 1.95.0`, `tauri-cli 2.13.1`, Tauri `2.12.5`. No merge, push, tag, install, or change to real `/Applications/Anvil.app`, user data (`~/.anvil`, `~/.pi`), accounts, or credentials. No new dependencies; no global `cargo fmt`.

## 1. Source kit

- Path: `/Volumes/work/Downloads/anvil-icon-kit/`.
- `README.md` sha256 `e2cb86949779c6063bd9f22d28d70d07463cca211e4364900097030112b7de65`; `SHA256SUMS.txt` sha256 `de60e396d6e85550d1542a75d8f93a2a5e81ebd9c22333553f68026c9dc38448`; `verification.json` sha256 `3a6c6caceb44a423eec7f7fe75721cdb0bd79f387ddcec376d279eecd8185960`.
- The kit README states it was authored against `WinterChenS/anvil` commit `bf885e9d678bbac954540051cb1d2d4a571b2d5d` (Anvil 0.1.53, Tauri 2.12.5); this branch keeps version `0.1.53` and bundle id `app.anvil.desktop`.
- Kit integrity on this host: `shasum -a 256 -c SHA256SUMS.txt` → **57/57 lines OK**. The whole kit was not copied into the repo; only the required platform exports were copied byte-exact.
- No Tauri CLI generic `icon` command was run, so the kit's platform-specific padding and ICNS/ICO layers were not regenerated or flattened.

## 2. Files changed

### Shared icons replaced byte-exact (`src-tauri/icons/`)

| File | SHA-256 |
|---|---|
| `32x32.png` | `01b7e434240cbfe9a29827fdfb9c9343e073848d918df31c047dbc9f05dbd8a9` |
| `128x128.png` | `2e798a26987daeaa2acb80e5cc994ca765cac4ed1c4fb822bd629e30085cfe47` |
| `128x128@2x.png` | `512bf7482f493599b6fb501c8e204ff276f3224946b2f8c438ba04ab1f5df498` |
| `icon-256.png` | `512bf7482f493599b6fb501c8e204ff276f3224946b2f8c438ba04ab1f5df498` |
| `icon.icns` | `0d3d6a6d759ff10497364d23962e6a09d684e2837c38197efce6019037145e00` |
| `icon.ico` | `7b57dbc4ba8202ef707f55d6745b0f44de84a6a2909bb0dc50d8865ffd052d86` |
| `icon.png` | `13f1e1ddcb38607afe1ff1191d3c8b07cf2384ad6bed11af6558bf074914779c` |
| `tray-32.rgba` | `3fd1996b4554955baf13f171ecd73a5300729e6c0e92597b4b181b8594b8c4bd` |

Every hash equals the corresponding file in the kit `src-tauri/icons/`.

### macOS menu-bar template

| File | SHA-256 |
|---|---|
| `tray-template-32.rgba` (new, from kit `macos/tray-template-32.rgba`) | `d5d4c607ef8faafdca2186b248652a236072d419ec7a97b350733b4d5c61fdcf` |

`src-tauri/src/tray.rs`:

- On `target_os = "macos"`, the tray icon uses `include_bytes!("../icons/tray-template-32.rgba")`; on non-macOS it keeps `include_bytes!("../icons/tray-32.rgba")`.
- Added `.icon_as_template(cfg!(target_os = "macos"))` to `TrayIconBuilder`.
- Existing menu items, event handlers, language refresh, tooltip, and click behavior are unchanged.
- Added unit test `tray_icon_bytes_are_32px_rgba_and_the_template_differs` (both raw files 4096 bytes; template differs from color icon).

### Linux hicolor PNGs (`src-tauri/icons/<size>x<size>.png`)

Copied byte-exact from kit `linux/hicolor/<size>x<size>/apps/Anvil.png`:

| File | SHA-256 |
|---|---|
| `16x16.png` | `cd8d8c7473b3c11cfcc0259166ec06e1db18d1e7c0fdb4ea14b382fe6afcfd32` |
| `22x22.png` | `345d0be2f21ebda90e4c9edbbc2ef84ae111bf6c250a4e78c1628e12f4209ac9` |
| `24x24.png` | `160db5e020e995b6a3d1fce1a5dd2881b711c081ef67629be04c3be5207cf2d6` |
| `48x48.png` | `278d0d3b499478b762faec60604ddc55ef368cd88d0e608eed917f76bdfb85a1` |
| `64x64.png` | `51898959111ed4cba31059613ba8e33e800c7ec7a0a051d6755210a6cb0c267b` |
| `96x96.png` | `a9910fa024e9fd4b6424947cc58df8646473468394e34219d26d194c2facd6e4` |
| `256x256.png` | `512bf7482f493599b6fb501c8e204ff276f3224946b2f8c438ba04ab1f5df498` |
| `512x512.png` | `100ffcffb9297805cb84412b2b6294cb4353de6350781f49b96e1ee05ebec2ed` |

Existing `32x32.png`, `128x128.png`, `128x128@2x.png`, and `icon-256.png` were verified equal to kit hicolor `32x32`, `128x128`, and `256x256` (the 256 hicolor bytes equal `128x128@2x.png` and `icon-256.png`); no differently sized duplicate was introduced.

### Linux platform config (new)

`src-tauri/tauri.linux.conf.json` sets `bundle.icon` to the 10 PNG entries `512, 256, 128, 96, 64, 48, 32, 24, 22, 16` (all files exist; `128x128@2x.png` excluded so Tauri does not derive a non-standard `256x256@2` high-density directory). The list is descending so Tauri's codegen, which picks the first `.png` entry as the default window icon, embeds `512x512.png` instead of the smallest Linux-only size; tauri-bundler itself indexes by decoded dimensions, so ordering does not affect the installed hicolor set.

Other config unchanged: no edit to `src-tauri/tauri.conf.json` (base `bundle.icon` and `bundle.windows.nsis.installerIcon: "icons/icon.ico"` kept), no edit to `tauri.bundle.conf.json`, `tauri.macos.conf.json`, `tauri.windows.conf.json`, or `tauri.gnu.conf.json`.

Bundler mapping checked against local `tauri-bundler 2.11.1` source (`src/bundle/linux/freedesktop/mod.rs`): `main_binary_name()` resolves the Cargo main binary name `anvil`, so PNGs map to `usr/share/icons/hicolor/<w>x<h>/apps/anvil.png` and the generated desktop entry sets `Icon=anvil`. Real bundled output was **not** produced on this macOS host.

### Evidence

`docs/evidence/app-icon/anvil-icon-kit.md` (this file).

No changes to version, bundle identifier, updater, hooks, resources, ONNX/Pi config, frontend, or crates.

## 3. Platform decisions

- **macOS**: Keep the kit's 85.9% optical padding and 10-point/Retina ICNS hierarchy (16, 32, 128, 256, 512 pt at 1x/2x). Dock/Finder use colored `icon.icns`; only the menu-bar tray uses the monochrome template with `.icon_as_template(true)`. The template is not used as app/Dock/Windows/Linux icon.
- **Windows**: Keep the kit's 14-frame `icon.ico` (16/20/24/30/32/36/40/48/60/64/72/96/128/256px): 13 frames are 32bpp DIB with XOR+AND masks and the 256px frame is RGBA PNG. Existing `bundle.windows.nsis.installerIcon` already references `icons/icon.ico`; no config churn.
- **Linux**: Install a multi-size hicolor set through `tauri.linux.conf.json`; generic/shared PNGs (`32x32`, `128x128`, `128x128@2x`, `icon-256`, `icon.png`) remain the kit's Linux/generic exports. `256x256.png` covers the 256px normal slot; `128x128@2x.png` is intentionally not listed on Linux.
- **Generic source PNGs**: `icon.png` (1024) and `icon-256.png` (256, identical to `128x128@2x.png`) replaced byte-exact.

## 4. Static validation (executed)

| Check | Result |
|---|---|
| Kit `shasum -a 256 -c SHA256SUMS.txt` | PASS — 57/57 OK |
| Repo vs kit SHA-256 for all 17 copied icons + cross-check against hicolor 32/128/256 | PASS — all exact match |
| Python stdlib PNG decode/dimensions/alpha (no Pillow install) | PASS — 13 PNGs RGBA8 at expected dimensions (16…1024); corner alpha `0` except `16x16.png` corners `[2,2,2,2]`, within kit's `<=3` threshold |
| `tray-32.rgba` vs decoded `32x32.png` RGBA pixels | PASS — both 4096 bytes, byte-identical |
| `tray-template-32.rgba` | PASS — 4096 bytes, distinct from `tray-32.rgba` |
| ICO parse (Python stdlib) | PASS — header type 1, 14 frames, sizes 16/20/24/30/32/36/40/48/60/64/72/96/128/256; frames 0–12 `biSize=40`, `biBitCount=32`, XOR height = AND height = frame height; frame 13 PNG 256×256 |
| ICNS chunk parse | PASS — magic `icns`, 1,269,762 bytes, 10 chunks: `icp4, ic11, icp5, ic12, ic07, ic13, ic08, ic14, ic09, ic10` |
| `iconutil -c iconset src-tauri/icons/icon.icns -o /tmp/anvil-iconutil-check.iconset` | PASS — 10 PNG reps: 16, 32, 32, 64, 128, 256, 256, 512, 512, 1024; `sips` dimensions match |
| `sips -g pixelWidth -g pixelHeight src-tauri/icons/icon.icns` | PASS — 1024×1024 |
| `python3 -m json.tool src-tauri/tauri.linux.conf.json` + entry existence | PASS — valid JSON, 10 existing PNG entries, no `128x128@2x.png` |
| `git diff --check` | PASS — no whitespace errors |
| `rustfmt --check --edition 2024 src-tauri/src/tray.rs` | Added lines clean; only pre-existing formatting diffs elsewhere in the file (none introduced by this change; no global fmt run) |

## 5. Rust validation

Command (exit 0):

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-icon RUSTUP_AUTO_INSTALL=0 \
  cargo test --locked --offline --workspace --no-fail-fast
```

- Result: **37 test suites, 1791 passed, 0 failed, 52 ignored**, exit 0.
- Tray tests: `tray::native::tests::tray_icon_bytes_are_32px_rgba_and_the_template_differs` PASS; `tray::native::tests::tray_menu_labels_follow_the_ui_language` PASS.
- The full workspace count includes the new tray test (baseline was not re-run separately). Ignored tests are the pre-existing live/Pi/network-gated tests.

## 6. macOS real bundle / DMG verification (executed)

Build command (run from `src-tauri/`, exit 0 after `Finished release profile in 4m 36s`):

```text
CARGO_TARGET_DIR=/Volumes/work/anvil-target-icon RUSTUP_AUTO_INSTALL=0 \
  cargo tauri build --ci --bundles dmg \
  --config tauri.bundle.conf.json \
  --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

The `createUpdaterArtifacts:false` override is the existing local-build pattern (no updater signing key locally); it does not alter version/bundle/icon config.

- Output DMG: `/Volumes/work/anvil-target-icon/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg`, 93,236,650 bytes (88.92 MiB), sha256 `77ee3b0c985b117ad750cf5f0cf81fb514f6d9a44b633678f73e6bf41f8bb98d`.
- `hdiutil verify`: exit 0, checksum VALID.
- DMG mounted read-only (`hdiutil attach -nobrowse -readonly`); inspected `Anvil.app` inside; detached afterward. The Tauri DMG bundler removes `bundle/macos/Anvil.app` after packaging, so the DMG copy was the inspected bundle.
- `Anvil.app/Contents/Resources/icon.icns`: present, 1,269,762 bytes, sha256 `0d3d6a6d759ff10497364d23962e6a09d684e2837c38197efce6019037145e00` — equal to new `src-tauri/icons/icon.icns`.
- DMG volume root `.VolumeIcon.icns`: same sha256 `0d3d6a6d...` as the new ICNS.
- `Info.plist`: `CFBundleIconFile = icon.icns`, `CFBundleIdentifier = app.anvil.desktop`, `CFBundleShortVersionString = 0.1.53`, `LSMinimumSystemVersion = 10.15`, `NSHighResolutionCapable = true`.
- `iconutil -c iconset` on the bundled `icon.icns` decodes to 10 reps (`icon_16x16` … `icon_512x512@2x`), same hierarchy as repo ICNS.
- `codesign --verify --deep --strict --verbose=2 Anvil.app`: `valid on disk`, `satisfies its Designated Requirement`; ad-hoc signature, arm64 thin, hardened runtime flag, bundle id `app.anvil.desktop`.
- Binary embedded tray asset check (Python search on `Anvil.app/Contents/MacOS/anvil`, 39,209,232 bytes, sha256 `2f0aeca1cb2dab4788a94f12c502fd41aac008e45447710a63111b93ca32aa13`): new `tray-template-32.rgba` 4096-byte payload appears once (offset 23,247,641). `tray-32.rgba` also appears once (offset 23,202,540), explained by Tauri codegen embedding the first `.png` bundle icon (`icons/32x32.png`, whose decoded RGBA equals `tray-32.rgba`) as the default window icon on Unix; it is not the macOS tray selection.
- No app launch, GUI interaction, or screenshot capture was performed; the `.app` was not installed or copied to `/Applications`.

## 7. Explicitly NOT_RUN / limitations

- **macOS visual acceptance NOT_RUN**: no real Dock, Finder, Spotlight, Launchpad, or menu-bar light/dark screenshots were captured, and the app was not launched. This record proves asset identity, bundle inclusion, embedded template bytes, and code/build correctness only; it does not claim visual inspection of system-rendered icons.
- **macOS x64 NOT_RUN**: only arm64 macOS 15.4.1 was built/verified. DMG is ad-hoc signed and not notarized.
- **Windows NOT_RUN**: no Windows host build, MSI/NSIS installer, PE icon resource, Explorer/taskbar/Start menu/tray, shortcut icon, or 100/125/150/200% DPI verification. Static ICO frame/format checks passed only.
- **Linux NOT_RUN**: no `.deb`/AppImage/RPM build or install, no `.desktop`/hicolor unpack verification, no GNOME/KDE app grid, taskbar, or AppIndicator tray verification. `tauri.linux.conf.json` and bundler mapping were checked statically against local bundler source only.
- **Visual/system cache checks NOT_RUN** on all platforms (upgrade-over-old install, icon cache refresh, deep/light system themes).
- Frontend untouched, so frontend tests were not rerun; existing `frontend/dist` was used for the macOS build.
- The local `vendor/onnxruntime/lib/libonnxruntime.dylib` placeholder was already 0 bytes in this worktree and was included as-is by the existing bundle config; it was not changed and the DMG was used only for icon/bundle checks.

## 8. Integration branch verification and final DMG (coordinator)

- Cherry-picked `3c9bb87` as `ea63d50` on `integration/pi-superbot-candidate` (base `b2f867c`).
- Rust workspace full run: `CARGO_TARGET_DIR=/Volumes/work/anvil-target-integration RUSTUP_AUTO_INSTALL=0 cargo test --locked --offline --workspace --no-fail-fast` → exit 0, **1791 passed / 0 failed / 52 ignored** (`/tmp/icon-rust.log`); `git diff --check` clean.
- Rebuilt from the integration worktree with the existing workflow:
  - `/Volumes/work/anvil-target-integration/release/bundle/dmg/Anvil_0.1.53_aarch64.dmg` (97.82 MiB), SHA-256 `c29bd85bbc6c18a5b1e99b3b67b81cfd8fbbe25ac00db09e7e2c645a43d99a5f`.
  - `hdiutil verify` VALID; `codesign --verify --deep --strict` valid on disk / satisfies Designated Requirement (ad-hoc, arm64, not notarized); bundle id `app.anvil.desktop`, version `0.1.53`, `CFBundleIconFile=icon.icns`, minimum macOS `10.15`.
  - DMG `Anvil.app/Contents/Resources/icon.icns` and `.VolumeIcon.icns` both SHA-256 `0d3d6a6d759ff10497364d23962e6a09d684e2837c38197efce6019037145e00` = new `src-tauri/icons/icon.icns`; `iconutil` decodes 10 representations; `sips` reports 1024×1024; bundled Pi 1.11.0 / Node v24.16.0.
  - Visually inspected new icon artwork (`src-tauri/icons/256x256.png`): dark blue rounded plate, white Anvil robot/A mark, orange spark/credential triangle; transparent corners.
- Platform real-machine verification status unchanged: macOS arm64 bundle verified; Dock/Finder/Launchpad/menu-bar visual screenshots and Windows/Linux real installers remain NOT_RUN (only static asset/config validation on this macOS host).
