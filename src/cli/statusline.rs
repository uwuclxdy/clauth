//! `clauth statusline [-- <command>..]`: takes the usage that Claude Code hands its status line, and
//! hands the same input to the status line that the person already uses.
//!
//! Claude Code reads the rate limits off every reply and gives their 5h and 7d figures to the
//! status line as `rate_limits`; no hook carries them. Whatever goes wrong in clauth, the output and
//! the exit code are those of the person's own command.

use std::{
    ffi::OsString,
    io::{self, Read},
    process::ExitCode,
    time::Duration,
};

use serde::Deserialize;

use crate::{
    client::{self, Client, Hosting},
    platform::{Clock, Home, errln, relay},
    types::private::{Reading, SeenWindow},
};

/// An input is a few kilobytes. No more than this is looked at.
const LARGEST: u64 = 1 << 20;

/// How long a status line waits for clauth.
const DEADLINE: Duration = Duration::from_millis(800);

#[derive(Debug, Deserialize)]
struct Period {
    used_percentage: Option<f64>,
    resets_at: Option<f64>,
}

impl Period {
    fn seen(&self) -> Option<SeenWindow> {
        SeenWindow::new(self.used_percentage?, self.resets_at?)
    }
}

#[derive(Debug, Deserialize)]
struct RateLimits {
    five_hour: Option<Period>,
    seven_day: Option<Period>,
}

#[derive(Debug, Deserialize)]
struct Input {
    session_id: Option<String>,
    transcript_path: Option<String>,
    rate_limits: Option<RateLimits>,
}

pub(super) fn run(command: &[OsString], hosting: &dyn Hosting) -> ExitCode {
    let mut stdin = io::stdin().lock();
    let mut head = Vec::new();
    // An input that cannot be read still starts the command, on what was read.
    drop(
        Read::by_ref(&mut stdin)
            .take(LARGEST + 1)
            .read_to_end(&mut head),
    );
    // The person's command starts first, so its line does not wait for clauth.
    let child = command
        .split_first()
        .map(|(program, args)| (program, relay(program, args, &head, &mut stdin)));
    if u64::try_from(head.len()).is_ok_and(|len| len <= LARGEST) {
        leave(&head, hosting);
    }
    let Some((program, child)) = child else {
        return ExitCode::SUCCESS;
    };
    match child {
        Ok(mut child) => match child.wait() {
            Ok(status) if status.success() => ExitCode::SUCCESS,
            Ok(status) => {
                let code = status.code().and_then(|code| u8::try_from(code).ok());
                ExitCode::from(code.unwrap_or(1))
            }
            Err(error) => {
                errln!("Error: {error}");
                ExitCode::FAILURE
            }
        },
        Err(error) => {
            errln!(
                "Error: could not run the status line command {}\n\nCaused by:\n    {error}",
                quoted(program)
            );
            ExitCode::FAILURE
        }
    }
}

/// The program as a person would write it into code, with every hidden sign written out.
#[expect(
    clippy::unnecessary_debug_formatting,
    reason = "the message quotes what was typed"
)]
fn quoted(program: &OsString) -> String {
    format!("{program:?}")
}

/// Gives what the input says to the engine, or leaves it for the next one. It says nothing.
fn leave(input: &[u8], hosting: &dyn Hosting) {
    let Some(reading) = reading_of(input) else {
        return;
    };
    let Ok(home) = Home::of_user() else {
        return;
    };
    // An id that is no plain name would lead somewhere else.
    if home.reading_of(&reading.session).is_none() {
        return;
    }
    let client = Client::new(home, Clock::real());
    let until = client.after(DEADLINE);
    drop(client::run(client.leave_reading(&reading, until, |home| {
        hosting.may_leave_in(home)
    })));
}

fn reading_of(input: &[u8]) -> Option<Reading> {
    let input: Input = serde_json::from_slice(input).ok()?;
    let limits = input.rate_limits?;
    let five_hour = limits.five_hour.as_ref().and_then(Period::seen);
    let seven_day = limits.seven_day.as_ref().and_then(Period::seen);
    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }
    Some(Reading {
        v: Reading::V,
        session: input.session_id?,
        chat: input.transcript_path?,
        five_hour,
        seven_day,
    })
}
