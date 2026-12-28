//! Names for saved files. Nothing here ever replaces a file.

use crate::MediaError;
use std::fs::{self, File};
use std::io::ErrorKind;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// `clip.mov` becomes `clip-saycut.mp4` in the same folder.
pub fn beside(input: &Path, extension: &str) -> PathBuf {
    let mut name = input.file_stem().unwrap_or_default().to_os_string();
    name.push("-saycut.");
    name.push(extension);
    input.with_file_name(name)
}

/// Others may read and write the file while it is ours (FFmpeg does), but not delete or replace it.
#[cfg(windows)]
const SHARE_READ_WRITE: u32 = 1 | 2;

/// A new, empty file that is ours. It deletes itself unless the export finishes.
pub(crate) struct Partial {
    path: PathBuf,
    /// Kept open so that the name keeps meaning this file until the export is over.
    claim: Option<File>,
    finished: bool,
}

impl Partial {
    /// Claims `path`, or the first free `name-2`, `name-3` and so on. Creating the file is what claims it,
    /// so two exports at once can't pick the same name.
    pub fn claim(path: &Path) -> Result<Self, MediaError> {
        // `notes:x.mp4` would be a hidden stream inside a file called `notes`.
        if path
            .file_name()
            .is_none_or(|name| name.to_string_lossy().contains(':'))
        {
            return Err(MediaError::CantWrite("that isn't a file name".into()));
        }
        let stem = path.file_stem().unwrap_or_default().to_os_string();
        for number in 1.. {
            let mut name = stem.clone();
            if number > 1 {
                name.push(format!("-{number}"));
            }
            if let Some(extension) = path.extension() {
                name.push(".");
                name.push(extension);
            }
            let path = path.with_file_name(name);
            // A link to a file that isn't there yet would make Windows create it wherever the link points.
            if fs::symlink_metadata(&path).is_ok() {
                continue;
            }
            let mut options = File::options();
            options.write(true).create_new(true);
            #[cfg(windows)]
            options.share_mode(SHARE_READ_WRITE);
            match options.open(&path) {
                Ok(claim) => {
                    return Ok(Self {
                        path,
                        claim: Some(claim),
                        finished: false,
                    });
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(MediaError::CantWrite(reason(error.kind()).into())),
            }
        }
        Err(MediaError::CantWrite("every name is taken".into()))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn bytes(&self) -> u64 {
        fs::metadata(&self.path).map_or(0, |m| m.len())
    }

    pub fn finish(mut self) -> PathBuf {
        self.finished = true;
        std::mem::take(&mut self.path)
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        self.claim = None;
        if !self.finished {
            // Nothing more can be done if this fails, and the export has already reported why it stopped.
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn reason(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::NotFound => "that folder isn't there",
        ErrorKind::PermissionDenied => "that folder doesn't allow it",
        ErrorKind::StorageFull => "the disk is full",
        _ => "the disk refused",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_link_to_nowhere_is_a_taken_name() {
        let folder = std::env::temp_dir().join(format!("saycut-link-{}", std::process::id()));
        fs::create_dir_all(folder.join("elsewhere")).unwrap();
        let target = folder.join("elsewhere/made.mp4");
        // Needs administrator rights or developer mode.
        if std::os::windows::fs::symlink_file(&target, folder.join("a.mp4")).is_ok() {
            let claimed = Partial::claim(&folder.join("a.mp4")).unwrap();
            assert_eq!(claimed.path(), folder.join("a-2.mp4"));
            assert!(!target.exists());
        } else {
            println!("skipped: this account can't make links");
        }
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn names_are_numbered_and_unfinished_files_disappear() {
        let folder = std::env::temp_dir().join(format!("saycut-names-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let wanted = beside(&folder.join("a.b.mov"), "mp4");
        assert_eq!(wanted.file_name().unwrap(), "a.b-saycut.mp4");
        let first = Partial::claim(&wanted).unwrap().finish();
        fs::write(&first, "mine").unwrap();
        let second = Partial::claim(&wanted).unwrap();
        let path = second.path().to_path_buf();
        assert_eq!(path.file_name().unwrap(), "a.b-saycut-2.mp4");
        assert!(
            fs::remove_file(&path).is_err(),
            "nobody else can take the name"
        );
        drop(second);
        assert!(!path.exists());
        assert!(Partial::claim(&folder.join("a.b-saycut.mp4:x.mp4")).is_err());
        assert_eq!(fs::read_to_string(&first).unwrap(), "mine");
        fs::remove_dir_all(&folder).unwrap();
    }
}
