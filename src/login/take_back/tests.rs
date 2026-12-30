#![expect(
    clippy::disallowed_methods,
    reason = "a test plays the harness, which writes files as it likes"
)]

use std::fs;

use super::*;
use crate::{
    platform::{CANNOT, Cannot, TempHome},
    types::{common::Harness, private::ProfileEntry},
};

const KIND: LoginKind = LoginKind {
    file: "login.json",
    is_login: |login| serde_json::from_slice::<serde_json::Value>(login).is_ok(),
};

/// What the file system can do. Windows never exchanges two names, and has links for some users.
const FORMS: &[Option<Cannot>] = if cfg!(windows) {
    &[Some(Cannot::Exchange), Some(Cannot::Link)]
} else {
    &[None, Some(Cannot::Exchange), Some(Cannot::Link)]
};

struct Bench {
    temp: TempHome,
    login: Login,
    run: RunHome,
}

fn profile() -> ProfileEntry {
    ProfileEntry {
        id: ProfileId::new("prf_a").unwrap(),
        name: "a".to_owned(),
        harness: Harness::Claude,
        note: None,
        disabled: false,
        alert_at: None,
        plan_ends: None,
        plan_renews: None,
        renews_yearly: false,
        keys: std::collections::BTreeMap::new(),
    }
}

impl Bench {
    /// A login `"0"`, and a run whose home shows it.
    fn new(cannot: Option<Cannot>) -> Self {
        CANNOT.set(cannot);
        let temp = TempHome::new();
        let login = Login::of(temp.home(), &profile().id, KIND).unwrap();
        login.make(&profile()).unwrap();
        fs::write(login.file(), "\"0\"").unwrap();
        let run = Self::run(&temp, &login, "run_1");
        Self { temp, login, run }
    }

    fn run(temp: &TempHome, login: &Login, id: &str) -> RunHome {
        let run = RunHome::of(temp.home(), &RunId::new(id).unwrap()).unwrap();
        login.make_home(&run, None).unwrap();
        run
    }

    /// The harness saves a login as Claude Code does: beside, then in the place of what stands
    /// there.
    fn save(&self, run: &RunHome, login: &str) {
        let (place, _) = self.login.places_in(&self.login.home_of(run));
        let beside = place.with_extension("tmp");
        fs::write(&beside, login).unwrap();
        fs::rename(beside, place).unwrap();
    }

    fn stored(&self) -> String {
        fs::read_to_string(self.login.file()).unwrap()
    }

    /// What the harness reads.
    fn shown(&self, run: &RunHome) -> (bool, String) {
        let (place, _) = self.login.places_in(&self.login.home_of(run));
        (
            what_stands_at(&place).unwrap() == Stands::Link,
            fs::read_to_string(place).unwrap(),
        )
    }
}

const STEPS: [Step; 5] = [
    Step::Read,
    Step::Noted,
    Step::Placed,
    Step::Linked,
    Step::Exchanged,
];

/// Protects a person's login, which nobody can make again: whenever the runner dies and whenever
/// the harness is faster, the store ends with the newest login, and never holds an older one after
/// a newer one, or half of one. Also where a home keeps the file of its harness, because there can
/// be no link in its place. It takes two seconds, because in each of the hundred cases every file
/// has to reach the disk, as it does for a runner.
#[test]
fn the_newest_login_ends_in_the_store_wherever_the_work_is_cut_off() {
    let every = || STEPS.into_iter().map(Some).chain([None]);
    let cases = every().flat_map(|dies| every().map(move |saves| (dies, saves)));
    let cases = cases.flat_map(|(dies, saves)| FORMS.iter().map(move |form| (dies, saves, *form)));
    for (dies_at, saves_at, cannot) in cases {
        let bench = Bench::new(cannot);
        let case = format!("dies at {dies_at:?}, the harness saves at {saves_at:?}, no {cannot:?}");
        let mut has_died = false;
        bench.save(&bench.run, "\"1\"");
        let mut newest = "\"1\"";
        let mut before = bench.stored();
        let done = bench.login.take_back_while(&bench.run, &mut |step| {
            let stored = bench.stored();
            assert!(["\"0\"", "\"1\"", "\"2\""].contains(&stored.as_str()));
            assert!(stored >= before, "{case}: {stored} after {before}");
            before = stored;
            if saves_at == Some(step) && newest != "\"2\"" {
                newest = "\"2\"";
                bench.save(&bench.run, newest);
            }
            if dies_at == Some(step) {
                has_died = true;
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(())
        });
        assert_eq!(done.is_err(), has_died, "{case}");
        if !has_died {
            assert_eq!(bench.stored(), newest, "{case}: at once");
        }
        // Whoever comes after a runner that died does the same.
        bench.login.take_back(&bench.run).unwrap();
        assert_eq!(bench.stored(), newest, "{case}");
        let shown = (cannot.is_none(), newest.to_owned());
        assert_eq!(bench.shown(&bench.run), shown, "{case}");
        // Another look finds nothing to do, and so wakes nobody who watches the folder.
        let mut idle = |step| panic!("{case}: {step:?} once more");
        let again = bench.login.take_back_while(&bench.run, &mut idle);
        assert_eq!(again.unwrap(), Back::Nothing);
        // The store was changed by the run itself, so the next login goes there too.
        bench.save(&bench.run, "\"3\"");
        assert_eq!(bench.login.take_back(&bench.run).unwrap(), Back::Placed);
        assert_eq!(bench.stored(), "\"3\"", "{case}");
    }
}

/// Protects the login that a person signed in with while a run went on, and the one of the run:
/// neither goes over the other before the person said which. And a login that a person deleted:
/// whoever comes late makes it anew nowhere.
#[test]
fn a_login_is_never_written_over_and_never_made_anew() {
    for form in FORMS {
        what_nobody_writes(*form);
    }
}

fn what_nobody_writes(cannot: Option<Cannot>) {
    let bench = Bench::new(cannot);
    let other = Bench::run(&bench.temp, &bench.login, "run_2");
    // What is no login never gets into the store.
    for broken in ["", "{\"a"] {
        bench.save(&bench.run, broken);
        assert_eq!(bench.login.take_back(&bench.run).unwrap(), Back::Nothing);
        assert_eq!(bench.stored(), "\"0\"");
    }
    bench.save(&bench.run, "\"mine\"");
    fs::write(bench.login.file(), "\"theirs\"").unwrap();
    assert_eq!(bench.login.take_back(&bench.run).unwrap(), Back::Parked);
    assert_eq!(bench.stored(), "\"theirs\"");
    let unplaced = bench.login.unplaced(&bench.run.run);
    assert_eq!(fs::read_to_string(&unplaced).unwrap(), "\"mine\"");

    // The person keeps the stored one, and the run goes on with it.
    bench.login.settle_unplaced(&bench.run, false).unwrap();
    assert_eq!(bench.login.take_back(&bench.run).unwrap(), Back::Nothing);
    let kept = if cannot.is_none() {
        "\"theirs\""
    } else {
        "\"mine\""
    };
    let shown = (cannot.is_none(), kept.to_owned());
    assert_eq!(bench.shown(&bench.run), shown, "a copy stays what it is");
    assert!(!fs::exists(&unplaced).unwrap(), "it asks once");

    // A run whose link showed it the new login is no other hand. One with a copy never saw it.
    bench.login.take_back(&other).unwrap();
    let (is_linked, _) = bench.shown(&other);
    bench.save(&other, "\"theirs, refreshed\"");
    let (back, stored) = if is_linked {
        (Back::Placed, "\"theirs, refreshed\"")
    } else {
        (Back::Parked, "\"theirs\"")
    };
    assert_eq!(bench.login.take_back(&other).unwrap(), back);
    assert_eq!(bench.stored(), stored);

    // The person deletes the profile. Both runs keep what they have until they end.
    let (home, login) = (bench.temp.home(), &bench.login);
    let left = || crate::platform::names_in(&home.logins()).unwrap();
    login.put_away(home).unwrap();
    bench.save(&bench.run, "\"too late\"");
    assert_eq!(login.take_back(&bench.run).unwrap(), Back::Gone);
    assert!(!fs::exists(login.file()).unwrap());
    let end = || EndNote::crashed(None, "2026-12-30T00:00:00.000Z".parse().unwrap());
    login.settle(&bench.run, end()).unwrap();
    login.settle(&other, end()).unwrap();
    // The last home took the folder along, and the table still stands in the person's file.
    assert!(login.make(&profile()).is_err(), "while it is being deleted");
    login.destroy().unwrap();
    // Windows keeps the lock, which was open when it was removed. It is empty.
    let nothing: &[&str] = if cfg!(windows) { &["prf_a.lock"] } else { &[] };
    assert_eq!(left(), nothing);
    // Whoever was on the way finds nothing and leaves nothing.
    let secrets = RunSecrets {
        v: RUN_FILES,
        profile: crate::login::secrets::Secrets::new(),
        launch: crate::login::secrets::Secrets::new(),
    };
    assert!(login.keep_secrets(&other, &secrets).is_err());
    assert!(login.make_home(&other, None).is_err());
    let key = ("A_KEY".to_owned(), crate::types::common::Secret::new("x"));
    assert!(login.change_env(|env| env.extend([key])).is_err());
    assert_eq!(login.take_back(&other).unwrap(), Back::Gone);
    login.settle_unplaced(&other, true).unwrap();
    login.settle(&other, end()).unwrap();
    login.look().unwrap();
    assert_eq!(left(), nothing);
    // The control: a profile that the person makes anew under this id has a login again.
    login.make(&profile()).unwrap();
    assert_eq!(left(), ["prf_a", "prf_a.lock"]);
}

/// Protects what a later clauth wrote from the older one that still runs beside it, for weeks: a
/// field that this one does not know stays in every file that it writes back, and at a form that it
/// cannot read it changes nothing, so that the login waits in its home for one that can.
#[test]
fn what_a_later_clauth_wrote_is_kept_or_left_alone() {
    let bench = Bench::new(FORMS[0]);
    let (login, run) = (&bench.login, &bench.run);
    let (env, note) = (login.folder.join("env.toml"), run.note());
    let read = |file: &Path| fs::read_to_string(file).unwrap();
    let add = |file: &Path| {
        let text = format!("later = \"x\"\n{}\n[of_later]\nn = 1\n", read(file));
        fs::write(file, text).unwrap();
    };
    let assert_kept = |file: &Path, by: &str| {
        let text = read(file);
        let is_kept = text.contains("later = \"x\"") && text.contains("[of_later]\nn = 1");
        assert!(is_kept, "{by}: {text}");
    };
    let set = |env: &[&str]| {
        let secret = |name: &&str| ((*name).to_owned(), crate::types::common::Secret::new("s"));
        login.change_env(|all| *all = env.iter().map(secret).collect())
    };
    set(&["A_KEY"]).unwrap();
    add(&env);
    for names in [&["B_KEY"][..], &[], &["C_KEY"]] {
        set(names).unwrap();
        assert_kept(&env, "a setting");
    }
    add(&note);
    bench.save(run, "\"1\"");
    assert_eq!(login.take_back(run).unwrap(), Back::Placed);
    assert_kept(&note, "a take-back");

    for file in [&env, &note] {
        fs::write(file, read(file).replace("v = 1", "v = 2")).unwrap();
    }
    bench.save(run, "\"2\"");
    let all = || [read(&env), read(&note), bench.stored(), bench.shown(run).1];
    let before = all();
    let end = EndNote::crashed(None, "2026-12-30T00:00:00.000Z".parse().unwrap());
    for refused in [
        set(&["D_KEY"]),
        login.take_back(run).map(drop),
        login.settle(run, end),
        login.put_away(bench.temp.home()),
    ] {
        assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::Unsupported);
    }
    assert_eq!(all(), before);
    // The control: whoever knows the form goes on.
    fs::write(&note, read(&note).replace("v = 2", "v = 1")).unwrap();
    assert_eq!(login.take_back(run).unwrap(), Back::Placed);
}
