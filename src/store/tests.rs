#![expect(
    clippy::disallowed_methods,
    reason = "a test makes and reads the files that it is about"
)]

use std::{fs, path::Path};

use super::*;
use crate::{
    platform::{Home, TempHome},
    types::{
        action::ActionId,
        common::{Given, Time},
        private::{NoteWrite, Reading, Row, SeenWindow},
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
        ("one of the window before", reading("c", 99.0, 999), false),
        ("a newer one", reading("c", 41.0, 1_000), true),
        ("one of the next window", reading("c", 1.0, 1_001), true),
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

/// Protects the file that a person writes: a note changes one line of it, and a save meanwhile is
/// never written over.
#[test]
fn a_note_leaves_the_rest_of_profiles_toml_alone() {
    let temp = TempHome::new();
    let home = temp.home();
    let file = home.profiles_toml();
    fs::create_dir_all(home.config()).unwrap();
    let set =
        |id: &str, note, expected| set_note(home, &ProfileId::new(id).unwrap(), note, expected).0;
    for text in [
        WRITTEN.to_owned(),
        WRITTEN.replace('\n', "\r\n"),
        WRITTEN.trim_end().to_owned(),
        "[profiles.prf_a]\nname = \"a\"\n[profiles.prf_b]\nname = \"b\"".to_owned(),
    ] {
        for id in ["prf_a", "prf_b"] {
            fs::write(&file, &text).unwrap();
            assert_eq!(
                set(id, Some("a \"b\"\nc"), &Given::Null),
                NoteWrite::Written
            );
            let with = fs::read_to_string(&file).unwrap();
            assert_eq!(read_profiles(home).unwrap().len(), 2, "{with}");
            assert_eq!(set(id, None, &Given::LeftOut), NoteWrite::Written);
            assert_eq!(fs::read_to_string(&file).unwrap(), text, "{id}");
        }
    }

    // A person's own words around the note stay when it goes.
    fs::write(&file, "[profiles.prf_a]\n# why\nnote = \"x\" # and how\n").unwrap();
    assert_eq!(set("prf_a", None, &Given::LeftOut), NoteWrite::Written);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "[profiles.prf_a]\n# why\n# and how\n"
    );

    // A person saves after the file was read and before the new one stands in its place.
    fs::write(&file, WRITTEN).unwrap();
    let mut saves = 0;
    let id = ProfileId::new("prf_a").unwrap();
    let (written, _) =
        profiles::set_note_while(home, &id, Some("late"), &Given::LeftOut, &mut || {
            if saves == 0 {
                fs::write(&file, WRITTEN.replace("blue", "red")).unwrap();
            }
            saves += 1;
        });
    assert_eq!((written, saves), (NoteWrite::Written, 2));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        WRITTEN.replace("\"blue\"\n", "\"red\"\nnote = \"late\"\n")
    );
}
