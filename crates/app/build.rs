//! Gives the program its icon and name on Windows, and keeps big libraries out of its start.

/// Loaded by Windows when they are first used: FFmpeg with the first video, the model's after the window.
const LATER: [&str; 9] = [
    "avcodec-63.dll",
    "avfilter-12.dll",
    "avformat-63.dll",
    "avutil-61.dll",
    "swresample-7.dll",
    "swscale-10.dll",
    "llama.dll",
    "ggml.dll",
    "ggml-base.dll",
];

fn main() {
    println!("cargo:rerun-if-changed=../../assets/saycut.ico");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc");
    let later: &[&str] = if msvc { &LATER } else { &[] };
    if msvc {
        println!("cargo:rustc-link-lib=delayimp");
    }
    for library in later {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{library}");
    }
    // The program checks that they are there before it needs them.
    println!("cargo:rustc-env=SAYCUT_LIBRARIES={}", later.join(";"));
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("../../assets/saycut.ico")
        .set("ProductName", "Saycut")
        .set("FileDescription", "Saycut");
    if let Err(error) = resource.compile() {
        println!("cargo:warning=the program has no icon: {error}");
    }
}
