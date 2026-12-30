//! What a test asks of a running clauth. No release has any of it.

use std::{io, path::PathBuf, process::ExitCode, time::Duration};

use hyper::{Method, StatusCode, body::Bytes};
use serde_json::{Value, json};

use super::{Outcome, home};
use crate::{
    client::{self, Client},
    platform::{
        Clock, outln, random_hex,
        seam::{End, call_everybody_the_desk, end_at, write_times_to},
    },
    types::{
        action::{ActionId, NewAction},
        common::{Extra, OpenEnum},
    },
};

/// How long a test waits for an answer.
const DEADLINE: Duration = Duration::from_mins(2);

#[derive(Debug, clap::Args)]
pub(super) struct Flags {
    /// End this process at the point, as `kill -9` does: `file-staged`, or `file-staged:3`.
    #[arg(long, global = true, hide = true)]
    end_at: Option<End>,
    /// Add a line to this file for each time the lock was held.
    #[arg(long, global = true, hide = true)]
    lock_times: Option<PathBuf>,
    /// Take every caller for the person at the computer.
    #[arg(long, global = true, hide = true)]
    all_are_desk: bool,
}

impl Flags {
    pub(super) fn set(&self) {
        if let Some(end) = self.end_at.clone() {
            end_at(end);
        }
        if let Some(file) = &self.lock_times {
            write_times_to(file);
        }
        if self.all_are_desk {
            call_everybody_the_desk();
        }
    }
}

#[derive(Debug, clap::Subcommand)]
pub(super) enum Ask {
    /// Put this profile into the home of Claude Code.
    Slot { profile: Option<String> },
    /// Begin an effect that lasts this many seconds, under this id.
    Effect { id: String, seconds: u64 },
    /// End the login of a profile, as its vendor would.
    Dead { profile: String },
    /// Print an object that stands on no topic yet.
    Object { kind: String, id: String },
    /// Give the input back and end with this code, as a status line of a person's own might.
    Echo { code: u8 },
    /// Send notes, `<text> 1` and so on, and print what became of each: its id, its outcome, its
    /// revision. Then wait until the topic `profiles` shows the last one.
    Notes {
        profile: String,
        text: String,
        count: u32,
    },
}

pub(super) fn run(ask: Ask) -> Outcome {
    if let Ask::Echo { code } = ask {
        let copied = io::copy(&mut io::stdin().lock(), &mut io::stdout().lock());
        copied.map_err(|error| error.to_string())?;
        return Ok(ExitCode::from(code));
    }
    let client = Client::new(home()?, Clock::real());
    let work = async {
        match ask {
            Ask::Echo { .. } => Ok(()),
            Ask::Slot { profile } => {
                let ask = json!({ "slot": { "profile": profile } });
                post(&client, &ask).await.map(drop)
            }
            Ask::Dead { profile } => {
                let ask = json!({ "dead": { "profile": profile } });
                post(&client, &ask).await.map(drop)
            }
            Ask::Object { kind, id } => {
                let ask = json!({ "object": { "kind": kind, "id": id } });
                let object = post(&client, &ask).await?;
                outln!("{object}");
                Ok(())
            }
            Ask::Effect { id, seconds } => {
                let ask = json!({ "effect": { "id": id, "seconds": seconds } });
                let action = post(&client, &ask).await?;
                outln!("{action}");
                Ok(())
            }
            Ask::Notes {
                profile,
                text,
                count,
            } => notes(&client, &profile, &text, count).await,
        }
    };
    client::run(work).map_err(|error| error.to_string())??;
    Ok(ExitCode::SUCCESS)
}

async fn post(client: &Client, ask: &Value) -> Result<Value, String> {
    let body = Some(Bytes::from(ask.to_string()));
    let mut exchange = client
        .open(Method::POST, "/v1/private/seam", body)
        .await
        .map_err(|trouble| trouble.to_string())?;
    let bytes = exchange
        .rest()
        .await
        .map_err(|trouble| trouble.to_string())?;
    let answer = String::from_utf8_lossy(&bytes).into_owned();
    if exchange.status() == StatusCode::OK {
        serde_json::from_str(&answer).map_err(|error| error.to_string())
    } else {
        Err(answer)
    }
}

async fn notes(client: &Client, profile: &str, text: &str, count: u32) -> Result<(), String> {
    let mut follow = client.follow(&["profiles", "actions"]);
    let mut last = String::new();
    for number in 1..=count {
        last = format!("{text} {number}");
        let new = NewAction {
            id: ActionId::new(format!("act_{}", random_hex(8)))
                .map_err(|error| error.to_string())?,
            action: "profile.set_note".to_owned(),
            on: Some(profile.to_owned()),
            run: None,
            with: Some([("note".to_owned(), json!(last))].into_iter().collect()),
            expect: None,
            until: None,
            extra: Extra::default(),
        };
        let action = client
            .act(&new, client.after(DEADLINE))
            .await
            .ok_or("no answer in time")?;
        outln!("{} {} {}", action.id, action.outcome.as_str(), action.rev);
    }
    let shown = async {
        loop {
            let profile = follow.object("profiles", "profile", profile);
            if profile.is_some_and(|profile| profile["note"] == *last) {
                return;
            }
            follow.next().await;
        }
    };
    crate::platform::within(client.clock(), client.after(DEADLINE), shown)
        .await
        .ok_or("the stream never showed the last note")?;
    outln!("shown {last}");
    Ok(())
}
