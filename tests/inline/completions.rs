//! Shell-completions feature coverage: the advertised
//! `clauth completions install [shell]` path. `print_script` is a pure
//! shell→script lookup; `install_rc` / `install_fish` write into home-derived
//! paths, so they run under a home sandbox.

use super::*;

use crate::testutil::HomeSandbox;

#[test]
fn print_script_supports_bash_zsh_fish() {
    for shell in ["bash", "zsh", "fish"] {
        print_script(shell).unwrap_or_else(|_| panic!("{shell} must be supported"));
    }
}

/// Every shell's script must offer `--isolated` under the `start` subcommand —
/// it's a documented `clauth start` flag (`main.rs`) and was previously uncovered.
#[test]
fn every_shell_completes_start_isolated_flag() {
    // (script body, the flag token as each shell spells its `start` branch)
    let cases = [
        (
            &BASH,
            "\"${COMP_WORDS[1]}\" = \"start\" ] && [ \"${cur:0:2}\" = \"--\"",
        ),
        (
            &ZSH,
            "\"${words[2]}\" == start ]] && _values 'flag' '--isolated",
        ),
        (&FISH, "__fish_seen_subcommand_from start\" -a --isolated"),
    ];
    for (script, branch) in cases {
        assert!(
            script.contains("--isolated"),
            "script must offer --isolated",
        );
        assert!(
            script.contains(branch),
            "the --isolated completion must be gated to the `start` subcommand, not global",
        );
    }
    // Guard against regressing the other subcommands' flags in the same edit.
    assert!(ZSH.contains("--json") && ZSH.contains("--base-url") && ZSH.contains("--force"));
}

/// Every shell's script must offer `--with-fallback` under `start`, gated to
/// that subcommand. The tree walk below scopes each flag to its subcommand's
/// branch; what it does not pin is the exact spelling and ordering inside that
/// branch, which is what these needles hold.
#[test]
fn every_shell_completes_start_with_fallback_flag() {
    let cases = [
        (&BASH, "--isolated --with-fallback"),
        // Anchored on the preceding sibling INSIDE the backslash-continued
        // block. zsh's describe entry is position-free on its own, so a needle
        // made only of it stays green while the line is moved under another
        // subcommand's branch and the flag stops being offered under `start`.
        (
            &ZSH,
            "'--isolated[clean isolated runtime; drops operator config]' \\\n            \
             '--with-fallback[follow the fallback chain",
        ),
        (
            &FISH,
            "__fish_seen_subcommand_from start\" -a --with-fallback",
        ),
    ];
    for (script, gated) in cases {
        assert!(
            script.contains("--with-fallback"),
            "script must offer --with-fallback",
        );
        assert!(
            script.contains(gated),
            "the --with-fallback completion must be gated to `start`, missing {gated:?}",
        );
    }
}

/// The flag pair that used to decide the isolated rescue is gone from the
/// grammar, so a script still offering it completes a spelling clap refuses —
/// the one shell surface where a removal is silent, since nothing here parses.
/// Whole-word, so a hit is a completion entry rather than these letters sitting
/// inside some longer token — the two spellings cannot hide inside each other,
/// which is a property of this pair and not of the check.
#[test]
fn no_shell_offers_the_removed_rescue_flags() {
    for (shell, script) in [("bash", &BASH), ("zsh", &ZSH), ("fish", &FISH)] {
        for flag in ["--rescue", "--no-rescue"] {
            assert!(
                !offers_token(script, flag),
                "{shell} must not complete the removed {flag}",
            );
        }
    }
}

/// `clauth start --with-fallback <TAB>` is the canonical shape — clap only sees
/// the flag before the profile name — so the profile list has to follow it in the
/// two position-sensitive shells. fish matches on the subcommand alone and is
/// unaffected.
#[test]
fn bash_and_zsh_complete_a_profile_after_start_with_fallback() {
    assert!(
        BASH.contains(
            r#"[ "$prev" = "--isolated" ] || [ "$prev" = "--with-fallback" ] || [ "$prev" = "--profile" ]"#
        ),
        "bash must list profiles after --with-fallback, not only after --isolated",
    );
    assert!(
        ZSH.contains(
            r#""${words[2]}" == start ]] && (( ! ${#${(@)words[3,CURRENT-1]:#(--isolated|--with-fallback|--explain)}} ))"#
        ),
        "zsh's fourth-word profile arm must accept every flag that can precede a name",
    );
}

/// `--auto` takes the profile's PLACE, so the shells must NOT offer a profile
/// after it — everything following it belongs to `claude`. Pinned because the
/// obvious edit (adding `--auto` beside `--with-fallback` in the profile arm)
/// reads as consistent and is wrong.
#[test]
fn no_shell_completes_a_profile_after_start_auto() {
    assert!(
        !BASH.contains(r#"[ "$prev" = "--auto" ]"#),
        "bash must not list profiles after --auto",
    );
    assert!(
        !ZSH.contains("--auto)"),
        "zsh's fourth-word profile arm must not accept --auto as the third word",
    );
}

/// `clauth switch` completes profile names ∪ switchable sids at its first
/// position and profile names at the second (after a sid), so each shell must
/// offer both shapes in the right slot. The grammar walk above collects
/// subcommand names and long flags only, so it is blind to this positional
/// half of the mirror — pinned here, in the shape of the `--with-fallback`
/// profile arm above.
///
/// Each pin is anchored to the SWITCH ARM it claims, never to a string the
/// template repeats: zsh spells `_describe 'profile' profiles` in seven arms,
/// so a whole-script `contains` stays green while the union arm loses its
/// profile half.
#[test]
fn every_shell_completes_switchs_both_positions() {
    // Position 1 (word 2): the union of profiles and switchable sids, the sids
    // via the `__complete --live-sessions` shellout.
    let bash_pos1 = guarded_arms(&BASH, |guard| {
        guard.contains(r#"[ "$COMP_CWORD" -eq 2 ] && [ "$prev" = "switch" ]"#)
    })
    .expect("bash must have a switch first-position arm");
    assert!(
        bash_pos1.contains(r#"profiles=$(clauth __complete 2>/dev/null)"#)
            && bash_pos1.contains(r#"sids=$(clauth __complete --live-sessions 2>/dev/null)"#)
            && bash_pos1.contains(r#"compgen -W "${profiles} ${sids}""#),
        "bash must offer profiles ∪ live sids at switch's first position (word 2)",
    );

    // Position 2 (word 3): profiles only.
    let bash_pos2 = guarded_arms(&BASH, |guard| {
        guard.contains(r#"[ "$COMP_CWORD" -eq 3 ] && [ "${COMP_WORDS[1]}" = "switch" ]"#)
    })
    .expect("bash must have a switch second-position arm");
    assert!(
        bash_pos2.contains(r#"profiles=$(clauth __complete 2>/dev/null)"#)
            && !bash_pos2.contains("--live-sessions"),
        "bash must offer profiles at switch's second position (word 3), never sids",
    );

    let zsh_pos1 = guarded_arms(&ZSH, |guard| {
        zsh_word_matches(guard, 2, "switch") && guard.contains("CURRENT == 3")
    })
    .expect("zsh must have a switch first-position arm");
    assert!(
        zsh_pos1.contains(r#"_describe 'profile' profiles"#)
            && zsh_pos1.contains(r#"_describe 'session' sids"#)
            && zsh_pos1.contains("__complete --live-sessions"),
        "zsh must offer profiles ∪ live sids at switch's first position (word 3)",
    );

    let zsh_pos2 = guarded_arms(&ZSH, |guard| {
        zsh_word_matches(guard, 2, "switch") && guard.contains("CURRENT == 4")
    })
    .expect("zsh must have a switch second-position arm");
    assert!(
        zsh_pos2.contains(r#"_describe 'profile' profiles"#)
            && !zsh_pos2.contains("--live-sessions")
            && !zsh_pos2.contains("sids"),
        "zsh must offer profiles at switch's second position (word 4), never sids",
    );

    // fish's condition and its offered lists are one line each, so the pin
    // that ties them together is the whole line.
    let profiles_pos1 = r#"complete -c clauth -f -n "__fish_seen_subcommand_from switch; and test (count (commandline -opc)) -lt 3" -a "(__clauth_profiles)" -d Profile"#;
    let sids_pos1 = r#"complete -c clauth -f -n "__fish_seen_subcommand_from switch; and test (count (commandline -opc)) -lt 3" -a "(__clauth_sessions)" -d Session"#;
    let profiles_pos2 = r#"complete -c clauth -f -n "__fish_seen_subcommand_from switch; and test (count (commandline -opc)) -ge 3; and not contains -- --list (commandline -opc)" -a "(__clauth_profiles)" -d Profile"#;
    assert!(
        FISH.contains(profiles_pos1) && FISH.contains(sids_pos1),
        "fish must offer profiles ∪ live sids at switch's first position \
         (the token right after `clauth switch`)",
    );
    assert!(
        FISH.contains(profiles_pos2),
        "fish must offer profiles only once a sid is present",
    );
    // The sid list is the first-position offer alone: exactly one completion
    // line may name it, or a repointed second position would read as covered.
    assert_eq!(
        FISH.matches("(__clauth_sessions)").count(),
        1,
        "the sid list must not leak into the second position",
    );
    assert!(
        FISH.contains(r#"function __clauth_sessions"#)
            && FISH.contains(r#"clauth __complete --live-sessions 2>/dev/null"#),
        "the __clauth_sessions function must shell out to the live-sessions mode",
    );
}

/// `clauth rename` takes the profile to rename at its first position and the
/// new name is free text, so each shell must offer the subcommand, then the
/// claude roster alone, then nothing. Unlike `start`/`delete`, `rename` is
/// claude-only, so the codex roster must stay out of its profile position.
#[test]
fn every_shell_completes_renames_profile_position_only() {
    let bash_pos1 = guarded_arms(&BASH, |guard| guard.contains(r#"[ "$COMP_CWORD" -eq 1 ]"#))
        .expect("bash must offer its subcommands at the first position");
    assert!(
        offers_token(&bash_pos1, "rename"),
        "bash must offer rename among its subcommands",
    );
    let bash_pos2 = guarded_arms(&BASH, |guard| guard.contains(r#"[ "$prev" = "rename" ]"#))
        .expect("bash must have a rename profile arm");
    assert!(
        bash_pos2.contains(r#"[ "$COMP_CWORD" -eq 2 ]"#)
            && bash_pos2.contains(r#"profiles=$(clauth __complete 2>/dev/null)"#),
        "bash must offer profiles at rename's first position (word 3)",
    );
    assert!(
        bash_pos2.contains(r#"[ "$prev" = "start" ] || [ "$prev" = "delete" ] && codex="#),
        "bash must gate its codex offer to start/delete, never rename",
    );
    assert!(
        guarded_arms(&BASH, |guard| guard.contains(r#""rename""#)
            && guard.contains("-eq 3 ]"))
        .is_none(),
        "bash must offer nothing at rename's second position (word 4)",
    );

    let zsh_pos1 = guarded_arms(&ZSH, |guard| guard.contains("(( CURRENT == 2 ))"))
        .expect("zsh must offer its subcommands at the first position");
    assert!(
        zsh_pos1.contains("'rename[rename a profile]'"),
        "zsh must offer rename among its subcommands",
    );
    let zsh_pos2 = guarded_arms(&ZSH, |guard| {
        zsh_word_matches(guard, 2, "rename") && guard.contains("CURRENT == 3")
    })
    .expect("zsh must have a rename profile arm");
    assert!(
        zsh_pos2.contains(r#"_describe 'profile' profiles"#),
        "zsh must offer profiles at rename's first position (word 3)",
    );
    assert!(
        zsh_pos2.contains(r#"[[ "${words[2]}" == (start|delete) ]] && codex="#),
        "zsh must gate its codex offer to start/delete, never rename",
    );
    assert!(
        guarded_arms(&ZSH, |guard| {
            zsh_word_matches(guard, 2, "rename") && guard.contains("CURRENT == 4")
        })
        .is_none(),
        "zsh must offer nothing at rename's second position (word 4)",
    );

    assert!(
        FISH.contains(
            r#"complete -c clauth -f -n __fish_is_first_token -a rename -d "Rename a profile""#
        ),
        "fish must offer rename among its subcommands",
    );
    let rename_profile_lines: Vec<&str> = FISH
        .lines()
        .filter(|line| {
            line.contains("__fish_seen_subcommand_from rename") && !line.contains(" -a --")
        })
        .collect();
    assert_eq!(
        rename_profile_lines.as_slice(),
        &[
            r#"complete -c clauth -f -n "__fish_seen_subcommand_from rename; and test (count (commandline -opc)) -lt 3" -a "(__clauth_profiles)" -d Profile"#
        ],
        "fish must offer the claude roster alone at rename's first position, then no profile",
    );
}

/// `rename`'s two flags, `--dry-run` and `--force`, in every shell, and no
/// other flag: bash and zsh once the word starts with a dash, fish as rename's
/// flag lines.
#[test]
fn every_shell_completes_renames_dry_run_and_force() {
    let bash = guarded_arms(&BASH, |guard| {
        guard.contains(r#"[ "${COMP_WORDS[1]}" = "rename" ]"#)
            && guard.contains(r#"[ "${cur:0:2}" = "--" ]"#)
    })
    .expect("bash must have a rename flag arm");
    assert!(
        bash.contains(r#"compgen -W "--dry-run --force""#),
        "bash must offer exactly --dry-run and --force: {bash}"
    );

    let zsh = guarded_arms(&ZSH, |guard| {
        zsh_word_matches(guard, 2, "rename") && guard.contains(r#"[[ "${words[CURRENT]}" == -* ]]"#)
    })
    .expect("zsh must have a rename flag arm");
    assert!(
        zsh.contains("'--dry-run[") && zsh.contains("'--force["),
        "zsh must offer --dry-run and --force: {zsh}"
    );

    let fish_flags: Vec<&str> = FISH
        .lines()
        .filter(|line| {
            line.starts_with(
                r#"complete -c clauth -f -n "__fish_seen_subcommand_from rename" -a --"#,
            )
        })
        .map(|line| {
            line.split(" -a ")
                .nth(1)
                .unwrap_or("")
                .split(' ')
                .next()
                .unwrap_or("")
        })
        .collect();
    assert_eq!(
        fish_flags,
        ["--dry-run", "--force"],
        "fish must offer both flags"
    );
}

/// After `clauth switch --list` fish offers neither a profile (the CLI refuses
/// `switch --list <profile>`) nor a second `--json`.
#[test]
fn fish_switch_list_offers_no_profile_and_no_second_json() {
    let profiles_after_list = r#"complete -c clauth -f -n "__fish_seen_subcommand_from switch; and test (count (commandline -opc)) -ge 3; and not contains -- --list (commandline -opc)" -a "(__clauth_profiles)" -d Profile"#;
    let json_once = r#"complete -c clauth -f -n "__fish_seen_subcommand_from switch; and contains -- --list (commandline -opc); and not contains -- --json (commandline -opc)" -a --json -d"#;
    assert!(
        FISH.contains(profiles_after_list),
        "fish must stop offering profiles once --list is on the line",
    );
    assert!(
        FISH.contains(json_once),
        "fish must stop offering --json once it is on the line",
    );
}

/// `__complete --live-sessions` is what offers switch's first position the
/// sids `switch` takes: the running rows that pass `switch`'s own gate, sorted
/// — a dead row (no held marker), a codex row, a background row and a foreign
/// file are never offered, and no transcript is ever read. Rows are filed
/// through the production [`crate::live_sessions::register`] writer, so the
/// fixture and the listing cannot drift onto different paths.
#[test]
fn session_id_completion_offers_only_the_sids_switch_takes() {
    let sb = HomeSandbox::new();
    let mut held = Vec::new();
    // (sid, harness, background, running)
    for (sid, harness, background, running) in [
        ("7777-1", crate::harness::Harness::Claude, false, true),
        ("4242-0", crate::harness::Harness::Claude, false, true),
        ("5555-0", crate::harness::Harness::Claude, false, false),
        ("6666-1", crate::harness::Harness::Codex, false, true),
        ("8888-0", crate::harness::Harness::Claude, true, true),
    ] {
        let row = crate::live_sessions::LiveSession {
            session_id: sid.to_string(),
            start_profile: "work".to_string(),
            harness,
            pid: 4242,
            claude_pid: None,
            claude_proc_start: None,
            host_token: None,
            launch_families: None,
            // Newest first is what the listing yields, so only the completion's
            // own sort puts 4242-0 ahead of 7777-1.
            started_at: if sid == "7777-1" { 2_000 } else { 1_000 },
            cwd: None,
            isolated: false,
            follows_chain: false,
            intended_member: None,
            chain_cursor: None,
            credit_leave: false,
            credit_leave_aware: false,
            current_member: None,
            member_claude_account: None,
            last_swap_at: None,
            launch_store: None,
            boot_transport: None,
            is_delegate: false,
            background,
            background_hold: false,
            visited_members: vec![],
        };
        crate::live_sessions::register(&row).expect("register row");
        if running {
            held.push(
                crate::runtime::hold_session_row_marker(
                    &crate::profile::ProfileName::from("work"),
                    false,
                    sid,
                )
                .expect("hold the session's marker"),
            );
        }
    }
    // A foreign file in the registry dir is skipped.
    let dir = sb.home().join(".clauth").join("live_sessions");
    std::fs::write(dir.join("notes.txt"), b"{}").expect("seed a foreign file");

    assert_eq!(
        switchable_session_ids(),
        vec!["4242-0".to_string(), "7777-1".to_string()],
        "only the running, claude, non-background sids, sorted"
    );

    // A registry dir that does not exist yet answers empty, never an error.
    std::fs::remove_dir_all(&dir).expect("remove the registry dir");
    assert!(switchable_session_ids().is_empty());
}

/// `__complete --resumable` feeds `clauth resume` / `clauth info`: the word
/// `latest`, then every top-level transcript stem of the global store, sorted,
/// each once. A nested subagent transcript (`agent-<hex>`), a workflow journal
/// and a non-transcript file are never offered: Claude Code opens only a
/// top-level session id. A store that does not exist offers `latest` alone.
#[test]
fn resume_completion_offers_latest_and_top_level_session_ids() {
    let sb = HomeSandbox::new();
    let projects = sb.home().join(".claude").join("projects");
    let first = "0b6f2c1e-1111-4a4a-8a8a-000000000001";
    let second = "7d0e9a42-2222-4b4b-9b9b-000000000002";
    let third = "c3a1f0b9-3333-4c4c-acac-000000000003";
    assert_eq!(
        resume_targets(),
        vec!["latest".to_string()],
        "no store yet: `latest` alone, never an error"
    );

    let a = projects.join("-home-u-a");
    let b = projects.join("-home-u-b");
    let nested = a.join(first).join("subagents");
    let journal = a.join(first).join("workflows").join("wf_1");
    for dir in [&nested, &journal, &b] {
        std::fs::create_dir_all(dir).expect("seed store dirs");
    }
    for path in [
        a.join(format!("{second}.jsonl")),
        a.join(format!("{first}.jsonl")),
        b.join(format!("{third}.jsonl")),
        // The same session copied into a second project dir: offered once.
        b.join(format!("{first}.jsonl")),
        nested.join("agent-a1b2c3d4e5f6.jsonl"),
        journal.join("journal.jsonl"),
        a.join("notes.txt"),
    ] {
        std::fs::write(&path, b"{}\n").expect("seed a store file");
    }

    assert_eq!(
        resume_targets(),
        vec![
            "latest".to_string(),
            first.to_string(),
            second.to_string(),
            third.to_string(),
        ],
    );
}

/// The `__complete` mode the scripts shell out to for session ids parses.
#[test]
fn the_resumable_complete_mode_parses() {
    use clap::Parser as _;
    let cli = crate::cli::Cli::try_parse_from(["clauth", "__complete", "--resumable"]);
    assert!(cli.is_ok(), "{:?}", cli.err());
}

/// Every `--resumable` shellout sends its stderr to /dev/null: a failing call
/// (a binary older than its script) would otherwise print into the prompt on
/// every TAB after `resume` or `info`.
#[test]
fn every_resumable_shellout_drops_its_stderr() {
    const MODE: &str = "clauth __complete --resumable";
    for (shell, script, sites) in [("bash", &*BASH, 2), ("zsh", &*ZSH, 2), ("fish", &*FISH, 1)] {
        assert_eq!(
            script.matches(MODE).count(),
            sites,
            "{shell}: `--resumable` shellouts"
        );
        assert_eq!(
            script.matches(&format!("{MODE} 2>/dev/null")).count(),
            sites,
            "{shell}: a `--resumable` shellout without `2>/dev/null`"
        );
    }
}

#[test]
fn every_codex_shellout_drops_its_stderr() {
    const MODE: &str = "clauth __complete --codex";
    for (shell, script) in [("bash", &*BASH), ("zsh", &*ZSH), ("fish", &*FISH)] {
        let sites = script.matches(MODE).count();
        assert!(sites > 0, "{shell}: no `--codex` shellout");
        assert_eq!(
            script.matches(&format!("{MODE} 2>/dev/null")).count(),
            sites,
            "{shell}: a `--codex` shellout without `2>/dev/null`"
        );
    }
}

/// Whether `branch` offers the `__complete --resumable` words: inline, or by
/// calling a fish function whose body runs that shellout.
fn offers_resumable(branch: &str, script: &str) -> bool {
    const MODE: &str = "clauth __complete --resumable";
    branch.contains(MODE)
        || script
            .split("function ")
            .skip(1)
            .filter(|def| {
                def.split("\nend")
                    .next()
                    .is_some_and(|body| body.contains(MODE))
            })
            .filter_map(|def| def.split_whitespace().next())
            .any(|name| branch.contains(&format!("({name})")))
}

/// zsh and fish offer the session ids at the first position after `resume`
/// and after `info`, and `resume` keeps its `--profile` flag beside them. The
/// first position alone: no shell offers session ids at `switch`, whose ids
/// are the live-session registry's.
#[test]
fn zsh_and_fish_offer_session_ids_after_resume_and_info() {
    for verb in ["resume", "info"] {
        let zsh_first = guarded_arms(&ZSH, |guard| {
            zsh_word_matches(guard, 2, verb) && guard.contains("CURRENT == 3")
        })
        .unwrap_or_else(|| panic!("zsh must have a first-position arm for `{verb}`"));
        assert!(
            offers_resumable(&zsh_first, &ZSH) && zsh_first.contains("_describe 'session'"),
            "zsh must offer session ids right after `{verb}`:\n{zsh_first}"
        );

        let fish = subcommand_branch("fish", &FISH, verb)
            .unwrap_or_else(|| panic!("fish must have lines for `{verb}`"));
        assert!(
            offers_resumable(&fish, &FISH),
            "fish must offer session ids after `{verb}`:\n{fish}"
        );
    }
    let zsh_resume = subcommand_branch("zsh", &ZSH, "resume").expect("zsh resume arms");
    assert!(
        zsh_resume.contains("'--profile["),
        "zsh keeps resume's --profile flag"
    );
    let switch = subcommand_branch("zsh", &ZSH, "switch").expect("zsh switch arms");
    assert!(
        !offers_resumable(&switch, &ZSH),
        "switch offers registry ids, never transcript ids"
    );
}

/// bash, driven for real: the script is sourced under a stub `clauth` and
/// `_clauth` runs with the words a TAB would hand it. After `resume` and after
/// `info` it offers the `__complete --resumable` words filtered by the typed
/// prefix and nothing else; a `--` after `resume` still offers `--profile`.
#[cfg(unix)]
#[test]
fn bash_offers_session_ids_after_resume_and_info() {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("clauth.bash");
    std::fs::write(&script, BASH.as_str()).expect("write script");
    let complete = |words: &str, cword: usize| -> Vec<String> {
        let driver = format!(
            r#"clauth() {{
    case "$*" in
        "__complete --resumable") printf '%s\n' latest 0b6f-a 0b6f-b 7d0e-c ;;
        "__complete") printf '%s\n' work ;;
    esac
}}
source "{script}"
COMP_WORDS=({words})
COMP_CWORD={cword}
_clauth
printf '%s\n' "${{COMPREPLY[@]}}"
"#,
            script = script.display(),
        );
        let out = std::process::Command::new("bash")
            .args(["--noprofile", "--norc", "-c", &driver])
            .output()
            .expect("run bash");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    };
    for verb in ["resume", "info"] {
        assert_eq!(
            complete(&format!(r#"clauth {verb} """#), 2),
            vec!["latest", "0b6f-a", "0b6f-b", "7d0e-c"],
            "every resumable word after `{verb}`"
        );
        assert_eq!(
            complete(&format!("clauth {verb} 0b"), 2),
            vec!["0b6f-a", "0b6f-b"],
            "the typed prefix filters the words after `{verb}`"
        );
    }
    assert_eq!(
        complete("clauth resume --", 2),
        vec!["--profile", "--with-fallback"]
    );
    // `resume --profile <name> <id>` is a valid order, so the id is still owed
    // after the flag's value; the flag's own value is a profile.
    assert_eq!(complete(r#"clauth resume --profile """#, 3), vec!["work"]);
    assert_eq!(
        complete(r#"clauth resume --profile work """#, 4),
        vec!["latest", "0b6f-a", "0b6f-b", "7d0e-c"],
    );
    // Once the id is typed, nothing more is owed.
    for verb in ["resume", "info"] {
        assert!(
            complete(&format!(r#"clauth {verb} 0b6f-a """#), 3).is_empty(),
            "no second id after `{verb} <id>`"
        );
    }
}

/// zsh offers the ids after `resume --profile <name>` too, and fish offers
/// them only at a position that takes one: every fish line offering them
/// carries a word-count guard, the way the `switch` lines do, and one of them
/// is the `--profile <name>` shape.
#[test]
fn zsh_and_fish_offer_session_ids_only_where_an_id_is_owed() {
    let zsh_after_flag = guarded_arms(&ZSH, |guard| {
        zsh_word_matches(guard, 2, "resume")
            && zsh_word_matches(guard, 3, "--profile")
            && guard.contains("CURRENT == 5")
    })
    .expect("zsh must have an arm for `resume --profile <name> <TAB>`");
    assert!(
        offers_resumable(&zsh_after_flag, &ZSH) && zsh_after_flag.contains("_describe 'session'"),
        "zsh must offer session ids after `resume --profile <name>`:\n{zsh_after_flag}"
    );

    // Whole lines, the way the `proxy` guard lines are pinned: a joiner, the
    // word source or the command name drifting changes where fish offers ids.
    // `commandline -opc` holds the words before the one being completed:
    // `clauth <verb>` (2, so `-lt 3`) for the id after the verb, and
    // `clauth resume --profile <name>` (4) for the id after the flag.
    let fish_id_lines: Vec<&str> = FISH
        .lines()
        .filter(|l| l.starts_with("complete ") && offers_resumable(l, &FISH))
        .collect();
    assert_eq!(
        fish_id_lines,
        [
            r#"complete -c clauth -f -n "__fish_seen_subcommand_from resume; and test (count (commandline -opc)) -lt 3" -a "(__clauth_resumable)" -d Session"#,
            r#"complete -c clauth -f -n "__fish_seen_subcommand_from info; and test (count (commandline -opc)) -lt 3" -a "(__clauth_resumable)" -d Session"#,
            r#"complete -c clauth -f -n 'set -l t (commandline -opc); and test (count $t) -eq 4; and contains -- "$t[2]" resume; and contains -- "$t[3]" --profile' -a "(__clauth_resumable)" -d Session"#,
        ],
        "fish offers ids after `resume`, after `info`, and after `resume --profile <name>`, nowhere else"
    );
}

/// What `resume` and `info` owe at one TAB: the words before the one being
/// completed, that word as typed so far, the words after the cursor, then
/// whether ids, profile names and `--profile` are offered. The value after
/// `--profile` is a profile wherever the flag sits; an id is owed once, before
/// or after `--profile <name>`; `--profile` is offered until it is on the line,
/// and a fully typed `--profile` still completes to itself.
#[cfg(unix)]
struct ResumeTab {
    before: &'static str,
    typed: &'static str,
    after: &'static str,
    ids: bool,
    profiles: bool,
    flag: bool,
}

#[cfg(unix)]
const fn tab(
    before: &'static str,
    typed: &'static str,
    after: &'static str,
    [ids, profiles, flag]: [bool; 3],
) -> ResumeTab {
    ResumeTab {
        before,
        typed,
        after,
        ids,
        profiles,
        flag,
    }
}

#[cfg(unix)]
const RESUME_TABS: [ResumeTab; 9] = [
    tab("clauth resume", "", "", [true, false, true]),
    tab("clauth info", "", "", [true, false, false]),
    tab("clauth resume --profile", "", "", [false, true, false]),
    tab("clauth resume --profile work", "", "", [true, false, false]),
    tab("clauth resume 0b6f --profile", "", "", [false, true, false]),
    tab("clauth resume 0b6f", "", "", [false, false, true]),
    tab(
        "clauth resume --profile work 0b6f",
        "",
        "",
        [false, false, false],
    ),
    tab("clauth resume 0b6f", "--profile", "", [false, false, true]),
    tab("clauth resume", "", "--profile work", [true, false, false]),
];

/// Whether a shell can run here; skipped with a printed reason where it cannot,
/// unless `CLAUTH_REQUIRE_SHELL_LINT=1` demands it.
#[cfg(unix)]
fn shell_runs(shell: &str) -> bool {
    if std::process::Command::new(shell)
        .arg("--version")
        .output()
        .is_ok()
    {
        return true;
    }
    let strict = std::env::var("CLAUTH_REQUIRE_SHELL_LINT").as_deref() == Ok("1");
    assert!(
        !strict,
        "{shell} is not installed, but CLAUTH_REQUIRE_SHELL_LINT=1 demands it"
    );
    println!("skipping: {shell} is not on PATH");
    false
}

/// fish offers the `resume` / `info` words by position: what the real fish
/// completes for the real script, the id and profile shellouts stubbed. A tab
/// with words after the cursor is left out: `complete -C` completes at the end
/// of the line only.
#[cfg(unix)]
#[test]
fn fish_offers_resume_words_by_position() {
    if !shell_runs("fish") {
        return;
    }
    let script = format!(
        "{}\nfunction __clauth_profiles; echo STUB_PROFILE; end\nfunction __clauth_resumable; echo STUB_ID; end\n",
        FISH.as_str()
    );
    for t in RESUME_TABS.iter().filter(|t| t.after.is_empty()) {
        let line = format!("{} {}", t.before, t.typed);
        let out = std::process::Command::new("fish")
            .args([
                "--no-config",
                "-c",
                &format!("{script}\ncomplete -C {line:?}"),
            ])
            .output()
            .expect("run fish");
        let offered = String::from_utf8_lossy(&out.stdout).to_string();
        let words: Vec<&str> = offered
            .lines()
            .filter_map(|l| l.split('\t').next())
            .collect();
        assert_eq!(
            (
                words.contains(&"STUB_ID"),
                words.contains(&"STUB_PROFILE"),
                words.contains(&"--profile")
            ),
            (t.ids, t.profiles, t.flag),
            "fish at `{line}<TAB>` (ids, profiles, --profile): {offered:?}"
        );
    }
}

/// zsh offers the `resume` / `info` words by position: `_clauth` run with the
/// shellout and the completion functions it calls stubbed to print what they
/// were handed, the cursor placed through `words` and `CURRENT`.
#[cfg(unix)]
#[test]
fn zsh_offers_resume_words_by_position() {
    if !shell_runs("zsh") {
        return;
    }
    let stubs = r#"clauth() { case "$*" in "__complete --resumable") print STUB_ID ;; "__complete") print STUB_PROFILE ;; esac }
_values() { print -r -- "values: $*" }
_describe() { print -r -- "describe $1: ${(P)2}" }
"#;
    for t in &RESUME_TABS {
        let current = t.before.split(' ').count() + 1;
        let driver = format!(
            "{stubs}source /dev/stdin <<'CLAUTH_ZSH_EOF' >/dev/null 2>&1\n{}\nCLAUTH_ZSH_EOF\nwords=({} \"{}\" {}); CURRENT={current}; _clauth",
            ZSH.as_str(),
            t.before,
            t.typed,
            t.after
        );
        let out = std::process::Command::new("zsh")
            .args(["-f", "-c", &driver])
            .output()
            .expect("run zsh");
        let offered = String::from_utf8_lossy(&out.stdout).to_string();
        assert_eq!(
            (
                offered.contains("STUB_ID"),
                offered.contains("STUB_PROFILE"),
                offered.contains("--profile[")
            ),
            (t.ids, t.profiles, t.flag),
            "zsh at `{} {}<TAB> {}` (ids, profiles, --profile): {offered:?}",
            t.before,
            t.typed,
            t.after
        );
    }
}

/// `sessions` owes its remaining flags at any later word: bash sourced for
/// real, zsh driven like `zsh_offers_resume_words_by_position`, the `clauth`
/// shellout stubbed. A flag already on the line is not offered again.
#[cfg(unix)]
#[test]
fn bash_and_zsh_offer_sessions_flags_past_the_first_flag() {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("clauth.bash");
    std::fs::write(&script, BASH.as_str()).expect("write script");
    let bash_reply = |words: &str, cword: usize| -> Vec<String> {
        let driver = format!(
            r#"clauth() {{ :; }}
source "{script}"
COMP_WORDS=({words})
COMP_CWORD={cword}
_clauth
printf '%s\n' "${{COMPREPLY[@]}}"
"#,
            script = script.display(),
        );
        let out = std::process::Command::new("bash")
            .args(["--noprofile", "--norc", "-c", &driver])
            .output()
            .expect("run bash");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect()
    };
    assert_eq!(
        bash_reply(r#"clauth sessions """#, 2),
        vec!["--json", "--tokens", "--live"],
        "the first flag position after `sessions`"
    );
    assert_eq!(
        bash_reply(r#"clauth sessions --json """#, 3),
        vec!["--tokens", "--live"],
        "the flags left once --json is on the line"
    );
    assert!(
        bash_reply(r#"clauth sessions --json --tokens --live """#, 5).is_empty(),
        "nothing is owed once every flag is typed"
    );

    if !shell_runs("zsh") {
        return;
    }
    let stubs = r#"clauth() { :; }
_values() { print -r -- "values: $*" }
_describe() { print -r -- "describe $1: ${(P)2}" }
"#;
    let zsh_offered = |before: &str, current: usize| -> String {
        let driver = format!(
            "{stubs}source /dev/stdin <<'CLAUTH_ZSH_EOF' >/dev/null 2>&1\n{}\nCLAUTH_ZSH_EOF\nwords=({before} \"\"); CURRENT={current}; _clauth",
            ZSH.as_str(),
        );
        let out = std::process::Command::new("zsh")
            .args(["-f", "-c", &driver])
            .output()
            .expect("run zsh");
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let offered = zsh_offered("clauth sessions", 3);
    assert!(
        offered.contains("--json[") && offered.contains("--tokens[") && offered.contains("--live["),
        "the first flag position after `sessions`: {offered:?}"
    );
    let offered = zsh_offered("clauth sessions --json", 4);
    assert!(
        offered.contains("--live[")
            && offered.contains("--tokens[")
            && !offered.contains("--json["),
        "the flags left once --json is on the line: {offered:?}"
    );
    let offered = zsh_offered("clauth sessions --json --tokens --live", 6);
    assert!(
        !offered.contains("--json[")
            && !offered.contains("--tokens[")
            && !offered.contains("--live["),
        "nothing is owed once every flag is typed: {offered:?}"
    );
}

/// After `switch --list` the only word owed is `--json`: bash sourced for real
/// and zsh driven with stubbed `_values`/`_describe`, `clauth` printing one
/// profile name so the generic `switch <sid> <profile>` arm, which sits just
/// beside these, offering it shows. The `--list` arms must be tried first.
#[cfg(unix)]
#[test]
fn bash_and_zsh_offer_only_json_after_switch_list() {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("clauth.bash");
    std::fs::write(&script, BASH.as_str()).expect("write script");
    let driver = format!(
        r#"clauth() {{ case "$*" in "__complete") printf '%s\n' STUB_PROFILE ;; esac; }}
source "{script}"
COMP_WORDS=(clauth switch --list "")
COMP_CWORD=3
_clauth
printf '%s\n' "${{COMPREPLY[@]}}"
"#,
        script = script.display(),
    );
    let out = std::process::Command::new("bash")
        .args(["--noprofile", "--norc", "-c", &driver])
        .output()
        .expect("run bash");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>(),
        ["--json"],
        "bash offers --json, never a profile, after `switch --list`"
    );

    if !shell_runs("zsh") {
        return;
    }
    let driver = format!(
        r#"clauth() {{ case "$*" in "__complete") print STUB_PROFILE ;; esac }}
_values() {{ print -r -- "values: $*" }}
_describe() {{ print -r -- "describe $1: ${{(P)2}}" }}
source /dev/stdin <<'CLAUTH_ZSH_EOF' >/dev/null 2>&1
{}
CLAUTH_ZSH_EOF
words=(clauth switch --list ""); CURRENT=4; _clauth"#,
        ZSH.as_str(),
    );
    let out = std::process::Command::new("zsh")
        .args(["-f", "-c", &driver])
        .output()
        .expect("run zsh");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["values: flag --json[print the list as a JSON array]"],
        "zsh offers --json, never a profile, after `switch --list`"
    );
}

/// Where a name may be a codex profile (`clauth <name>`, `start`, `delete`,
/// `switch <name>`), every shell offers the codex roster beside the claude
/// one; `switch <sid> <profile>` moves a live Claude Code session, so its
/// second position stays claude-only. Each shell runs the real script with
/// `clauth` stubbed to print one name per roster.
#[cfg(unix)]
#[test]
fn every_shell_offers_codex_names_where_a_codex_profile_is_accepted() {
    // (line before the cursor, whether the codex name is owed there)
    const CASES: [(&str, bool); 9] = [
        ("clauth", true),
        ("clauth start", true),
        ("clauth start --isolated", true),
        ("clauth start --explain", true),
        ("clauth delete", true),
        ("clauth switch", true),
        ("clauth switch 4242-0", false),
        ("clauth start --with-fallback", false),
        ("clauth rolling-token", false),
    ];
    let bash_dir = tempfile::tempdir().expect("tempdir");
    let bash_script = bash_dir.path().join("clauth.bash");
    std::fs::write(&bash_script, BASH.as_str()).expect("write script");
    let mut seen = Vec::new();
    for (before, owed) in CASES {
        let cword = before.split(' ').count();
        let driver = format!(
            r#"clauth() {{
    case "$*" in
        "__complete --codex") printf '%s\n' STUB_CODEX ;;
        "__complete --live-sessions") printf '%s\n' 4242-0 ;;
        "__complete") printf '%s\n' STUB_PROFILE ;;
    esac
}}
source "{script}"
COMP_WORDS=({before} "")
COMP_CWORD={cword}
_clauth
printf '%s\n' "${{COMPREPLY[@]}}"
"#,
            script = bash_script.display(),
        );
        let out = std::process::Command::new("bash")
            .args(["--noprofile", "--norc", "-c", &driver])
            .output()
            .expect("run bash");
        let offered = String::from_utf8_lossy(&out.stdout).to_string();
        seen.push((
            "bash",
            before,
            offered.lines().any(|l| l == "STUB_CODEX"),
            offered.lines().any(|l| l == "STUB_PROFILE"),
            owed,
        ));
    }
    if shell_runs("zsh") {
        let stubs = r#"clauth() { case "$*" in "__complete --codex") print STUB_CODEX ;; "__complete --live-sessions") print 4242-0 ;; "__complete") print STUB_PROFILE ;; esac }
_values() { print -r -- "values: $*" }
_describe() { print -r -- "describe $1: ${(P)2}" }
"#;
        for (before, owed) in CASES {
            let current = before.split(' ').count() + 1;
            let driver = format!(
                "{stubs}source /dev/stdin <<'CLAUTH_ZSH_EOF' >/dev/null 2>&1\n{}\nCLAUTH_ZSH_EOF\nwords=({before} \"\"); CURRENT={current}; _clauth",
                ZSH.as_str(),
            );
            let out = std::process::Command::new("zsh")
                .args(["-f", "-c", &driver])
                .output()
                .expect("run zsh");
            let offered = String::from_utf8_lossy(&out.stdout).to_string();
            seen.push((
                "zsh",
                before,
                offered.contains("STUB_CODEX"),
                offered.contains("STUB_PROFILE"),
                owed,
            ));
        }
    }
    if shell_runs("fish") {
        let script = format!(
            "function clauth; switch \"$argv\"; case '__complete --codex'; echo STUB_CODEX; case '__complete --live-sessions'; echo 4242-0; case '__complete'; echo STUB_PROFILE; end; end\n{}\n",
            FISH.as_str()
        );
        for (before, owed) in CASES {
            let line = format!("{before} ");
            let out = std::process::Command::new("fish")
                .args([
                    "--no-config",
                    "-c",
                    &format!("{script}\ncomplete -C {line:?}"),
                ])
                .output()
                .expect("run fish");
            let offered = String::from_utf8_lossy(&out.stdout).to_string();
            let words: Vec<&str> = offered
                .lines()
                .filter_map(|l| l.split('\t').next())
                .collect();
            seen.push((
                "fish",
                before,
                words.contains(&"STUB_CODEX"),
                words.contains(&"STUB_PROFILE"),
                owed,
            ));
        }
    }
    for (shell, before, codex, claude, owed) in seen {
        assert!(
            claude,
            "{shell} at `{before} <TAB>` offers the claude roster"
        );
        assert_eq!(
            codex, owed,
            "{shell} at `{before} <TAB>` offers the codex roster: {owed}"
        );
    }
}

/// The words bash offers at each line before the cursor, both rosters stubbed
/// to one name: `(codex, claude)` per line.
#[cfg(unix)]
fn bash_rosters(lines: &[&str]) -> Vec<(bool, bool)> {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = dir.path().join("clauth.bash");
    std::fs::write(&script, BASH.as_str()).expect("write script");
    lines
        .iter()
        .map(|before| {
            let cword = before.split(' ').count();
            let driver = format!(
                r#"clauth() {{
    case "$*" in
        "__complete --codex") printf '%s\n' STUB_CODEX ;;
        "__complete --live-sessions") printf '%s\n' 4242-0 ;;
        "__complete") printf '%s\n' STUB_PROFILE ;;
    esac
}}
source "{script}"
COMP_WORDS=({before} "")
COMP_CWORD={cword}
_clauth
printf '%s\n' "${{COMPREPLY[@]}}"
"#,
                script = script.display(),
            );
            let out = std::process::Command::new("bash")
                .args(["--noprofile", "--norc", "-c", &driver])
                .output()
                .expect("run bash");
            let offered = String::from_utf8_lossy(&out.stdout).to_string();
            (
                offered.lines().any(|l| l == "STUB_CODEX"),
                offered.lines().any(|l| l == "STUB_PROFILE"),
            )
        })
        .collect()
}

/// The words zsh describes at each line before the cursor, both rosters and
/// the session list stubbed to one name: `(codex, claude)` per line.
#[cfg(unix)]
fn zsh_rosters(lines: &[&str]) -> Vec<(bool, bool)> {
    const STUBS: &str = r#"clauth() { case "$*" in "__complete --codex") print STUB_CODEX ;; "__complete --live-sessions") print 4242-0 ;; "__complete") print STUB_PROFILE ;; esac }
_values() { print -r -- "values: $*" }
_describe() { print -r -- "describe $1: ${(P)2}" }
"#;
    lines
        .iter()
        .map(|before| {
            let current = before.split(' ').count() + 1;
            let driver = format!(
                "{STUBS}source /dev/stdin <<'CLAUTH_ZSH_EOF' >/dev/null 2>&1\n{}\nCLAUTH_ZSH_EOF\nwords=({before} \"\"); CURRENT={current}; _clauth",
                ZSH.as_str(),
            );
            let out = std::process::Command::new("zsh")
                .args(["-f", "-c", &driver])
                .output()
                .expect("run zsh");
            let offered = String::from_utf8_lossy(&out.stdout).to_string();
            (
                offered.contains("STUB_CODEX"),
                offered.contains("STUB_PROFILE"),
            )
        })
        .collect()
}

/// The words fish completes at each line before the cursor, both rosters and
/// the session list stubbed to one name: `(codex, claude)` per line.
#[cfg(unix)]
fn fish_rosters(lines: &[&str]) -> Vec<(bool, bool)> {
    let script = format!(
        "function clauth; switch \"$argv\"; case '__complete --codex'; echo STUB_CODEX; case '__complete --live-sessions'; echo 4242-0; case '__complete'; echo STUB_PROFILE; end; end\n{}\n",
        FISH.as_str()
    );
    lines
        .iter()
        .map(|before| {
            let line = format!("{before} ");
            let out = std::process::Command::new("fish")
                .args([
                    "--no-config",
                    "-c",
                    &format!("{script}\ncomplete -C {line:?}"),
                ])
                .output()
                .expect("run fish");
            let offered = String::from_utf8_lossy(&out.stdout).to_string();
            let words: Vec<&str> = offered
                .lines()
                .filter_map(|l| l.split('\t').next())
                .collect();
            (
                words.contains(&"STUB_CODEX"),
                words.contains(&"STUB_PROFILE"),
            )
        })
        .collect()
}

/// The slots that take only a flag, a flag's value or a second positional: a
/// codex name there is refused by `start` (with `--with-fallback`), is the tier
/// `--theme` takes, is a passthrough arg after a profile, or sits where `--auto`
/// picks the account and where `start` and `delete` already took a name. The
/// two owed rows are the driver's control. This fixed list cannot see the rest
/// of the open set: another pair of flags (`start --auto --isolated`), a flag
/// repeated on the line, and a `--` end-of-options marker.
#[cfg(unix)]
#[test]
fn no_shell_offers_codex_names_where_a_codex_profile_is_refused() {
    // (line before the cursor, whether the codex name is owed there)
    const CASES: [(&str, bool); 10] = [
        ("clauth start --isolated", true),
        ("clauth delete", true),
        ("clauth --theme", false),
        ("clauth start --with-fallback --explain", false),
        ("clauth start STUB_PROFILE --isolated", false),
        ("clauth start STUB_PROFILE", false),
        ("clauth start --auto", false),
        ("clauth start --theme", false),
        ("clauth delete STUB_PROFILE", false),
        ("clauth delete --yes STUB_PROFILE", false),
    ];
    let lines: Vec<&str> = CASES.iter().map(|(before, _)| *before).collect();
    for (shell, rosters) in [
        ("bash", bash_rosters(&lines)),
        (
            "zsh",
            if shell_runs("zsh") {
                zsh_rosters(&lines)
            } else {
                Vec::new()
            },
        ),
        (
            "fish",
            if shell_runs("fish") {
                fish_rosters(&lines)
            } else {
                Vec::new()
            },
        ),
    ] {
        for ((before, owed), (codex, _)) in CASES.iter().zip(rosters) {
            assert_eq!(
                codex, *owed,
                "{shell} at `{before} <TAB>` offers the codex roster: {owed}"
            );
        }
    }
}

/// A second accepted flag keeps the name slot open: `delete` after `--yes`,
/// `-y` or `--force` in every shell, zsh `start` after two of
/// `--isolated`/`--explain` in either order, and fish `start --theme <tier>`,
/// where the tier takes the value slot so a name comes after it.
#[cfg(unix)]
#[test]
fn every_shell_offers_both_rosters_after_a_second_accepted_flag() {
    let bash_lines = [
        "clauth delete --yes",
        "clauth delete -y",
        "clauth delete --force",
    ];
    let zsh_lines = [
        "clauth delete --yes",
        "clauth delete -y",
        "clauth delete --force",
        "clauth start --isolated --explain",
        "clauth start --explain --isolated",
    ];
    let fish_lines = [
        "clauth delete --yes",
        "clauth delete -y",
        "clauth delete --force",
        "clauth start --theme full",
        "clauth start --theme compatible",
    ];
    for (shell, lines, rosters) in [
        ("bash", &bash_lines[..], bash_rosters(&bash_lines)),
        (
            "zsh",
            &zsh_lines[..],
            if shell_runs("zsh") {
                zsh_rosters(&zsh_lines)
            } else {
                Vec::new()
            },
        ),
        (
            "fish",
            &fish_lines[..],
            if shell_runs("fish") {
                fish_rosters(&fish_lines)
            } else {
                Vec::new()
            },
        ),
    ] {
        for (before, (codex, claude)) in lines.iter().zip(rosters) {
            assert!(
                claude && codex,
                "{shell} at `{before} <TAB>` offers both rosters: (codex, claude) = ({codex}, {claude})"
            );
        }
    }
}

/// A zsh arm returns 0 once any group it describes added a match, so
/// `_main_complete` stops there instead of retrying the word under the next
/// matcher or completer. `_describe` is stubbed to succeed exactly when its
/// array is non-empty, as the real one does on an empty prefix.
#[cfg(unix)]
#[test]
fn zsh_profile_arms_return_success_when_a_profile_matched() {
    if !shell_runs("zsh") {
        return;
    }
    let stubs = r#"clauth() { case "$*" in "__complete") print STUB_PROFILE ;; esac }
_values() { return 1 }
_describe() { (( ${#${(P)2}} )) }
"#;
    for before in [
        "clauth start --with-fallback",
        "clauth start --isolated",
        "clauth start --explain",
        "clauth delete --yes",
        "clauth delete -y",
        "clauth delete --force",
    ] {
        let current = before.split(' ').count() + 1;
        let driver = format!(
            "{stubs}source /dev/stdin <<'CLAUTH_ZSH_EOF' >/dev/null 2>&1\n{}\nCLAUTH_ZSH_EOF\nwords=({before} \"\"); CURRENT={current}; _clauth; print -r -- \"rc=$?\"",
            ZSH.as_str(),
        );
        let out = std::process::Command::new("zsh")
            .args(["-f", "-c", &driver])
            .output()
            .expect("run zsh");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "rc=0",
            "zsh at `{before} <TAB>` with an empty codex roster returns failure"
        );
    }
}

/// Building the list opens no transcript: a top-level `<id>.jsonl` that is a
/// FIFO blocks any reader forever, so a list that opens files never returns,
/// while one built from filenames offers the FIFO's stem like any other.
#[cfg(unix)]
#[test]
fn resume_completion_opens_no_transcript() {
    let sb = HomeSandbox::new();
    let project = sb.home().join(".claude").join("projects").join("-home-u-a");
    std::fs::create_dir_all(&project).expect("seed the project dir");
    let id = "f1f0f1f0-4444-4d4d-bdbd-000000000004";
    let status = std::process::Command::new("mkfifo")
        .arg(project.join(format!("{id}.jsonl")))
        .status()
        .expect("mkfifo runs");
    assert!(status.success());

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(resume_targets());
    });
    let targets = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("listing the ids must never open a transcript");
    assert_eq!(targets, vec!["latest".to_string(), id.to_string()]);
}

/// Every shell must offer `--setup-token` under the `login` subcommand — the
/// long-lived-token capture flow (#53), gated to login like the other login
/// flags. Mirrors the `--isolated` coverage above.
#[test]
fn every_shell_completes_login_setup_token_flag() {
    let cases = [
        (&BASH, "--base-url --api-key --setup-token"),
        (&ZSH, "'--setup-token[capture a claude setup-token"),
        (
            &FISH,
            "__fish_seen_subcommand_from login\" -a --setup-token",
        ),
    ];
    for (script, gated) in cases {
        assert!(
            script.contains("--setup-token"),
            "script must offer --setup-token",
        );
        assert!(
            script.contains(gated),
            "the --setup-token completion must be gated to `login`, missing {gated:?}",
        );
    }
}

/// The scripts no longer spell the login flags themselves — the built statics
/// splice `crate::cli::LOGIN_FLAGS` over the marker. A script still carrying
/// it got an empty splice: every login completion missing, which the grammar
/// walk below also reds, but one report per flag.
#[test]
fn no_script_carries_the_login_flags_marker() {
    for (shell, script) in [("bash", &BASH), ("zsh", &ZSH), ("fish", &FISH)] {
        assert!(
            !script.contains(LOGIN_FLAGS_MARKER),
            "{shell} still carries the raw {LOGIN_FLAGS_MARKER} marker",
        );
    }
}

/// The splice must drop no entry: every `LOGIN_FLAGS` flag is offered by every
/// dialect. (That it is gated to `login` is the grammar walk's job below.)
#[test]
fn every_login_flag_is_offered_by_all_three_scripts() {
    for (shell, script) in [("bash", &BASH), ("zsh", &ZSH), ("fish", &FISH)] {
        for flag in crate::cli::LOGIN_FLAGS {
            assert!(script.contains(flag), "{shell} must offer {flag}");
        }
    }
}

/// `LOGIN_FLAGS` is spliced into every script, so a stale entry would complete
/// a spelling clap refuses — the rescue-flags class, on a list only this test
/// reads. The grammar walk pins the other direction (a new clap flag missing
/// from the scripts); this pins the list to clap's own `login` args.
#[test]
fn login_flags_matches_claps_login_args() {
    use clap::CommandFactory as _;

    let command = crate::cli::Cli::command();
    let login = command.find_subcommand("login").expect("login subcommand");
    // Both spellings of one clap arg (`--yes` and `-y`) are separate
    // completion entries, so collect long and short each rather than one
    // spelling per argument.
    let mut clap_flags: Vec<String> = login
        .get_arguments()
        .flat_map(|a| {
            a.get_long()
                .map(|l| format!("--{l}"))
                .into_iter()
                .chain(a.get_short().map(|s| format!("-{s}")))
        })
        .collect();
    clap_flags.sort_unstable();
    let mut ours: Vec<String> = crate::cli::LOGIN_FLAGS
        .iter()
        .map(|f| (*f).to_string())
        .collect();
    ours.sort_unstable();
    assert_eq!(
        ours, clap_flags,
        "LOGIN_FLAGS must be exactly clap's login flags"
    );
}

/// `clauth herdr install` and `clauth herdr uninstall` are the only herdr
/// subcommands whose flags the scripts offer, so the flag branches must track
/// them: after `clauth herdr config get <key>` clap refuses `--key
/// --no-config --yes`, and the scripts must not complete what clap rejects.
#[test]
fn herdr_flags_are_offered_only_under_install_and_uninstall() {
    let cases = [
        (
            &BASH,
            r#""${COMP_WORDS[1]}" = "herdr" ] && [ "${COMP_WORDS[2]}" = "install" ]"#,
        ),
        (
            &ZSH,
            r#""${words[2]}" == herdr && "${words[3]}" == install"#,
        ),
        (
            &FISH,
            "__fish_seen_subcommand_from herdr; and __fish_seen_subcommand_from install\" -a --key",
        ),
    ];
    for (script, branch) in cases {
        for flag in ["--key", "--no-config", "--yes"] {
            assert!(script.contains(flag), "script must offer {flag}");
        }
        assert!(
            script.contains(branch),
            "the install flag offer must be gated to `install`, missing {branch:?}",
        );
    }
    // `uninstall` offers the same flags minus `--key`, and each shell gates
    // that arm on the subcommand too.
    for (script, branch) in [
        (
            &BASH,
            r#""${COMP_WORDS[1]}" = "herdr" ] && [ "${COMP_WORDS[2]}" = "uninstall" ]"#,
        ),
        (
            &ZSH,
            r#""${words[2]}" == herdr && "${words[3]}" == uninstall"#,
        ),
        (
            &FISH,
            "__fish_seen_subcommand_from herdr; and __fish_seen_subcommand_from uninstall\" -a --no-config",
        ),
    ] {
        assert!(
            script.contains(branch),
            "the uninstall flag offer must be gated to `uninstall`, missing {branch:?}",
        );
    }
    // The arm that follows `config get` completes knob names, never the
    // install flags above.
    assert!(
        BASH.contains(
            r#"compgen -W "popup_width pane_tag tag_watch_secs border_label delegate_dot delegate_row_text restore_notice""#
        ),
        "bash's `config get` arm offers the knobs and nothing else"
    );
    assert!(
        ZSH.contains("'restore_notice[restore dropped-options notice]'"),
        "zsh's `config get` arm offers the restore_notice knob"
    );
    assert!(
        FISH.contains(
            r#"-a "popup_width pane_tag tag_watch_secs border_label delegate_dot delegate_row_text restore_notice" -d "Knob name""#
        ),
        "fish's `config get` arm offers the knobs and nothing else"
    );
    // The subcommand offer itself stays gated on `herdr` alone: the flag
    // offer below it is the only one the `install` clause may gate.
    assert!(
        FISH.contains(r#"-n "__fish_seen_subcommand_from herdr" -a install"#),
        "fish must still offer `install` right after `clauth herdr`"
    );
    assert!(
        FISH.contains(r#"-n "__fish_seen_subcommand_from herdr" -a uninstall"#),
        "fish must still offer `uninstall` right after `clauth herdr`"
    );
    assert!(
        FISH.contains(r#"-n "__fish_seen_subcommand_from herdr" -a config"#),
        "fish must still offer `config` right after `clauth herdr`"
    );
}

/// `clauth devices pair` and `clauth devices add` are the only devices verbs
/// that take `--control`/`--sessions`: clap refuses them after `revoke` and
/// `allow-sessions`, so each shell's flag offer is gated on exactly those two
/// verbs, by the guard text the walk above cannot judge (it asserts presence,
/// so a guard loosened to a third verb would still pass it). Each flag occurs
/// once per script, so no ungated twin can slip in beside the gated offer.
#[test]
fn devices_flags_are_offered_only_under_pair_and_add() {
    let cases = [
        (
            &BASH,
            concat!(
                r#"elif [ "${COMP_WORDS[1]}" = "devices" ] && { [ "${COMP_WORDS[2]}" = "pair" ] || [ "${COMP_WORDS[2]}" = "add" ]; } && [ "${cur:0:2}" = "--" ]; then"#,
                "\n        COMPREPLY=( $(compgen -W \"--control --sessions\" -- \"${cur}\") )",
            ),
        ),
        (
            &ZSH,
            concat!(
                r#"elif (( CURRENT >= 4 )) && [[ "${words[2]}" == devices && "${words[3]}" == (pair|add) ]]; then"#,
                "\n        _values 'flag' '--control[",
            ),
        ),
        (
            &FISH,
            "-n \"__fish_seen_subcommand_from devices; and __fish_seen_subcommand_from pair add\" -a --control",
        ),
    ];
    for (script, gated_offer) in cases {
        assert!(
            script.contains(gated_offer),
            "the devices flag offer must be gated to `pair`/`add`, missing {gated_offer:?}"
        );
        for flag in ["--control", "--sessions"] {
            assert_eq!(
                script.matches(flag).count(),
                1,
                "{flag} occurs once: offered under that guard alone, and no description names it"
            );
        }
    }
    assert!(
        FISH.contains(
            "-n \"__fish_seen_subcommand_from devices; and __fish_seen_subcommand_from pair add\" -a --sessions"
        ),
        "fish gates `--sessions` on the same two verbs"
    );
}

/// `clauth proxy enable|disable` reuse the names of the profile verbs, and
/// fish's `__fish_seen_subcommand_from` matches its words anywhere on the
/// line, so the profile offer and `disable`'s `--yes`/`-y` stand down once
/// `proxy` is on it: clap takes a service there, and no `--yes`. Each guarded
/// line is the only one offering its token under those verbs.
#[test]
fn fish_keeps_the_profile_verb_offers_out_of_proxy_enable_and_disable() {
    for (guarded, ungated) in [
        (
            r#"complete -c clauth -f -n "__fish_seen_subcommand_from start login capture delete disable enable rolling-token static-token; and not __fish_seen_subcommand_from proxy" -a "(__clauth_profiles)" -d Profile"#,
            r#"__fish_seen_subcommand_from start login capture delete disable enable rolling-token static-token" -a"#,
        ),
        (
            r#"complete -c clauth -f -n "__fish_seen_subcommand_from disable; and not __fish_seen_subcommand_from proxy" -a --yes -d "Skip the confirm prompt""#,
            r#"__fish_seen_subcommand_from disable" -a --yes"#,
        ),
        (
            r#"complete -c clauth -f -n "__fish_seen_subcommand_from disable; and not __fish_seen_subcommand_from proxy" -a -y -d "Skip the confirm prompt""#,
            r#"__fish_seen_subcommand_from disable" -a -y"#,
        ),
        (
            r#"complete -c clauth -f -n "__fish_seen_subcommand_from list; and not __fish_seen_subcommand_from proxy" -a --all -d "Also list disabled profiles""#,
            r#"__fish_seen_subcommand_from list" -a --all"#,
        ),
        (
            r#"complete -c clauth -f -n "__fish_seen_subcommand_from list; and not __fish_seen_subcommand_from proxy" -a --disabled -d "Also list disabled profiles""#,
            r#"__fish_seen_subcommand_from list" -a --disabled"#,
        ),
    ] {
        assert!(
            FISH.lines().any(|line| line == guarded),
            "fish must gate this offer off `proxy`: {guarded}"
        );
        assert!(
            !FISH.contains(ungated),
            "an ungated twin still offers it under `proxy`: {ungated}"
        );
    }
}

/// The scripts are hand-written (clap_complete's stable generator can't
/// reproduce the live `clauth __complete` profile-name shellout), so nothing
/// structural keeps them level with the grammar — they had already drifted three
/// subcommands and a root flag behind it. This walks the real clap `Command`
/// tree and fails on the next drift instead of waiting for someone to notice.
///
/// Each flag is looked up inside its own subcommand's completion branch, not
/// anywhere in the script: spellings repeat across subcommands (`--all` under
/// both `status` and `list`), so a whole-script match would let one of them be
/// deleted while a sibling kept the token alive.
///
/// `help` and `version` are excluded: clap generates them for every command and
/// no shell needs them completed.
#[test]
fn every_visible_subcommand_and_long_flag_is_offered_by_all_three_scripts() {
    use clap::CommandFactory as _;

    let root = crate::cli::Cli::command();
    let generated = ["help", "version"];

    let mut expected: Vec<(String, String)> = root
        .get_arguments()
        .filter(|a| !a.is_hide_set())
        .filter_map(|a| a.get_long())
        .filter(|l| !generated.contains(l))
        .map(|l| ("<root>".to_string(), format!("--{l}")))
        .collect();

    for sub in root.get_subcommands().filter(|s| !s.is_hide_set()) {
        let name = sub.get_name().to_string();
        if generated.contains(&name.as_str()) {
            continue;
        }
        expected.push((name.clone(), name.clone()));
        for long in sub
            .get_arguments()
            .filter(|a| !a.is_hide_set())
            .filter_map(|a| a.get_long())
            .filter(|l| !generated.contains(l))
        {
            expected.push((name.clone(), format!("--{long}")));
        }
        // One level deeper: a nested verb's NAME is offered in the PARENT's
        // branch, its FLAGS under a guard naming BOTH the parent and the verb
        // (bash `"${COMP_WORDS[1]}" = "devices"` + `"${COMP_WORDS[2]}" =
        // "pair"`, zsh `"${words[2]}" == devices && "${words[3]}" ==
        // (pair|add)`, fish `__fish_seen_subcommand_from devices; and
        // __fish_seen_subcommand_from pair add`), so the walk pairs the name
        // with the parent and each flag with `<parent> <verb>`: a verb guard
        // re-parented onto another subcommand is drift, not a match.
        for verb in sub.get_subcommands().filter(|s| !s.is_hide_set()) {
            let verb_name = verb.get_name().to_string();
            expected.push((name.clone(), verb_name.clone()));
            for long in verb
                .get_arguments()
                .filter(|a| !a.is_hide_set())
                .filter_map(|a| a.get_long())
                .filter(|l| !generated.contains(l))
            {
                expected.push((format!("{name} {verb_name}"), format!("--{long}")));
            }
        }
    }

    assert!(
        expected.len() > 20,
        "the walk found only {} tokens — it stopped seeing the grammar, \
         so a green run would prove nothing",
        expected.len()
    );
    // The owner half is the dimension the scoping below rests on: a walk that
    // collapsed every pair onto `<root>` would still clear the count guard.
    let owners = expected
        .iter()
        .map(|(owner, _)| owner.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert!(
        owners.len() > 10,
        "the walk attributed tokens to only {} owners — it stopped seeing the \
         subcommands, so the per-subcommand scoping below would prove nothing",
        owners.len()
    );

    let mut missing: Vec<String> = Vec::new();
    for (shell, script) in [("bash", &BASH), ("zsh", &ZSH), ("fish", &FISH)] {
        for (owner, token) in &expected {
            // A subcommand's own name is offered by the first-word branch; its
            // own flags under the branch named after it; a nested verb's flags
            // under the guard naming its parent AND the verb.
            let branch = if owner == "<root>" || owner == token {
                root_branch(shell, script)
            } else if let Some((parent, verb)) = owner.split_once(' ') {
                verb_branch(shell, script, parent, verb)
            } else {
                subcommand_branch(shell, script, owner)
            };
            match branch {
                // A bare `contains` would let `--standby` pass on `--no-standby`
                // alone, so match the token with no `-`/alphanumeric neighbour.
                Some(branch) if offers_token(&branch, token) => {}
                Some(_) => missing.push(format!("{shell}: {owner} → {token}")),
                None => missing.push(format!(
                    "{shell}: {owner} → {token} (no `{owner}` branch in the script)"
                )),
            }
        }
    }
    assert!(
        missing.is_empty(),
        "completion scripts have drifted from the clap grammar:\n  {}",
        missing.join("\n  ")
    );
}

/// The slice of `script` that completes the word right after `clauth`: the
/// subcommand names and the root's own flags.
fn root_branch(shell: &str, script: &str) -> Option<String> {
    match shell {
        "bash" => guarded_arms(script, |guard| guard.contains("\"$COMP_CWORD\" -eq 1")),
        "zsh" => guarded_arms(script, |guard| guard.contains("(( CURRENT == 2 ))")),
        "fish" => joined(
            script
                .lines()
                .filter(|l| l.contains("__fish_is_first_token")),
        ),
        _ => None,
    }
}

/// The slice of `script` that completes `name`'s own flags. `None` means the
/// script has no such branch at all — the caller reports that as drift, because
/// falling back to a whole-script search is exactly the hole the scoping closes.
fn subcommand_branch(shell: &str, script: &str, name: &str) -> Option<String> {
    match shell {
        // bash pins the subcommand either as the first word (the flag arms) or
        // as the word just typed (the arms offering a profile after it).
        "bash" => guarded_arms(script, |guard| {
            guard.contains(&format!("\"${{COMP_WORDS[1]}}\" = \"{name}\""))
                || guard.contains(&format!("\"$prev\" = \"{name}\""))
        }),
        // zsh pins it in `[[ "${words[2]}" == … ]]`, bare or as an alternation.
        "zsh" => guarded_arms(script, |guard| zsh_word_matches(guard, 2, name)),
        // fish pins it in a `__fish_seen_subcommand_from` condition, which may
        // name several subcommands, and chains them with `; and `. Only the
        // FIRST group names the subcommand's own position; a later group is a
        // nested verb (`proxy; and __fish_seen_subcommand_from list` is the
        // `proxy list` verb, not the top-level `list` branch), so the token
        // compare reads the first group alone.
        "fish" => joined(script.lines().filter(|l| {
            l.split("__fish_seen_subcommand_from ")
                .nth(1)
                .and_then(|rest| rest.split('"').next())
                .is_some_and(|first| {
                    first
                        .split_whitespace()
                        .any(|w| w.trim_end_matches(';') == name)
                })
        })),
        _ => None,
    }
}

/// The slice of `script` that completes a nested VERB's own flags: the arm
/// gated on `parent` as the second word AND `verb` as the third (`pair`/`add`
/// under `devices`, `install`/`uninstall` under `herdr`). Both halves are
/// required, so a verb guard re-parented onto another subcommand is no match.
/// `None` means the script has no such arm.
fn verb_branch(shell: &str, script: &str, parent: &str, verb: &str) -> Option<String> {
    match shell {
        // bash pins the parent as the second word and the verb as the third.
        "bash" => guarded_arms(script, |guard| {
            guard.contains(&format!("\"${{COMP_WORDS[1]}}\" = \"{parent}\""))
                && guard.contains(&format!("\"${{COMP_WORDS[2]}}\" = \"{verb}\""))
        }),
        // zsh pins them in `[[ "${words[2]}" == … && "${words[3]}" == … ]]`,
        // each bare or as an alternation.
        "zsh" => guarded_arms(script, |guard| {
            zsh_word_matches(guard, 2, parent) && zsh_word_matches(guard, 3, verb)
        }),
        // fish chains two `__fish_seen_subcommand_from` groups with `; and `:
        // the first names the parent, the second the verb(s).
        "fish" => joined(script.lines().filter(|l| {
            let mut groups = l.split("__fish_seen_subcommand_from ").skip(1).map(|rest| {
                rest.split('"')
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .map(|w| w.trim_end_matches(';'))
                    .collect::<Vec<_>>()
            });
            groups.next().is_some_and(|first| first.contains(&parent))
                && groups.next().is_some_and(|second| second.contains(&verb))
        })),
        _ => None,
    }
}

/// Whether a zsh guard pins `words[index]` to `name`, bare or inside an
/// alternation (`(pair|add)`).
fn zsh_word_matches(guard: &str, index: usize, name: &str) -> bool {
    guard
        .split(&format!("\"${{words[{index}]}}\" == "))
        .skip(1)
        .filter_map(|rest| rest.split_whitespace().next())
        .any(|pat| pat.trim_matches(['(', ')']).split('|').any(|a| a == name))
}

/// Every arm of the script's `if`/`elif` chain whose guard line satisfies
/// `owns`, joined. Both the bash and the zsh script are one such chain, and a
/// subcommand can hold more than one arm (zsh spells `resume` in two). An arm
/// is closed at `else`/`fi` as well as opened at `if`/`elif`: without that, the
/// catch-all body and everything trailing the chain inherit the last `elif`'s
/// owner, which is the "right token, wrong place" pass this scoping exists to
/// stop. A closed arm leads with `else`/`fi`, which no `owns` matches, so it is
/// unowned with no extra filtering.
fn guarded_arms(script: &str, owns: impl Fn(&str) -> bool) -> Option<String> {
    let mut arms: Vec<String> = Vec::new();
    let mut arm = String::new();
    for line in script.lines() {
        let head = line.trim_start();
        let opens = head.starts_with("if ") || head.starts_with("elif ");
        let closes = head.starts_with("else") || head == "fi";
        if (opens || closes) && !arm.is_empty() {
            arms.push(std::mem::take(&mut arm));
        }
        arm.push_str(line);
        arm.push('\n');
    }
    arms.push(arm);
    joined(
        arms.iter()
            .filter(|a| owns(a.lines().next().unwrap_or("")))
            .map(String::as_str),
    )
}

fn joined<'a>(parts: impl Iterator<Item = &'a str>) -> Option<String> {
    let text = parts.collect::<Vec<_>>().join("\n");
    (!text.is_empty()).then_some(text)
}

/// An `else` body, and anything trailing the chain, belong to no subcommand.
/// Without closing the arm there they inherit the last `elif`'s owner, so a flag
/// moved into the catch-all still reads as offered under `list`. The real
/// scripts have neither shape, so only a fixture can hold this.
#[test]
fn a_branch_stops_at_the_catch_all_and_at_the_end_of_the_chain() {
    let script = r#"if [ "${COMP_WORDS[1]}" = "status" ]; then
    COMPREPLY=--json
elif [ "${COMP_WORDS[1]}" = "list" ]; then
    COMPREPLY=--all
else
    COMPREPLY=--catch-all
fi
trailing --after-chain
"#;
    let list = subcommand_branch("bash", script, "list").expect("list branch");
    assert!(offers_token(&list, "--all"), "its own arm is in");
    assert!(
        !offers_token(&list, "--catch-all"),
        "the `else` body is nobody's branch",
    );
    assert!(
        !offers_token(&list, "--after-chain"),
        "text past `fi` is nobody's branch",
    );
    assert!(
        !offers_token(&list, "--json"),
        "the sibling arm above stays out",
    );
}

/// The scoping's two load-bearing properties: a branch is a slice of the script
/// and not the whole of it, and an absent branch is `None` rather than a
/// whole-script fallback.
#[test]
fn subcommand_branch_isolates_one_subcommand_or_reports_none() {
    for (shell, script) in [("bash", &BASH), ("zsh", &ZSH), ("fish", &FISH)] {
        let list = subcommand_branch(shell, script, "list")
            .unwrap_or_else(|| panic!("{shell} must have a `list` branch"));
        assert!(offers_token(&list, "--all"), "{shell}: list offers --all");
        assert!(
            !offers_token(&list, "--json"),
            "{shell}: the `list` branch must not span the sibling `proxy list` \
             branch that takes --json",
        );
        assert!(
            subcommand_branch(shell, script, "nonesuch").is_none(),
            "{shell}: an absent branch must report itself, not fall back",
        );
    }
}

/// Whether `script` offers `token` as a whole word: a hyphen, letter, digit or
/// underscore on either side disqualifies the hit, so `standby` does not match
/// inside `--no-standby` nor `--standby` inside `--standby-mode`, while `start`
/// still matches inside `-W "start login"`.
fn offers_token(script: &str, token: &str) -> bool {
    let boundary = |c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_');
    script.match_indices(token).any(|(i, _)| {
        let before = script[..i].chars().next_back().is_none_or(boundary);
        let after = script[i + token.len()..]
            .chars()
            .next()
            .is_none_or(boundary);
        before && after
    })
}

/// Both boundary sides, each fed an input the predicate is what rejects.
///
/// The two flag-pair cases below them are kept for the shapes they document, but
/// neither can fail on its own: `--no-standby` does not CONTAIN `--standby` (one
/// hyphen, not two) and `'--setup-token[x]'` does not contain `start`, so a
/// plain `str::contains` answers them identically. Measured — reducing
/// `boundary` to `|_| true` left the whole gate green until the first two lines
/// existed.
#[test]
fn offers_token_does_not_match_inside_a_longer_flag() {
    // `standby` IS inside `--no-standby`, preceded by a hyphen: the left
    // boundary is the only thing that can reject it.
    assert!(!offers_token("a --no-standby b", "standby"));
    // `--standby` IS inside `--standby-mode`, followed by a hyphen: likewise on
    // the right, which no other case here exercises.
    assert!(!offers_token("a --standby-mode b", "--standby"));
    assert!(offers_token("a --standby b", "--standby"));
    assert!(!offers_token("a --no-standby b", "--standby"));
    assert!(!offers_token("'--setup-token[x]'", "start"));
    assert!(offers_token("-W \"start login\"", "start"));
}

#[test]
fn print_script_rejects_unsupported_shell() {
    let err = print_script("powershell").expect_err("unsupported shell must error");
    assert!(
        err.to_string().contains("unsupported shell"),
        "error must name the unsupported shell",
    );
}

/// `completions install bash` writes the script under `~/.clauth/completions/`
/// and appends an idempotent `source` line to `~/.bashrc`.
#[cfg(unix)]
#[test]
fn install_bash_writes_script_and_sources_it_in_rc() {
    let home = HomeSandbox::new();
    let home_path = home.home();

    install(Some("bash")).expect("install bash completions");

    let script = home_path
        .join(".clauth")
        .join("completions")
        .join("clauth.bash");
    assert!(
        script.is_file(),
        "the bash completion script must be written"
    );
    assert!(
        std::fs::read_to_string(&script)
            .expect("read script")
            .contains("complete -F _clauth clauth"),
        "the written script must be the bash completion body",
    );

    let rc = std::fs::read_to_string(home_path.join(".bashrc")).expect("read .bashrc");
    assert!(
        rc.contains(&format!("source \"{}\"", script.display())),
        ".bashrc must source the generated completion script",
    );
}

/// Re-running `install` must not append a second `source` line — the rc edit is
/// idempotent (guarded by the existing-line check).
#[cfg(unix)]
#[test]
fn install_bash_is_idempotent_across_reruns() {
    let home = HomeSandbox::new();
    let home_path = home.home();

    install(Some("bash")).expect("first install");
    install(Some("bash")).expect("second install");

    let rc = std::fs::read_to_string(home_path.join(".bashrc")).expect("read .bashrc");
    let count = rc.matches("# clauth completions").count();
    assert_eq!(count, 1, "the rc source block must be written exactly once");
}

/// Fish does not edit an rc file: the script lands in fish's own completions dir.
#[cfg(unix)]
#[test]
fn install_fish_writes_into_fish_completions_dir() {
    let home = HomeSandbox::new();
    let home_path = home.home();

    install(Some("fish")).expect("install fish completions");

    let script = home_path
        .join(".config")
        .join("fish")
        .join("completions")
        .join("clauth.fish");
    assert!(
        script.is_file(),
        "fish completions must be written to the fish completions dir",
    );
    assert!(
        !home_path.join(".bashrc").exists() && !home_path.join(".zshrc").exists(),
        "installing fish must not touch bash/zsh rc files",
    );
}

#[test]
fn install_rejects_unsupported_shell() {
    let err = install(Some("powershell")).expect_err("unsupported shell must error");
    assert!(
        err.to_string().contains("unsupported shell"),
        "error must name the unsupported shell",
    );
}

// The first-launch consent prompt defaults to Yes: an empty answer (bare Enter)
// installs, so the convenient path stays a single keypress.
#[test]
fn answer_is_yes_defaults_to_yes_on_empty() {
    for a in ["", "   ", "\n", "\r\n"] {
        assert!(answer_is_yes(a), "{a:?} (default) must install");
    }
}

#[test]
fn answer_is_yes_accepts_y_and_yes_any_case() {
    for a in ["y", "Y", "yes", "YES", " Yes "] {
        assert!(answer_is_yes(a), "{a:?} must install");
    }
}

#[test]
fn answer_is_yes_declines_on_n_or_other_input() {
    for a in ["n", "N", "no", "nope", "q", "x"] {
        assert!(!answer_is_yes(a), "{a:?} must decline");
    }
}

// ── the scripts must parse in the shells that source them ────────────────────
//
// The grammar walk above compares clap's command tree against the script TEXT
// with `str::contains`. It models no shell lexical state at all, so a quoting
// break is invisible to it — and worse, it DEMANDS the offending line be
// present, so the assertion that should have caught the CLA-ROLL apostrophe
// (`'feed[feed a profile's …]'`, which terminated the zsh single-quoted spec
// and left the whole `_clauth` function unparseable) is the one that certified
// it. `clauth completions install zsh` writes that file and sources it from the
// user's rc, so the blast radius was completion for the ENTIRE `clauth`
// command, plus a parse error on every new shell.
//
// The only thing that can see that class is the shell itself.

/// Run one dialect's own parser over a script. `Ok(None)` = that shell is not
/// installed here.
#[cfg(unix)]
fn parse_check(bin: &str, args: &[&str], script: &str, ext: &str) -> Option<std::process::Output> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(format!("clauth{ext}"));
    std::fs::write(&path, script).expect("write script");
    match std::process::Command::new(bin)
        .args(args)
        .arg(&path)
        .output()
    {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => panic!("could not run `{bin}`: {e}"),
        Ok(out) => Some(out),
    }
}

/// The parser reports where it ran out of input, not where the quote opened —
/// on the real regression it said line 65 (the closing `}`) for a fault on
/// line 13. So the message does the localizing the parser refuses to.
#[cfg(unix)]
fn lint_failure(shell: &str, bin: &str, script: &str, out: &std::process::Output) -> String {
    let mut msg = format!(
        "the {shell} completion script does not parse: `{bin}` exited {}.\n\
         This ships verbatim — `clauth completions install {shell}` writes it and sources it \
         from the user's rc, so a parse error here kills completion for the ENTIRE clauth \
         command, not just the new verb.\n{bin} said:\n{}\n",
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr),
    );
    if shell == "zsh" {
        for (i, line) in script.lines().enumerate() {
            if line.matches('\'').count() % 2 == 1 {
                msg.push_str(&format!(
                    "\nLIKELY CAUSE — odd number of single quotes on script line {}:\n  {line}\n\
                     Every _values/_describe spec in the zsh script is SINGLE-quoted, so an \
                     apostrophe inside a description (a possessive like `profile's`) ends the \
                     string. Reword to drop the apostrophe; do NOT backslash-escape it, since \
                     a backslash is literal inside zsh single quotes.\n",
                    i + 1,
                ));
            }
        }
    }
    msg
}

#[cfg(unix)]
#[test]
fn every_completion_script_parses_in_its_own_shell() {
    // A skip must not be able to masquerade as a pass. nextest (what CI runs)
    // discards a passing test's output, so the eprintln alone would be silent:
    // CI sets CLAUTH_REQUIRE_SHELL_LINT=1 and a missing shell becomes a
    // failure there, while a dev box without fish still gets a useful run.
    let strict = std::env::var("CLAUTH_REQUIRE_SHELL_LINT").as_deref() == Ok("1");
    let mut parsed: Vec<&str> = Vec::new();
    for (shell, bin, args, script, ext) in [
        ("bash", "bash", &["-n"][..], &BASH, ".bash"),
        ("zsh", "zsh", &["-n"][..], &ZSH, ".zsh"),
        ("fish", "fish", &["--no-execute"][..], &FISH, ".fish"),
    ] {
        match parse_check(bin, args, script, ext) {
            None => {
                assert!(
                    !strict,
                    "{bin} is not installed, but CLAUTH_REQUIRE_SHELL_LINT=1 demands it"
                );
                eprintln!("SKIP: {bin} not installed; the {shell} script was NOT parsed");
            }
            Some(out) => {
                parsed.push(shell);
                assert!(
                    out.status.success(),
                    "{}",
                    lint_failure(shell, bin, script, &out)
                );
            }
        }
    }
    // Floor: on a host with no shell at all this test would otherwise pass
    // three times over having parsed nothing.
    assert!(
        parsed.contains(&"bash"),
        "no shell parsed anything — this leg proved nothing"
    );
}

/// Proof the leg can actually fail. Without this, a refactor that swallows the
/// exit status turns it into a permanently green no-op and the class silently
/// reopens — which is exactly how the first one shipped.
#[cfg(unix)]
#[test]
fn the_zsh_leg_would_catch_an_apostrophe_in_a_description() {
    let broken = concat!(
        "_clauth() {\n",
        "    _values 'subcommand' 'feed[feed a profile's session token]'\n",
        "}\n"
    );
    match parse_check("zsh", &["-n"], broken, ".zsh") {
        None => eprintln!("SKIP: zsh not installed; the mutation guard did not run"),
        Some(out) => assert!(
            !out.status.success(),
            "`zsh -n` accepted an apostrophe inside a single-quoted _values spec, so the real \
             leg would not have caught the CLA-ROLL regression either"
        ),
    }
}

/// Portable backstop: runs even on the Windows leg and on a shell-less host.
/// Scoped to ZSH deliberately — the same parity scan over FISH false-positives
/// on `-d "Launch claude with that profile's runtime"`, where the apostrophe is
/// legitimately inside DOUBLE quotes.
///
/// `'"'"'` is the one way to get an apostrophe INTO a single-quoted zsh word
/// and it is balanced by construction — close the string, emit a double-quoted
/// `'`, reopen — so it is elided before counting rather than counted as the
/// three quotes it spells. Without that the scan reds on correct zsh, which is
/// what a merge proved: this guard and the `herdr` rows that use the idiom
/// landed from two branches, each green alone. `zsh -n` above is the leg that
/// judges everything this parity check cannot.
#[test]
fn no_zsh_spec_line_has_an_unbalanced_single_quote() {
    for (i, line) in ZSH.lines().enumerate() {
        assert!(
            zsh_quote_parity_holds(line),
            "odd number of single quotes on ZSH line {}: {line}",
            i + 1
        );
    }
}

/// One spelling, so the negative leg below pins what the scan above runs rather
/// than a copy of it.
fn zsh_quote_parity_holds(line: &str) -> bool {
    line.replace("'\"'\"'", "")
        .matches('\'')
        .count()
        .is_multiple_of(2)
}

/// The elision must not become a hole the original class hides in: an
/// apostrophe pasted straight into a `_values` spec still reds, on a line
/// carrying the idiom as much as on one that does not. Without this leg the
/// scan passes for the two reasons that read alike, and only one of them is
/// the guard working.
#[test]
fn the_parity_scan_still_catches_a_bare_apostrophe_beside_the_escape_idiom() {
    assert!(
        !zsh_quote_parity_holds(
            "    _values 'subcommand' 'install[wire it into herdr'\"'\"'s config]' \
             'feed[feed a profile's session token]'"
        ),
        "the elision swallowed a real unbalanced quote, so the backstop proves nothing"
    );
    assert!(
        zsh_quote_parity_holds(
            "    _values 'subcommand' 'install[wire it into herdr'\"'\"'s config]'"
        ),
        "the idiom alone is balanced zsh and must not red"
    );
}

/// `--manual` is gone from the login surface: no shell script may mention it,
/// and the zsh + fish login descriptions read the bare browser-OAuth wording.
#[test]
fn every_shell_drops_the_manual_login_flag() {
    for script in [&BASH, &ZSH, &FISH] {
        assert!(
            !script.contains("--manual"),
            "the --manual flag must not appear in any completion script"
        );
    }
    assert!(ZSH.contains("'login[log in via browser OAuth or an API key]'"));
    assert!(FISH.contains("-a login -d \"Log in via browser OAuth or an API key\""));
}

/// `limit-reset` takes a codex or a Claude Code name, so every shell completes
/// its profile from both rosters (`__complete --codex` then `__complete`), its
/// description names no account kind, and it stays out of the claude-roster-only
/// group line (it has its own arm).
#[test]
fn every_shell_completes_limit_reset_from_both_rosters() {
    assert!(BASH.contains(
        r#"[ "$prev" = "limit-reset" ]; then
        COMPREPLY=( $(compgen -W "$(clauth __complete --codex 2>/dev/null; clauth __complete 2>/dev/null)" -- "${cur}") )"#
    ));
    assert!(ZSH.contains(
        r#"[[ "${words[2]}" == limit-reset ]]; then
        local -a profiles
        profiles=(${(f)"$(clauth __complete --codex 2>/dev/null; clauth __complete 2>/dev/null)"})"#
    ));
    assert!(FISH.contains(
        r#"-n "__fish_seen_subcommand_from limit-reset" -a "(clauth __complete --codex 2>/dev/null; clauth __complete 2>/dev/null)" -d Profile"#
    ));
    assert!(ZSH.contains("'limit-reset[spend a banked usage-limit reset]'"));
    assert!(FISH.contains("-a limit-reset -d \"Spend a banked usage-limit reset\""));
    for (shell, script) in [("bash", &BASH), ("zsh", &ZSH), ("fish", &FISH)] {
        // The shared claude-roster group line in each shell.
        let group = script
            .lines()
            .find(|l| {
                l.contains(r#"[ "$prev" = "start" ] || [ "$prev" = "login" ]"#)
                    || l.contains("(start|login|capture|")
                    || l.contains(r#"from start login capture"#)
            })
            .unwrap_or_else(|| panic!("{shell}: no claude-roster profile group"));
        assert!(
            !group.contains("limit-reset"),
            "{shell} completes limit-reset from the claude roster: {group}"
        );
    }
}

/// `__complete --codex` lists the codex roster and none of the claude names.
#[cfg(unix)]
#[test]
fn codex_completion_names_are_the_codex_roster() {
    let _home = HomeSandbox::new();
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec!["cl1".into()],
        ..crate::profile::AppState::default()
    })
    .expect("claude state");
    let clauth = crate::profile::clauth_dir().expect("clauth dir");
    std::fs::write(
        clauth.join("codex-profiles.toml"),
        "profiles = [\"cx\", \"cy\"]\n",
    )
    .expect("codex state");
    assert_eq!(
        codex_profile_names(),
        vec!["cx".to_string(), "cy".to_string()]
    );
}

/// `clauth presets rebind` completes account names and the `--yes`/`-y` flags
/// in all three shells: each shell's rebind branch pinned as one exact
/// multi-line block (gate line plus body), fish `-y` included.
#[test]
fn every_shell_completes_presets_rebind() {
    assert!(
        BASH.contains(
            r#"    elif [ "${COMP_WORDS[1]}" = "presets" ] && [ "${COMP_WORDS[2]}" = "rebind" ] && [ "${cur:0:2}" = "--" ]; then
        COMPREPLY=( $(compgen -W "--yes -y" -- "${cur}") )
    elif [ "${COMP_WORDS[1]}" = "presets" ] && [ "${COMP_WORDS[2]}" = "rebind" ]; then
        local profiles
        profiles=$(clauth __complete 2>/dev/null)
        COMPREPLY=( $(compgen -W "${profiles}" -- "${cur}") )
"#
        ),
        "bash gates the rebind flags and the profile list under presets as one block",
    );

    assert!(
        ZSH.contains(
            r#"    elif (( CURRENT >= 4 )) && [[ "${words[2]}" == presets && "${words[3]}" == rebind ]]; then
        local -a profiles
        profiles=(${(f)"$(clauth __complete 2>/dev/null)"})
        _describe 'profile' profiles
        _values 'flag' '--yes[apply the listed changes]' '-y[apply the listed changes]'
"#
        ),
        "zsh completes the rebind profiles and flags as one block",
    );

    assert!(
        FISH.contains(
            r#"complete -c clauth -f -n "__fish_seen_subcommand_from presets; and __fish_seen_subcommand_from rebind" -a "(__clauth_profiles)" -d "Only these accounts"
complete -c clauth -f -n "__fish_seen_subcommand_from presets; and __fish_seen_subcommand_from rebind" -a --yes -d "Apply the listed changes"
complete -c clauth -f -n "__fish_seen_subcommand_from presets; and __fish_seen_subcommand_from rebind" -a -y -d "Apply the listed changes"
"#
        ),
        "fish completes the rebind profiles and flags as one block, -y included",
    );
}

/// The fish `proxy` guard runs under fish itself, never only as script text:
/// once `proxy` is on the command line, fish stops offering the profile names
/// the profile verbs share with `proxy enable`. Skipped with a printed reason
/// where fish is not on PATH, unless `CLAUTH_REQUIRE_SHELL_LINT=1` demands it.
#[cfg(unix)]
#[test]
fn fish_runs_the_proxy_guard() {
    if !shell_runs("fish") {
        return;
    }
    // Stub the profile shellout so the offer is observable without a built
    // clauth binary, then ask fish what the real script completes.
    let script = format!(
        "{}\nfunction __clauth_profiles; echo STUB_PROFILE; end\n",
        FISH.as_str()
    );
    let complete = |line: &str| {
        String::from_utf8_lossy(
            &std::process::Command::new("fish")
                .args([
                    "--no-config",
                    "-c",
                    &format!("{script}\ncomplete -C {line:?}"),
                ])
                .output()
                .expect("run fish")
                .stdout,
        )
        .to_string()
    };
    assert!(
        complete("clauth enable ").contains("STUB_PROFILE"),
        "fish offers the profile under `clauth enable`, the positive control"
    );
    let under_proxy = complete("clauth proxy enable ");
    assert!(
        !under_proxy.contains("STUB_PROFILE"),
        "fish offers no profile under `clauth proxy enable`: {under_proxy:?}"
    );
}

/// An empty roster must offer no candidate at all: a zsh array built from a
/// shellout that prints nothing has to stay empty, or `_describe` adds one
/// blank slot. `_describe` is stubbed to print each array's element count, so
/// the blank candidate shows up as a nonzero count.
#[cfg(unix)]
#[test]
fn zsh_offers_no_blank_candidate_for_an_empty_list() {
    for line in ZSH
        .lines()
        .filter(|line| line.contains("$(clauth __complete"))
    {
        assert!(
            line.contains(r#"=(${(f)"$(clauth __complete"#),
            "zsh builds a completion array that keeps an empty element: {line}"
        );
    }
    if !shell_runs("zsh") {
        return;
    }
    // (line before the cursor, arrays the branch describes)
    const CASES: [(&str, usize); 4] = [
        ("clauth", 2),
        ("clauth delete", 2),
        ("clauth limit-reset", 1),
        ("clauth resume", 1),
    ];
    let stubs = r#"clauth() { : }
_values() { : }
_describe() { print -r -- "describe $1 count=${#${(P)2}}" }
"#;
    for (before, arrays) in CASES {
        let current = before.split(' ').count() + 1;
        let driver = format!(
            "{stubs}source /dev/stdin <<'CLAUTH_ZSH_EOF' >/dev/null 2>&1\n{}\nCLAUTH_ZSH_EOF\nwords=({before} \"\"); CURRENT={current}; _clauth",
            ZSH.as_str(),
        );
        let out = std::process::Command::new("zsh")
            .args(["-f", "-c", &driver])
            .output()
            .expect("run zsh");
        let offered = String::from_utf8_lossy(&out.stdout).to_string();
        let counts: Vec<&str> = offered
            .lines()
            .filter_map(|line| line.rsplit_once("count="))
            .map(|(_, count)| count)
            .collect();
        assert_eq!(
            counts.len(),
            arrays,
            "zsh at `{before}<TAB>` must describe every roster array: {offered:?}"
        );
        assert!(
            counts.iter().all(|count| *count == "0"),
            "zsh at `{before}<TAB>` offers a blank candidate for an empty list: {offered:?}"
        );
    }
}

/// Where `install` puts each shell's script, spelled out per component so the
/// expectation never borrows the code's own path builder.
fn installed_script(home: &std::path::Path, shell: &str) -> std::path::PathBuf {
    match shell {
        "fish" => home
            .join(".config")
            .join("fish")
            .join("completions")
            .join("clauth.fish"),
        _ => home
            .join(".clauth")
            .join("completions")
            .join(format!("clauth.{shell}")),
    }
}

fn emission(shell: &str) -> &'static str {
    match shell {
        "bash" => BASH.as_str(),
        "zsh" => ZSH.as_str(),
        _ => FISH.as_str(),
    }
}

/// The confirm's path joins its components with `/` on every platform:
/// `Path::display` separates with `\` on Windows, so a confirm built on it
/// would read `~/.clauth\completions\clauth.bash` there.
#[test]
fn the_confirm_joins_the_script_path_components_with_slashes() {
    let rel = std::path::PathBuf::from_iter(["a", "b"]);
    assert_eq!(slash_joined(&rel), "a/b");
}

/// No script on disk reads as missing, the state the Services card turns into
/// an install invitation.
#[test]
fn a_shell_with_no_installed_script_reads_missing() {
    let _home = HomeSandbox::new();
    for shell in ["bash", "zsh", "fish"] {
        assert_eq!(
            script_state(shell).expect("a supported shell"),
            ScriptState::Missing,
            "{shell}",
        );
    }
}

/// A script `install` just wrote is the binary's own emission, so it reads
/// current.
#[test]
fn a_freshly_installed_script_reads_current() {
    let _home = HomeSandbox::new();
    for shell in ["bash", "zsh", "fish"] {
        install(Some(shell)).expect("install");
        assert_eq!(
            script_state(shell).expect("a supported shell"),
            ScriptState::Current,
            "{shell}",
        );
    }
}

/// A script an older clauth wrote (here: the emission with every `limit-reset`
/// line gone, a verb that binary never knew) reads stale by its bytes, and
/// `install` rewrites it byte-identical to what `clauth completions <shell>`
/// prints.
#[test]
fn an_older_script_reads_stale_until_install_rewrites_it() {
    let home = HomeSandbox::new();
    for shell in ["bash", "zsh", "fish"] {
        install(Some(shell)).expect("first install");
        let path = installed_script(home.home(), shell);
        let older: String = emission(shell)
            .lines()
            .filter(|line| !line.contains("limit-reset"))
            .map(|line| format!("{line}\n"))
            .collect();
        assert_ne!(
            older,
            emission(shell),
            "{shell}: the fixture dropped a line"
        );
        std::fs::write(&path, &older).expect("plant the older script");
        assert_eq!(
            script_state(shell).expect("a supported shell"),
            ScriptState::Stale,
            "{shell}",
        );

        install(Some(shell)).expect("update");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read the rewritten script"),
            emission(shell),
            "{shell}: the update writes the binary's own emission",
        );
        assert_eq!(
            script_state(shell).expect("a supported shell"),
            ScriptState::Current,
            "{shell}",
        );
    }
}

/// A shell clauth ships no script for has no state to read.
#[test]
fn an_unsupported_shell_has_no_script_state() {
    let _home = HomeSandbox::new();
    assert!(script_state("tcsh").is_err());
}

/// A script that exists but cannot be read is an error, never a stale claim:
/// bytes we could not read prove nothing either way, so the card shows nothing
/// rather than inviting a rewrite.
#[cfg(unix)]
#[test]
fn an_unreadable_script_is_an_error_not_stale() {
    use std::os::unix::fs::PermissionsExt as _;

    let home = HomeSandbox::new();
    let _shell =
        crate::testutil::EnvPin::new(&home, &[("SHELL", Some(std::ffi::OsStr::new("/bin/bash")))]);
    install(Some("bash")).expect("install");
    let path = installed_script(home.home(), "bash");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let state = script_state("bash");
    let detected = detected_installed_script();
    // Restore the mode so the sandbox's tempdir can be removed.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod back");
    assert!(
        state.is_err(),
        "an unreadable script reads as an error: {state:?}"
    );
    assert!(
        detected.is_none(),
        "the card shows nothing over an unreadable script"
    );
}

/// An rc file that is not valid UTF-8 keeps every one of its bytes: the
/// install reads raw bytes and appends the `source` block, never replacing
/// what it could not decode.
#[test]
fn a_non_utf8_rc_keeps_its_bytes_and_gains_the_source_line() {
    let home = HomeSandbox::new();
    let rc = home.home().join(".bashrc");
    let original: &[u8] = b"alias ll='ls -l' # caf\xe9\nexport EDITOR=vim\n";
    std::fs::write(&rc, original).expect("plant the rc");

    install(Some("bash")).expect("install");

    let script = installed_script(home.home(), "bash");
    let mut expected = original.to_vec();
    expected.extend_from_slice(
        format!("\n# clauth completions\nsource \"{}\"\n", script.display()).as_bytes(),
    );
    assert_eq!(
        std::fs::read(&rc).expect("read the rc"),
        expected,
        "the rc's own bytes survive untouched, with the source block appended"
    );
}

/// A script of the emission's own length but one byte different still reads
/// stale: the check is byte equality, never a length or size compare.
#[test]
fn a_same_length_script_reads_stale() {
    let home = HomeSandbox::new();
    install(Some("bash")).expect("install");
    let path = installed_script(home.home(), "bash");
    let mut bytes = std::fs::read(&path).expect("read the installed script");
    let first = bytes
        .iter()
        .position(|&b| b != b'\n')
        .expect("the emission has content");
    bytes[first] = if bytes[first] == b'a' { b'b' } else { b'a' };
    std::fs::write(&path, &bytes).expect("plant the same-length script");
    assert_eq!(
        std::fs::read(&path).expect("read it back").len(),
        emission("bash").len(),
        "fixture control: the same length as the emission"
    );
    assert_eq!(
        script_state("bash").expect("a supported shell"),
        ScriptState::Stale,
        "one different byte of the same length is stale"
    );
}

/// A `$SHELL` path on Windows (Git Bash hands a native path) names the shell:
/// the last component splits on either separator and a trailing `.exe` drops,
/// case-insensitively.
#[test]
fn a_windows_bash_path_names_bash() {
    assert_eq!(
        detect_shell_name(r"C:\Users\u\scoop\apps\git\2.55.0.2\usr\bin\bash.exe")
            .expect("git bash's bash.exe names bash"),
        "bash"
    );
}

#[test]
fn a_windows_fish_path_names_fish_case_insensitively() {
    assert_eq!(
        detect_shell_name(r"C:\x\FISH.EXE").expect("FISH.EXE names fish"),
        "fish"
    );
}

/// A unix path keeps its behaviour: the last `/` component, no `.exe` involved.
#[test]
fn unix_paths_keep_their_names() {
    for (path, shell) in [("/usr/bin/bash", "bash"), ("/usr/bin/zsh", "zsh")] {
        assert_eq!(
            detect_shell_name(path).expect("a supported shell"),
            shell,
            "{path}"
        );
    }
}

/// An unsupported shell is refused by its own name, a Windows path's stem
/// included (sshd sets `$SHELL` to this path, measured 2026-11-01), pinned as
/// the whole error text.
#[test]
fn an_unsupported_shell_is_refused_as_itself() {
    let err = detect_shell_name(r"c:\windows\system32\cmd.exe").expect_err("cmd is not supported");
    assert_eq!(
        err.to_string(),
        "unrecognized shell 'cmd' from $SHELL; pass it explicitly: clauth completions install <bash|zsh|fish>"
    );
}

/// A mixed-case stem is refused exactly as `$SHELL` spelled it: case folding
/// serves the match, never the refusal echo.
#[test]
fn a_mixed_case_unix_stem_is_refused_as_spelled() {
    let err = detect_shell_name("/usr/bin/Tcsh").expect_err("Tcsh is not supported");
    assert_eq!(
        err.to_string(),
        "unrecognized shell 'Tcsh' from $SHELL; pass it explicitly: clauth completions install <bash|zsh|fish>"
    );
}

/// The TUI card's own reader resolves a Windows-shaped `$SHELL` to the
/// installed script: after an install, the card names bash and reads current.
#[test]
fn the_completions_card_reads_the_windows_path_from_the_env() {
    let home = HomeSandbox::new();
    let _shell = crate::testutil::EnvPin::new(
        &home,
        &[(
            "SHELL",
            Some(std::ffi::OsStr::new(
                r"C:\Users\u\scoop\apps\git\2.55.0.2\usr\bin\bash.exe",
            )),
        )],
    );
    install(Some("bash")).expect("install");
    let card = detected_installed_script().expect("the card resolves the windows path");
    assert_eq!(card.shell, "bash");
    assert_eq!(card.state, ScriptState::Current);
}
