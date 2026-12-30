//! Where everything of clauth lies.

use std::{
    io,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use super::files;

/// The longest path that every system takes as the address of a socket, with a little room.
#[cfg(unix)]
const LONGEST_SOCKET: usize = 100;

/// The folder of the person who runs this process.
pub fn home_of_user() -> io::Result<PathBuf> {
    std::env::home_dir()
        .filter(|home| home.is_absolute())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "cannot determine home directory"))
}

/// The folder in which clauth keeps everything, and the places in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    root: PathBuf,
}

impl Home {
    /// The one of the person who runs this process: `~/.clauth`.
    pub fn of_user() -> io::Result<Self> {
        Ok(Self::at(home_of_user()?.join(".clauth")))
    }

    /// One at this place.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Says which layout the folder has and which clauth wrote it.
    pub fn version(&self) -> PathBuf {
        self.root.join("version")
    }

    pub fn config(&self) -> PathBuf {
        self.root.join("config")
    }

    pub fn profiles_toml(&self) -> PathBuf {
        self.config().join("profiles.toml")
    }

    pub fn settings_toml(&self) -> PathBuf {
        self.config().join("settings.toml")
    }

    pub fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    /// Whoever holds this file is the engine.
    pub fn lock(&self) -> PathBuf {
        self.state().join("engine.lock")
    }

    /// Says who holds the lock. It decides nothing.
    pub fn engine_json(&self) -> PathBuf {
        self.state().join("engine.json")
    }

    pub fn database(&self) -> PathBuf {
        self.state().join("clauth.redb")
    }

    /// Where a status line leaves its reading when no engine takes it.
    pub fn readings(&self) -> PathBuf {
        self.state().join("readings")
    }

    /// The file for the reading of a session, `None` for an id that is no plain name: it comes from
    /// outside and must not lead anywhere else.
    pub fn reading_of(&self, session: &str) -> Option<PathBuf> {
        let plain = (1..=128).contains(&session.len())
            && !session.starts_with('.')
            && session
                .bytes()
                .all(|sign| sign.is_ascii_alphanumeric() || b"-_.".contains(&sign));
        plain.then(|| self.readings().join(format!("{session}.json")))
    }

    pub fn log(&self) -> PathBuf {
        self.root.join("log")
    }

    /// Makes the folder for the user alone, and closes one that others can open.
    pub(crate) fn make(&self) -> io::Result<()> {
        files::make_folder(&self.root)?;
        #[cfg(unix)]
        files::close_to_others(&self.root)?;
        Ok(())
    }

    /// The first signs of a digest of the path, for a name outside the folder that belongs to it.
    fn digest(&self) -> String {
        let bytes = self.root.as_os_str().as_encoded_bytes();
        hex::encode(Sha256::digest(bytes))
            .chars()
            .take(16)
            .collect()
    }

    /// The address of the local socket.
    #[cfg(unix)]
    pub fn socket(&self) -> io::Result<PathBuf> {
        let usual = self.root.join("clauth.sock");
        if usual.as_os_str().len() <= LONGEST_SOCKET {
            return Ok(usual);
        }
        let variable = if cfg!(target_os = "macos") {
            "TMPDIR"
        } else {
            "XDG_RUNTIME_DIR"
        };
        std::env::var_os(variable)
            .map(PathBuf::from)
            .filter(|folder| folder.is_absolute())
            .map(|folder| {
                folder
                    .join("clauth")
                    .join(format!("{}.sock", self.digest()))
            })
            .filter(|other| other.as_os_str().len() <= LONGEST_SOCKET)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidFilename,
                    // PLACEHOLDER(copy)
                    format!(
                        "{} is too long for a socket and {variable} names no folder for it",
                        usual.display()
                    ),
                )
            })
    }

    /// The address of the local socket.
    #[cfg(windows)]
    pub fn socket(&self) -> io::Result<PathBuf> {
        Ok(PathBuf::from(format!(r"\\.\pipe\clauth-{}", self.digest())))
    }
}

/// A home of a test's own, gone when the test is over.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct TempHome(Home);

#[cfg(test)]
impl TempHome {
    pub(crate) fn new() -> Self {
        let folder = std::env::temp_dir().join(format!("cl{}", super::random_hex(5)));
        let home = Home::at(folder.join(".clauth"));
        home.make()
            .expect("the system's folder for that can be written");
        Self(home)
    }

    pub(crate) fn home(&self) -> &Home {
        &self.0
    }

    /// The folder above, where a person's own files would be.
    pub(crate) fn user(&self) -> &Path {
        self.0
            .root()
            .parent()
            .expect("it lies in a folder of its own")
    }
}

#[cfg(test)]
impl Drop for TempHome {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(self.user()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Protects the disk: the id of a session comes from outside and becomes the name of a file.
    #[test]
    fn a_session_id_that_is_a_path_names_no_file() {
        let home = Home::at("/h");
        for id in [
            "", ".", "..", "../x", "a/b", "/etc/x", "a\\b", "c:x", ".hidden", "a\0b", "a\nb", "é",
        ] {
            assert_eq!(home.reading_of(id), None, "{id:?}");
        }
        assert_eq!(home.reading_of(&"a".repeat(129)), None);
        for id in ["0b7c2f4e-1d2a-4c3b-9e5f-6a7b8c9d0e1f", "a..b", "x_1"] {
            let file = home.readings().join(format!("{id}.json"));
            assert_eq!(home.reading_of(id), Some(file));
        }
    }
}
