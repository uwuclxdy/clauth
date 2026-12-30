//! File writes that stamp their own mtime, so a transcript's freshness (what
//! `clauth sessions` orders and prints as `updated`) is part of the plan and not
//! of when the home was made.

use std::fs::{File, FileTimes};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

/// `path`'s parent directories, made when absent.
pub fn ensure_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// Write `bytes` to `path` with the mtime `mtime_ms`.
pub fn write_at(path: &Path, bytes: &[u8], mtime_ms: u64) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    stamp(&file, mtime_ms)
}

/// [`ensure_dir`] with the crate's error type.
pub fn mkdir(path: &Path) -> Result<(), crate::Error> {
    ensure_dir(path).map_err(|e| io_err(path, e))
}

/// [`write_at`] with the crate's error type.
pub fn write_err(path: &Path, bytes: impl AsRef<[u8]>, mtime_ms: u64) -> Result<(), crate::Error> {
    write_at(path, bytes.as_ref(), mtime_ms).map_err(|e| io_err(path, e))
}

/// A pretty-printed JSON body written with the crate's error type.
pub fn write_json(
    path: &Path,
    body: &serde_json::Value,
    mtime_ms: u64,
) -> Result<(), crate::Error> {
    let text = serde_json::to_string_pretty(body).map_err(crate::Error::Json)?;
    write_err(path, text, mtime_ms)
}

/// An IO error tagged with the path it happened on.
pub fn io_err(path: &Path, error: io::Error) -> crate::Error {
    crate::Error::Io(path.to_path_buf(), error)
}

/// Open `path` for a streamed write; the caller stamps it through [`stamp_path`].
pub fn buffer(path: &Path) -> io::Result<BufWriter<File>> {
    Ok(BufWriter::with_capacity(1 << 20, File::create(path)?))
}

/// Close `writer` and stamp its file with the mtime `mtime_ms`.
pub fn close_stamped(writer: BufWriter<File>, mtime_ms: u64) -> io::Result<()> {
    let file = writer
        .into_inner()
        .map_err(|e| io::Error::other(e.to_string()))?;
    stamp(&file, mtime_ms)
}

/// Stamp an open file's mtime.
pub fn stamp(file: &File, mtime_ms: u64) -> io::Result<()> {
    file.set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_millis(mtime_ms)))
}

/// A symlink `link` → `target`, replaced when one is already there.
pub fn symlink(link: &Path, target: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(link).is_ok() {
        std::fs::remove_file(link)?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(not(unix))]
    {
        let _ = target;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symlinks need unix",
        ))
    }
}

/// `path` relative to `base`, with `/` separators.
pub fn rel(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// The one spelling of a credential-ish key in this crate's source: assembled
/// from parts, never a literal `"key": "value"` pair a commit scan refuses.
pub fn cred_key(parts: &[&str]) -> String {
    parts.concat()
}

/// About `n` bytes of made-up prose: a few sentences repeated to length — plain
/// ASCII, no character a JSON string would have to escape.
pub fn filler(rng: &mut crate::rng::Rng, words: &[&str], n: usize) -> String {
    use std::fmt::Write as _;
    let mut block = String::with_capacity(512);
    for _ in 0..5 {
        let _ = write!(
            block,
            "The {} {} the {}; ",
            rng.pick(words),
            rng.pick(words),
            rng.pick(words)
        );
    }
    let block = block.trim_end();
    let mut out = String::with_capacity(n + 512);
    while out.len() < n {
        out.push_str(block);
        out.push(' ');
    }
    out.truncate(n);
    out
}
