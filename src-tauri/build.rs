//! Tauri build script.
//!
//! R0-RS02 does not embed `frontend/dist` at compile time: like the retired Go
//! host (`application.AssetFileServerFS`), the desktop host serves the built
//! React bundle from disk at runtime, so `cargo test`/`cargo build` work in a
//! clean checkout before the frontend is built. `build.frontendDist` in
//! `tauri.conf.json` stays the canonical location description.
fn main() {
    // whisper.cpp 的 ggml 后端在 Windows 上读注册表探测 CPU。whisper-rs-sys
    // 的构建脚本不替 windows-gnu 链 advapi32；而 GNU ld 不会回头重扫放在
    // rlib 之前的库，所以 gnu 下必须用 link-arg 追加到命令末尾。
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_env == "gnu" {
            println!("cargo:rustc-link-arg=-ladvapi32");
        } else {
            println!("cargo:rustc-link-lib=dylib=advapi32");
        }
    }

    #[cfg(windows)]
    {
        // `tauri-build` embeds the Common Controls v6 manifest into binaries
        // only, so unit-test executables die before their first test with
        // 0xc0000139. Let Tauri build its VERSION/icon resource without a
        // manifest, then link a manifest-only resource into every target.
        // Two separate .rc stems keep MSVC from seeing duplicate resources.
        let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("windows-app-manifest.xml")
            .display()
            .to_string()
            .replace('\\', "/");
        let rc = std::path::PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"))
            .join("manifest_for_all.rc");
        std::fs::write(&rc, format!("1 24 \"{manifest}\"\n")).expect("write manifest rc");

        embed_resource::compile_for_everything(&rc, embed_resource::NONE)
            .manifest_required()
            .unwrap();

        let attributes = tauri_build::Attributes::new().windows_attributes(
            tauri_build::WindowsAttributes::new_without_app_manifest(),
        );
        if let Err(error) = tauri_build::try_build(attributes) {
            println!("{error:#}");
            std::process::exit(1);
        }
    }

    #[cfg(not(windows))]
    tauri_build::build();
}
