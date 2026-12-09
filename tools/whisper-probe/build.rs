// whisper.cpp 的 ggml 后端在 Windows 上读取注册表探测 CPU，但 whisper-rs-sys
// 的 build.rs 只在 MSVC 假设下工作，不会替 windows-gnu 链 advapi32。这里补上，
// 否则链接期报 `__imp_RegOpenKeyExA` 未定义。
//
// 必须用 rustc-link-arg：cargo:rustc-link-lib 会把库放在 rlib 之前，GNU ld
// 不会回头重扫，仍会缺符号。
fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        println!("cargo:rustc-link-arg=-ladvapi32");
    }
}
