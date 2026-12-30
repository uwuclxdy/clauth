//! The lock whose holder is the engine.

use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    path::Path,
};

use super::{files, seam};

/// The lock file, held. Dropping it, or the end of the process, lets go.
#[derive(Debug)]
pub struct EngineLock {
    // Dropped in this order, so the time that is written down ends before the lock does.
    _times: seam::Held,
    /// Never handed to a child: std opens every file so that it closes in one.
    _held: File,
}

impl EngineLock {
    /// Takes the lock, `None` when somebody else holds it. An error of the call itself, as on a file
    /// system without locks, is an error and never "somebody".
    pub fn try_take(path: &Path) -> io::Result<Option<Self>> {
        // A file that somebody put in the place of the one that was locked is another lock: two
        // processes would hold "the" lock. So the file at the path has to be the locked one.
        for _ in 0..8 {
            let file = open(path)?;
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(error)) => return Err(error),
            }
            if stands_at(&file, path)? {
                return Ok(Some(Self {
                    _times: seam::Held::since_now(),
                    _held: file,
                }));
            }
        }
        Err(io::Error::other("the lock file is replaced all the time"))
    }
}

/// The lock of one login, held. It is no child's either, and ends with the process.
#[derive(Debug)]
pub(crate) struct LoginLock {
    _held: File,
}

impl LoginLock {
    /// Waits until nobody holds the lock at this path, and takes it. It blocks.
    pub(crate) fn take(path: &Path) -> io::Result<Self> {
        loop {
            let file = open(path)?;
            file.lock()?;
            if stands_at(&file, path)? {
                return Ok(Self { _held: file });
            }
        }
    }
}

fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        // Without the right to share its deletion nobody can replace it while it is open.
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    }
    match options.open(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            files::make_folder(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
            options.open(path)
        }
        opened => opened,
    }
}

#[cfg(unix)]
fn stands_at(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let locked = file.metadata()?;
    match std::fs::symlink_metadata(path) {
        Ok(there) => Ok((there.dev(), there.ino()) == (locked.dev(), locked.ino())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the other systems have to look, and looking can fail"
)]
fn stands_at(_: &File, _: &Path) -> io::Result<bool> {
    Ok(true)
}
