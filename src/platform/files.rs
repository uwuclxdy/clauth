//! Files and folders: for the user alone, replaced whole or left as they were.

use std::{
    collections::VecDeque,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Seek, SeekFrom, Write},
    mem,
    path::{Component, Path, PathBuf},
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{random_hex, seam};
use crate::types::{
    common::Time,
    private::{RUN_FILES, chat::FileId},
};

/// Between the point and these signs stands the name of the file that a staged one will become.
const STAGED: &str = ".staged";

/// The same signs for the file that a replacement on Windows took out. Nothing sweeps it: a
/// person's save may be in it.
#[cfg(windows)]
const TAKEN: &str = ".taken";

/// How many saves in the middle of one replacement are looked at one after the other. After that
/// many the last of them stands.
const SAVES: usize = 16;

/// How long a rename is tried again on Windows, where a program that has the file open stops it.
#[cfg(windows)]
const HELD_OPEN: Duration = Duration::from_secs(2);

/// Whether a file has to be on the disk before the call returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durable {
    Yes,
    No,
}

/// What became of a replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Replaced {
    Yes,
    /// Somebody saved the file since it was read. It was left as it is.
    ChangedMeanwhile,
}

/// Makes a folder and those above it that are missing, for the user alone.
pub(crate) fn make_folder(path: &Path) -> io::Result<()> {
    match fs::metadata(path) {
        Ok(found) if found.is_dir() => return Ok(()),
        Ok(_) => return Err(ErrorKind::NotADirectory.into()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    }
    #[cfg(windows)]
    {
        if let Some(above) = path.parent() {
            make_folder(above)?;
        }
        match super::socket::rights::make_private_folder(path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
            made => made,
        }
    }
}

/// Everything in the file, `None` when there is none.
pub(crate) fn contents_if_any(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Everything in the file, re-read up to three times while it changes; `None` when there is none.
pub(crate) fn contents_settled(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    for _ in 0..3 {
        let mut file = match File::open(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            other => other?,
        };
        let before = stamp(&file.metadata()?);
        bytes.clear();
        file.read_to_end(&mut bytes)?;
        if before == stamp(&file.metadata()?) {
            break;
        }
    }
    Ok(Some(bytes))
}

/// What tells whether the file changed under the read: its length, its time and, on unix, its inode.
fn stamp(found: &fs::Metadata) -> (u64, Option<SystemTime>, u64) {
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        found.ino()
    };
    #[cfg(not(unix))]
    let inode = 0;
    (found.len(), found.modified().ok(), inode)
}

/// The first bytes of the file, at most `most`; `None` when there is no file.
pub(crate) fn head(path: &Path, most: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// Whether the error means that another process keeps this part of the file to itself. Only on
/// Windows does that stop a read.
pub(crate) fn is_kept_by_another(error: &io::Error) -> bool {
    #[cfg(windows)]
    let kept = {
        use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
        let code = code_of(error);
        [ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION]
            .iter()
            .any(|kept| code == Some(*kept))
    };
    #[cfg(unix)]
    let kept = error.kind() == ErrorKind::ResourceBusy;
    kept
}

/// The last bytes of the file, at most `most`, and whether bytes stand before them.
pub(crate) fn tail(path: &Path, most: u64) -> io::Result<(Vec<u8>, bool)> {
    let mut file = File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(most);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes)?;
    Ok((bytes, start > 0))
}

/// Opens the file for reading alone.
pub(crate) fn open_to_read(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// The path with every link in it followed. The file has to exist.
pub(crate) fn resolve(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path)
}

/// `path` made absolute, every part resolved one after another: links first,
/// then `..`, also behind a part that is missing or a link whose target is.
pub(crate) fn resolve_missing(path: &Path) -> io::Result<PathBuf> {
    let (mut base, mut parts) = split_path(&std::path::absolute(path)?);
    let mut hops = 0u8;
    while let Some(part) = parts.pop_front() {
        if part == ".." {
            base.pop();
            continue;
        }
        let next = base.join(&part);
        let link = (hops < 40).then(|| fs::read_link(&next).ok()).flatten();
        let Some(target) = link else {
            base = next;
            continue;
        };
        hops += 1;
        let (root, pieces) = split_path(&target);
        if target.is_absolute() {
            base = root;
        }
        for piece in pieces.into_iter().rev() {
            parts.push_front(piece);
        }
    }
    Ok(base)
}

/// The root of `path` and the parts after it, `.` dropped and `..` kept.
fn split_path(path: &Path) -> (PathBuf, VecDeque<OsString>) {
    let mut root = PathBuf::new();
    let mut parts = VecDeque::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => root.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => parts.push_back(OsString::from("..")),
            Component::Normal(name) => parts.push_back(name.to_os_string()),
        }
    }
    (root, parts)
}

/// Where a write to `path` lands: behind the link, when it is one.
pub(crate) fn follow(path: &Path) -> io::Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.is_symlink() => fs::canonicalize(path),
        Ok(_) => Ok(path.to_path_buf()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(error) => Err(error),
    }
}

/// Whether a file with bytes in it stands there, no folder, pipe or device. Links are followed.
#[expect(
    clippy::filetype_is_file,
    reason = "a pipe or a device blocks whoever reads it"
)]
pub(crate) fn is_plain_file(path: &Path) -> io::Result<bool> {
    Ok(fs::metadata(path)?.file_type().is_file())
}

/// Whether something stands at the path, links followed, without opening it.
pub(crate) fn exists(path: &Path) -> bool {
    path.exists()
}

/// Whether a folder stands at the path, links followed.
pub(crate) fn is_folder(path: &Path) -> io::Result<bool> {
    Ok(fs::metadata(path)?.is_dir())
}

/// A file that somebody else writes, as it is now.
#[derive(Debug, Clone)]
pub(crate) struct Found {
    pub(crate) path: PathBuf,
    pub(crate) id: FileId,
    pub(crate) len: u64,
    /// When it was changed last, in milliseconds since 1970.
    pub(crate) changed: i64,
}

/// Looks at one file without opening it for good. A folder, a pipe and a device are an error.
pub(crate) fn look_at(path: &Path) -> io::Result<Found> {
    let about = fs::metadata(path)?;
    if !about.is_file() {
        return Err(ErrorKind::InvalidInput.into());
    }
    let millis = |time: io::Result<SystemTime>| {
        let since = time.ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
        i64::try_from(since.as_millis()).ok()
    };
    #[cfg(unix)]
    let (disk, node) = {
        use std::os::unix::fs::MetadataExt;
        (about.dev(), about.ino())
    };
    #[cfg(windows)]
    let (disk, node) = number_of(path)?;
    Ok(Found {
        path: path.to_path_buf(),
        id: FileId {
            disk,
            node,
            // Not every file system knows it.
            born: millis(about.created()).unwrap_or_default(),
        },
        len: about.len(),
        changed: millis(about.modified()).unwrap_or_default(),
    })
}

/// The disk of a file and its number there.
#[cfg(windows)]
fn number_of(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let file = File::open(path)?;
    let mut about = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open as long as `file` lives, and `about` is valid for the write.
    let done = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut about) };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    let node = (u64::from(about.nFileIndexHigh) << 32) | u64::from(about.nFileIndexLow);
    Ok((about.dwVolumeSerialNumber.into(), node))
}

/// Every file below the folder that `is_wanted`, and the folders that could not be read: nobody
/// knows what is in them. A link to a folder is not followed, one to a file is.
pub(crate) fn files_below(
    folder: &Path,
    is_wanted: &impl Fn(&Path) -> bool,
) -> (Vec<Found>, Vec<PathBuf>) {
    let (mut found, mut unread) = (Vec::new(), Vec::new());
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            unread.push(folder);
            continue;
        };
        for entry in entries {
            let Some((path, kind)) = entry
                .ok()
                .and_then(|entry| Some((entry.path(), entry.file_type().ok()?)))
            else {
                unread.push(folder.clone());
                continue;
            };
            if kind.is_dir() {
                folders.push(path);
            } else if is_wanted(&path) {
                match look_at(&path) {
                    Ok(file) => found.push(file),
                    Err(error) if error.kind() == ErrorKind::NotFound => {}
                    Err(_) => unread.push(path),
                }
            }
        }
    }
    (found, unread)
}

/// Every name in the folder, in order; none when there is no folder.
pub(crate) fn names_in(folder: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names = Vec::new();
    for entry in entries {
        // Clauth makes no name that is no text, so such an entry is somebody else's.
        if let Ok(name) = entry?.file_name().into_string() {
            names.push(name);
        }
    }
    names.sort_unstable();
    Ok(names)
}

/// Removes the file. One that is gone already is fine.
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Gives a file another name in the same folder.
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Removes a folder with everything in it, no link in it followed. One that is gone is fine.
pub(crate) fn remove_folder(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// When the file was written last.
pub(crate) fn written_at(path: &Path) -> io::Result<Time> {
    let at = jiff::Timestamp::try_from(fs::metadata(path)?.modified()?);
    at.map(Time::from).map_err(io::Error::other)
}

/// What a file system cannot do, for a test of what is done without it.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cannot {
    Exchange,
    /// Nor exchange.
    Link,
}

#[cfg(test)]
thread_local! {
    pub(crate) static CANNOT: std::cell::Cell<Option<Cannot>> = const { std::cell::Cell::new(None) };
}

/// What stands at a path, a link not followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stands {
    Nothing,
    Link,
    File(Vec<u8>),
}

/// Looks at what stands at `path`. A folder or a pipe there is an error.
pub(crate) fn what_stands_at(path: &Path) -> io::Result<Stands> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.is_symlink() => Ok(Stands::Link),
        Ok(found) if found.is_file() => {
            Ok(contents_if_any(path)?.map_or(Stands::Nothing, Stands::File))
        }
        Ok(_) => Err(ErrorKind::InvalidData.into()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Stands::Nothing),
        Err(error) => Err(error),
    }
}

/// Makes a link at `path`, where nothing may stand. The error may mean that this file system or
/// this user can have none.
pub(crate) fn make_link(path: &Path, target: &Path) -> io::Result<()> {
    #[cfg(test)]
    if CANNOT.get() == Some(Cannot::Link) {
        return Err(ErrorKind::Unsupported.into());
    }
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, path);
    #[cfg(windows)]
    return std::os::windows::fs::symlink_file(target, path);
}

/// Lets the two names change places in one step. An error means that nothing moved, or that the
/// file system cannot do it.
pub(crate) fn exchange_names(one: &Path, other: &Path) -> io::Result<()> {
    #[cfg(test)]
    if CANNOT.get().is_some() {
        return Err(ErrorKind::Unsupported.into());
    }
    #[cfg(unix)]
    return swap(one, other).map(drop);
    #[cfg(windows)]
    {
        // The one call that would come near follows a link.
        let _ = (one, other);
        Err(ErrorKind::Unsupported.into())
    }
}

/// Puts `bytes` at `path` where nothing stands yet, whole or not at all, and says whether it did:
/// of several that try, one does.
pub(crate) fn place_new(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let placed = put_in_place(path, bytes, Durable::Yes, |staged| {
        match fs::hard_link(staged, path) {
            Ok(()) => Ok(Replaced::Yes),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                Ok(Replaced::ChangedMeanwhile)
            }
            Err(error) => Err(error),
        }
    });
    placed.map(|placed| placed == Replaced::Yes)
}

/// Replaces a file whose loss cannot be made good: what was written is read back before it takes
/// the place of the old one.
pub(crate) fn replace_proved(path: &Path, bytes: &[u8]) -> io::Result<()> {
    put_in_place(path, bytes, Durable::Yes, |staged| {
        if fs::read(staged)? != bytes {
            return Err(ErrorKind::InvalidData.into());
        }
        rename_over(staged, path).map(|()| Replaced::Yes)
    })
    .map(|_yes| ())
}

/// Reads a record that clauth keeps as TOML, `None` when there is none. One in a form that only a
/// later clauth knows is an error: whoever took it for its own would do wrong with it.
pub(crate) fn read_record<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    #[derive(Deserialize)]
    struct Form {
        v: u32,
    }
    // The error itself may quote the line, and that may be a secret.
    let unreadable = |_| io::Error::from(ErrorKind::InvalidData);
    let Some(bytes) = contents_if_any(path)? else {
        return Ok(None);
    };
    let form: Form = toml_edit::de::from_slice(&bytes).map_err(unreadable)?;
    if form.v > RUN_FILES {
        let why = "written by a later version of clauth"; // PLACEHOLDER(copy)
        return Err(io::Error::new(ErrorKind::Unsupported, why));
    }
    toml_edit::de::from_slice(&bytes)
        .map(Some)
        .map_err(unreadable)
}

/// Writes such a record, on the disk before the call returns.
pub(crate) fn write_record(path: &Path, record: &impl Serialize) -> io::Result<()> {
    replace(path, record_text(record)?.as_bytes(), Durable::Yes)
}

/// The record as it is written.
pub(crate) fn record_text(record: &impl Serialize) -> io::Result<String> {
    toml_edit::ser::to_string_pretty(record).map_err(|_| ErrorKind::InvalidInput.into())
}

/// Puts `bytes` in the place of whatever stands at `path`: whole, or not at all.
pub(crate) fn replace(path: &Path, bytes: &[u8], durable: Durable) -> io::Result<()> {
    put_in_place(path, bytes, durable, |staged| {
        rename_over(staged, path).map(|()| Replaced::Yes)
    })
    .map(|_yes| ())
}

/// The same for a file that a person may save at any moment: only when it still holds `expected`.
pub(crate) fn replace_if_still(
    path: &Path,
    expected: &[u8],
    bytes: &[u8],
    durable: Durable,
) -> io::Result<Replaced> {
    put_in_place(path, bytes, durable, |staged| {
        let there = contents_if_any(path)?;
        let is_there = there.is_some();
        if there.unwrap_or_default() != expected {
            return Ok(Replaced::ChangedMeanwhile);
        }
        if is_there && let Some(replaced) = exchange(staged, path, expected, bytes, swap)? {
            return Ok(replaced);
        }
        rename_over(staged, path).map(|()| Replaced::Yes)
    })
}

/// Puts the new file at `path` with `swap`, and looks at what came out for it: a save between the
/// last look and the swap is seen here, and goes back. `None` where the file system cannot swap.
fn exchange(
    staged: &Path,
    path: &Path,
    expected: &[u8],
    bytes: &[u8],
    swap: impl Fn(&Path, &Path) -> io::Result<PathBuf>,
) -> io::Result<Option<Replaced>> {
    let mut out = match swap(staged, path) {
        Ok(out) => out,
        // Somebody took the file away since the last look, or put one there.
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::AlreadyExists) => {
            return Ok(Some(Replaced::ChangedMeanwhile));
        }
        #[cfg(unix)]
        Err(_) => return Ok(None),
        #[cfg(windows)]
        Err(error) => return Err(error),
    };
    let tidy = |out: &Path| {
        if out != staged {
            drop(remove(out));
        }
    };
    let mut newest = match fs::read(&out) {
        Ok(old) if old == expected => {
            tidy(&out);
            return Ok(Some(Replaced::Yes));
        }
        Ok(save) => save,
        Err(error) => {
            rename_over(&out, path)?;
            return Err(error);
        }
    };
    // A save that goes back brings out what was put there last. Anything else is one more save,
    // newer than all before it, and goes back in the same way.
    let mut placed = bytes.to_vec();
    for _ in 0..SAVES {
        out = match swap(&out, path) {
            Ok(out) => out,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                tidy(&out);
                return Ok(Some(Replaced::ChangedMeanwhile));
            }
            Err(_) => break,
        };
        let came = fs::read(&out)?;
        if came == placed {
            tidy(&out);
            return Ok(Some(Replaced::ChangedMeanwhile));
        }
        placed = mem::replace(&mut newest, came);
    }
    rename_over(&out, path)?;
    Ok(Some(Replaced::ChangedMeanwhile))
}

/// Puts `new` in the place of the file at `path` in one step, and says where that one lies now.
#[cfg(unix)]
fn swap(new: &Path, path: &Path) -> io::Result<PathBuf> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, new, CWD, path, RenameFlags::EXCHANGE)?;
    Ok(new.to_path_buf())
}

/// Puts `new` in the place of the file at `path`, and says where that one lies now. Here it is two
/// steps of the system, with nothing at `path` between them: `put_back` ends one that was cut off,
/// and `AlreadyExists` says that somebody saved there.
#[cfg(windows)]
fn swap(new: &Path, path: &Path) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
        Storage::FileSystem::{REPLACEFILE_IGNORE_MERGE_ERRORS, ReplaceFileW},
    };
    let is_staged = new.to_string_lossy().ends_with(STAGED);
    let old = new.with_extension(&if is_staged { TAKEN } else { STAGED }[1..]);
    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (to, from, aside) = (wide(path), wide(new), wide(&old));
    let replaced = patiently(|| {
        // SAFETY: the three names end in a zero and live longer than the call. The two pointers
        // behind the flags are reserved and have to be null.
        let done = unsafe {
            ReplaceFileW(
                to.as_ptr(),
                from.as_ptr(),
                aside.as_ptr(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    });
    if let Err(error) = replaced {
        // After this error alone the old file has its other name already.
        if code_of(&error) == Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2) {
            if contents_if_any(path)?.is_some() {
                // A save between the two steps has replaced it.
                drop(remove(&old));
                return Err(ErrorKind::AlreadyExists.into());
            }
            rename_over(&old, path)?;
        }
        return Err(error);
    }
    Ok(old)
}

/// Writes the new file beside the old one and lets `place` put it there. Nothing of it stays when
/// that does not work.
fn put_in_place(
    path: &Path,
    bytes: &[u8],
    durable: Durable,
    place: impl FnOnce(&Path) -> io::Result<Replaced>,
) -> io::Result<Replaced> {
    let folder = path.parent().ok_or(ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
    make_folder(folder)?;
    let staged = folder.join(format!(
        ".{}.{}{STAGED}",
        name.to_string_lossy(),
        random_hex(6)
    ));
    let replaced = write_new(&staged, bytes, durable).and_then(|()| {
        seam::reach(seam::FILE_STAGED);
        place(&staged)
    });
    // It holds the old file, or one that did not get there. A staged file that stays is swept at
    // the next start.
    drop(remove(&staged));
    if matches!(replaced, Ok(Replaced::Yes)) {
        seam::reach(seam::FILE_RENAMED);
        if durable == Durable::Yes {
            sync_folder(folder);
        }
    }
    replaced
}

/// Makes a file that was not there, for the user alone.
fn write_new(path: &Path, bytes: &[u8], durable: Durable) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    for_the_user_alone(&mut options);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    if durable == Durable::Yes {
        // On macOS std asks for the sync that reaches the disk.
        file.sync_all()?;
    }
    Ok(())
}

fn for_the_user_alone(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(windows)]
    let _ = options; // a file inherits the rights of its folder
}

#[cfg(unix)]
fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

#[cfg(windows)]
fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    patiently(|| fs::rename(from, to))
}

/// Tries again for a while when a program has the file open. After each of these errors both files
/// still have their names.
#[cfg(windows)]
fn patiently(work: impl Fn() -> io::Result<()>) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_UNABLE_TO_MOVE_REPLACEMENT,
        ERROR_UNABLE_TO_REMOVE_REPLACED,
    };
    let started = std::time::Instant::now();
    loop {
        let error = match work() {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        let is_held = matches!(
            code_of(&error),
            Some(
                ERROR_ACCESS_DENIED
                    | ERROR_SHARING_VIOLATION
                    | ERROR_UNABLE_TO_MOVE_REPLACEMENT
                    | ERROR_UNABLE_TO_REMOVE_REPLACED
            )
        );
        if !is_held || started.elapsed() >= HELD_OPEN {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The error's number, as Windows counts them.
#[cfg(windows)]
fn code_of(error: &io::Error) -> Option<u32> {
    error.raw_os_error().map(i32::cast_unsigned)
}

/// Asks that a rename in the folder outlives a power cut. The file stands there, whether or not
/// the folder says when that reached the disk. On Windows a folder cannot be asked.
fn sync_folder(folder: &Path) {
    #[cfg(unix)]
    drop(File::open(folder).and_then(|folder| folder.sync_all()));
    #[cfg(windows)]
    let _ = folder;
}

/// Removes what a write that was cut off left in the folder. One younger than `age` may still be
/// written by a helper.
pub(crate) fn sweep_staged(folder: &Path, age: Duration) -> io::Result<u32> {
    let mut swept = 0;
    for name in names_in(folder)? {
        #[cfg(windows)]
        put_back(folder, &name)?;
        if !(name.starts_with('.') && name.ends_with(STAGED)) {
            continue;
        }
        let path = folder.join(name);
        let old = match fs::symlink_metadata(&path).and_then(|found| found.modified()) {
            Ok(made) => SystemTime::now()
                .duration_since(made)
                .is_ok_and(|since| since >= age),
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if old {
            remove(&path)?;
            swept += 1;
        }
    }
    Ok(swept)
}

/// Gives a file its name back when the process that replaced it died between the two steps of
/// `swap`.
#[cfg(windows)]
fn put_back(folder: &Path, name: &str) -> io::Result<()> {
    let taken = name.strip_prefix('.').and_then(|name| {
        let (file, _random) = name.strip_suffix(TAKEN)?.rsplit_once('.')?;
        Some(folder.join(file))
    });
    match taken {
        Some(file) if contents_if_any(&file)?.is_none() => rename(&folder.join(name), &file),
        _ => Ok(()),
    }
}

/// Adds one line at the end of the file, in one write. The file is made when it is missing.
pub(crate) fn append_line(path: &Path, line: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    for_the_user_alone(&mut options);
    let mut file = match options.open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            make_folder(path.parent().ok_or(ErrorKind::InvalidInput)?)?;
            options.open(path)?
        }
        opened => opened?,
    };
    file.write_all(format!("{line}\n").as_bytes())
}

/// Takes the rights of everybody else away from a folder that has them.
#[cfg(unix)]
pub(super) fn close_to_others(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(folder)?.permissions().mode();
    if mode & 0o077 != 0 {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{super::TempHome, *};

    /// Protects the file that a person writes: whoever saves it while a new one takes its place,
    /// however often, finds the last save there, and the replacement comes to an end.
    #[test]
    fn a_save_in_the_middle_of_a_replacement_stays() {
        let temp = TempHome::new();
        let path = temp.home().root().join("mine");
        let staged = temp.home().root().join(".mine.0.staged");
        // How often somebody saves, each time right before the file is swapped.
        for (saves, replaced, stands) in [
            (0, Replaced::Yes, "ours"),
            (1, Replaced::ChangedMeanwhile, "save 1"),
            (2, Replaced::ChangedMeanwhile, "save 2"),
            (3, Replaced::ChangedMeanwhile, "save 3"),
            (u32::MAX, Replaced::ChangedMeanwhile, "save 17"),
        ] {
            fs::write(&path, "before").unwrap();
            fs::write(&staged, "ours").unwrap();
            let swaps = std::cell::Cell::new(0);
            let saved_before = |new: &Path, path: &Path| {
                swaps.set(swaps.get() + 1);
                assert!(swaps.get() < 100, "it does not end");
                if swaps.get() <= saves {
                    fs::write(path, format!("save {}", swaps.get())).unwrap();
                }
                swap(new, path)
            };
            let done = exchange(&staged, &path, b"before", b"ours", saved_before);
            assert_eq!(done.unwrap(), Some(replaced), "{saves}");
            assert_eq!(fs::read_to_string(&path).unwrap(), stands, "{saves}");
        }
    }
}
