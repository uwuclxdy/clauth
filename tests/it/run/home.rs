//! What a run does to the folder of clauth.

use std::{collections::BTreeMap, fs, path::Path, time::SystemTime};

use super::Person;

/// Every file and folder below, with its bytes and the time it was changed.
fn everything(folder: &Path) -> BTreeMap<String, (Vec<u8>, SystemTime)> {
    let mut found = BTreeMap::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let changed = fs::metadata(&folder).unwrap().modified().unwrap();
        found.insert(folder.display().to_string(), (Vec::new(), changed));
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let about = fs::symlink_metadata(&path).unwrap();
            if about.is_dir() {
                folders.push(path);
            } else {
                let bytes = fs::read(&path).unwrap_or_default();
                found.insert(
                    path.display().to_string(),
                    (bytes, about.modified().unwrap()),
                );
            }
        }
    }
    found
}

/// Protects the home of a newer clauth, and one of 0.x: an older or a newer program that is
/// started there by mistake changes nothing in it.
#[test]
fn a_home_of_another_clauth_is_refused_and_not_touched() {
    let newer = "layout = 2\nwriter = \"2.0.0\"\n";
    let old = [("status.json", "{}"), ("profiles.toml", "")];
    for (name, files) in [("newer", &[("version", newer)][..]), ("old", &old[..])] {
        let person = Person::new(name);
        for (file, text) in files {
            fs::write(person.home().root().join(file), text).unwrap();
        }
        let before = everything(person.home().root());
        for args in [["which"], ["daemon"], ["__host-window"]] {
            let refused = person.clauth(&args).output().unwrap();
            assert!(!refused.status.success(), "{name}: {args:?}");
            assert!(!refused.stderr.is_empty(), "{name}: {args:?} says why");
        }
        let input = super::statusline::input(&person, "s1");
        let line = super::statusline::run(&person, &[], &input);
        assert!(line.status.success(), "{name}");
        assert_eq!(everything(person.home().root()), before, "{name}");
    }
}

/// Protects the logins and notes of this user from every other one of the computer.
#[cfg(unix)]
#[test]
fn nobody_else_can_open_what_a_run_makes() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let person = Person::new("modes");
    let made_by_the_person = person.home().profiles_toml();
    // What a status line leaves, and a folder that a person made open.
    let input = super::statusline::input(&person, "s1");
    super::statusline::run(&person, &[], &input);
    let open = fs::Permissions::from_mode(0o755);
    fs::set_permissions(person.home().root(), open).unwrap();
    let host = person.host(&["daemon"]);
    let seeded = person
        .clauth(&["__seam", "slot", "prf_a"])
        .output()
        .unwrap();
    assert!(seeded.status.success(), "{seeded:?}");
    person.act(&super::note("a", "a note"));
    let mut found = 0;
    for path in everything(person.home().root()).into_keys() {
        let about = fs::symlink_metadata(&path).unwrap();
        let mode = about.mode() & 0o777;
        let want = if about.is_dir() { 0o700 } else { 0o600 };
        // The folder of the settings was made by the test, as a person makes it.
        if Path::new(&path) != person.home().config() {
            assert_eq!(mode, want, "{path} is {mode:o}");
            found += 1;
        }
    }
    assert!(found > 8, "{found} files and folders");
    assert_eq!(
        fs::metadata(made_by_the_person).unwrap().mode() & 0o777,
        0o600,
        "a write takes the rights of others away"
    );
    drop(host);
}
