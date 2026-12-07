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
        let mut resource = tauri_winres::WindowsResource::new();
        resource.set_manifest(include_str!("windows-app-manifest.xml"));
        resource
            .compile_for_everything()
            .expect("embed the Windows app manifest into all targets");
    }

    tauri_build::build();
}
