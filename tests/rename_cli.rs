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

/// [`seed_roster`] with `main` on a claude login and no api key, its live
/// credentials link in place.
#[cfg(target_os = "linux")]
fn seed_oauth_main(home: &Path) {
    seed_roster(home);
    let main = profile_dir(home, "main");
    std::fs::write(main.join("config.toml"), "").unwrap();
    let store = main.join("credentials.json");
    std::fs::write(&store, r#"{"claudeAiOauth":{"accessToken":"main-access"}}"#).unwrap();
    let claude = home.join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::os::unix::fs::symlink(&store, claude.join(".credentials.json")).unwrap();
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

/// The live `apiKeyHelper` names the active account, so a rename moves it to
/// the new name: the command still prints the key, and everything else in the
/// file stays, a model picked since the switch included.
#[cfg(target_os = "linux")]
#[test]
fn an_active_rename_keeps_plain_claude_code_on_its_api_key() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    std::fs::write(
        profile_dir(home.path(), "spare").join("config.toml"),
        format!("{API_KEY_CONFIG}\n[env]\nTEAM = \"blue\"\n\n[models]\ndefault = \"row\"\n"),
    )
    .unwrap();
    let switched = run(home.path(), &["switch", "spare"]);
    assert_eq!(
        switched.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&switched.stderr)
    );
    let path = home.path().join(".claude").join("settings.json");
    let read =
        || -> serde_json::Value { serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap() };
    let mut before = read();
    before["model"] = "picked".into();
    std::fs::write(&path, before.to_string()).unwrap();

    let out = run(home.path(), &["rename", "spare", "work"]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut after = read();
    let helper = after["apiKeyHelper"].take();
    assert_eq!(helper_output(home.path(), &helper), "sk-fixture");
    before["apiKeyHelper"].take();
    assert_eq!(after, before);
}

/// What Claude Code gets from running `helper`: its stdout, then its stderr.
#[cfg(target_os = "linux")]
fn helper_output(home: &Path, helper: &serde_json::Value) -> String {
    let out = Command::new("/bin/sh")
        .args(["-c", helper.as_str().unwrap()])
        .env_clear()
        .env("HOME", home)
        .output()
        .unwrap();
    String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned()
}

/// A rename rewrites only a helper clauth wrote for the renamed account: one
/// from another install, one an earlier rename left on a name no account has,
/// one whose name needed quoting. A command of the user's that ends the same
/// way, and a helper on another account in any letter case, keep every byte.
#[cfg(target_os = "linux")]
#[test]
fn an_active_rename_rewrites_only_a_helper_clauth_wrote_for_the_account() {
    let cases = [
        ("main", "/usr/bin/clauth __api-key main", true),
        ("main", r"'/opt/it'\''s here/clauth' __api-key main", true),
        ("main", "/usr/bin/clauth __api-key left-behind", true),
        ("my acct", "/usr/bin/clauth __api-key 'my acct'", true),
        ("main", "/usr/bin/clauth __api-key Spare", false),
        ("main", "ssh vault clauth __api-key team", false),
        ("main", "env X=1 clauth __api-key main", false),
        ("main", "vault __api-key main", false),
    ];
    for (old, helper, rewritten) in cases {
        let home = tempfile::tempdir().unwrap();
        seed_roster(home.path());
        seed(home.path(), old);
        std::fs::write(
            profile_dir(home.path(), old).join("config.toml"),
            API_KEY_CONFIG.replace("sk-fixture", "sk-renamed"),
        )
        .unwrap();
        std::fs::write(
            home.path().join(".clauth").join("profiles.toml"),
            format!("active_profile = \"{old}\"\nprofiles = [\"{old}\", \"spare\"]\n"),
        )
        .unwrap();
        let path = home.path().join(".claude").join("settings.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let live = serde_json::json!({ "apiKeyHelper": helper }).to_string();
        std::fs::write(&path, &live).unwrap();

        let out = run(home.path(), &["rename", old, "work"]);

        assert_eq!(
            out.status.code(),
            Some(0),
            "{helper}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let after = std::fs::read_to_string(&path).unwrap();
        if rewritten {
            let after: serde_json::Value = serde_json::from_str(&after).unwrap();
            assert_eq!(
                helper_output(home.path(), &after["apiKeyHelper"]),
                "sk-renamed",
                "{helper}"
            );
        } else {
            assert_eq!(after, live);
        }
    }
}

/// A `~/.claude` that takes no write refuses, before anything moves and in the
/// dry run's own words, a rename that must change the live helper, move the
/// live link along or put one there. A rename with nothing to write there runs,
/// and a live link still resolves either way.
#[cfg(target_os = "linux")]
#[test]
fn a_read_only_claude_dir_refuses_only_the_rename_that_must_write_there() {
    use std::os::unix::fs::PermissionsExt;
    const CLAUTHS: &str = "/usr/bin/clauth __api-key main";
    const LINK: Option<&str> = Some("failed to create credential symlink");
    // `main` is active. Each row: the account renamed, the live helper, the
    // account holding a login, whether the live link points at that login,
    // and the write that refuses the rename.
    let cases = [
        (
            "main",
            CLAUTHS,
            None,
            false,
            Some("failed to write settings.json"),
        ),
        ("main", "vault read main", Some("main"), true, LINK),
        ("main", "vault read main", Some("main"), false, LINK),
        ("spare", CLAUTHS, Some("spare"), true, LINK),
        ("main", "vault read main", None, false, None),
        ("spare", CLAUTHS, Some("main"), true, None),
    ];
    for case in cases {
        let (old, helper, login, linked, refusal) = case;
        let home = tempfile::tempdir().unwrap();
        seed_roster(home.path());
        let claude = home.path().join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::write(
            claude.join("settings.json"),
            serde_json::json!({ "apiKeyHelper": helper }).to_string(),
        )
        .unwrap();
        let link = claude.join(".credentials.json");
        if let Some(login) = login {
            let store = profile_dir(home.path(), login).join("credentials.json");
            std::fs::write(&store, r#"{"claudeAiOauth":{"accessToken":"live"}}"#).unwrap();
            if linked {
                std::os::unix::fs::symlink(&store, &link).unwrap();
            }
        }
        let mode = |mode| {
            std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o500);
        if std::fs::write(claude.join("probe"), "").is_ok() {
            eprintln!("skipped: this user (root?) writes past permission bits");
            return;
        }
        let before = roster(home.path());

        for args in [
            &["rename", old, "work", "--dry-run"][..],
            &["rename", old, "work"],
        ] {
            let out = run(home.path(), args);
            let stderr = refusal.map_or(String::new(), |write| {
                format!("Error: {write}\n\nCaused by:\n    Permission denied (os error 13)\n")
            });
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                stderr,
                "{case:?}: {args:?}"
            );
            assert_eq!(
                out.status.code(),
                Some(i32::from(refusal.is_some())),
                "{case:?}: {args:?}"
            );
        }
        assert_eq!(roster(home.path()) == before, refusal.is_some(), "{case:?}");
        assert_eq!(
            profile_dir(home.path(), old).exists(),
            refusal.is_some(),
            "{case:?}"
        );
        assert_eq!(std::fs::read(&link).is_ok(), linked, "{case:?}");
        mode(0o700);
    }
}

/// An active rename whose `~/.claude/settings.json` is a link into another
/// directory writes the new helper through the link and keeps it there; a link
/// the write cannot go through is replaced by a plain file; and the dry run
/// agrees with the real rename on whether that write can land either way.
#[cfg(target_os = "linux")]
#[test]
fn an_active_rename_through_a_settings_link_agrees_with_its_dry_run() {
    use std::os::unix::fs::PermissionsExt;
    for case in [
        "writable_target",
        "unwritable_target",
        "unwritable_claude_dir",
    ] {
        let home = tempfile::tempdir().unwrap();
        seed_roster(home.path());
        let claude = home.path().join(".claude");
        let dotfiles = home.path().join("dotfiles");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&dotfiles).unwrap();
        let linked = dotfiles.join("settings.json");
        std::fs::write(
            &linked,
            serde_json::json!({ "apiKeyHelper": "/usr/bin/clauth __api-key main" }).to_string(),
        )
        .unwrap();
        let target_before = std::fs::read(&linked).unwrap();
        let settings = claude.join("settings.json");
        std::os::unix::fs::symlink(&linked, &settings).unwrap();
        let mode = |dir: &Path, mode: u32| {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let refuses = case == "unwritable_claude_dir";
        match case {
            "writable_target" => mode(&claude, 0o500),
            "unwritable_target" => mode(&dotfiles, 0o500),
            _ => {
                mode(&claude, 0o500);
                mode(&dotfiles, 0o500);
            }
        }
        let planned = run(home.path(), &["rename", "main", "work", "--dry-run"]);
        let real = run(home.path(), &["rename", "main", "work"]);
        mode(&claude, 0o700);
        mode(&dotfiles, 0o700);

        let expected = i32::from(refuses);
        assert_eq!(
            planned.status.code(),
            Some(expected),
            "{case}: {}",
            String::from_utf8_lossy(&planned.stderr)
        );
        assert_eq!(
            real.status.code(),
            Some(expected),
            "{case}: {}",
            String::from_utf8_lossy(&real.stderr)
        );
        if refuses {
            assert_eq!(
                String::from_utf8_lossy(&planned.stderr),
                String::from_utf8_lossy(&real.stderr),
                "{case}: the dry run refuses in the real rename's words"
            );
            assert!(
                std::fs::symlink_metadata(&settings)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "{case}: the link stays"
            );
            assert!(
                roster(home.path()).contains("\"main\""),
                "{case}: nothing moved"
            );
            continue;
        }
        let meta = std::fs::symlink_metadata(&settings).unwrap();
        if case == "writable_target" {
            assert!(meta.file_type().is_symlink(), "{case}: the link stays");
            let after: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&linked).unwrap()).unwrap();
            assert_eq!(
                helper_output(home.path(), &after["apiKeyHelper"]),
                "sk-fixture",
                "{case}"
            );
        } else {
            assert!(
                !meta.file_type().is_symlink() && meta.is_file(),
                "{case}: the link is replaced"
            );
            let after: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
            assert_eq!(
                helper_output(home.path(), &after["apiKeyHelper"]),
                "sk-fixture",
                "{case}"
            );
            assert_eq!(
                std::fs::read(&linked).unwrap(),
                target_before,
                "{case}: the target keeps every byte"
            );
        }
    }
}

/// An OAuth account's live settings never name it, so a rename leaves the file
/// byte for byte, a helper of the user's own that ends in the old name
/// included.
#[cfg(target_os = "linux")]
#[test]
fn an_active_rename_leaves_an_oauth_accounts_live_settings_alone() {
    let home = tempfile::tempdir().unwrap();
    seed_oauth_main(home.path());
    let path = home.path().join(".claude").join("settings.json");
    let live = r#"{"model":"picked", "apiKeyHelper":"vault read main","env":{"TEAM":"blue"}}"#;
    std::fs::write(&path, live).unwrap();

    let out = run(home.path(), &["rename", "main", "work"]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), live);
}

/// A live `settings.json` that does not parse refuses the rename of an active
/// api-key account before anything moves, in the dry run's own words; an OAuth
/// account has nothing to change in it and still renames.
#[cfg(target_os = "linux")]
#[test]
fn an_unreadable_settings_file_refuses_only_the_rename_that_must_change_it() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let path = home.path().join(".claude").join("settings.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{ torn").unwrap();
    let before = roster(home.path());

    let planned = run(home.path(), &["rename", "main", "work", "--dry-run"]);
    let real = run(home.path(), &["rename", "main", "work"]);

    assert_eq!(planned.status.code(), Some(1));
    assert_eq!(real.status.code(), Some(1));
    let refusal = String::from_utf8_lossy(&real.stderr);
    assert!(
        refusal.contains(&path.display().to_string()),
        "stderr: {refusal}"
    );
    assert_eq!(String::from_utf8_lossy(&planned.stderr), refusal);
    assert_eq!(roster(home.path()), before);
    assert!(profile_dir(home.path(), "main").exists());

    let home = tempfile::tempdir().unwrap();
    seed_oauth_main(home.path());
    std::fs::write(home.path().join(".claude").join("settings.json"), "{ torn").unwrap();
    for args in [
        &["rename", "main", "work", "--dry-run"][..],
        &["rename", "main", "work"],
    ] {
        let out = run(home.path(), args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// Any entry at the new name refuses the rename before the gateway token
/// moves, in the dry run's own words: a dangling link, a link to the old
/// directory under a name that differs only in letter case, and a second link
/// to the place the old name links to. Linux only: the second entry needs a
/// disk that tells letter case apart.
#[cfg(target_os = "linux")]
#[test]
fn a_link_at_the_new_name_refuses_the_rename_and_its_dry_run() {
    use std::os::unix::fs::symlink;
    type Seed = fn(&Path, &Path);
    let cases: &[(&str, Seed)] = &[
        ("work", |_, new| symlink("gone", new).unwrap()),
        ("Spare", |old, new| symlink(old, new).unwrap()),
        ("work", |old, new| {
            let elsewhere = old.with_file_name(".elsewhere");
            std::fs::rename(old, &elsewhere).unwrap();
            symlink(&elsewhere, old).unwrap();
            symlink(&elsewhere, new).unwrap();
        }),
    ];
    for (index, (name, seed_entry)) in cases.iter().enumerate() {
        let home = tempfile::tempdir().unwrap();
        seed_roster(home.path());
        let tokens = home
            .path()
            .join(".clauth")
            .join("gateway-client-tokens.toml");
        let token = "[tokens]\nspare = \"fixture-token\"\n";
        std::fs::write(&tokens, token).unwrap();
        let entry = profile_dir(home.path(), name);
        seed_entry(&profile_dir(home.path(), "spare"), &entry);
        let target = std::fs::read_link(&entry).unwrap();
        let before = roster(home.path());
        let refusal = format!(
            "Error: '{name}' already has a directory at {} with no account behind it, \
             delete the directory or pick another name\n",
            entry.display()
        );

        for args in [
            &["rename", "spare", name, "--dry-run"][..],
            &["rename", "spare", name],
        ] {
            let out = run(home.path(), args);
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                refusal,
                "case {index}: {args:?}"
            );
            assert_eq!(out.status.code(), Some(1), "case {index}: {args:?}");
        }
        assert_eq!(std::fs::read_to_string(&tokens).unwrap(), token);
        assert_eq!(roster(home.path()), before, "case {index}");
        assert_eq!(std::fs::read_link(&entry).unwrap(), target, "case {index}");
    }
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
        stdout.contains("  finish an earlier rename whose directory already moved\n"),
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
fn a_dry_run_reports_an_unverifiable_supervisor() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let spare = profile_dir(home.path(), "spare");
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
             clauth cannot stop on this host; retry once it has exited\n",
            tree.display(),
        )
    );
    assert_eq!(snapshot(home.path()), before);
}

/// A dry run refuses with the real rename's words and exit code, and writes
/// nothing: a live session, then a taken name once the session has closed.
#[test]
fn a_dry_run_reports_the_refusal_a_real_rename_gives() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let live = hold_live_session(home.path(), "spare");
    let before = snapshot(home.path());

    let out = run(home.path(), &["rename", "spare", "work", "--dry-run"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "Error: 'spare' has a live session, close it first\n"
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(snapshot(home.path()), before, "the refusal wrote nothing");
    drop(live);

    let out = run(home.path(), &["rename", "spare", "MAIN", "--dry-run"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "Error: a profile named 'MAIN' already exists\n"
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert_eq!(snapshot(home.path()), before, "the refusal wrote nothing");
}

/// A dry run on a home with an adopted gateway and a client token for the old
/// profile reads `~/.clauth/clauthd.lock` read-only: an unwritable lock file
/// still answers, the gateway's unmanaged-name refusal still runs, and nothing
/// under the home changes.
#[test]
fn a_dry_run_with_an_adopted_gateway_reads_the_daemon_lock_read_only() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let clauth = home.path().join(".clauth");
    std::fs::write(
        clauth.join("gateway-client-tokens.toml"),
        "[tokens]\nspare = \"fixture-token\"\n",
    )
    .unwrap();
    let shunt = home.path().join("shunt.toml");
    std::fs::write(&shunt, "[server]\n").unwrap();
    let env_file = home.path().join("gateway.env");
    std::fs::write(&env_file, "SHUNT_CLIENT_TOKENS=work:unmanaged-fixture\n").unwrap();
    std::fs::write(
        clauth.join("gateway.toml"),
        format!(
            "config = {:?}\nenv_file = {:?}\n",
            shunt.to_string_lossy(),
            env_file.to_string_lossy()
        ),
    )
    .unwrap();
    let lock = clauth.join("clauthd.lock");
    std::fs::write(&lock, "").unwrap();
    std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o400)).unwrap();
    let before = snapshot(home.path());

    let refused = run(home.path(), &["rename", "spare", "work", "--dry-run"]);
    assert_eq!(refused.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("cannot rename profile \"spare\" to \"work\""),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("SHUNT_CLIENT_TOKENS"), "stderr: {stderr}");
    assert_eq!(
        snapshot(home.path()),
        before,
        "the refused dry run wrote nothing"
    );

    let planned = run(home.path(), &["rename", "spare", "plain", "--dry-run"]);
    assert_eq!(
        planned.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&planned.stderr)
    );
    let stdout = String::from_utf8_lossy(&planned.stdout);
    assert!(
        stdout.contains("  move the gateway client token to 'plain'\n"),
        "stdout: {stdout}"
    );
    assert_eq!(snapshot(home.path()), before, "the dry run wrote nothing");
}

/// An account still holding a legacy `credentials.json.pending` sidecar: the
/// real rename's `load_config` lands that login before moving, so the dry run
/// judges the live file against the landed login, refusing and passing on the
/// same states the real rename's relink does, and writes nothing itself.
#[cfg(target_os = "linux")]
#[test]
fn a_pending_login_dry_run_judges_the_login_the_real_rename_would_land() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let login = |token: &str| format!(r#"{{"claudeAiOauth":{{"accessToken":"{token}"}}}}"#);
    let dir = profile_dir(home.path(), "main");
    let store = dir.join("credentials.json");
    std::fs::write(&store, login("stored")).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&store)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000))
        .unwrap();
    std::fs::write(dir.join("credentials.json.pending"), login("pending")).unwrap();
    let claude = home.path().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    let live = claude.join(".credentials.json");

    // A live file holding the pre-landing login: the real rename would land
    // the pending login and then refuse the relink, so the dry run refuses.
    std::fs::write(&live, login("stored")).unwrap();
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

    // A live file holding the pending login: the real rename lands it and
    // relinks cleanly, so the dry run passes and still writes nothing.
    std::fs::write(&live, login("pending")).unwrap();
    let before = snapshot(home.path());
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
    assert_eq!(snapshot(home.path()), before, "the dry run wrote nothing");
}

/// A dry run with stderr on a real terminal: an unreadable live-sessions row
/// makes the liveness check log, and that line lands on stderr without
/// creating or rotating `~/.clauth/clauth.log`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_dry_run_on_a_terminal_writes_no_log_file() {
    let home = tempfile::tempdir().unwrap();
    seed_roster(home.path());
    let row = home
        .path()
        .join(".clauth")
        .join("live_sessions")
        .join("99999-0.json");
    std::fs::create_dir_all(&row).unwrap();
    let before = snapshot(home.path());

    let (out, terminal) =
        run_with_terminal_stderr(home.path(), &["rename", "spare", "work", "--dry-run"]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert!(
        terminal.contains("live-sessions row"),
        "the logline must reach stderr: {terminal:?}"
    );
    assert!(
        terminal.contains("'spare' has a live session, close it first"),
        "the refusal must reach stderr: {terminal:?}"
    );
    assert!(
        !home.path().join(".clauth").join("clauth.log").exists(),
        "a dry run must not create clauth.log"
    );
    assert_eq!(snapshot(home.path()), before, "the dry run wrote nothing");
}

/// `clauth` with stderr attached to a fresh pseudo-terminal, returning its
/// captured output and everything the terminal received.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[expect(unsafe_code, reason = "std opens no pseudo-terminal")]
fn run_with_terminal_stderr(home: &Path, args: &[&str]) -> (Output, String) {
    use std::io::{Read as _, Write as _};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    const END: &[u8] = b"<end of the child's output>";
    let (mut master, mut slave) = (-1, -1);
    let mut size = libc::winsize {
        ws_row: 24,
        ws_col: 80,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `openpty` writes two open fds into the out-params; it gets no
    // name buffer, the default termios and a winsize that outlives the call.
    let opened = unsafe {
        libc::openpty(
            &raw mut master,
            &raw mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut size,
        )
    };
    assert_eq!(opened, 0, "openpty: {}", std::io::Error::last_os_error());
    // SAFETY: `openpty` just returned `master` open, and nothing else owns it.
    let master = unsafe { OwnedFd::from_raw_fd(master) };
    // SAFETY: `openpty` just returned `slave` open, and nothing else owns it.
    let slave = unsafe { OwnedFd::from_raw_fd(slave) };
    for fd in [&master, &slave] {
        // SAFETY: `fd` is open for the call; F_SETFD only sets its flags.
        let set = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        assert_ne!(set, -1, "fcntl: {}", std::io::Error::last_os_error());
    }
    let mut master = std::fs::File::from(master);
    // macOS drops what the terminal still holds once its last slave closes, so
    // this one stays open until all of it is read.
    let mut held = std::fs::File::from(slave.try_clone().expect("clone the slave"));

    let mut command = Command::new(env!("CARGO_BIN_EXE_clauth"));
    command
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("CLAUTH_NO_UPDATE", "1")
        .env("CLAUTH_NO_COMPLETIONS", "1")
        .env("LC_ALL", "C");
    if let Some(profile_file) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile_file);
    }
    let output = command
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::from(slave))
        .output()
        .expect("run clauth on a terminal");

    // The child is gone, so everything it wrote lies ahead of this mark.
    held.write_all(END).expect("mark the end");
    let mut terminal = Vec::new();
    let mut buf = [0u8; 1024];
    while !terminal.ends_with(END) {
        match master.read(&mut buf) {
            Ok(0) => panic!("the terminal closed ahead of the mark"),
            Ok(n) => terminal.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => panic!("reading the terminal: {e}"),
        }
    }
    terminal.truncate(terminal.len() - END.len());
    (output, String::from_utf8_lossy(&terminal).into_owned())
}

/// A stored name holding a control byte still dry-runs, and every plan path
/// that holds the name spells the byte escaped like the plan head does.
#[test]
fn a_dry_run_escapes_a_control_byte_in_the_plan_paths() {
    let home = tempfile::tempdir().unwrap();
    seed(home.path(), "a\u{1b}x");
    std::fs::write(
        home.path().join(".clauth").join("profiles.toml"),
        r#"profiles = ["a\u001bx"]"#,
    )
    .unwrap();
    let before = snapshot(home.path());

    let out = run(home.path(), &["rename", "a\u{1b}x", "b", "--dry-run"]);

    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let profiles = home.path().join(".clauth").join("profiles");
    let escaped_from = format!("{}/a\\u{{001b}}x", profiles.display());
    let escaped_to = format!("{}/b", profiles.display());
    assert!(
        stdout.contains(&format!("  move {escaped_from} to {escaped_to}\n")),
        "stdout: {stdout:?}"
    );
    assert!(
        !stdout.contains('\u{1b}'),
        "a raw control byte reached stdout: {stdout:?}"
    );
    assert_eq!(snapshot(home.path()), before, "the dry run wrote nothing");
}
