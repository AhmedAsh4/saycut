//! The folders an agent may use. Every path it sends is checked here before anything opens it.

use saycut_media::beside;
use std::fs::{canonicalize, read_link, symlink_metadata};
use std::path::{Component, Path, PathBuf, Prefix};

/// A folder as the client writes it, and as it really is once links are followed.
#[derive(Debug, Clone)]
struct Folder {
    given: PathBuf,
    real: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Folders(Vec<Folder>);

/// More links in a row than this is a loop.
const MOST_LINKS: u32 = 16;

impl Folders {
    /// Fails on the first one that isn't a folder on this computer.
    pub fn new(paths: impl IntoIterator<Item = PathBuf>) -> Result<Self, String> {
        let open = |path: PathBuf| {
            let real = local(&path)
                .and_then(|given| Some((canonicalize(&given).ok()?, given)))
                .and_then(|(real, given)| {
                    Some(Folder {
                        real: local(&real)?,
                        given,
                    })
                })
                .filter(|folder| folder.real.is_dir());
            real.ok_or_else(|| format!("{} isn't a folder on this computer.", path.display()))
        };
        paths
            .into_iter()
            .map(open)
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// A video to read.
    pub fn input(&self, text: &str) -> Result<PathBuf, String> {
        self.find(Path::new(text)).ok_or_else(|| self.refusal(text))
    }

    /// Where to save: a new name in a folder that exists, or such a folder itself. The file is created later,
    /// under another name if this one is taken.
    pub fn output(&self, text: &str, input: &Path) -> Result<PathBuf, String> {
        let wanted = Path::new(text);
        if let Some(folder) = self.find(wanted).filter(|p| p.is_dir()) {
            let name = beside(input, "mp4");
            return Ok(folder.join(name.file_name().unwrap_or_default()));
        }
        // `a/..` has no file name, so nothing is left to climb out with after this.
        let (Some(name), Some(parent)) = (wanted.file_name(), wanted.parent()) else {
            return Err(self.refusal(text));
        };
        if name.to_string_lossy().contains(':') {
            return Err(self.refusal(text));
        }
        // Checked with an ending like the one it will get: older Windows takes `CON.mp4` for the console.
        let saved = |folder: PathBuf| {
            self.inside(&folder.join(name).with_extension("mp4"))
                .map(|_| folder.join(name))
        };
        let folder = self.find(parent).filter(|p| p.is_dir());
        folder.and_then(saved).ok_or_else(|| self.refusal(text))
    }

    /// The real path, if it exists inside one of the folders. Relative paths start at the first folder.
    ///
    /// Only looking at a path can already do harm: one that leads to another computer makes Windows sign in
    /// there. So nothing is looked at until its text is known to be inside, and links are followed by hand.
    fn find(&self, path: &Path) -> Option<PathBuf> {
        let mut path = self.0.first()?.real.join(path);
        for _ in 0..MOST_LINKS {
            match follow(&self.inside(&path)?)? {
                Step::Link(to) => path = to,
                // Short names such as `HOLIDA~1.MP4` become the real ones here.
                Step::End(end) => return self.inside(&canonicalize(end).ok()?),
            }
        }
        None
    }

    /// The same path written from the folder's real place, judged by its text alone.
    fn inside(&self, path: &Path) -> Option<PathBuf> {
        let path = local(path)?;
        let rest = |folder: &PathBuf| {
            let mut parts = path.components();
            // Windows doesn't care about capitals.
            let same = |a: Component<'_>, b: Component<'_>| {
                a.as_os_str().to_string_lossy().to_lowercase()
                    == b.as_os_str().to_string_lossy().to_lowercase()
            };
            folder
                .components()
                .all(|part| parts.next().is_some_and(|p| same(p, part)))
                .then(|| parts.as_path().to_path_buf())
        };
        self.0
            .iter()
            .find_map(|f| Some(f.real.join(rest(&f.real).or_else(|| rest(&f.given))?)))
    }

    /// The same words whether a file is missing or out of bounds, so nobody can use this to look around.
    fn refusal(&self, text: &str) -> String {
        let folders: Vec<String> = self.0.iter().map(|f| shown(&f.given)).collect();
        format!(
            "Can't use {text:?}. It has to exist inside {}.",
            folders.join(" or ")
        )
    }
}

enum Step {
    Link(PathBuf),
    End(PathBuf),
}

/// Goes down a path until the first link, which it reads but doesn't enter.
fn follow(path: &Path) -> Option<Step> {
    let mut parts = path.components();
    let mut at = PathBuf::new();
    while let Some(part) = parts.next() {
        let above = at.clone();
        at.push(part);
        if matches!(part, Component::Normal(_)) && symlink_metadata(&at).ok()?.is_symlink() {
            let to = above.join(read_link(&at).ok()?);
            return Some(Step::Link(to.join(parts.as_path())));
        }
    }
    Some(Step::End(at))
}

/// The path with `.` and `..` worked out, without looking at the disk. `None` unless it is on a disk of this
/// computer.
fn local(path: &Path) -> Option<PathBuf> {
    let path = std::path::absolute(PathBuf::from(shown(path))).ok()?;
    let mut parts = path.components();
    let on_disk = match parts.next()? {
        Component::Prefix(prefix) => matches!(prefix.kind(), Prefix::Disk(_)),
        _ => cfg!(not(windows)),
    };
    // `video.mp4:hidden` is a second stream inside a file.
    let plain = |part: Component<'_>| match part {
        Component::Normal(name) => cfg!(not(windows)) || !name.to_string_lossy().contains(':'),
        Component::RootDir => true,
        _ => false,
    };
    (on_disk && parts.all(plain)).then_some(path)
}

/// Without the `\\?\` that Windows puts before real paths.
pub fn shown(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\\?\") {
        Some(plain) if plain.as_bytes().get(1) == Some(&b':') => plain.into(),
        _ => text,
    }
}

/// `file:///C:/My%20videos` as a path. Anything on another computer is left out.
pub fn from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    let path = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    if !path.starts_with('/') || path.starts_with("//") {
        return None;
    }
    let has_drive = path.as_bytes().get(2) == Some(&b':');
    Some(PathBuf::from(if has_drive { &path[1..] } else { &*path }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Place(PathBuf);

    impl Place {
        /// `videos` is shared, `private` isn't, and `videos-old` only looks like it is.
        fn new(name: &str) -> Self {
            // Windows may name it the old short way, and only the long one is the same everywhere.
            let temp = canonicalize(std::env::temp_dir()).unwrap();
            let temp = PathBuf::from(super::shown(&temp));
            let root = temp.join(format!("saycut-{name}-{}", std::process::id()));
            for folder in ["videos/مقاطع 🎬", "private", "videos-old"] {
                fs::create_dir_all(root.join(folder)).unwrap();
            }
            for file in [
                "videos/a.mp4",
                "videos/مقاطع 🎬/ب.mp4",
                "private/b.mp4",
                "videos-old/c.mp4",
            ] {
                fs::write(root.join(file), "x").unwrap();
            }
            Self(root)
        }

        fn shared(&self) -> Folders {
            Folders::new([self.0.join("videos")]).unwrap()
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn files_inside_are_found_however_they_are_written() {
        let place = Place::new("inside");
        let folders = place.shared();
        let whole = place.0.join("videos/a.mp4");
        for text in [
            "a.mp4",
            "./a.mp4",
            "مقاطع 🎬/../a.mp4",
            whole.to_str().unwrap(),
        ] {
            let found = folders.input(text).unwrap();
            assert_eq!(
                shown(&found),
                shown(&canonicalize(&whole).unwrap()),
                "{text}"
            );
        }
        assert!(folders.input("مقاطع 🎬/ب.mp4").is_ok());
        let shouted = whole.to_str().unwrap().to_uppercase();
        assert!(folders.input(&shouted).is_ok());
    }

    #[test]
    fn nothing_outside_can_be_reached() {
        let place = Place::new("outside");
        let folders = place.shared();
        let private = place.0.join("private/b.mp4");
        let old = place.0.join("videos-old/c.mp4");
        let verbatim = format!(r"\\?\{}", private.display());
        for text in [
            "",
            "missing.mp4",
            "../private/b.mp4",
            r"..\private\b.mp4",
            "a.mp4:hidden",
            "a.mp4::$DATA",
            "a\0.mp4",
            private.to_str().unwrap(),
            old.to_str().unwrap(),
            &verbatim,
            r"\\localhost\c$\Windows\win.ini",
            "//localhost/c$/Windows/win.ini",
            r"\/localhost\c$\Windows\win.ini",
            r"\\?\UNC\localhost\c$\Windows\win.ini",
            r"\??\UNC\localhost\c$\Windows\win.ini",
            r"\\.\C:\Windows\win.ini",
            r"\\.\pipe\x",
            r"\Windows\win.ini",
            "C:",
            "NUL",
        ] {
            // The folder itself is no video, and probing says so.
            let got = folders.input(text).ok().filter(|p| p.is_file());
            assert_eq!(got, None, "{text}");
            let to = folders.output(text, Path::new("a.mp4"));
            if let Ok(to) = to {
                assert!(to.starts_with(&folders.0[0].real), "{text} saved at {to:?}");
            }
        }
        for text in [
            private.to_str().unwrap(),
            "../x.mp4",
            r"\\localhost\c$\x.mp4",
            "new/x.mp4",
            "x.mp4:y.mp4",
            "..",
        ] {
            assert!(folders.output(text, Path::new("a.mp4")).is_err(), "{text}");
        }
        let missing = folders.input("../private/none.mp4").unwrap_err();
        let there = folders.input("../private/b.mp4").unwrap_err();
        assert_eq!(missing.replace("none", "b"), there);
    }

    #[test]
    fn saving_goes_to_a_new_name_or_a_folder() {
        let place = Place::new("saving");
        let folders = place.shared();
        let input = folders.input("a.mp4").unwrap();
        let to = |text: &str| shown(&folders.output(text, &input).unwrap()).replace('\\', "/");
        assert!(to("new.mp4").ends_with("/videos/new.mp4"));
        assert!(to("مقاطع 🎬").ends_with("/videos/مقاطع 🎬/a-saycut.mp4"));
    }

    #[cfg(windows)]
    #[test]
    fn links_are_followed_before_checking() {
        let place = Place::new("links");
        let folders = place.shared();
        let link = |name: &str, to: &str| {
            let made = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(place.0.join("videos").join(name))
                .arg(place.0.join(to))
                .output()
                .unwrap();
            assert!(made.status.success());
        };
        // A folder shared through a link can be named either way.
        link(r"..\shared", "videos");
        let shared = Folders::new([place.0.join("shared")]).unwrap();
        for text in ["shared/a.mp4", "videos/a.mp4"] {
            let found = shared.input(place.0.join(text).to_str().unwrap());
            assert_eq!(found.ok(), folders.input("a.mp4").ok(), "{text}");
        }
        link("out", "private");
        link("loop", r"videos\loop");
        link("in", r"videos\مقاطع 🎬");
        assert!(folders.input("out/b.mp4").is_err());
        assert!(folders.output("out/new.mp4", Path::new("a.mp4")).is_err());
        // Not followed: this would be a new file beside the link.
        let beside = folders.output("out", Path::new("a.mp4")).unwrap();
        assert_eq!(beside, folders.0[0].real.join("out"));
        assert!(folders.input("in/ب.mp4").is_ok());
        assert!(folders.input("loop/a.mp4").is_err());
    }

    /// Asking `inside` alone proves that the answer comes from the text, before anything is looked at.
    #[cfg(windows)]
    #[test]
    fn other_places_are_refused_without_looking() {
        let place = Place::new("text");
        let folders = place.shared();
        for text in [
            r"Z:\x.mp4",
            r"\\server\share\x.mp4",
            "//server/share/x.mp4",
            r"\\?\UNC\server\share\x.mp4",
            r"\\.\C:\x.mp4",
            r"C:\Windows\NUL",
            "NUL",
            place.0.join("videos-old/c.mp4").to_str().unwrap(),
            place.0.join("videos/../private/b.mp4").to_str().unwrap(),
        ] {
            assert_eq!(folders.inside(Path::new(text)), None, "{text}");
        }
        assert!(folders.inside(&place.0.join("videos/none.mp4")).is_some());
    }

    #[test]
    fn shared_folders_must_be_real_local_ones() {
        for path in [r"\\localhost\c$", "relative", "Z:/nothing/here"] {
            assert!(Folders::new([PathBuf::from(path)]).is_err(), "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn reads_the_ways_clients_write_folders() {
        for (uri, path) in [
            ("file:///C:/My%20videos", Some("C:/My videos")),
            ("file:///c%3A/x", Some("c:/x")),
            ("file://localhost/C:/x", Some("C:/x")),
            ("file:///C:/%D9%85", Some("C:/م")),
            ("file://server/share", None),
            ("file:////server/share", None),
            ("https://example.com/x", None),
        ] {
            assert_eq!(from_uri(uri), path.map(PathBuf::from), "{uri}");
        }
    }
}
