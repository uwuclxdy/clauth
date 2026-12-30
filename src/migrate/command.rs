//! `clauth __observe --home <folder> --out <folder>`: the hidden observer,
//! writing `<out>/old-home.json` alone, staged and renamed, with no stdout.
use super::home::read_home;
use crate::platform::{Clock, Durable, errln, is_folder, make_folder, replace, resolve_missing};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
const USAGE: &str = "usage: clauth __observe --home <folder> --out <folder>"; // PLACEHOLDER(copy)
const REFUSED_OUTSIDE_HOME: &str = "the output folder must be outside the home folder"; // PLACEHOLDER(copy)
const OUTPUT_FILE: &str = "old-home.json";
/// Why the observer ended without writing: its message and exit code.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) code: u8,
    pub(crate) message: String,
}
impl Failure {
    fn new(code: u8, message: String) -> Self {
        Self { code, message }
    }
}
fn path_failure(code: u8, path: &Path, error: &std::io::Error) -> Failure {
    Failure::new(code, format!("{}: {error}", path.display())) // PLACEHOLDER(copy)
}
fn write_failure(error: impl std::fmt::Display) -> Failure {
    Failure::new(1, format!("cannot write {OUTPUT_FILE}: {error}")) // PLACEHOLDER(copy)
}
/// Runs the hidden observer mode with the arguments after `__observe`.
pub fn observe(args: &[OsString]) -> ExitCode {
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            errln!("{message}", message = failure.message);
            ExitCode::from(failure.code)
        }
    }
}
pub(crate) fn run(args: &[OsString]) -> Result<(), Failure> {
    let (home_arg, out_arg) = parse_args(args)?;
    let home = resolve_missing(&home_arg).map_err(|e| path_failure(2, &home_arg, &e))?;
    let out = resolve_missing(&out_arg).map_err(|e| path_failure(2, &out_arg, &e))?;
    if !is_folder(&home).map_err(|e| path_failure(1, &home_arg, &e))? {
        let home = home_arg.display();
        return Err(Failure::new(1, format!("{home}: not a folder"))); // PLACEHOLDER(copy)
    }
    if out == home || out.starts_with(&home) {
        return Err(Failure::new(2, REFUSED_OUTSIDE_HOME.to_string()));
    }
    let at_ms = u64::try_from(Clock::real().wall().as_millis()).unwrap_or_default();
    let reading = read_home(&home, at_ms).map_err(|e| Failure::new(1, e))?;
    let mut bytes = serde_json::to_vec_pretty(&reading).map_err(write_failure)?;
    bytes.push(b'\n');
    make_folder(&out).map_err(|e| path_failure(1, &out_arg, &e))?;
    replace(&out.join(OUTPUT_FILE), &bytes, Durable::Yes).map_err(write_failure)?;
    Ok(())
}
fn parse_args(args: &[OsString]) -> Result<(PathBuf, PathBuf), Failure> {
    let (mut home, mut out) = (None, None);
    for [flag, value] in args.as_chunks::<2>().0 {
        let slot = match flag.to_str() {
            Some("--home") => &mut home,
            Some("--out") => &mut out,
            _ => return Err(Failure::new(2, USAGE.to_string())),
        };
        if value.is_empty() || slot.replace(PathBuf::from(value)).is_some() {
            return Err(Failure::new(2, USAGE.to_string()));
        }
    }
    match (args.len() % 2, home, out) {
        (0, Some(home), Some(out)) => Ok((home, out)),
        _ => Err(Failure::new(2, USAGE.to_string())),
    }
}
