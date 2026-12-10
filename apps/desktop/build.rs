fn main() {
    // cpal (and our process-tap code) reference CoreAudio symbols that only
    // exist from macOS 14.2 (AudioHardwareCreateProcessTap, ...). A strong
    // import makes dyld refuse to launch the app on macOS 13–14.1, below our
    // minimumSystemVersion; weak-linking CoreAudio turns them into null
    // imports there, and the code only calls them on 14.2+.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,CoreAudio");
    }
    tauri_build::build()
}
