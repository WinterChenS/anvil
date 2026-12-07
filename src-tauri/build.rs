//! Tauri build script.
//!
//! R0-RS02 does not embed `frontend/dist` at compile time: like the retired Go
//! host (`application.AssetFileServerFS`), the desktop host serves the built
//! React bundle from disk at runtime, so `cargo test`/`cargo build` work in a
//! clean checkout before the frontend is built. `build.frontendDist` in
//! `tauri.conf.json` stays the canonical location description.
fn main() {
    #[cfg(windows)]
    {
        // `tauri-build` embeds the Common Controls v6 manifest into binaries
        // only. Link the same manifest into every target: without it a unit
        // test binary dies before its first test with 0xc0000139.
        //
        // Use a raw .rc with just the manifest. `WindowsResource::new()` would
        // also emit VERSION data from `CARGO_PKG_VERSION` (0.1.0), which
        // collides with the 0.1.x VERSION resource from `tauri-build` and
        // breaks the MSVC linker with CVT1100.
        let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("windows-app-manifest.xml")
            .display()
            .to_string()
            .replace('\\', "/");
        // `set_resource_file` takes the raw .rc text (despite its name).
        let rc = format!("1 24 \"{manifest}\"\n");

        let mut resource = tauri_winres::WindowsResource::new();
        resource.set_resource_file(&rc);
        resource
            .compile_for_everything()
            .expect("embed the Windows app manifest into all targets");
    }

    tauri_build::build();
}
