//! `rig home <options>` writes a made-up clauth home and its manifest.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clauth_rig::{Params, write_home};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("home") => home(&args[1..]),
        Some("--help" | "-h") | None => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            // PLACEHOLDER(copy)
            eprintln!("rig: unknown command {other}; try --help");
            ExitCode::from(2)
        }
    }
}

fn home(args: &[String]) -> ExitCode {
    match run_home(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            // PLACEHOLDER(copy)
            eprintln!("rig home: {text}");
            ExitCode::FAILURE
        }
    }
}

// PLACEHOLDER(copy): the option and count error sentences below.
fn run_home(args: &[String]) -> Result<(), String> {
    let mut params = Params::default();
    let mut target = None;
    let mut manifest = None;
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let mut next = || -> Result<String, String> {
            args.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag.as_str() {
            "--target" => target = Some(PathBuf::from(next()?)),
            "--manifest" => manifest = Some(PathBuf::from(next()?)),
            "--seed" => params.seed = number(&next()?)?,
            "--now" => params.now_ms = number(&next()?)?,
            "--bytes" => params.bytes = number(&next()?)?,
            "--chats" => params.chats = count(&next()?)?,
            "--projects" => params.projects = count(&next()?)?,
            "--profiles" => params.profiles = count(&next()?)?,
            "--codex-profiles" => params.codex_profiles = count(&next()?)?,
            "--sessions" => params.sessions = count(&next()?)?,
            "--subagent-pct" => {
                let pct = number(&next()?)?;
                params.subagent_pct =
                    u8::try_from(pct).map_err(|_| "subagent-pct is 0..=255".to_string())?;
            }
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            other => return Err(format!("unknown argument {other}; try --help")),
        }
    }
    let target = target.ok_or("--target <dir> is required")?;
    let manifest = manifest.unwrap_or_else(|| manifest_beside(&target));
    write_home(&target, &manifest, &params).map_err(|e| e.to_string())
}

/// `<target>.manifest.json`: a sibling named after the home, so two homes in
/// one folder keep their manifests apart.
fn manifest_beside(target: &Path) -> PathBuf {
    let mut name = target
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(".manifest.json");
    target.parent().unwrap_or(target).join(name)
}

// PLACEHOLDER(copy)
fn number(text: &str) -> Result<u64, String> {
    text.trim()
        .parse()
        .map_err(|_| format!("{text} is not a number"))
}

// PLACEHOLDER(copy)
fn count(text: &str) -> Result<usize, String> {
    usize::try_from(number(text)?).map_err(|_| format!("{text} does not fit a count"))
}

// PLACEHOLDER(copy)
const HELP: &str = "rig: a made-up clauth home (compare.py and cost.py live beside the crate)

rig home [options]      write a made-up home and its manifest:
  --target <dir>      the home to write (refused when it is the real home, a
                      login folder in it, or a folder that is not empty)
  --manifest <file>   where the manifest goes (default: <target>.manifest.json)
  --seed N            the seed (default 1)
  --now MS            the instant the home is now at, epoch ms (default 2026-01-01T00:00:00Z)
  --bytes N           total transcript bytes (default 2200000000)
  --chats N           top-level chats (default 7000)
  --projects N        project folders (default 300)
  --profiles N        Claude Code profiles (default 56)
  --codex-profiles N  codex profiles (default 4; 60 profiles in all)
  --sessions N        live-session rows (default 60)
  --subagent-pct N    per cent of chats with subagent files (default 5)";
