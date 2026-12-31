//! What only the running program shows: two processes, one that dies, and what it leaves on the disk.
//!
//! It needs the program with the feature `seams`: `cargo test --all-features --test it run::`.

#![cfg(feature = "seams")]
#![expect(
    clippy::disallowed_methods,
    reason = "a test starts the program and looks at the files that it leaves"
)]

mod chats;
mod engine;
mod home;
mod runs;
mod statusline;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};

use clauth::{
    client::{self, Client},
    platform::{Clock, Home},
    types::{
        action::{Action, NewAction},
        private::EngineNote,
    },
};

/// No step of a test takes nearly so long, however busy the computer is.
const PATIENCE: Duration = Duration::from_secs(30);

/// A person's folder of a test's own, gone when the test is over.
struct Person(PathBuf);

impl Person {
    /// One with two profiles, and Claude Code with one chat.
    fn new(name: &str) -> Self {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        if fs::exists(&folder).unwrap() {
            fs::remove_dir_all(&folder).unwrap();
        }
        let person = Self(folder);
        fs::create_dir_all(person.0.join(".claude/projects/p")).unwrap();
        let config = person.home().config();
        fs::create_dir_all(&config).unwrap();
        let profiles = "[profiles.prf_a]\nname = \"work\"\n\n[profiles.prf_b]\nname = \"home\"\n";
        fs::write(config.join("profiles.toml"), profiles).unwrap();
        person
    }

    fn home(&self) -> Home {
        Home::at(self.0.join(".clauth"))
    }

    fn client(&self) -> Client {
        Client::new(self.home(), Clock::real())
    }

    /// The program, with nothing of this computer's in its environment.
    fn clauth(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_clauth"));
        command.args(args).env_clear();
        for name in ["LLVM_PROFILE_FILE", "PATH", "SystemRoot", "XDG_RUNTIME_DIR"] {
            command.envs(std::env::var_os(name).map(|value| (name, value)));
        }
        command
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("TMPDIR", &self.0)
            .stdin(Stdio::null());
        command
    }

    /// Starts a host and waits until it answers.
    fn host(&self, args: &[&str]) -> Host {
        let mut all = vec!["--all-are-desk"];
        all.extend(args);
        let host = Host(self.clauth(&all).stderr(Stdio::inherit()).spawn().unwrap());
        self.wait_for(|note| note.pid == host.0.id());
        host
    }

    /// Waits until the engine is the one that is wanted, and answers.
    fn wait_for(&self, is_wanted: impl Fn(&EngineNote) -> bool) {
        let client = self.client();
        let found = async {
            loop {
                let note = fs::read(self.home().engine_json()).ok();
                let note = note.and_then(|note| serde_json::from_slice(&note).ok());
                if note.is_some_and(|note| is_wanted(&note)) && client.which(None).await.is_ok() {
                    return;
                }
                client.clock().pass(Duration::from_millis(5)).await;
            }
        };
        client::run(async {
            tokio::select! {
                () = found => {}
                () = client.clock().pass(PATIENCE) => panic!("no such engine came up"),
            }
        })
        .unwrap();
    }

    /// Sends an action until somebody says what became of it.
    fn act(&self, action: &NewAction) -> Action {
        let client = self.client();
        let done = client::run(client.act(action, client.after(PATIENCE)));
        done.unwrap().expect("the action comes to an end")
    }

    fn profiles_toml(&self) -> String {
        fs::read_to_string(self.home().profiles_toml()).unwrap()
    }

    fn path_of_chat(&self, chat: &str) -> PathBuf {
        self.0.join(".claude/projects/p").join(chat)
    }
}

impl Drop for Person {
    fn drop(&mut self) {
        // On Windows a program that was just ended may still hold a file.
        drop(fs::remove_dir_all(&self.0));
    }
}

/// A process that is the engine, ended with the test.
struct Host(Child);

impl Drop for Host {
    fn drop(&mut self) {
        // One that ended already is what most tests want.
        drop(self.0.kill());
        drop(self.0.wait());
    }
}

/// `profile.set_note` for the first profile.
fn note(id: &str, text: &str) -> NewAction {
    let action = serde_json::json!({
        "id": id, "action": "profile.set_note", "on": "prf_a", "with": { "note": text },
    });
    serde_json::from_value(action).unwrap()
}
