//! `store`: config files, the database, the search index and backups. It may use `platform` and `types`; only `engine` writes through it.

mod config;
mod database;
mod overlay;
mod readings;
mod settings;
mod version;

use std::{fmt, io, path::PathBuf};

pub use config::{ConfigFiles, LooseSecrets};
pub use database::{Batch, Database, Opened, Probed, Recovered, Remembered, Span, probe};
pub use readings::{forget_reading, take_readings};
pub use settings::{alert_command, claude_folder};
pub use version::{look_at, may_leave_in, settle};

/// Why clauth does not work with a home, or not now. Nothing was changed.
#[derive(Debug)]
pub enum Error {
    /// A clauth of a later major version laid it out.
    NewerLayout {
        file: PathBuf,
        found: i64,
        known: i64,
    },
    /// A clauth of a later version wrote this table.
    NewerTable {
        file: PathBuf,
        table: String,
        found: u64,
        known: u64,
    },
    /// The database is of a later format.
    NewerDatabase { file: PathBuf, found: u8, known: u8 },
    /// It belongs to clauth 0.x.
    OldHome { home: PathBuf },
    /// Another process has the database open.
    Locked { file: PathBuf },
    /// The file cannot be read or written.
    Io { file: PathBuf, error: io::Error },
    /// A file that a person may edit is not what it should be. What stands in it is not repeated.
    Malformed {
        file: PathBuf,
        line: usize,
        column: usize,
        why: &'static str,
    },
    /// A row of a table of the chats that this build cannot read.
    Unreadable { table: String, key: String },
    /// The database is damaged. It is told apart from everything above, because this one alone
    /// moves the file.
    Damaged { file: PathBuf, why: String },
}

impl Error {
    fn io(file: impl Into<PathBuf>) -> impl FnOnce(io::Error) -> Self {
        let file = file.into();
        move |error| Self::Io { file, error }
    }
}

impl fmt::Display for Error {
    // PLACEHOLDER(copy): every sentence here
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NewerLayout { file, found, known } => write!(
                f,
                "{} has layout {found}, this clauth knows {known}. Update clauth.",
                file.display()
            ),
            Self::NewerTable {
                file,
                table,
                found,
                known,
            } => write!(
                f,
                "table {table} in {} has version {found}, this clauth knows {known}. Update clauth.",
                file.display()
            ),
            Self::NewerDatabase { file, found, known } => write!(
                f,
                "{} has format {found}, this clauth knows {known}. Update clauth.",
                file.display()
            ),
            Self::OldHome { home } => {
                write!(f, "{} belongs to clauth 0.x.", home.display())
            }
            Self::Locked { file } => {
                write!(f, "{} is open in another program.", file.display())
            }
            Self::Io { file, error } => write!(f, "{}: {error}", file.display()),
            Self::Malformed {
                file,
                line,
                column,
                why,
            } => write!(f, "{}:{line}:{column}: {why}", file.display()),
            Self::Unreadable { table, key } => {
                write!(f, "table {table}: row {key} cannot be read")
            }
            Self::Damaged { file, why } => write!(f, "{} is damaged: {why}", file.display()),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// The line and the column of a byte, both counted from 1.
fn place_of(text: &str, byte: usize) -> (usize, usize) {
    let before = &text[..text.floor_char_boundary(byte)];
    let line_start = before.rfind('\n').map_or(0, |end| end + 1);
    (
        before.matches('\n').count() + 1,
        before[line_start..].chars().count() + 1,
    )
}

#[cfg(test)]
mod tests;
