//! What stands in `config/`, which a person may edit, and one change of it.

use std::{collections::BTreeMap, fmt};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::{
    common::{Date, Harness, Number},
    profile::ProfileId,
};

/// Both files, as they were read last.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub profiles: Vec<ProfileEntry>,
    /// `settings.toml`, by the whole key.
    pub settings: BTreeMap<String, Written>,
}

/// A profile as `config/profiles.toml` has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileEntry {
    pub id: ProfileId,
    pub name: String,
    pub harness: Harness,
    pub note: Option<String>,
    pub disabled: bool,
    /// The percent at which its alert rings.
    pub alert_at: Option<Number>,
    pub plan_ends: Option<Date>,
    pub plan_renews: Option<Date>,
    /// Its plan renews by the year, not by the month.
    pub renews_yearly: bool,
    /// Every key of its table. A secret entry of `env` is empty here, and what is no text there is
    /// `false`.
    pub keys: BTreeMap<String, Written>,
}

/// The value of a key, and the line on which it stands.
#[derive(Clone, PartialEq, Eq)]
pub struct Written {
    pub value: Value,
    pub line: usize,
}

impl fmt::Debug for Written {
    // A person may have written a secret under any name.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Written(line {})", self.line)
    }
}

/// One key of one of the files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigKey {
    /// `None` for one of `settings.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileId>,
    pub key: String,
}

/// A change of one key. A null inside a map stands for a secret, which lies with the logins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigWrite {
    #[serde(flatten)]
    pub key: ConfigKey,
    /// Null takes the key away.
    pub value: Value,
    /// What it has to be before, where the caller said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<Expected>,
    /// No other profile may have the same, ASCII case aside.
    #[serde(default)]
    pub is_name: bool,
}

/// A value that may be null.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expected {
    pub value: Value,
}

/// What became of a change of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyWrite {
    /// It stands there.
    Written,
    /// The file has no such profile any more.
    NoProfile,
    /// The file has another value than the one that was expected.
    Moved,
    /// Another profile has this name.
    Taken,
    /// The file is not what it should be, and was left alone.
    Unreadable,
    /// The disk took nothing. The file is as it was.
    NotSaved,
}
