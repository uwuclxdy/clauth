//! `clauth __start`: a run from its admission to its runner, until `clauth start` stands in its
//! place. No release has it.

use std::{
    io,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use serde_json::{Value, json};

use super::{Outcome, home};
use crate::{
    client::{self, Client, Hosting, Sought, Trouble},
    platform::{Clock, become_own, current_folder, errln, outln, random_hex},
    types::{
        action::{Action, ActionId, NewAction},
        common::{Extra, Outcome as Came},
        run::RunId,
    },
};

/// How long a start waits for the engine.
const DEADLINE: Duration = Duration::from_secs(60);
/// How long it holds on to one engine that gives no outcome.
const ONE_LOOK: Duration = Duration::from_secs(1);

#[derive(Debug, clap::Args)]
pub(super) struct Args {
    /// The profile. Without one it takes the one of a plain start.
    #[arg(long)]
    profile: Option<String>,
    /// The folder of the child. Without one it is this one.
    #[arg(long)]
    folder: Option<PathBuf>,
    #[arg(long)]
    model: Option<String>,
    /// Start it as a delegate.
    #[arg(long)]
    delegate: bool,
    /// A variable for this run alone, `NAME=value`.
    #[arg(long)]
    env: Vec<String>,
    /// Run this script in the place of the harness.
    #[arg(long)]
    script: Option<PathBuf>,
    /// Let the engine start the runner, as it does for a phone, and print the run.
    #[arg(long)]
    by_engine: bool,
    /// Print the run and start no runner.
    #[arg(long)]
    admit_only: bool,
    /// Where the runner ends as `kill -9` does.
    #[arg(long)]
    runner_end_at: Option<String>,
    /// What the harness gets, word for word.
    #[arg(last = true)]
    args: Vec<String>,
}

pub(super) fn run(args: Args, hosting: &dyn Hosting) -> Outcome {
    let here = current_folder().map_err(|error| error.to_string())?;
    let folder = args
        .folder
        .map_or_else(|| here.clone(), |folder| here.join(folder));
    let env: serde_json::Map<String, Value> = args
        .env
        .iter()
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (name.to_owned(), json!(value)))
        .collect();
    let spec = json!({
        "folder": folder, "profile": args.profile, "model": args.model, "args": args.args,
        "env": env, "role": if args.delegate { "delegate" } else { "main" },
    });
    let script = args.script.map(|script| here.join(script));
    let with = json!({ "spec": spec, "by_engine": args.by_engine, "script": script });
    let new = NewAction {
        id: ActionId::new(format!("act_{}", random_hex(8))).map_err(|error| error.to_string())?,
        action: "seam.start".to_owned(),
        on: None,
        run: None,
        with: with.as_object().cloned().map(Into::into),
        expect: None,
        until: None,
        extra: Extra::default(),
    };
    let run = admitted(&act(new, hosting)?)?;
    if args.by_engine || args.admit_only {
        outln!("{run}");
        return Ok(ExitCode::SUCCESS);
    }
    errln!("run {run}");
    // The runner is this very process, without what it needed to ask.
    let mut own = Vec::new();
    if let Some(point) = args.runner_end_at {
        own.extend(["--end-at".into(), point.into()]);
    }
    own.extend(["__runner".into(), run.as_str().into()]);
    become_own(&own);
    hosting.carry(&run)
}

/// Asks the engine, or is one for the length of this action.
fn act(new: NewAction, hosting: &dyn Hosting) -> Result<Action, String> {
    let home = home()?;
    let client = Client::new(home.clone(), Clock::real());
    let until = client.after(DEADLINE);
    // An engine that answers may let go before it takes the action: the one of another command does.
    // So after a while without an outcome it is looked for once more.
    let ask = async |client: &Client| {
        client.which(None).await?;
        let done = client.act(&new, client.after(ONE_LOOK)).await;
        done.ok_or_else(|| Trouble::NoEngine(io::ErrorKind::TimedOut.into()))
    };
    let sought = client::run(client.seek(until, ask, |home| hosting.look_at(home)))
        .map_err(|error| error.to_string())??;
    let done = match sought {
        Sought::Answered(done) => Some(done),
        Sought::Free(lock) => {
            let answer: Arc<Mutex<Option<Action>>> = Arc::default();
            let place = Arc::clone(&answer);
            let work = move |client: Client| {
                let work = async move {
                    let done = client.act(&new, client.after(DEADLINE)).await;
                    *place.lock().unwrap_or_else(PoisonError::into_inner) = done;
                };
                Box::pin(work) as std::pin::Pin<Box<dyn Future<Output = ()> + Send>>
            };
            hosting.host_for(lock, home, Box::new(work))?;
            let mut answer = answer.lock().unwrap_or_else(PoisonError::into_inner);
            answer.take()
        }
    };
    done.ok_or_else(|| "no answer in time".to_owned())
}

fn admitted(action: &Action) -> Result<RunId, String> {
    if let Some(error) = &action.error {
        let field = error.field.as_deref().unwrap_or_default();
        return Err(format!("{} {field}: {}", error.error, error.say));
    }
    let run = action
        .result
        .as_ref()
        .and_then(|result| result.get("run")?.as_str());
    match run.filter(|_| action.outcome == Came::Done) {
        Some(run) => RunId::new(run).map_err(|error| error.to_string()),
        None => Err("nobody knows what became of it".to_owned()),
    }
}
