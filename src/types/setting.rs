use std::{collections::BTreeSet, sync::LazyLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::common::{Extra, Form, Id, Number, Raw, Right, actions, id, shapes, tables};

id!(SettingId, Id::new);

shapes! {
    Setting {
        /// <key>@<of.kind>[:<of.id>]
        id: SettingId,
        rev: u64,
        key: String,
        of: SettingOf,
        group?: String,
        name?: String,
        says: String,
        /// By `type`. For a secret: null, with `stored`.
        value: Raw,
        /// For a secret: whether one is stored. The value itself never comes back.
        stored?: Option<bool>,
        /// For a map: the entries that are secret. Their value reads null.
        secret_keys?: Vec<String>,
        default: Raw,
        from: SettingFrom,
        r#type: SettingType,
        unit?: Option<String>,
        bounds?: Option<SettingBounds>,
        choices?: Vec<SettingChoice>,
        right: Right,
        /// One sentence, shown where it is switched on.
        risk?: Option<String>,
        applies: Applies,
        /// Key of a setting that has to be on first. On is any value but false, null and `off`.
        needs?: Option<String>,
        /// Why the stored value is not used.
        invalid?: Option<String>,
    }

    SettingOf {
        kind: SettingOfKind,
        id?: Option<Id>,
    }

    enum SettingOfKind {
        Host = "host", Profile = "profile", Chain = "chain", Project = "project",
        Session = "session", Device = "device", Service = "service",
    }

    enum SettingFrom {
        Default = "default", File = "file", Device = "device", Environment = "environment",
    }

    enum SettingType {
        Switch = "switch", Number = "number", Text = "text", Choice = "choice", List = "list",
        Map = "map", Time = "time", Days = "days", Secret = "secret", Path = "path",
    }

    SettingBounds {
        min?: Option<Number>,
        max?: Option<Number>,
        step?: Option<Number>,
        pattern?: Option<String>,
    }

    SettingChoice {
        value: Raw,
        name: String,
        says?: Option<String>,
    }

    enum Applies { Now = "now", NextSession = "next_session", Restart = "restart" }

    enum EntryType { Text = "text", Path = "path" }
}

/// Whether an entry of `profile.env` with this name is a secret.
pub fn is_secret_name(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["KEY", "TOKEN", "SECRET", "AUTH"]
        .iter()
        .any(|part| name.contains(part))
}

/// Whether the whole value of this setting is a secret.
pub fn is_secret_setting(key: &str) -> bool {
    static SECRET: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
        let every = crate::types::tables()
            .into_iter()
            .flat_map(|(_, tables)| tables.settings);
        let secret = every.filter(|row| row.r#type == SettingType::Secret);
        secret.map(|row| row.key).collect()
    });
    SECRET.contains(key)
}

/// One setting as it is declared: the columns of the contract. A service brings its own settings
/// as data in the same form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingRow {
    pub key: String,
    /// The kind of object it belongs to.
    pub of: SettingOfKind,
    pub group: String,
    pub name: String,
    pub says: String,
    pub r#type: SettingType,
    /// What each entry of a list, or each value of a map, is. The contract has no column for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<EntryType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<SettingBounds>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<SettingChoice>,
    /// Null means none, and none is inside every bound.
    pub default: Value,
    pub right: Right,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    pub applies: Applies,
    /// Key of a setting that has to be on first. On is any value but false, null and `off`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs: Option<String>,
    /// Its key before 1.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    #[serde(flatten)]
    pub extra: Extra,
}

impl SettingRow {
    /// A setting without a default and a bound, changed with the right `settings`, that applies at
    /// once. Its group is the first word of its key.
    pub fn new(key: &str, of: SettingOfKind, r#type: SettingType, name: &str, says: &str) -> Self {
        Self {
            key: key.to_owned(),
            of,
            group: key.split('.').next().unwrap_or(key).to_owned(),
            name: name.to_owned(),
            says: says.trim().to_owned(),
            r#type,
            entries: None,
            unit: None,
            bounds: None,
            choices: Vec::new(),
            default: Value::Null,
            right: Right::Settings,
            risk: None,
            applies: Applies::Now,
            needs: None,
            was: None,
            extra: Extra::default(),
        }
    }

    fn bounds(&mut self) -> &mut SettingBounds {
        self.bounds.get_or_insert_with(|| SettingBounds {
            min: None,
            max: None,
            step: None,
            pattern: None,
            extra: Extra::default(),
        })
    }

    pub(in crate::types) fn entries(mut self, entries: EntryType) -> Self {
        self.entries = Some(entries);
        self
    }

    pub(in crate::types) fn unit(mut self, unit: &str) -> Self {
        self.unit = Some(unit.to_owned());
        self
    }

    pub(in crate::types) fn min(mut self, min: u32) -> Self {
        self.bounds().min = Some(min.into());
        self
    }

    pub(in crate::types) fn max(mut self, max: u32) -> Self {
        self.bounds().max = Some(max.into());
        self
    }

    pub(in crate::types) fn step(mut self, step: u32) -> Self {
        self.bounds().step = Some(step.into());
        self
    }

    pub(in crate::types) fn pattern(mut self, pattern: &str) -> Self {
        self.bounds().pattern = Some(pattern.to_owned());
        self
    }

    pub(in crate::types) fn choice(mut self, value: &str, name: &str, says: Option<&str>) -> Self {
        self.choices.push(SettingChoice {
            value: Raw::new(value.into()),
            name: name.to_owned(),
            says: says.map(str::to_owned),
            extra: Extra::default(),
        });
        self
    }

    pub(in crate::types) fn default(mut self, default: impl Into<Value>) -> Self {
        self.default = default.into();
        self
    }

    pub(in crate::types) fn right(mut self, right: Right) -> Self {
        self.right = right;
        self
    }

    pub(in crate::types) fn risk(mut self, risk: &str) -> Self {
        self.risk = Some(risk.to_owned());
        self
    }

    pub(in crate::types) fn applies(mut self, applies: Applies) -> Self {
        self.applies = applies;
        self
    }

    pub(in crate::types) fn needs(mut self, needs: &str) -> Self {
        self.needs = Some(needs.to_owned());
        self
    }

    pub(in crate::types) fn was(mut self, was: &str) -> Self {
        self.was = Some(was.to_owned());
        self
    }
}

/// Declares the settings of a domain and `fn settings()`, which gives their rows:
///
/// ```text
/// settings! {
///     /// How often clauth reads every profile's usage.
///     "usage.refresh_every" (Host, Number, "Refresh every") {
///         unit("seconds"), min(10), max(3_600), default(90),
///     }
/// }
/// ```
///
/// The doc comment is what the setting `says`; without one it is empty and `clauth api --open`
/// lists it. The parentheses hold what it is of, its type and its name. Every column that
/// differs from [`SettingRow::new`] is a call in the braces.
macro_rules! settings {
    (@says) => { "" };
    (@says $says:literal) => { $says };
    ($(
        $(#[doc = $says:literal])?
        $key:literal ($of:ident, $type:ident, $name:literal) { $($column:ident($($value:tt)*)),* $(,)? }
    )+) => {
        fn settings() -> Vec<$crate::types::setting::SettingRow> {
            vec![$(
                $crate::types::setting::SettingRow::new(
                    $key,
                    $crate::types::setting::SettingOfKind::$of,
                    $crate::types::setting::SettingType::$type,
                    $name,
                    $crate::types::setting::settings!(@says $($says)?),
                )$(.$column($($value)*))*
            ),+]
        }
    };
}

pub(in crate::types) use settings;

actions! {
    /// A setting names its own right where another one is needed.
    action SettingSet = "setting.set" (on Setting, right Settings) { form: Some(Form::Flow) }
    with SettingSetInput {
        value: Raw,
    }
    asks SettingSetAsk { Risk = "risk" }
    refuses SettingSetRefusal {
        Invalid = "invalid", NeedsAnother = "needs_another", FromEnvironment = "from_environment",
    }
    expect ["value", "stored"]

    action SettingReset = "setting.reset" (on Setting, right Settings) {
        form: Some(Form::Apply),
    }
    refuses SettingResetRefusal { FromEnvironment = "from_environment" }
    expect ["value", "stored"]
}

tables!(actions);
