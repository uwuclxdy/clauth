#![expect(
    clippy::disallowed_methods,
    reason = "a test makes and reads the files that it is about"
)]

use std::{fs, path::Path, time::Duration};

use serde_json::Value;

use super::*;
use crate::{
    platform::{Clock, Home, TempHome},
    types::{
        action::ActionId,
        common::Time,
        private::{
            ConfigKey, ConfigWrite, Expected, KeyWrite, ProfileEntry, Reading, Row, SeenWindow,
        },
        profile::ProfileId,
    },
};

fn now() -> Time {
    "2026-12-29T10:11:12.000Z".parse().unwrap()
}

/// The names of everything that `state` holds.
fn files(home: &Home) -> Vec<String> {
    let entries = fs::read_dir(home.state()).unwrap();
    let mut names: Vec<_> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn patched(path: &Path, bytes: &[(usize, u8)]) {
    let mut file = fs::read(path).unwrap();
    for (place, byte) in bytes {
        file[*place] = *byte;
    }
    fs::write(path, file).unwrap();
}

/// Protects everything that clauth remembers: only a database that is damaged is moved aside, and
/// even that one keeps its bytes.
#[test]
fn a_database_is_moved_aside_only_when_it_is_damaged() {
    let temp = TempHome::new();
    let home = temp.home();
    let file = home.database();
    let begin = || {
        let probed = probe(home).unwrap();
        Database::open(home, probed, now()).unwrap()
    };
    let row = Row::ForgetAction {
        id: ActionId::new("a").unwrap(),
        seq: 0,
    };
    let open = begin();
    open.database
        .commit(&Batch {
            rows: vec![row],
            ..Batch::default()
        })
        .unwrap();

    // Locked: somebody has it open.
    let before = files(home);
    assert!(matches!(probe(home), Err(Error::Locked { .. })));
    open.database.close();
    drop(open);
    let good = fs::read(&file).unwrap();

    // Newer: the format in both headers.
    patched(&file, &[(64, 4), (192, 4)]);
    assert!(matches!(
        probe(home),
        Err(Error::NewerDatabase {
            found: 4,
            known: 3,
            ..
        })
    ));

    // Not readable: something else stands in its place.
    fs::remove_file(&file).unwrap();
    fs::create_dir_all(&file).unwrap();
    assert!(matches!(probe(home), Err(Error::Io { .. })));
    fs::remove_dir(&file).unwrap();
    // None of it moved a file. Closing wrote the database, so its bytes are held against that.
    fs::write(&file, &good).unwrap();
    assert_eq!(files(home), before);
    assert_eq!(probe(home).unwrap(), Probed::Sound);
    assert_eq!(fs::read(&file).unwrap(), good, "looking changes nothing");

    // Damaged: it stands beside the new one with its bytes.
    let cut = &good[..good.len() / 2];
    fs::write(&file, cut).unwrap();
    let opened = begin();
    let recovered = opened.recovered.unwrap();
    assert_eq!(
        recovered.from.file_name().unwrap(),
        "clauth.redb.damaged-20261229T101112Z"
    );
    assert_eq!(fs::read(&recovered.from).unwrap(), cut);
    opened.database.close();
    assert_eq!(probe(home).unwrap(), Probed::Sound);
}

/// Protects the usage that a status line left: a file goes only when it says nothing more than the
/// reading that was taken in.
#[test]
fn a_newer_reading_is_not_taken_away_with_an_older_one() {
    let temp = TempHome::new();
    let home = temp.home();
    let file = home.reading_of("s").unwrap();
    fs::create_dir_all(home.readings()).unwrap();
    let reading = |chat: &str, used, resets_at| Reading {
        v: Reading::V,
        session: "s".to_owned(),
        chat: chat.to_owned(),
        five_hour: Some(SeenWindow { used, resets_at }),
        seven_day: None,
    };
    let taken = reading("c", 40.0, 1_000);
    for (name, there, stays) in [
        ("the same", reading("c", 40.0, 1_000), false),
        ("an older one", reading("c", 39.0, 1_000), false),
        ("one of the window before", reading("c", 99.0, 399), false),
        ("a newer one", reading("c", 41.0, 1_000), true),
        ("a newer one, its reset off", reading("c", 41.0, 400), true),
        (
            "an older one, its reset off",
            reading("c", 39.0, 1_600),
            false,
        ),
        ("one of the next window", reading("c", 1.0, 1_601), true),
        ("one of another chat", reading("d", 40.0, 1_000), true),
    ] {
        fs::write(&file, serde_json::to_vec(&there).unwrap()).unwrap();
        forget_reading(home, &taken).unwrap();
        assert_eq!(fs::exists(&file).unwrap(), stays, "{name}");
    }
}

const WRITTEN: &str = "# by hand

[profiles.prf_a]
# the lab pays
name = \"work\"   # its name
harness = \"claude\"
colour = \"blue\"

[profiles.prf_b]
name = \"home\"

[other]
kept = [1,  2]
";

/// Protects the files that a person writes: a note changes one line, and a save meanwhile is never
/// written over.
#[test]
fn a_write_leaves_the_rest_of_a_persons_file_alone() {
    a_file_that_is_being_saved_loses_nothing();
    let temp = TempHome::new();
    let home = temp.home();
    let file = home.profiles_toml();
    fs::create_dir_all(home.config()).unwrap();
    // The note, and what it has to be before: `None` for no word of it, a null for none.
    let write = |id: &str, note: Option<&str>, expected: Option<Value>| ConfigWrite {
        key: ConfigKey {
            profile: Some(ProfileId::new(id).unwrap()),
            key: "note".to_owned(),
        },
        value: note.into(),
        expected: expected.map(|value| Expected { value }),
        is_name: false,
    };
    let clock = || Clock::fake(Clock::real().wall());
    // Each time as if somebody read them for the first time.
    let read = || {
        ConfigFiles::of(home, clock())
            .read(&mut none_loose)
            .unwrap()
            .0
    };
    let set = |id: &str, note, expected| {
        let files = ConfigFiles::of(home, clock());
        files
            .write(&write(id, note, expected), &mut |_, _| Ok(()))
            .0
    };
    for text in [
        WRITTEN.to_owned(),
        WRITTEN.replace('\n', "\r\n"),
        WRITTEN.trim_end().to_owned(),
        "[profiles.prf_a]\nname = \"a\"\n[profiles.prf_b]\nname = \"b\"".to_owned(),
    ] {
        for id in ["prf_a", "prf_b"] {
            fs::write(&file, &text).unwrap();
            assert_eq!(
                set(id, Some("a \"b\"\nc"), Some(Value::Null)),
                KeyWrite::Written
            );
            let with = fs::read_to_string(&file).unwrap();
            assert_eq!(read().profiles.len(), 2, "{with}");
            assert_eq!(set(id, None, None), KeyWrite::Written);
            assert_eq!(fs::read_to_string(&file).unwrap(), text, "{id}");
        }
    }

    // A person's own words around the note stay, however the profile is written.
    for (head, key, tail) in [
        ("[profiles.prf_a]\n", "note", "\n"),
        ("profiles.prf_a.name = \"a\"\n", "profiles.prf_a.note", "\n"),
        ("[profiles]\nprf_a = {\n", "note", "\n}\n"),
    ] {
        for (note, line) in [
            (Some("y"), format!("{key} = \"y\" ")),
            (None, String::new()),
        ] {
            fs::write(&file, format!("{head}# why\n{key} = \"x\" # and how{tail}")).unwrap();
            assert_eq!(set("prf_a", note, None), KeyWrite::Written);
            let want = format!("{head}# why\n{line}# and how{tail}");
            assert_eq!(fs::read_to_string(&file).unwrap(), want);
        }
    }
    // The blank line before a last line without its end is the person's too.
    let above = "profiles.prf_a.name = \"a\"\n";
    fs::write(&file, format!("{above}\nprofiles.prf_a.note = \"x\"")).unwrap();
    assert_eq!(set("prf_a", None, None), KeyWrite::Written);
    assert_eq!(fs::read_to_string(&file).unwrap(), above);

    // A person saves after the file was read and before the new one stands in its place.
    fs::write(&file, WRITTEN).unwrap();
    let mut saves = 0;
    let mut meanwhile = || {
        if saves == 0 {
            fs::write(&file, WRITTEN.replace("blue", "red")).unwrap();
        }
        saves += 1;
    };
    let files = ConfigFiles::of(home, clock());
    let late = write("prf_a", Some("late"), None);
    let (written, _) = files.write_while(&late, &mut |_, _| Ok(()), &mut meanwhile);
    assert_eq!((written, saves), (KeyWrite::Written, 2));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        WRITTEN.replace("\"blue\"\n", "\"red\"\nnote = \"late\"\n")
    );

    // The variables of a profile change one by one, and what a person wrote around them stays.
    for (text, want) in [
        (
            "[profiles.prf_a.env]\n# why\nA = \"1\" # a\nGONE = \"x\"\nA_KEY = \"s\" # k\n",
            "[profiles.prf_a.env]\n# why\nA = \"2\" # a\nA_KEY = \"\" # k\nNEW = \"n\"\n",
        ),
        (
            "[profiles.prf_a]\n# why\nenv.A = \"1\" # a\nenv.GONE = \"x\"\nenv.A_KEY = \"s\" # k\n",
            "[profiles.prf_a]\n# why\nenv.A = \"2\" # a\nenv.A_KEY = \"\" # k\nenv.NEW = \"n\"\n",
        ),
        (
            "[profiles]\nprf_a = { env = { A = \"1\", GONE = \"x\", A_KEY = \"s\" }, note = \"n\" } # b\n",
            "[profiles]\nprf_a = { env = { A = \"2\", A_KEY = \"\" , NEW = \"n\" }, note = \"n\" } # b\n",
        ),
    ] {
        fs::write(&file, text).unwrap();
        let env = ConfigWrite {
            key: ConfigKey {
                profile: Some(ProfileId::new("prf_a").unwrap()),
                key: "env".to_owned(),
            },
            value: serde_json::json!({ "A": "2", "A_KEY": null, "NEW": "n" }),
            expected: None,
            is_name: false,
        };
        let files = ConfigFiles::of(home, clock());
        assert_eq!(files.write(&env, &mut |_, _| Ok(())).0, KeyWrite::Written);
        assert_eq!(fs::read_to_string(&file).unwrap(), want);
    }

    // A name is taken as a person sees it: a profile without one has its id.
    fs::write(&file, "[profiles.prf_a]\n[profiles.prf_b]\nname = \"b\"\n").unwrap();
    let mut name = write("prf_b", Some("PRF_A"), None);
    (name.key.key, name.is_name) = ("name".to_owned(), true);
    let files = ConfigFiles::of(home, clock());
    assert_eq!(files.write(&name, &mut |_, _| Ok(())).0, KeyWrite::Taken);
}

fn none_loose(_: &ProfileEntry, _: LooseSecrets) -> std::io::Result<()> {
    panic!("no secret stands in the file")
}

/// A program that saves in place empties the file first and takes its time: nothing goes meanwhile,
/// and clauth writes over no half of one.
fn a_file_that_is_being_saved_loses_nothing() {
    const SETTINGS: &str = "# mine\nusage.refresh_every = 60\n";
    let temp = TempHome::new();
    let home = temp.home();
    fs::create_dir_all(home.config()).unwrap();
    let clock = Clock::fake(Clock::real().wall());
    let files = ConfigFiles::of(home, clock.clone());
    let half = WRITTEN.split_once("name = \"home\"").unwrap().0;
    let seen = || {
        let (config, again) = files.read(&mut none_loose).unwrap();
        (config.profiles.len(), config.settings.len(), again)
    };
    let (profiles, settings) = (home.profiles_toml(), home.settings_toml());
    let save = |file: &Path, text: &str| fs::write(file, text).unwrap();
    save(&profiles, WRITTEN);
    save(&settings, SETTINGS);
    // `usage` and the key in it.
    assert_eq!(seen(), (2, 2, None));
    let (almost, rest) = (Duration::from_millis(1_999), Duration::from_millis(1));
    for (file, first, then) in [
        (&profiles, "", (0, 2, None)),
        (&profiles, half, (2, 2, None)),
        (&settings, "", (2, 0, None)),
        (&settings, "# mine\nusage.ref", (2, 2, None)),
    ] {
        // The save comes to its end, however late.
        let whole = fs::read_to_string(file).unwrap();
        save(file, first);
        assert_eq!(seen(), (2, 2, Some(almost + rest)), "{first:?}");
        clock.step(almost);
        assert_eq!(seen(), (2, 2, Some(rest)), "{first:?}");
        save(file, &whole);
        assert_eq!(seen(), (2, 2, None), "{first:?}");
        // Another time nothing comes any more, so that is what the person wrote.
        save(file, first);
        seen();
        clock.step(almost + rest);
        if let Ok((config, again)) = files.read(&mut none_loose) {
            let now = (config.profiles.len(), config.settings.len(), again);
            assert_eq!(now, then, "{first:?}");
        } else {
            assert!(first.ends_with("ref"), "it is no TOML");
        }
        save(file, &whole);
        assert_eq!(seen(), (2, 2, None), "what comes back counts at once");
    }
    // One who writes waits for the end of the save too. Each look of it lets 50 ms pass.
    let write = ConfigWrite {
        key: ConfigKey {
            profile: None,
            key: "usage.refresh_every".to_owned(),
        },
        value: 90.into(),
        expected: None,
        is_name: false,
    };
    let more = format!("{SETTINGS}b = 1\n");
    save(&settings, &more);
    let calm = clock.boot() + Duration::from_millis(250);
    let done = files.write(&write, &mut |_, _| Ok(())).0;
    assert_eq!(done, KeyWrite::Written);
    assert_eq!(clock.boot(), calm);
    let written = more.replace("60", "90");
    assert_eq!(fs::read_to_string(&settings).unwrap(), written);
}
