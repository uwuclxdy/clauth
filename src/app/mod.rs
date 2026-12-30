//! `app`: picks what this process is and puts it together. It may use every layer.

mod host;
mod stay;

use std::{ffi::OsString, process::ExitCode, sync::Arc};

use tokio::runtime::{Builder, Runtime};

use crate::{
    api,
    client::{Client, Hosting, Own, Work},
    platform::{Clock, EngineLock, Home, Stops, be_held, end_as},
    runner, store,
    types::{private::HostKind, run::RunId},
};

/// Runs the command that the process was started with, or becomes the child that waits for its
/// runner.
pub fn main() -> ExitCode {
    if let Some(code) = be_held() {
        return code;
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "the hidden `__observe` word is read here, before `cli` parses the arguments, so the observer touches no lock, socket or home"
    )]
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first().and_then(|word| word.to_str()) == Some("__observe") {
        return crate::migrate::observe(&args[1..]);
    }
    crate::cli::main(&Here)
}

/// Puts an engine into this process.
struct Here;

/// The threads of an engine. Two tasks at once are enough: everything that blocks has its own.
const WORKERS: usize = 2;

fn runtime() -> Result<Runtime, String> {
    Builder::new_multi_thread()
        .worker_threads(WORKERS)
        .thread_name("clauth-engine")
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
}

/// Refuses a home in which this process cannot be the engine. It writes nothing.
fn look_at(home: &Home) -> Result<(), String> {
    store::look_at(home).map_err(|error| error.to_string())?;
    // Where no address fits, nobody could ever connect.
    home.socket().map(drop).map_err(|error| error.to_string())
}

impl Hosting for Here {
    fn look_at(&self, home: &Home) -> Result<(), String> {
        look_at(home)
    }

    fn may_leave_in(&self, home: &Home) -> Result<(), String> {
        store::may_leave_in(home).map_err(|error| error.to_string())
    }

    fn host_for(&self, lock: EngineLock, home: Home, work: Work) -> Result<(), String> {
        let runtime = runtime()?;
        let done = runtime.block_on(async {
            // A signal ends the call early and lets go in the same order.
            let mut stops = Stops::listen().map_err(|error| error.to_string())?;
            let clock = Clock::real();
            let hosted = host::begin(HostKind::Command, lock, home.clone(), clock.clone()).await?;
            let engine = hosted.engine().clone();
            let own: Own = Arc::new(move || api::serve_own(&engine));
            let client = Client::of_own(home, clock, own);
            let (why, done) = tokio::select! {
                () = work(client) => ("its call is answered", Ok(())),
                signal = stops.next() => (signal, Err(signal.to_owned())),
            };
            hosted.end(why).await.and(done)
        });
        // Whatever could not be ended ends with the process.
        runtime.shutdown_background();
        done
    }

    fn stay(&self, kind: HostKind) -> Result<(), String> {
        let home = Home::of_user().map_err(|error| error.to_string())?;
        let runtime = runtime()?;
        let done = runtime.block_on(stay::stay(kind, home, Clock::real()));
        runtime.shutdown_background();
        done
    }

    fn carry(&self, run: &RunId) -> Result<ExitCode, String> {
        let home = Home::of_user().map_err(|error| error.to_string())?;
        runner::carry(home, run).map(end_as)
    }
}
