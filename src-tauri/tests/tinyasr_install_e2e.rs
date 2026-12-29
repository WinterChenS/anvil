//! Real-network install check for one TinyASR pack and the shared assets.
//!
//! Ignored by default: it downloads ~44 MB from Hugging Face. Run with:
//! `cargo test --locked -p anvil --test tinyasr_install_e2e -- --ignored --nocapture`

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use anvil::meetings::tinyasr_model::{pack_spec, TinyAsrStore};

#[test]
#[ignore = "downloads a real TinyASR pack from Hugging Face"]
fn a_real_pack_downloads_verifies_and_serves_the_runtime_path() {
    let root = std::env::temp_dir().join(format!(
        "anvil-tinyasr-install-{}-{}",
        std::process::id(),
        anvil::meetings::model::new_id()
    ));
    std::fs::create_dir_all(&root).expect("root");
    let spec = pack_spec("tinyasr-zh").expect("zh spec");
    let store = TinyAsrStore::new(&root, spec);
    let cancel = AtomicBool::new(false);
    let mut last = 0_u64;
    let mut progress = 0_u32;
    store
        .install(&cancel, |done, _total| {
            if done > last {
                last = done;
                progress += 1;
            }
        })
        .expect("install");
    assert!(progress > 0);
    store.verify().expect("verify");
    let status = store.status();
    assert!(status.installed);
    assert_eq!(status.engine, "tinyasr");
    assert!(store.resolved().is_some());
    let manifest = PathBuf::from(store.manifest_path());
    assert!(manifest.is_file());
    println!("tinyasr install: {} bytes on disk", status.bytes_on_disk);
    std::fs::remove_dir_all(&root).ok();
}
