//! Link-time settings for the `veyra` binary.

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    // macOS must keep the window on the main thread, so the engine cannot
    // move to a big-stack thread there; raise the main thread's stack to
    // 64 MB (the system's hard limit) at link time instead.
    if target_os == "macos" {
        println!("cargo:rustc-link-arg-bins=-Wl,-stack_size,0x4000000");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
