//! A run beside an engine that dies: what it may cost a person.

use std::{fs, path::PathBuf};

use clauth::{
    client,
    types::{action::NewAction, common::Outcome},
};
use serde_json::{Value, json};

use super::{PATIENCE, Person};

const LOGIN: &str = r#"{"login":"of prf_a"}"#;

impl Person {
    fn login(&self) -> PathBuf {
        self.home().root().join("logins/prf_a")
    }

    fn sign_in(&self) {
        fs::create_dir_all(self.login()).unwrap();
        fs::write(self.login().join(".credentials.json"), LOGIN).unwrap();
        fs::write(
            self.login().join("env.toml"),
            "v = 1\n[env]\nA_KEY = \"x\"\n",
        )
        .unwrap();
    }

    /// Asks for a run of the made-up child, by whom these arguments say, and gives its id.
    fn start(&self, how: &str, steps: &str) -> String {
        let script = self.0.join("script");
        fs::write(&script, steps).unwrap();
        let mut start = self.clauth(&["--all-are-desk", "__start", how, "--profile", "prf_a"]);
        start
            .arg("--folder")
            .arg(&self.0)
            .arg("--script")
            .arg(script);
        let started = start.output().unwrap();
        let said = String::from_utf8_lossy(&started.stderr);
        assert!(started.status.success(), "{said}");
        String::from_utf8(started.stdout).unwrap().trim().to_owned()
    }

    fn file_of_run(&self, run: &str, file: &str) -> PathBuf {
        self.home().runs().join(run).join(file)
    }

    fn until(&self, what: &str, is_so: impl Fn() -> bool) {
        let clock = self.client().clock().clone();
        let give_up = clock.boot() + PATIENCE;
        while !is_so() {
            assert!(clock.boot() < give_up, "{what} never came");
            client::run(clock.pass(std::time::Duration::from_millis(5))).unwrap();
        }
    }
}

fn action(body: Value) -> NewAction {
    serde_json::from_value(body).unwrap()
}

/// Protects a person who deleted a profile for good, and the session that still runs on it:
/// wherever the engine dies, the next one leaves nothing of the login, and the session keeps its
/// own to its end. It takes some seconds, because each step needs two engines and a run.
#[test]
fn a_delete_that_is_cut_off_is_finished() {
    for point in [
        "delete-marked",
        "delete-moved",
        "delete-nameless",
        "delete-done",
    ] {
        let person = Person::new(point);
        person.sign_in();
        let mut host = person.host(&["--end-at", point, "daemon"]);
        let go = person.0.join("go");
        let steps = format!(
            "await {}\nsee $CLAUDE_CONFIG_DIR/.credentials.json",
            go.display()
        );
        let run = person.start("--by-engine", &steps);
        person.until("the child", || {
            fs::exists(person.file_of_run(&run, "child.toml")).unwrap()
        });

        let client = person.client();
        let delete = action(json!({ "id": "del", "action": "profile.delete", "on": "prf_a" }));
        let waits = client::run(client.once(&delete)).unwrap().unwrap();
        // The run may still change what is asked, and then the older answer does not count.
        let question = waits.question.unwrap();
        for basis in 1..=3 {
            let yes = action(json!({
                "id": format!("yes_{basis}"), "action": "question.answer", "on": question,
                "with": { "answer": { "option": "opt_yes" }, "basis": basis },
            }));
            drop(client::run(client.once(&yes)).unwrap());
        }
        assert!(
            !host.0.wait().unwrap().success(),
            "{point}: it was to die there"
        );

        let _next = person.host(&["daemon"]);
        assert_eq!(person.act(&delete).outcome, Outcome::Done, "{point}");
        assert!(!person.profiles_toml().contains("prf_a"), "{point}");
        let mut left: Vec<_> = fs::read_dir(person.login()).unwrap().collect();
        left.retain(|entry| entry.as_ref().unwrap().file_name() != "homes");
        assert_eq!(
            left.len(),
            1,
            "{point}: the mark alone stays beside the home"
        );

        fs::write(go, "").unwrap();
        let logins = person.home().logins();
        person.until("the end of the folder", || {
            !fs::exists(person.login()).unwrap()
        });
        let left: Vec<_> = fs::read_dir(logins)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert!(
            left.iter()
                .all(|path| !path.to_string_lossy().contains("gone")),
            "{left:?}"
        );
        let notes = fs::read_to_string(person.0.join("script.notes")).unwrap();
        let seen = json!({ "see": { "Ok": LOGIN } }).to_string();
        assert!(notes.contains(&seen), "{point}: {notes}");
    }
}

/// Protects a person's work: a run that was written down and not started when the engine died is
/// over. Neither the next engine nor a runner that comes late starts it.
#[test]
fn a_run_is_never_started_a_second_time() {
    let person = Person::new("twice");
    person.sign_in();
    let host = person.host(&["daemon"]);
    let ran = person.0.join("ran");
    let run = person.start("--admit-only", &format!("write {} x", ran.display()));
    drop(host);
    // As if it had waited for a runner since long ago.
    let launch = person.file_of_run(&run, "launch.toml");
    let text = fs::read_to_string(&launch).unwrap();
    let at = text.lines().find(|line| line.starts_with("at = ")).unwrap();
    fs::write(
        &launch,
        text.replace(at, "at = \"2026-01-01T00:00:00.000Z\""),
    )
    .unwrap();

    let _next = person.host(&["daemon"]);
    person.until("its end", || {
        fs::exists(person.file_of_run(&run, "end.toml")).unwrap()
    });
    let end = fs::read_to_string(person.file_of_run(&run, "end.toml")).unwrap();
    assert!(end.contains("outcome = \"crashed\""), "{end}");
    let late = person.clauth(&["__runner", &run]).output().unwrap();
    assert!(!late.status.success());
    assert!(!fs::exists(ran).unwrap());
}
