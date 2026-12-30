//! Who is the engine, and what becomes of an action when it dies.

use std::fs;

use clauth::{
    client,
    platform::EngineLock,
    types::{common::Outcome, private::HostKind},
};
use hyper::Method;

use super::{Person, note};

/// Protects everything that clauth keeps: whoever does not get the lock never becomes the engine,
/// whatever the holder does. It takes the five seconds after which a command gives up: that it
/// gives up, and takes nothing, is what has to be seen.
#[test]
fn a_second_host_never_takes_the_place_of_the_first() {
    let person = Person::new("two");
    let host = person.host(&["daemon"]);
    let second = person.clauth(&["daemon"]).output().unwrap();
    let said = String::from_utf8(second.stderr).unwrap();
    assert!(second.status.success(), "{said}");
    assert!(said.contains(&host.0.id().to_string()), "{said}");
    drop(host);

    // Whoever holds the lock now does nothing with it.
    let home = person.home();
    let lock = EngineLock::try_take(&home.lock()).unwrap().unwrap();
    let written = fs::read(home.engine_json()).unwrap();
    let which = person.clauth(&["which"]).output().unwrap();
    let said = String::from_utf8(which.stderr).unwrap();
    assert!(!which.status.success(), "{said}");
    assert!(said.contains("engine.lock"), "{said}");
    assert_eq!(fs::read(home.engine_json()).unwrap(), written);
    assert!(EngineLock::try_take(&home.lock()).unwrap().is_none());
    drop(lock);
}

/// Protects a person's action: wherever the engine dies, the next one knows the action by its id,
/// it has happened once, and nothing half done lies around.
#[test]
fn an_action_outlives_the_death_of_its_engine() {
    // The files that a host stages before the note is one of them: its own note and nothing else.
    let while_it_works = [
        "row-committed",
        "file-staged:2",
        "file-renamed:2",
        "outcome-committed",
        "publishing:3",
    ];
    let while_it_ends = [
        "refusing",
        "drained",
        "said-bye",
        "database-closed",
        "socket-closed",
    ];
    let person = Person::new("kill");
    // The first host of a home writes more files than the others.
    drop(person.host(&["__host-window"]));
    let every = while_it_works.iter().chain(&while_it_ends);
    for (number, point) in every.enumerate() {
        let id = format!("act_{number}");
        let action = note(&id, point);
        let mut host = person.host(&["--end-at", point, "__host-window"]);
        let client = person.client();
        // Sent once, as a client that dies with its engine: what it still heard counts.
        let heard = client::run(client.once(&action)).unwrap();
        if while_it_ends.contains(point) {
            // A daemon wants to be the engine, so this one lets go. It may die before its answer is
            // out, which is no answer and not a no.
            let yields = client::run(async {
                match client.claim(HostKind::Daemon).await {
                    Ok(mut claimed) => {
                        claimed.ended().await;
                        claimed.yields
                    }
                    Err(trouble) => matches!(trouble, client::Trouble::NoEngine(_)),
                }
            });
            assert!(yields.unwrap(), "{point}");
        }
        let status = host.0.wait().unwrap();
        assert!(!status.success(), "{point}: it was to die there");

        let _next = person.host(&["__host-window"]);
        let kept = client::run(client.open(Method::GET, &format!("/v1/actions/{id}"), None));
        assert_eq!(kept.unwrap().unwrap().status().as_u16(), 200, "{point}");
        let done = person.act(&action);
        assert_eq!(done.outcome, Outcome::Done, "{point}");
        assert!(
            heard.is_none_or(|heard| heard.rev <= done.rev),
            "{point}: its revision went back"
        );
        let toml = person.profiles_toml();
        assert!(
            toml.contains(&format!("note = \"{point}\"")),
            "{point}: {toml}"
        );
        for folder in [person.home().config(), person.home().state()] {
            for entry in fs::read_dir(folder).unwrap() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                assert!(!name.ends_with(".staged"), "{point}: {name}");
            }
        }
    }
}
