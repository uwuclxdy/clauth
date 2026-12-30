//! `clauth __child <script>`: a child that does what a script says and notes what it got. It knows
//! no harness: what one would do is a script. No release has it.
//!
//! | step | does |
//! |---|---|
//! | `print <text>`, `error <text>` | a line on stdout, on stderr |
//! | `read` | waits for a line on stdin and notes it |
//! | `await <file>` | waits until the file is there |
//! | `sleep <milliseconds>` | |
//! | `write <file> <text>` | writes into the file, whatever it is |
//! | `replace <file> <text>` | writes beside it and gives that its name |
//! | `see <file>` | notes what stands in the file, or why not |
//! | `start <script>` | starts one more of itself and goes on |
//! | `run <program>` | starts another program and goes on |
//! | `ignore` | from here on a signal is noted and nothing else |
//! | `value <name>` | notes the value of a variable |
//! | `exit <code>` | |
//!
//! A file may begin with the name of a variable, `$HOME/x`. The notes stand beside the script, in
//! `<script>.notes`, one line of JSON each.

use std::{
    env, fs, io,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};

use super::Outcome;
use crate::{
    client,
    platform::{Stops, append_line, errln, my_pid, out, outln, own_program, seam},
};

#[expect(
    clippy::disallowed_methods,
    reason = "a test's own program plays a harness, which touches files and processes as it likes"
)]
pub(super) fn run(script: &Path, args: &[String]) -> Outcome {
    let text = fs::read_to_string(script).map_err(|error| error.to_string())?;
    let notes = PathBuf::from(format!("{}.notes", script.display()));
    let names: Vec<String> = env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .collect();
    let (group, front) = seam::groups();
    let first = json!({
        "pid": my_pid(), "args": args, "names": names, "group": group, "front": front,
        "folder": env::current_dir().ok(), "stdin": seam::stands_behind(io::stdin()),
        "stdout": seam::stands_behind(io::stdout()),
    });
    let play = Arc::new(Play {
        notes,
        ignores: AtomicBool::new(false),
    });
    play.note(&first);
    let code = client::run(async {
        let mut stops = Stops::listen().map_err(|error| error.to_string())?;
        let steps = Arc::clone(&play);
        let mut steps = tokio::task::spawn_blocking(move || {
            let every = text.lines().filter(|line| !line.trim().is_empty());
            every.fold(None, |code, line| code.or_else(|| steps.step(line)))
        });
        loop {
            tokio::select! {
                code = &mut steps => {
                    return Ok::<_, String>(code.map_err(|error| error.to_string())?.unwrap_or(0));
                }
                signal = stops.next() => {
                    play.note(&json!({ "signal": signal }));
                    if !play.ignores.load(Ordering::Relaxed) {
                        seam::end_by(signal);
                    }
                }
            }
        }
    });
    let code = code.map_err(|error| error.to_string())??;
    Ok(ExitCode::from(code))
}

struct Play {
    notes: PathBuf,
    ignores: AtomicBool,
}

#[expect(
    clippy::disallowed_methods,
    reason = "a test's own program plays a harness, which touches files and processes as it likes"
)]
impl Play {
    fn note(&self, note: &Value) {
        append_line(&self.notes, &note.to_string()).expect("the test's file takes it");
    }

    /// Does one step, and gives the code with which the script ends.
    fn step(&self, line: &str) -> Option<u8> {
        let line = line.trim();
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let (file, text) = rest.split_once(' ').unwrap_or((rest, ""));
        let done = match word {
            "print" => {
                outln!("{rest}");
                Ok(())
            }
            "error" => {
                errln!("{rest}");
                Ok(())
            }
            "ask" => {
                out!("{rest}");
                Ok(())
            }
            "read" => {
                let mut line = String::new();
                let read = io::stdin().read_line(&mut line);
                self.note(&json!({ "read": read.map(|_| line.trim()).ok() }));
                Ok(())
            }
            "await" => {
                while !fs::exists(path(file)).unwrap_or_default() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            }
            "sleep" => {
                std::thread::sleep(Duration::from_millis(rest.parse().unwrap_or_default()));
                Ok(())
            }
            "write" => fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(path(file))
                .and_then(|mut file| file.write_all(text.as_bytes())),
            "replace" => {
                let beside = path(file).with_extension("beside");
                fs::write(&beside, text).and_then(|()| fs::rename(&beside, path(file)))
            }
            "see" => {
                let seen = fs::read_to_string(path(file));
                self.note(&json!({ "see": seen.map_err(|error| error.kind().to_string()) }));
                Ok(())
            }
            "run" => Command::new(path(file)).spawn().map(drop),
            "start" => own_program().and_then(|own| {
                let mut command = Command::new(own);
                let started = command.arg("__child").arg(path(file)).spawn()?;
                self.note(&json!({ "started": started.id() }));
                Ok(())
            }),
            "ignore" => {
                self.ignores.store(true, Ordering::Relaxed);
                Ok(())
            }
            "value" => {
                let value = env::var_os(rest).map(|value| value.to_string_lossy().into_owned());
                self.note(&json!({ "value": rest, "is": value }));
                Ok(())
            }
            "exit" => return Some(rest.parse().unwrap_or(1)),
            other => Err(io::Error::other(format!("no such step: {other}"))),
        };
        if let Err(error) = done {
            self.note(&json!({ "failed": line, "why": error.to_string() }));
        }
        None
    }
}

/// The path, with the variable at its beginning read.
#[expect(
    clippy::disallowed_methods,
    reason = "a test's script names its files by the variables that the child got"
)]
fn path(text: &str) -> PathBuf {
    let Some((name, rest)) = text.strip_prefix('$').and_then(|text| text.split_once('/')) else {
        return PathBuf::from(text);
    };
    env::var_os(name).map_or_else(
        || PathBuf::from(text),
        |value| PathBuf::from(value).join(rest),
    )
}
