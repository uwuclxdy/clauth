//! `clauth rename` against the real binary: the record and the profile
//! directory move together, and a refusal of either name moves nothing.
//!
//! Unix only, for the reason `tests/oauth_token_cli.rs` gives: the child
//! resolves its home through `$HOME`, which only Unix lets a test point at a
//! sandbox. Dry runs can preview an active profile on Unix. Tests that
//! actually rename one run only on Linux, where the live credentials slot
//! is a sandbox file.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::{Command, Output, Stdio};

const API_KEY_CONFIG: &str =
    "base_url = \"https://api.deepseek.com/anthropic\"\napi_key = \"sk-fixture\"\n";

fn seed(home: &Path, name: &str) {
    let dir = home.join(".clauth").join("profiles").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), API_KEY_CONFIG).unwrap();
}

/// `main` is active, `spare` is the one each test renames, `cx` is codex.
fn seed_roster(home: &Path) {
    seed(home, "main");
    seed(home, "spare");
    std::fs::write(
        home.join(".clauth").join("profiles.toml"),
        "active_profile = \"main\"\nprofiles = [\"main\", \"spare\"]\n",
    )
    .unwrap();
    std::fs::write(
        home.join(".clauth").join("codex-profiles.toml"),
        "profiles = [\"cx\"]\n",
    )
    .unwrap();
}

fn run(home: &Path, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_clauth"));
    command
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("CLAUTH_NO_UPDATE", "1")
        .env("CLAUTH_NO_COMPLETIONS", "1")
        .env("LC_ALL", "C");
    // Keep the instrumented child's counters in cargo-llvm-cov's target dir.
    if let Some(profile_file) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile_file);
    }
    command
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run clauth")
}

fn roster(home: &Path) -> String {
    std::fs::read_to_string(home.join(".clauth").join("profiles.toml")).unwrap()
}

fn profile_dir(home: &Path, name: &str) -> std::path::PathBuf {
    home.join(".clauth").join("profiles").join(name)
}

#[test]
fn rename_moves_the_record_and_the_directory() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());

    let out = run(home.path(), &["rename", "spare", "work"]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "clauth: renamed 'spare' to 'work'.\n"
    );
    let roster = roster(home.path());
    assert!(roster.contains("\"work\""), "roster: {roster}");
    assert!(!roster.contains("\"spare\""), "roster: {roster}");
    assert!(
        roster.contains("active_profile = \"main\""),
        "the active profile is untouched: {roster}"
    );
    assert_eq!(
        std::fs::read_to_string(profile_dir(home.path(), "work").join("config.toml")).unwrap(),
        API_KEY_CONFIG,
        "the profile's settings move with it"
    );
    assert!(!profile_dir(home.path(), "spare").exists());
}

#[test]
fn rename_refuses_and_moves_nothing() {
    let cases: &[(&[&str], i32, &str)] = &[
        (
            &["rename", "spare", "MAIN"],
            1,
            "Error: a profile named 'MAIN' already exists\n",
        ),
        (
            &["rename", "cx", "work"],
            2,
            "Error: 'cx' is a codex profile; rename is claude-only\n",
        ),
        (
            &["rename", "nope", "work"],
            2,
            "Error: profile 'nope' not found\navailable: main, spare\n",
        ),
    ];
    for (args, code, stderr) in cases {
        let home = tempfile::tempdir().unwrap();
        seed_roster(home.path());
        let before = roster(home.path());

        let out = run(home.path(), args);

        assert_eq!(out.status.code(), Some(*code), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), *stderr, "{args:?}");
        assert_eq!(
            roster(home.path()),
            before,
            "{args:?} left the roster alone"
        );
        assert!(profile_dir(home.path(), "spare").exists(), "{args:?}");
    }
}

/// A claude name reaches the codex roster only through the new name's check,
/// and a roster that fails to load there is a runtime failure, not bad usage.
#[test]
fn a_corrupt_codex_roster_fails_the_rename_as_a_runtime_error() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    std::fs::write(
        home.path().join(".clauth").join("codex-profiles.toml"),
        "profiles = [not toml",
    )
    .unwrap();
    let before = roster(home.path());

    let out = run(home.path(), &["rename", "spare", "work"]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(roster(home.path()), before);
    assert!(profile_dir(home.path(), "spare").exists());
}

/// Renaming the ACTIVE profile while `~/.claude/.credentials.json` is a
/// regular file holding another login: the rename lands, the relink refuses,
/// and the command says both, exiting 1. Linux only: on macOS the active
/// rename settles the login Keychain, which no sandbox `$HOME` isolates.
#[cfg(target_os = "linux")]
#[test]
fn an_active_rename_whose_relink_is_refused_lands_and_exits_1() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let login = |token: &str| format!(r#"{{"claudeAiOauth":{{"accessToken":"{token}"}}}}"#);
    std::fs::write(
        profile_dir(home.path(), "main").join("credentials.json"),
        login("main-access"),
    )
    .unwrap();
    let claude = home.path().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join(".credentials.json"),
        login("someone-elses-access"),
    )
    .unwrap();

    let out = run(home.path(), &["rename", "main", "work"]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "Error: renamed 'main' to 'work', but the live credentials were not relinked\n\
         \n\
         Caused by:\n    \
         refusing to replace .credentials.json: live file differs from profile 'work'; \
         resolve the divergence in the `clauth` TUI first\n"
    );
    let roster = roster(home.path());
    assert!(
        roster.contains("active_profile = \"work\""),
        "the rename landed: {roster}"
    );
    assert!(
        profile_dir(home.path(), "work")
            .join("credentials.json")
            .exists()
    );
}

/// The dry run of that same rename runs the relink's check up front: it exits
/// 1 with the refusal the real rename would meet after moving everything, and
/// writes nothing.
#[cfg(target_os = "linux")]
#[test]
fn a_dry_run_of_an_active_rename_reports_the_relink_refusal() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let login = |token: &str| format!(r#"{{"claudeAiOauth":{{"accessToken":"{token}"}}}}"#);
    std::fs::write(
        profile_dir(home.path(), "main").join("credentials.json"),
        login("main-access"),
    )
    .unwrap();
    let claude = home.path().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join(".credentials.json"),
        login("someone-elses-access"),
    )
    .unwrap();
    let before = snapshot(home.path());

    let out = run(home.path(), &["rename", "main", "work", "--dry-run"]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "Error: renaming 'main' to 'work' would rename it but not relink the live \
         credentials, and exit 1\n\
         \n\
         Caused by:\n    \
         refusing to replace .credentials.json: live file differs from profile 'work'; \
         resolve the divergence in the `clauth` TUI first\n"
    );
    assert_eq!(snapshot(home.path()), before, "the dry run wrote nothing");

    // The same live file holding the profile's own login passes the check.
    std::fs::write(claude.join(".credentials.json"), login("main-access")).unwrap();
    let out = run(home.path(), &["rename", "main", "work", "--dry-run"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("  relink the live credentials to 'work'\n"),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// A retry of an active rename whose first attempt moved the directory to
/// `work` and stopped before the record landed, after the live file was
/// brought back in line with the moved store: the dry run judges the live file
/// against that moved store, as the real retry's relink does, so both exit 0
/// and the dry run leaves the home as it was.
#[cfg(target_os = "linux")]
#[test]
fn a_retried_active_rename_dry_runs_and_runs_clean() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let login = r#"{"claudeAiOauth":{"accessToken":"main-access"}}"#;
    std::fs::write(
        profile_dir(home.path(), "main").join("credentials.json"),
        login,
    )
    .unwrap();
    std::fs::rename(
        profile_dir(home.path(), "main"),
        profile_dir(home.path(), "work"),
    )
    .unwrap();
    let claude = home.path().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(claude.join(".credentials.json"), login).unwrap();
    let before = snapshot(home.path());

    let out = run(home.path(), &["rename", "main", "work", "--dry-run"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("  relink the live credentials to 'work'\n"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("  no directory to move; finish the record of an earlier move\n"),
        "stdout: {stdout}"
    );
    assert_eq!(snapshot(home.path()), before, "the dry run wrote nothing");

    let out = run(home.path(), &["rename", "main", "work"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let roster = roster(home.path());
    assert!(
        roster.contains("active_profile = \"work\""),
        "the retry recorded the rename: {roster}"
    );
    assert_eq!(
        std::fs::read_link(claude.join(".credentials.json")).unwrap(),
        profile_dir(home.path(), "work").join("credentials.json"),
        "the retry relinked the live slot to the moved store"
    );
}

#[test]
fn rename_to_the_same_name_is_a_no_op() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let before = roster(home.path());

    let out = run(home.path(), &["rename", "spare", "spare"]);

    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "clauth: 'spare' already has that name.\n"
    );
    assert_eq!(roster(home.path()), before);
}

/// The `--` form the name notice prints for a dash-led account runs: clap
/// reads `-x` as the profile value and the rename lands on disk.
#[test]
fn a_dash_led_name_renames_through_the_double_dash_the_notice_prints() {
    let home = tempfile::tempdir().unwrap();
    seed(home.path(), "-x");
    std::fs::write(
        home.path().join(".clauth").join("profiles.toml"),
        "profiles = [\"-x\"]\n",
    )
    .unwrap();

    let out = run(home.path(), &["rename", "--", "-x", "fine"]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "clauth: renamed '-x' to 'fine'.\n"
    );
    let roster = roster(home.path());
    assert!(roster.contains("\"fine\""), "roster: {roster}");
    assert!(!roster.contains("\"-x\""), "roster: {roster}");
}

/// A stored name a hand edit gave a control byte still renames, and the
/// success line spells the byte escaped instead of feeding it to the terminal.
#[test]
fn a_rename_line_escapes_a_control_byte_in_the_old_name() {
    let home = tempfile::tempdir().unwrap();
    seed(home.path(), "a\u{1b}x");
    std::fs::write(
        home.path().join(".clauth").join("profiles.toml"),
        r#"profiles = ["a\u001bx"]"#,
    )
    .unwrap();

    let out = run(home.path(), &["rename", "a\u{1b}x", "b"]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "clauth: renamed 'a\\u{001b}x' to 'b'.\n"
    );
    assert!(roster(home.path()).contains("\"b\""));
}

/// Every entry under `root`, sorted: its path, kind, mode, and contents (or
/// link target), so two snapshots are equal only for a byte-identical tree.
fn snapshot(root: &Path) -> Vec<(std::path::PathBuf, String)> {
    use std::os::unix::fs::PermissionsExt;
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let mode = meta.permissions().mode();
            let what = if meta.file_type().is_symlink() {
                format!("link {mode:o} {:?}", std::fs::read_link(&path).unwrap())
            } else if meta.is_dir() {
                stack.push(path.clone());
                format!("dir {mode:o}")
            } else {
                format!("file {mode:o} {:?}", std::fs::read(&path).unwrap())
            };
            out.push((path.strip_prefix(root).unwrap().to_path_buf(), what));
        }
    }
    out.sort();
    out
}

/// A `clauth start` session's liveness marker under `name`, held for as long
/// as the returned file is: the child's probe reads it as a live session.
fn hold_live_session(home: &Path, name: &str) -> std::fs::File {
    let sessions = profile_dir(home, name).join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let marker = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(sessions.join("99999"))
        .unwrap();
    marker.lock().unwrap();
    marker
}

/// `--dry-run` prints the plan and leaves the home byte-identical, and it
/// takes neither the state lock nor the profile's rotation lock: both are
/// held by this test for the whole run, so a dry run that waited on either
/// would time out instead of exiting 0.
#[test]
fn a_dry_run_changes_nothing_and_takes_no_lock() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    std::fs::write(
        home.path().join(".clauth").join("profiles.toml"),
        "active_profile = \"main\"\nprofiles = [\"main\", \"spare\"]\n\
         fallback_chain = [\"main\", \"spare\"]\n",
    )
    .unwrap();
    let clauth = home.path().join(".clauth");
    let state_lock = std::fs::File::create(clauth.join(".lock")).unwrap();
    state_lock.lock().unwrap();
    std::fs::create_dir_all(clauth.join("rotation-locks")).unwrap();
    let rotation_lock = std::fs::File::create(clauth.join("rotation-locks/spare.lock")).unwrap();
    rotation_lock.lock().unwrap();
    let before = snapshot(home.path());

    let started = std::time::Instant::now();
    let out = run(home.path(), &["rename", "spare", "work", "--dry-run"]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "a dry run must not wait on a lock"
    );
    let spare = profile_dir(home.path(), "spare");
    let work = profile_dir(home.path(), "work");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!(
            "clauth: dry run, would rename 'spare' to 'work' (nothing changed):\n  \
             move {} to {}\n  \
             update profiles.toml: roster, fallback chain\n",
            spare.display(),
            work.display()
        )
    );
    assert_eq!(snapshot(home.path()), before, "the dry run wrote nothing");
    drop((state_lock, rotation_lock));
}

#[test]
fn a_dry_run_lists_the_token_roster_references_and_live_link() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let clauth = home.path().join(".clauth");
    std::fs::write(
        clauth.join("profiles.toml"),
        "active_profile = \"main\"\nprofiles = [\"main\", \"spare\"]\n\
         fallback_chain = [\"main\", \"spare\"]\nauth_broken = [\"main\"]\n",
    )
    .unwrap();
    std::fs::write(
        clauth.join("gateway-client-tokens.toml"),
        "[tokens]\nmain = \"fixture-token\"\n",
    )
    .unwrap();
    let main = profile_dir(home.path(), "main");
    let work = profile_dir(home.path(), "work");
    let store = main.join("credentials.json");
    std::fs::write(
        &store,
        r#"{"claudeAiOauth":{"accessToken":"fixture-login"}}"#,
    )
    .unwrap();
    let claude = home.path().join(".claude");
    std::fs::create_dir(&claude).unwrap();
    let live = claude.join(".credentials.json");

    // Both a missing live slot and an existing link allow an active preview.
    for repoint in [false, true] {
        if repoint {
            std::os::unix::fs::symlink(&store, &live).unwrap();
        }
        let before = snapshot(home.path());
        let out = run(home.path(), &["rename", "main", "work", "--dry-run"]);

        assert_eq!(
            out.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let repoint_line = if repoint {
            "  repoint the live credentials link into the moved directory\n"
        } else {
            ""
        };
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!(
                "clauth: dry run, would rename 'main' to 'work' (nothing changed):\n  \
                 move the gateway client token to 'work'\n  \
                 move {} to {}\n\
                 {repoint_line}  update profiles.toml: roster, fallback chain, broken-login list, active profile\n  \
                 relink the live credentials to 'work'\n",
                main.display(),
                work.display(),
            )
        );
        assert_eq!(snapshot(home.path()), before, "the dry run wrote nothing");
    }
}

#[test]
fn a_dry_run_reports_an_unverifiable_supervisor_and_the_forced_plan() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let spare = profile_dir(home.path(), "spare");
    let work = profile_dir(home.path(), "work");
    let tree = spare.join("runtime-4242-0");
    std::fs::create_dir(&tree).unwrap();
    std::fs::write(tree.join("daemon.lock"), "{").unwrap();
    let before = snapshot(home.path());

    let refused = run(home.path(), &["rename", "spare", "work", "--dry-run"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(refused.stdout.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&refused.stderr),
        format!(
            "Error: 'spare': runtime tree {} still has a background supervisor \
             clauth cannot stop on this host; retry once it has exited, or pass --force to rename it anyway\n",
            tree.display(),
        )
    );
    assert_eq!(snapshot(home.path()), before);

    let forced = run(
        home.path(),
        &["rename", "spare", "work", "--dry-run", "--force"],
    );
    assert_eq!(
        forced.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&forced.stdout),
        format!(
            "clauth: dry run, would rename 'spare' to 'work' (nothing changed):\n  \
             leave running the supervisor of {} it cannot stop (--force)\n  \
             move {} to {}\n  \
             update profiles.toml: roster\n",
            tree.display(),
            spare.display(),
            work.display(),
        )
    );
    assert_eq!(snapshot(home.path()), before);
}

/// A dry run refuses with the real rename's words and exit code, and writes
/// nothing: a live session, a taken name.
#[test]
fn a_dry_run_reports_the_refusal_a_real_rename_gives() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let _live = hold_live_session(home.path(), "spare");
    let before = snapshot(home.path());

    for (args, stderr) in [
        (
            &["rename", "spare", "work", "--dry-run"][..],
            "Error: 'spare' has a live session, close it first or pass --force to rename it anyway\n",
        ),
        (
            &["rename", "spare", "MAIN", "--dry-run", "--force"][..],
            "Error: a profile named 'MAIN' already exists\n",
        ),
    ] {
        let out = run(home.path(), args);

        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), stderr, "{args:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "", "{args:?}");
        assert_eq!(snapshot(home.path()), before, "{args:?} wrote nothing");
    }
}

/// Without `--force` a live session still refuses the rename, naming the flag;
/// with it the rename lands, the same way `delete --force` goes past the guard.
/// `--dry-run --force` says it would go past the session and changes nothing.
#[test]
fn force_renames_past_a_live_session_and_plain_rename_still_refuses() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let _live = hold_live_session(home.path(), "spare");
    let before = roster(home.path());

    let refused = run(home.path(), &["rename", "spare", "work"]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&refused.stderr),
        "Error: 'spare' has a live session, close it first or pass --force to rename it anyway\n"
    );
    assert_eq!(roster(home.path()), before, "the refusal moved nothing");
    assert!(profile_dir(home.path(), "spare").exists());

    let snapshot_before = snapshot(home.path());
    let previewed = run(
        home.path(),
        &["rename", "spare", "work", "--dry-run", "--force"],
    );
    assert_eq!(
        previewed.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&previewed.stderr)
    );
    let stdout = String::from_utf8_lossy(&previewed.stdout);
    assert!(
        stdout.contains("  go past a live session (--force); it keeps reading the old path\n"),
        "stdout: {stdout}"
    );
    assert_eq!(
        snapshot(home.path()),
        snapshot_before,
        "the dry run wrote nothing"
    );

    let forced = run(home.path(), &["rename", "spare", "work", "--force"]);
    assert_eq!(
        forced.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&forced.stdout),
        "clauth: renamed 'spare' to 'work'.\n"
    );
    let roster = roster(home.path());
    assert!(
        roster.contains("\"work\"") && !roster.contains("\"spare\""),
        "roster: {roster}"
    );
    assert!(
        profile_dir(home.path(), "work")
            .join("config.toml")
            .exists()
    );
    assert!(!profile_dir(home.path(), "spare").exists());
}
