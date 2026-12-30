//! `config/profiles.toml` and `config/settings.toml`, which a person may edit. A write changes one
//! key and leaves every other byte as it is.
//!
//! A program that saves in place empties the file first and fills it a moment later. So what stands
//! there does not always count, and [`ConfigFiles`] remembers what did:
//!
//! | the bytes | count |
//! |---|---|
//! | add or change something | at once |
//! | lack something that was known, or cannot be read | once they have stood for 2 s |
//! | are to be written over | once they have stood for 250 ms, unless clauth wrote them |

use std::{
    collections::BTreeMap,
    fmt, io,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use serde_json::{Map, Value, json};
use toml_edit::{Array, Document, InlineTable, Item, TableLike};

use super::{Error, place_of};
use crate::{
    platform::{
        Clock, Durable, Home, Replaced, contents_if_any, follow, replace_if_still, written_at,
    },
    types::{
        common::{Date, Harness, Number, OpenEnum, Secret},
        private::{Config, ConfigWrite, KeyWrite, ProfileEntry, Written},
        profile::ProfileId,
        setting::is_secret_name,
    },
};

/// How long the same bytes have to stand before what they lack is gone.
const GONE_AFTER: Duration = Duration::from_secs(2);
/// How long before clauth writes over them.
const CALM_AFTER: Duration = Duration::from_millis(250);
/// How long until a file that somebody is saving is looked at once more.
const LOOK_AGAIN: Duration = Duration::from_millis(50);
/// How long a write waits for the end of a save. A program that saves all the time wins.
const GIVE_UP: Duration = Duration::from_secs(6);

/// The table with a table for each profile.
const PROFILES: &str = "profiles";
/// The key of a profile's variables.
const ENV: &str = "env";

/// Secrets that a person wrote into the table of a profile, by the names of their variables.
pub type LooseSecrets = Vec<(String, Secret)>;

/// What `profiles.toml` says.
type Profiles = (Vec<ProfileEntry>, Vec<(ProfileId, LooseSecrets)>);

/// Takes such secrets to where they belong. After an error they stay in the file.
type Keep<'a> = &'a mut dyn FnMut(&ProfileEntry, LooseSecrets) -> io::Result<()>;

/// What has to happen before a key of this profile changes. The secrets are those that still stand
/// in its table.
type First<'a> = &'a mut dyn FnMut(&ProfileEntry, &[(String, Secret)]) -> Result<(), KeyWrite>;

/// Both files and what counts of them. It alone reads and writes them, so nobody can forget what
/// was known. Its calls block.
#[derive(Debug)]
pub struct ConfigFiles {
    clock: Clock,
    both: Mutex<Both>,
}

#[derive(Debug)]
struct Both {
    profiles: Seen<Profiles>,
    settings: Seen<BTreeMap<String, Written>>,
}

/// One file as it was seen.
struct Seen<T> {
    file: PathBuf,
    parse: fn(&Path, &str) -> Result<T, Error>,
    /// Every value that counted last. A look that lacks one of them has to wait.
    known: Value,
    /// `None` until a look counted.
    counts: Option<Counts<T>>,
    /// Bytes that do not count yet, and since when they stand there.
    newer: Option<(Option<Vec<u8>>, Duration)>,
}

struct Counts<T> {
    /// `None` where there was no file.
    text: Option<String>,
    found: T,
    since: Duration,
}

impl<T> fmt::Debug for Seen<T> {
    // A person may have written a secret into it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Seen({})", self.file.display())
    }
}

impl<T> Seen<T> {
    fn new(file: PathBuf, parse: fn(&Path, &str) -> Result<T, Error>) -> Self {
        Self {
            file,
            parse,
            known: json!({}),
            counts: None,
            newer: None,
        }
    }

    /// Looks at the file: how long until what stands there may count, `None` when it does. The
    /// error: it has stood long enough and is not what it should be. What counted goes on counting.
    fn look(&mut self, clock: &Clock) -> Result<Option<Duration>, Error> {
        let bytes = contents_if_any(&self.file).map_err(Error::io(&self.file))?;
        let is_same =
            |counts: &Counts<T>| counts.text.as_deref().map(str::as_bytes) == bytes.as_deref();
        if self.counts.as_ref().is_some_and(is_same) {
            self.newer = None;
            return Ok(None);
        }
        let now = clock.boot();
        let since = match &self.newer {
            Some((before, since)) if *before == bytes => *since,
            // Nobody has looked yet, so the file itself says when it was saved.
            None if self.counts.is_none() => now.saturating_sub(self.age(clock)),
            _ => now,
        };
        let text = bytes.clone().map(|bytes| text_of(&self.file, bytes));
        let read = text.transpose().and_then(|text| {
            let whole = text.as_deref().unwrap_or_default();
            let found = (self.parse)(&self.file, whole)?;
            Ok((values_of(whole).unwrap_or_default(), found, text))
        });
        let nothing = json!({});
        let values = read.as_ref().map_or(&nothing, |(values, ..)| values);
        let needs = if !has_all(&self.known, values) {
            GONE_AFTER
        } else if read.is_err() || (bytes.is_some() && *values == nothing) {
            CALM_AFTER
        } else {
            Duration::ZERO
        };
        let left = needs.saturating_sub(now.saturating_sub(since));
        self.newer = Some((bytes, since));
        if !left.is_zero() {
            return Ok(Some(left));
        }
        let (values, found, text) = read?;
        self.known = values;
        self.counts = Some(Counts { text, found, since });
        self.newer = None;
        Ok(None)
    }

    /// How long ago the file was saved, or taken away.
    fn age(&self, clock: &Clock) -> Duration {
        let folder = self.file.parent().unwrap_or(&self.file);
        let saved = written_at(&self.file).or_else(|_| written_at(folder));
        saved.map_or(Duration::MAX, |at| {
            let age = clock.wall().as_millis().saturating_sub(at.as_millis());
            Duration::from_millis(age.try_into().unwrap_or_default())
        })
    }

    /// The same for a write: how long until clauth may write over what stands there.
    fn look_to_write(&mut self, clock: &Clock) -> Result<Option<Duration>, Error> {
        let left = self.look(clock)?;
        let calm = self.counts.as_ref().map(|counts| {
            let stood = clock.boot().saturating_sub(counts.since);
            CALM_AFTER.saturating_sub(stood)
        });
        Ok(left.or(calm).filter(|left| !left.is_zero()))
    }

    /// Puts an edited text in the place of the one that counts, unless somebody saved meanwhile.
    fn edit(
        &mut self,
        edit: Edit<'_, T>,
        meanwhile: &mut dyn FnMut(),
    ) -> Result<Replaced, KeyWrite> {
        let counts = self.counts.as_ref().ok_or(KeyWrite::Unreadable)?;
        let before = counts.text.as_deref().unwrap_or_default();
        let text = edit(before, &self.known, &counts.found)?;
        let found = (self.parse)(&self.file, &text).map_err(|_| KeyWrite::Unreadable)?;
        meanwhile();
        let replaced = follow(&self.file).and_then(|file| {
            replace_if_still(&file, before.as_bytes(), text.as_bytes(), Durable::Yes)
        });
        let replaced = replaced.map_err(|_| KeyWrite::NotSaved)?;
        if replaced == Replaced::Yes {
            self.known = values_of(&text).unwrap_or_default();
            self.counts = Some(Counts {
                text: Some(text),
                found,
                // Nobody is in the middle of saving what clauth wrote.
                since: Duration::ZERO,
            });
        }
        Ok(replaced)
    }
}

/// Changes the text of a file, whose values and meaning come with it, or says what came instead.
type Edit<'a, T> = &'a mut dyn FnMut(&str, &Value, &T) -> Result<String, KeyWrite>;

impl ConfigFiles {
    /// Reads nothing yet. The clock is the real one, whatever the engine goes by: a person's
    /// program needs its time.
    pub fn of(home: &Home, clock: Clock) -> Self {
        Self {
            clock,
            both: Mutex::new(Both {
                profiles: Seen::new(home.profiles_toml(), profiles_in),
                settings: Seen::new(home.settings_toml(), settings_in),
            }),
        }
    }

    /// Says what the files are known to hold from before the first look.
    pub fn expect<'a>(
        &self,
        profiles: impl Iterator<Item = &'a ProfileId>,
        settings: impl Iterator<Item = &'a str>,
    ) {
        let mut both = self.both();
        for profile in profiles {
            put(
                &mut both.profiles.known,
                &[PROFILES, profile.as_str()],
                &json!({}),
            );
        }
        for key in settings {
            let path: Vec<&str> = key.split('.').collect();
            put(&mut both.settings.known, &path, &json!({}));
        }
    }

    fn both(&self) -> MutexGuard<'_, Both> {
        self.both.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What counts now, and after which time to look again where that may be something else then.
    /// Before anything counts it waits. A secret that stands in a table goes to `keep`, and only
    /// its name stays.
    pub fn read(&self, keep: Keep<'_>) -> Result<(Config, Option<Duration>), Error> {
        let give_up = self.clock.boot().saturating_add(GIVE_UP);
        loop {
            let mut both = self.both();
            let profiles = both.profiles.look(&self.clock)?;
            let settings = both.settings.look(&self.clock)?;
            let tidied = both.tidy(&self.clock, keep);
            let again = [profiles, settings, tidied].into_iter().flatten().min();
            if let Some(config) = both.config() {
                return Ok((config, again));
            }
            let file = both.profiles.file.clone();
            drop(both);
            if self.clock.boot() >= give_up {
                return Err(Error::io(file)(io::ErrorKind::ResourceBusy.into()));
            }
            self.clock.nap(LOOK_AGAIN);
        }
    }

    /// Changes one key, and says what counts then. `first` happens before the file has the new
    /// value, while the profile of the key stands in it for certain.
    pub fn write(&self, write: &ConfigWrite, first: First<'_>) -> (KeyWrite, Config) {
        self.write_while(write, first, &mut || {})
    }

    /// The same, with something that happens after the file was read.
    pub(super) fn write_while(
        &self,
        write: &ConfigWrite,
        first: First<'_>,
        meanwhile: &mut dyn FnMut(),
    ) -> (KeyWrite, Config) {
        let value = without_nulls(write.value.clone());
        let key = write.key.key.as_str();
        let written = if let Some(profile) = &write.key.profile {
            let path = [PROFILES, profile.as_str(), key];
            self.change(
                |both| &mut both.profiles,
                &mut |text, whole, (entries, loose): &Profiles| {
                    let entry = entries.iter().find(|entry| entry.id == *profile);
                    let loose = loose.iter().find(|(owner, _)| owner == profile);
                    let entry = entry.ok_or(KeyWrite::NoProfile)?;
                    let is_new = is_to_be_written(whole, &path, write, &value)?;
                    let mut others = entries.iter().filter(|other| other.id != *profile);
                    let name = value.as_str().filter(|_| write.is_name && is_new);
                    let has_it = |name| others.any(|other| other.name.eq_ignore_ascii_case(name));
                    if name.is_some_and(has_it) {
                        return Err(KeyWrite::Taken);
                    }
                    first(entry, loose.map_or(&[], |(_, secrets)| secrets))?;
                    if !is_new {
                        return Err(KeyWrite::Written);
                    }
                    with_value(text, whole, &path, &value)
                },
                meanwhile,
            )
        } else {
            let path: Vec<&str> = key.split('.').collect();
            self.change(
                |both| &mut both.settings,
                &mut |text, whole, _| {
                    if !is_to_be_written(whole, &path, write, &value)? {
                        return Err(KeyWrite::Written);
                    }
                    with_value(text, whole, &path, &value)
                },
                meanwhile,
            )
        };
        (written, self.both().config().unwrap_or_default())
    }

    /// Takes the table of a profile out of `profiles.toml`, and says what counts then. One that is
    /// not there is fine.
    pub fn drop_profile(&self, profile: &ProfileId) -> (KeyWrite, Config) {
        let dropped = self.change(
            |both| &mut both.profiles,
            &mut |text, whole, (entries, _): &Profiles| {
                if !entries.iter().any(|entry| entry.id == *profile) {
                    return Err(KeyWrite::Written);
                }
                let edits = [without_table_and_words, without_table];
                let edited = edits.iter().filter_map(|edit| edit(text, profile.as_str()));
                let mut wanted = whole.clone();
                put(&mut wanted, &[PROFILES, profile.as_str()], &Value::Null);
                first_that_says(edited, &wanted).ok_or(KeyWrite::Unreadable)
            },
            &mut || {},
        );
        (dropped, self.both().config().unwrap_or_default())
    }

    /// Changes a file, once nobody is in the middle of saving it.
    fn change<T>(
        &self,
        pick: fn(&mut Both) -> &mut Seen<T>,
        edit: Edit<'_, T>,
        meanwhile: &mut dyn FnMut(),
    ) -> KeyWrite {
        let give_up = self.clock.boot().saturating_add(GIVE_UP);
        loop {
            let mut both = self.both();
            let seen = pick(&mut both);
            let left = match seen.look_to_write(&self.clock) {
                Ok(None) => match seen.edit(&mut *edit, meanwhile) {
                    Ok(Replaced::Yes) => return KeyWrite::Written,
                    Ok(Replaced::ChangedMeanwhile) => Duration::ZERO,
                    Err(instead) => return instead,
                },
                Ok(Some(left)) => left,
                Err(_) => return KeyWrite::Unreadable,
            };
            drop(both);
            if self.clock.boot() >= give_up {
                return KeyWrite::NotSaved;
            }
            self.clock.nap(left.min(LOOK_AGAIN));
        }
    }
}

impl Both {
    /// What counts of both, `None` before the first look that does.
    fn config(&self) -> Option<Config> {
        Some(Config {
            profiles: self.profiles.counts.as_ref()?.found.0.clone(),
            settings: self.settings.counts.as_ref()?.found.clone(),
        })
    }

    /// Lets every secret out of the file that `keep` took, once nobody is in the middle of saving
    /// it, and says after which time to try again.
    fn tidy(&mut self, clock: &Clock, keep: Keep<'_>) -> Option<Duration> {
        let counts = self.profiles.counts.as_ref()?;
        if counts.found.1.is_empty() {
            return None;
        }
        if let Some(left) = self.profiles.look_to_write(clock).ok()? {
            return Some(left);
        }
        let tidied = self.profiles.edit(
            &mut |text, before, (entries, loose)| {
                let (mut text, mut whole) = (text.to_owned(), before.clone());
                for (owner, secrets) in loose {
                    let entry = entries.iter().find(|entry| entry.id == *owner);
                    // It leaves the file only once it lies elsewhere.
                    if entry.is_none_or(|entry| keep(entry, secrets.clone()).is_err()) {
                        continue;
                    }
                    for (name, _) in secrets {
                        let path = [PROFILES, owner.as_str(), ENV, name];
                        text = with_value(&text, &whole, &path, &json!(""))?;
                        put(&mut whole, &path, &json!(""));
                    }
                }
                // Nothing moved.
                (whole != *before).then_some(text).ok_or(KeyWrite::Written)
            },
            &mut || {},
        );
        (tidied == Ok(Replaced::ChangedMeanwhile)).then_some(LOOK_AGAIN)
    }
}

/// Whether the value has to be written: not where it stands there already. What stands against it
/// is the error.
fn is_to_be_written(
    whole: &Value,
    path: &[&str],
    write: &ConfigWrite,
    value: &Value,
) -> Result<bool, KeyWrite> {
    let there = path.iter().try_fold(whole, |value, name| value.get(name));
    let there = there.unwrap_or(&Value::Null);
    if there == value {
        return Ok(false);
    }
    // What was expected came out of the entry of the profile.
    let shown = if write.key.profile.is_some() && write.key.key == ENV {
        &with_texts_alone(there.clone())
    } else {
        there
    };
    let is_expected = write
        .expected
        .as_ref()
        .is_none_or(|expected| without_nulls(expected.value.clone()) == *shown);
    is_expected.then_some(true).ok_or(KeyWrite::Moved)
}

/// The variables of a profile without what is no text: a person may have written a secret into it at
/// any depth, under any name. A `false` stands for it, which no variable can be.
fn with_texts_alone(env: Value) -> Value {
    match env {
        Value::Null => Value::Null,
        Value::Object(mut entries) => {
            for entry in entries.values_mut().filter(|entry| !entry.is_string()) {
                *entry = json!(false);
            }
            Value::Object(entries)
        }
        _ => json!(false),
    }
}

/// Whether every value of `known` stands in `now` too, whatever it is there.
fn has_all(known: &Value, now: &Value) -> bool {
    known.as_object().is_none_or(|known| {
        known.iter().all(|(name, known)| {
            let now = now.get(name);
            now.is_some_and(|now| has_all(known, now))
        })
    })
}

// ---- reading

fn text_of(file: &Path, bytes: Vec<u8>) -> Result<String, Error> {
    String::from_utf8(bytes).map_err(|_| malformed(file, "", None, "not UTF-8")) // PLACEHOLDER(copy)
}

fn document_of<'a>(file: &Path, text: &'a str) -> Result<Document<&'a str>, Error> {
    Document::parse(text).map_err(|error| malformed(file, text, error.span(), "not TOML")) // PLACEHOLDER(copy)
}

fn malformed(file: &Path, text: &str, at: Option<Range<usize>>, why: &'static str) -> Error {
    let (line, column) = place_of(text, at.map_or(0, |span| span.start));
    Error::Malformed {
        file: file.to_path_buf(),
        line,
        column,
        why,
    }
}

/// Every value below the table by its whole key. A map is there as one and by its entries.
fn collect(table: &dyn TableLike, above: &str, text: &str, into: &mut BTreeMap<String, Written>) {
    for (name, item) in table.iter() {
        let key = format!("{above}{name}");
        if let Some(table) = item.as_table_like() {
            collect(table, &format!("{key}."), text, into);
        }
        into.insert(key, written(item, text));
    }
}

fn written(item: &Item, text: &str) -> Written {
    Written {
        value: json_of(item),
        line: place_of(text, item.span().map_or(0, |span| span.start)).0,
    }
}

fn settings_in(file: &Path, text: &str) -> Result<BTreeMap<String, Written>, Error> {
    let mut settings = BTreeMap::new();
    let document = document_of(file, text)?;
    collect(document.as_table(), "", text, &mut settings);
    Ok(settings)
}

/// The profiles, and the secrets that stand among their variables: those are empty in the entries.
/// What is no text there never comes out of here.
fn profiles_in(file: &Path, text: &str) -> Result<Profiles, Error> {
    let document = document_of(file, text)?;
    let (mut entries, mut loose) = (Vec::new(), Vec::new());
    let Some(profiles) = document.get(PROFILES) else {
        return Ok((entries, loose));
    };
    let wrong = |item: &Item, why| malformed(file, text, item.span(), why);
    let table = profiles
        .as_table_like()
        .ok_or_else(|| wrong(profiles, "not a table"))?; // PLACEHOLDER(copy)
    for (key, item) in table.iter() {
        let id = ProfileId::new(key).map_err(|_| wrong(item, "not a profile id"))?; // PLACEHOLDER(copy)
        let fields = item
            .as_table_like()
            .ok_or_else(|| wrong(item, "not a table"))?; // PLACEHOLDER(copy)
        let word = |name: &str| match fields.get(name) {
            None => Ok(None),
            Some(item) => item
                .as_str()
                .map(|word| Some(word.to_owned()))
                .ok_or_else(|| wrong(item, "not a string")), // PLACEHOLDER(copy)
        };
        let is_disabled = fields.get("disabled").map_or(Ok(false), |item| {
            item.as_bool()
                .ok_or_else(|| wrong(item, "not true or false")) // PLACEHOLDER(copy)
        });
        // What a person mistyped here stops nothing: it counts as not set, and stays.
        let date = |name: &str| fields.get(name)?.as_str().and_then(date_of);
        let alert_at = fields.get("alert_at").and_then(|item| {
            let whole = item.as_integer().and_then(|at| u32::try_from(at).ok());
            whole
                .map(Number::from)
                .or_else(|| Number::new(item.as_float()?))
                .filter(|at| (0.0..=100.0).contains(&at.get()))
        });
        let mut keys: BTreeMap<String, Written> = fields
            .iter()
            .map(|(name, item)| (name.to_owned(), written(item, text)))
            .collect();
        let mut secrets = LooseSecrets::new();
        if let Some(env) = keys.get_mut(ENV) {
            env.value = with_texts_alone(env.value.take());
            for (name, value) in env.value.as_object_mut().into_iter().flatten() {
                if is_secret_name(name)
                    && let Some(text) = value.as_str().filter(|text| !text.is_empty())
                {
                    secrets.push((name.clone(), Secret::new(text)));
                    *value = json!("");
                }
            }
        }
        if !secrets.is_empty() {
            loose.push((id.clone(), secrets));
        }
        entries.push(ProfileEntry {
            name: word("name")?.unwrap_or_else(|| id.as_str().to_owned()),
            harness: Harness::meant(word("harness")?.map(|word| Harness::read(&word)).as_ref())
                .clone(),
            note: word("note")?,
            disabled: is_disabled?,
            alert_at,
            plan_ends: date("plan_ends"),
            plan_renews: date("plan_renews"),
            renews_yearly: fields.get("plan_period").and_then(Item::as_str) == Some("year"),
            keys,
            id,
        });
    }
    Ok((entries, loose))
}

/// A day as the contract's pattern has it: four digits, two and two.
fn date_of(text: &str) -> Option<Date> {
    let is_plain = text.len() == 10
        && text.bytes().enumerate().all(|(at, sign)| match at {
            4 | 7 => sign == b'-',
            _ => sign.is_ascii_digit(),
        });
    is_plain.then(|| text.parse().ok()).flatten()
}

// ---- values

fn values_of(text: &str) -> Option<Value> {
    Some(json_of(Document::parse(text).ok()?.as_item()))
}

fn json_of(item: &Item) -> Value {
    if let Some(table) = item.as_table_like() {
        let fields = table
            .iter()
            .map(|(name, item)| (name.to_owned(), json_of(item)));
        return Value::Object(fields.collect());
    }
    if let Some(tables) = item.as_array_of_tables() {
        let tables = tables
            .iter()
            .map(|table| json_of(&Item::Table(table.clone())));
        return Value::Array(tables.collect());
    }
    item.as_value().map_or(Value::Null, json_of_value)
}

fn json_of_value(value: &toml_edit::Value) -> Value {
    use toml_edit::Value as Toml;
    match value {
        Toml::String(text) => json!(text.value()),
        Toml::Integer(number) => json!(number.value()),
        Toml::Float(number) => json!(number.value()),
        Toml::Boolean(is) => json!(is.value()),
        Toml::Datetime(time) => json!(time.value().to_string()),
        Toml::Array(entries) => entries.iter().map(json_of_value).collect(),
        Toml::InlineTable(table) => json_of(&Item::Value(Toml::InlineTable(table.clone()))),
    }
}

/// `None` for a null, which TOML has none of.
fn to_toml(value: &Value) -> Option<toml_edit::Value> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(is) => (*is).into(),
        Value::Number(number) => match number.as_i64() {
            Some(whole) => whole.into(),
            None => number.as_f64()?.into(),
        },
        Value::String(text) => text.as_str().into(),
        Value::Array(entries) => entries.iter().filter_map(to_toml).collect::<Array>().into(),
        Value::Object(fields) => fields
            .iter()
            .filter_map(|(name, value)| Some((name.as_str(), to_toml(value)?)))
            .collect::<InlineTable>()
            .into(),
    })
}

/// A null in a map stands for a secret, whose name alone is written.
fn without_nulls(mut value: Value) -> Value {
    for field in value.as_object_mut().into_iter().flat_map(Map::values_mut) {
        if field.is_null() {
            *field = json!("");
        }
    }
    value
}

/// Whether an empty table is written or left out makes no difference.
fn without_empty(value: Value) -> Value {
    let Value::Object(fields) = value else {
        return value;
    };
    let fields = fields
        .into_iter()
        .map(|(name, value)| (name, without_empty(value)));
    Value::Object(fields.filter(|(_, value)| *value != json!({})).collect())
}

fn put(whole: &mut Value, path: &[&str], value: &Value) {
    let [name, below @ ..] = path else {
        return;
    };
    let Some(fields) = whole.as_object_mut() else {
        return;
    };
    if below.is_empty() && value.is_null() {
        fields.remove(*name);
    } else if below.is_empty() {
        fields.insert((*name).to_owned(), value.clone());
    } else {
        put(
            fields.entry(*name).or_insert_with(|| json!({})),
            below,
            value,
        );
    }
}

// ---- edits

/// The text with this value at the path. Of a map the entries are changed one by one, so that what
/// a person wrote around them stays.
fn with_value(text: &str, whole: &Value, path: &[&str], value: &Value) -> Result<String, KeyWrite> {
    let there = path.iter().try_fold(whole, |value, name| value.get(name));
    if let Some((before, after)) = there.and_then(Value::as_object).zip(value.as_object()) {
        let gone = before.keys().filter(|name| !after.contains_key(*name));
        let gone = gone.map(|name| (name, &Value::Null));
        let new = after
            .iter()
            .filter(|(name, value)| before.get(*name) != Some(value));
        let mut entries = gone.chain(new);
        let edited = entries.try_fold((text.to_owned(), whole.clone()), |so_far, (name, value)| {
            with_one(so_far, &[path, &[name]].concat(), value)
        });
        if let Some((edited, _)) = edited {
            return Ok(edited);
        }
    }
    let edited = with_one((text.to_owned(), whole.clone()), path, value);
    edited.map(|(edited, _)| edited).ok_or(KeyWrite::Unreadable)
}

/// The text and its values with another value at the path, `None` where no edit does just that.
fn with_one(
    (text, mut whole): (String, Value),
    path: &[&str],
    value: &Value,
) -> Option<(String, Value)> {
    put(&mut whole, path, value);
    let written = to_toml(value);
    let edits = [with_key, with_key_on_top, with_key_anywhere];
    let edited = edits
        .iter()
        .filter_map(|edit| edit(&text, path, written.as_ref()));
    Some((first_that_says(edited, &whole)?, whole))
}

/// The first of the texts that has these values and nothing else, whatever shape the person gave
/// it.
fn first_that_says(mut texts: impl Iterator<Item = String>, wanted: &Value) -> Option<String> {
    let wanted = without_empty(wanted.clone());
    texts.find(|text| values_of(text).is_some_and(|values| without_empty(values) == wanted))
}

fn without_table(text: &str, profile: &str) -> Option<String> {
    let mut document = Document::parse(text).ok()?.into_mut();
    let profiles = document.get_mut(PROFILES)?.as_table_like_mut()?;
    profiles.remove(profile)?;
    Some(document.to_string())
}

/// The words right above a table go with it. Those before a blank line are about something else,
/// and are put back where they stood.
fn without_table_and_words(text: &str, profile: &str) -> Option<String> {
    let document = Document::parse(text).ok()?;
    let table = document.get(PROFILES)?.get(profile)?.as_table()?;
    let above = table.decor().prefix()?.span()?;
    let words = &text[above.clone()];
    let blank = ["\n\n", "\n\r\n"].map(|blank| Some(words.rfind(blank)? + blank.len()));
    let kept = &words[..blank.into_iter().flatten().max()?];
    let mut edited = without_table(text, profile)?;
    edited.insert_str(above.start, kept);
    Some(edited)
}

/// The text with another value at the path: the value alone is exchanged, however it is written, and
/// one line is written or taken out. `None` where the key has no line of its own.
fn with_key(text: &str, path: &[&str], value: Option<&toml_edit::Value>) -> Option<String> {
    let document = Document::parse(text).ok()?;
    let (key, above) = path.split_last()?;
    let mut fields = document.as_item();
    for name in above {
        fields = fields.get(name)?;
    }
    let line_end = |from: usize| text[from..].find('\n').map_or(text.len(), |at| from + at);
    let written = value.map(|value| value.to_string().trim().to_owned());
    let (range, new) = match (fields.as_table_like()?.get_key_value(key), written) {
        (Some((_, item)), Some(written)) => (item.as_value()?.span()?, written),
        (Some((name, item)), None) => {
            let key_start = name.span()?.start;
            let start = text[..key_start].rfind('\n').map_or(0, |at| at + 1);
            let value_end = item.as_value()?.span()?.end;
            let end = line_end(value_end);
            let behind = text[value_end..end].trim_start_matches([' ', '\t', ',', '\r']);
            // Between braces other fields may stand on the line.
            let is_alone = text[start..key_start].trim().is_empty()
                && (behind.is_empty() || behind.starts_with('#'));
            if !fields.is_table() && !is_alone {
                return None;
            }
            if behind.starts_with('#') {
                // A remark beside the value stays.
                let remark = value_end + text[value_end..end].find('#')?;
                (start..remark, String::new())
            } else if end == text.len() {
                // The last line of a file without a line end: the one before it gets none either.
                let before = &text[..start];
                let before = before.strip_suffix('\n').unwrap_or(before);
                let before = before.strip_suffix('\r').unwrap_or(before);
                (before.len()..end, String::new())
            } else {
                (start..end + 1, String::new())
            }
        }
        (None, Some(written)) => {
            let table = fields.as_table()?;
            if table.is_dotted() || table.is_implicit() || above.is_empty() {
                return None;
            }
            let last = table
                .get_values()
                .iter()
                .filter_map(|(_, value)| value.span())
                .map(|span| span.end)
                .max()
                .or_else(|| table.span().map(|span| span.end))?;
            let end = line_end(last);
            let line_break = line_break_of(text, end);
            if end == text.len() {
                (end..end, format!("{line_break}{key} = {written}"))
            } else {
                (end + 1..end + 1, format!("{key} = {written}{line_break}"))
            }
        }
        (None, None) => return None,
    };
    let mut edited = text.to_owned();
    edited.replace_range(range, &new);
    Some(edited)
}

fn line_break_of(text: &str, line_end: usize) -> &'static str {
    if text[..line_end].ends_with('\r') || text.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

/// The text with a first line that holds the whole key.
fn with_key_on_top(text: &str, path: &[&str], value: Option<&toml_edit::Value>) -> Option<String> {
    let key = path.join(".");
    let value = value?.to_string();
    let line_break = line_break_of(text, 0);
    Some(format!("{key} = {}{line_break}{text}", value.trim()))
}

/// The same where the key has no line of its own, and where a new one has no table to stand in.
fn with_key_anywhere(
    text: &str,
    path: &[&str],
    value: Option<&toml_edit::Value>,
) -> Option<String> {
    let mut document = Document::parse(text).ok()?.into_mut();
    let (key, above) = path.split_last()?;
    let mut table: &mut dyn TableLike = document.as_table_mut();
    for name in above {
        table = table.get_mut(name)?.as_table_like_mut()?;
    }
    match value {
        Some(value) => {
            table.insert(key, Item::Value(value.clone()));
        }
        None => {
            table.remove(key);
        }
    }
    Some(document.to_string())
}
