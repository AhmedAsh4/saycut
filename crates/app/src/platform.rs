//! The few things that depend on the operating system.

use std::path::{Path, PathBuf};

/// Opens the folder with the file selected.
#[cfg(windows)]
pub fn reveal(path: &Path) {
    use std::ffi::OsString;
    use std::os::windows::process::CommandExt;
    // Explorer has its own idea of quoting. A file name can't contain a quote, so this is safe.
    let mut select = OsString::from("/select,\"");
    // It also doesn't know which folder this program was started in.
    select.push(std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()));
    select.push("\"");
    let explorer = windows_folder().join("explorer.exe");
    std::thread::spawn(move || std::process::Command::new(explorer).raw_arg(select).spawn());
}

#[cfg(windows)]
fn windows_folder() -> PathBuf {
    std::env::var_os("WINDIR").map_or_else(|| PathBuf::from("C:\\Windows"), PathBuf::from)
}

/// The first of the libraries loaded on first use that isn't next to the program. Windows ends a program that
/// calls into a missing one, so this is asked before anything else.
pub fn missing_library() -> Option<String> {
    let program = std::env::current_exe().ok()?;
    let mut libraries = env!("SAYCUT_LIBRARIES").split_terminator(';');
    libraries
        .find(|library| !program.with_file_name(library).is_file())
        .map(String::from)
}

/// Fonts that come with the system, for writing Inter doesn't have. Only the ones this text needs.
#[cfg(windows)]
pub fn fonts_for(text: &str) -> Vec<PathBuf> {
    let file = |c: char| match c as u32 {
        0..=0x24f | 0x2010..=0x205e => None,
        0x0e00..=0x0eff => Some("LeelawUI.ttf"),
        0x0900..=0x0dff => Some("Nirmala.ttc"),
        0x1100..=0x11ff | 0xac00..=0xd7af => Some("malgun.ttf"),
        0x2600..=0x27bf | 0xfe0f | 0x1f000..=0x1ffff => Some("seguiemj.ttf"),
        0x2e80..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xffef => Some("msyh.ttc"),
        _ => Some("segoeui.ttf"),
    };
    let mut files: Vec<&str> = text.chars().filter_map(file).collect();
    files.sort_unstable();
    files.dedup();
    let folder = windows_folder().join("Fonts");
    files.into_iter().map(|name| folder.join(name)).collect()
}

#[cfg(not(windows))]
pub fn reveal(_: &Path) {}

#[cfg(not(windows))]
pub fn fonts_for(_: &str) -> Vec<PathBuf> {
    Vec::new()
}
