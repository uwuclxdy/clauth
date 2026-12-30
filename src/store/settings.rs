//! `config/settings.toml`, as far as somebody asks for it.

use std::path::PathBuf;

use toml_edit::{DocumentMut, Item};

use super::{Error, place_of};
use crate::platform::{Home, contents_if_any, home_of_user};

/// The file as it is now, `None` when there is none.
fn read(home: &Home) -> Result<Option<DocumentMut>, Error> {
    let file = home.settings_toml();
    let text = contents_if_any(&file).map_err(Error::io(&file))?;
    text.map(|bytes| {
        let malformed = |line, column| Error::Malformed {
            file: file.clone(),
            line,
            column,
            why: "not TOML", // PLACEHOLDER(copy)
        };
        let text = String::from_utf8(bytes).map_err(|_| malformed(1, 1))?;
        text.parse::<DocumentMut>().map_err(|error| {
            let (line, column) = place_of(&text, error.span().map_or(0, |span| span.start));
            malformed(line, column)
        })
    })
    .transpose()
}

/// The program that rings an alert: the setting `usage.alert_command`.
pub fn alert_command(home: &Home) -> Result<Option<String>, Error> {
    let set = read(home)?;
    let command = set
        .as_ref()
        .and_then(|set| set.get("usage")?.get("alert_command")?.as_str());
    Ok(command.map(ToOwned::to_owned))
}

/// How often usage is read: the setting `usage.refresh_every`, whose bounds the contract names.
pub fn refresh_every_ms(home: &Home) -> Result<i64, Error> {
    let set = read(home)?;
    let seconds = set
        .as_ref()
        .and_then(|set| set.get("usage")?.get("refresh_every")?.as_integer());
    Ok(seconds.unwrap_or(90).clamp(10, 3_600) * 1_000)
}

/// Where Claude Code keeps its chats: the setting `path.claude_dir`, else `~/.claude`.
pub fn claude_folder(home: &Home) -> Result<PathBuf, Error> {
    let set = read(home)?;
    let folder = set
        .as_ref()
        .and_then(|set| set.get("path")?.get("claude_dir"))
        .and_then(Item::as_str)
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute());
    match folder {
        Some(folder) => Ok(folder),
        None => home_of_user()
            .map(|home| home.join(".claude"))
            .map_err(Error::io("~")),
    }
}
