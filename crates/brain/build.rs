//! Puts the llama.cpp DLLs next to the built programs, which is also how they ship.

use std::error::Error;
use std::path::PathBuf;
use std::{env, fs};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=DEP_LLAMA_BACKENDS_DIR");
    let backends = PathBuf::from(env::var("DEP_LLAMA_BACKENDS_DIR")?);
    let libraries = backends.with_file_name("bin");
    // OUT_DIR is target/<profile>/build/<crate>/out. Tests run from target/<profile>/deps.
    let out = PathBuf::from(env::var("OUT_DIR")?);
    let programs = out.ancestors().nth(3).ok_or("unexpected OUT_DIR")?;
    for folder in [backends, libraries] {
        for file in fs::read_dir(folder)? {
            let file = file?.path();
            if file.extension().is_some_and(|e| e == "dll") {
                let name = file.file_name().ok_or("a DLL without a name")?;
                fs::copy(&file, programs.join(name))?;
                fs::copy(&file, programs.join("deps").join(name))?;
            }
        }
    }
    Ok(())
}
