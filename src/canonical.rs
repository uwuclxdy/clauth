//! Path canonicalization, one function per purpose. No other module calls
//! `canonicalize` or `dunce`: `clippy.toml`'s `disallowed-methods` refuses any
//! raw canonicalizer outside this file.

#[cfg(not(windows))]
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// `path` resolved for comparing or keying inside this process. Every side of
/// a comparison takes this same form; never shown, never handed to another
/// program.
#[expect(
    clippy::disallowed_methods,
    reason = "this module is the one place that calls it"
)]
pub(crate) fn identity(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

/// `path` resolved the way codex resolves its `CODEX_HOME` before keying hook trust: std's resolution, so on Windows the `\\?\` verbatim prefix stays, since codex keys trust with that spelling and a plain one never matches it.
#[expect(
    clippy::disallowed_methods,
    reason = "this module is the one place that calls it"
)]
pub(crate) fn codex_home(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

/// `dunce::canonicalize`: `path` resolved for showing or handing to another
/// program. Windows' `\\?\` verbatim prefix goes wherever a plain spelling
/// exists; past 260 characters and on UNC paths it stays, as Windows needs.
#[expect(
    clippy::disallowed_methods,
    reason = "this module is the one place that calls it"
)]
pub(crate) fn plain(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    dunce::canonicalize(path)
}

/// `dunce::simplified`: an already-resolved path in its plain spelling: an
/// [`identity`] result at the moment it is shown, or a stored path an older
/// clauth wrote verbatim.
#[expect(
    clippy::disallowed_methods,
    reason = "this module is the one place that calls it"
)]
pub(crate) fn display(path: &Path) -> &Path {
    dunce::simplified(path)
}

/// The file a write to `path` acts on, and whether the user keeps a link at
/// `path`.
#[cfg(not(windows))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WriteTarget {
    /// The regular file clauth writes, replaces or removes.
    pub(crate) file: PathBuf,
    /// A symlink sits at `path`: the user's, never clauth's own file.
    pub(crate) linked: bool,
}

/// Resolve the file an override write acts on: `path` itself for a regular
/// file or nothing there, the resolved target for a symlink, so a link the
/// user keeps stays a link and clauth writes, replaces or removes only the
/// file it points at. A path that is neither a regular file nor a link to one
/// (a dangling link, a link loop, a directory) is an error: clauth writes
/// nothing there.
#[cfg(not(windows))]
pub(crate) fn write_target(path: &Path) -> io::Result<WriteTarget> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Ok(WriteTarget {
                file: path.to_path_buf(),
                linked: false,
            });
        }
        Err(e) => return Err(e),
    };
    if !meta.file_type().is_symlink() {
        return if meta.is_file() {
            Ok(WriteTarget {
                file: path.to_path_buf(),
                linked: false,
            })
        } else {
            Err(io::Error::other(format!(
                "{} is not a regular file",
                path.display()
            )))
        };
    }
    let file = identity(path)?;
    if !std::fs::metadata(&file)?.is_file() {
        return Err(io::Error::other(format!(
            "{} does not resolve to a regular file",
            path.display()
        )));
    }
    Ok(WriteTarget { file, linked: true })
}

/// The file a temp-and-rename write to the user's own `path` lands in when it
/// goes through a link the user keeps there: the resolved target of a link to
/// a regular file ([`write_target`]), so the link survives the write. `None`
/// where `path` is no link or its link does not resolve to a regular file (a
/// dangling link, a loop, a directory): a write that cannot go through the
/// link lands at `path` itself instead.
#[cfg(not(windows))]
pub(crate) fn linked_file(path: &Path) -> Option<PathBuf> {
    write_target(path)
        .ok()
        .filter(|target| target.linked)
        .map(|target| target.file)
}

/// Windows keeps the plain rename: clauth resolves no user link there.
#[cfg(windows)]
pub(crate) fn linked_file(_path: &Path) -> Option<PathBuf> {
    None
}

/// When the user last changed where a link they keep at `path` leads: the
/// newest date of that link and of each one its target leads through, a linked
/// directory included. A link above `path` does not count. `None` where `path`
/// is no link.
#[cfg(not(windows))]
pub(crate) fn link_date(path: &Path) -> Option<SystemTime> {
    /// Where Linux too gives up on a chain, a loop included.
    const MAX_LINKS: usize = 40;
    let date = |link: &Path| std::fs::symlink_metadata(link)?.modified();
    let parts = |to: &Path| -> Vec<OsString> {
        to.components()
            .rev()
            .map(|part| part.as_os_str().to_owned())
            .collect()
    };
    let to = std::fs::read_link(path).ok()?;
    let mut newest = date(path).ok()?;
    let mut at = identity(path.parent()?).ok()?;
    let mut ahead = parts(&to);
    let mut links = 1;
    while let Some(part) = ahead.pop() {
        if part == ".." {
            at.pop();
            continue;
        }
        // The root's own part starts `at` over.
        at.push(part);
        let Ok(to) = std::fs::read_link(&at) else {
            continue;
        };
        links += 1;
        if links > MAX_LINKS {
            break;
        }
        if let Ok(date) = date(&at) {
            newest = newest.max(date);
        }
        at.pop();
        ahead.extend(parts(&to));
    }
    Some(newest)
}

/// Windows resolves no user link ([`linked_file`]).
#[cfg(windows)]
pub(crate) fn link_date(_path: &Path) -> Option<SystemTime> {
    None
}

/// `path` spelled as Claude Code keys its project dirs on Windows: `\\?\`
/// dropped at any length, `\\?\UNC\server\…` as `\\server\…`.
pub(crate) fn claude_code_spelling(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = path.strip_prefix("\\\\?\\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

#[cfg(test)]
#[path = "../tests/inline/canonical.rs"]
mod tests;
