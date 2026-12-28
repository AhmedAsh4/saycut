//! Puts the FFmpeg DLLs next to the built programs, which is also how they ship.

use std::error::Error;
use std::path::PathBuf;
use std::{env, fs};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=FFMPEG_DIR");
    let libraries = PathBuf::from(env::var("FFMPEG_DIR")?).join("bin");
    // OUT_DIR is target/<profile>/build/<crate>/out. Tests run from target/<profile>/deps.
    let out = PathBuf::from(env::var("OUT_DIR")?);
    let programs = out.ancestors().nth(3).ok_or("unexpected OUT_DIR")?;
    for file in fs::read_dir(libraries)? {
        let file = file?.path();
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("a file without a name")?;
        if name.ends_with(".dll") && !name.starts_with("avdevice") {
            fs::copy(&file, programs.join(name))?;
            fs::copy(&file, programs.join("deps").join(name))?;
        }
    }
    Ok(())
}
