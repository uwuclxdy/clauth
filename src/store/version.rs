//! Which layout a home has, and which clauth wrote it.

use toml_edit::DocumentMut;

use super::{Error, database, place_of};
use crate::{
    platform::{Durable, Home, contents_if_any, head, names_in, replace},
    types::private::VERSION,
};

/// The layout that this clauth writes. It grows with a major version alone.
const LAYOUT: i64 = 1;

/// What stands in the root of a home of clauth 0.x, which has no `version`.
const OLD: [&str; 3] = ["profiles.toml", "profiles", "status.json"];

/// Refuses a home that this process must not begin in: one that is newer than this clauth or
/// belongs to 0.x. It writes nothing.
pub fn look_at(home: &Home) -> Result<(), Error> {
    look_at_layout(home)?;
    let lock = home.lock();
    if head(&lock, 0).map_err(Error::io(&lock))?.is_none() {
        // The lock file would be the first thing that is written, so the database is looked at
        // before. Where the file is there already, its holder does that.
        database::probe(home)?;
    }
    Ok(())
}

/// Refuses a home in which this process must not leave a file for the next engine.
pub fn may_leave_in(home: &Home) -> Result<(), Error> {
    look_at_layout(home)?;
    match database::probe(home) {
        Err(error @ (Error::NewerTable { .. } | Error::NewerDatabase { .. })) => Err(error),
        // Whatever else is wrong with the database is for the next engine to find out.
        Ok(_) | Err(_) => Ok(()),
    }
}

fn look_at_layout(home: &Home) -> Result<(), Error> {
    let file = home.version();
    let Some(bytes) = contents_if_any(&file).map_err(Error::io(&file))? else {
        let names = names_in(home.root()).map_err(Error::io(home.root()))?;
        return if names.iter().any(|name| OLD.contains(&name.as_str())) {
            Err(Error::OldHome {
                home: home.root().to_path_buf(),
            })
        } else {
            Ok(())
        };
    };
    let malformed = |line, column| Error::Malformed {
        file: file.clone(),
        line,
        column,
        why: "no layout number", // PLACEHOLDER(copy)
    };
    let text = String::from_utf8(bytes).map_err(|_| malformed(1, 1))?;
    let version: DocumentMut = text.parse().map_err(|error: toml_edit::TomlError| {
        let (line, column) = place_of(&text, error.span().map_or(0, |span| span.start));
        malformed(line, column)
    })?;
    let found = version
        .get("layout")
        .and_then(toml_edit::Item::as_integer)
        .ok_or_else(|| malformed(1, 1))?;
    if found > LAYOUT {
        return Err(Error::NewerLayout {
            file,
            found,
            known: LAYOUT,
        });
    }
    Ok(())
}

/// Writes down which clauth writes this home from now on. Only the holder of the lock may.
pub fn settle(home: &Home) -> Result<(), Error> {
    let text = format!("layout = {LAYOUT}\nwriter = \"{VERSION}\"\n");
    let file = home.version();
    if contents_if_any(&file).map_err(Error::io(&file))?.as_deref() != Some(text.as_bytes()) {
        replace(&file, text.as_bytes(), Durable::Yes).map_err(Error::io(&file))?;
    }
    // A clauth 0.x that is started here wants a folder of this name, and fails at the file instead
    // of beginning a home of its own.
    let marker = home.root().join("profiles");
    let names = names_in(home.root()).map_err(Error::io(home.root()))?;
    if !names.iter().any(|name| name == "profiles") {
        replace(&marker, b"", Durable::No).map_err(Error::io(&marker))?;
    }
    Ok(())
}
