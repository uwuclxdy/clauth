//! `clauth which`: the profile that a plain `claude` uses.

use std::{
    process::ExitCode,
    sync::{Arc, OnceLock},
    time::Duration,
};

use serde_json::{Value, json};

use super::{Outcome, home};
use crate::{
    client::{self, Client, Hosting, Sought},
    platform::{CAN_NAME_PROCESSES, Clock, say},
    types::{common::OpenEnum, private::Which},
};

/// How long a command waits for its answer, whoever gives it.
const DEADLINE: Duration = Duration::from_secs(5);

pub(super) fn run(json: bool, pid: Option<u32>, hosting: &dyn Hosting) -> Outcome {
    if pid.is_some() && !CAN_NAME_PROCESSES {
        return Err("`clauth which --pid` is unsupported on Windows".to_owned());
    }
    let home = home()?;
    let client = Client::new(home.clone(), Clock::real());
    let until = client.after(DEADLINE);
    let sought = client::run(client.seek(
        until,
        async |client: &Client| client.which(pid).await,
        |home| hosting.look_at(home),
    ))
    .map_err(|error| error.to_string())??;
    let lock = match sought {
        Sought::Answered(which) => {
            show(&which, json, pid)?;
            return Ok(ExitCode::SUCCESS);
        }
        Sought::Free(lock) => lock,
    };
    // This process is the engine for its one question. It answers first and lets go after, also
    // when whoever reads its output has gone.
    let failed: Arc<OnceLock<String>> = Arc::default();
    let sentence = Arc::clone(&failed);
    hosting.host_for(
        lock,
        home,
        Box::new(move |client| {
            Box::pin(async move {
                let shown = match client.which(pid).await {
                    Ok(which) => show(&which, json, pid),
                    Err(trouble) => Err(trouble.to_string()),
                };
                if let Err(error) = shown {
                    // Set here alone, and this runs once.
                    drop(sentence.set(error));
                }
            })
        }),
    )?;
    match failed.get() {
        None => Ok(ExitCode::SUCCESS),
        Some(sentence) => Err(sentence.clone()),
    }
}

fn show(which: &Which, json: bool, pid: Option<u32>) -> Result<(), String> {
    let line = if json {
        view(which, pid).to_string()
    } else if let Some(profile) = &which.profile {
        profile.clone()
    } else {
        return Ok(());
    };
    say(format_args!("{line}")).map_err(|error| format!("failed printing to stdout: {error}"))
}

/// The keys that other programs read. What this build does not know is null.
fn view(which: &Which, pid: Option<u32>) -> Value {
    if pid.is_some() {
        return json!({
            "profile": which.profile,
            "source": which.source,
            "harness": which.harness.as_ref().map(OpenEnum::as_str),
        });
    }
    json!({
        "profile": which.profile,
        "source": which.source,
        "base_url": null,
        "tier": null,
        "oauth": null,
        "active": which.profile.is_some(),
        "tps": null,
    })
}
