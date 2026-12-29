//! `clauth herdr install`'s decision half. `plan_config` is pure text in, text
//! out, which is where the append-only rule either holds or corrupts a config
//! clauth does not own; the subprocess half (herdr's installer, `config check`)
//! is covered by running the command against a real herdr. The `[herdr]` knob
//! table in profiles.toml and its `clauth herdr config get` read path are
//! pinned here too, through the same load the TUI uses.

use super::*;
use clap::{CommandFactory, Parser as _};

use crate::cli::{Cli, Command, HerdrCommand, HerdrConfigCommand};
use crate::profile::{HerdrSettings, HomeTab, PopupWidth};
#[cfg(unix)]
use crate::testutil::{git_shim, heal_env, lightweight_tag, stateful_heal_shim, write_shim};

/// Every plan this produces has to append onto the file it was planned against
/// and still parse, or the write turns a working herdr config into a broken one.
/// Goes through `with_append`, the same glue `install` uses, so the seam is
/// pinned here rather than reimplemented.
fn appended(existing: &str, key: &str, delegate_row_text: bool) -> String {
    let plan = plan_config(existing, key, delegate_row_text).expect("plan");
    let text = with_append(existing, &plan.append);
    toml::from_str::<toml::Value>(&text).expect("appended config parses");
    text
}

#[test]
fn empty_config_gets_both_blocks() {
    let text = appended("", "prefix+a", false);
    assert!(text.contains(r#"command = "clauth.open""#));
    assert!(text.contains(r#"key = "prefix+a""#));
    assert!(text.contains("[ui.sidebar.agents.rows_by_agent]"));
    assert!(text.contains("$clauth"));
}

#[test]
fn an_existing_binding_is_left_alone() {
    let existing = concat!(
        "[[keys.command]]\n",
        "key = \"prefix+z\"\n",
        "type = \"plugin_action\"\n",
        "command = \"clauth.open\"\n"
    );
    let plan = plan_config(existing, "prefix+a", false).expect("plan");
    assert!(
        !plan.append.contains("[[keys.command]]"),
        "would double-bind the action"
    );
    assert!(plan.notes.iter().any(|n| n.contains("already bound")));
    // The sidebar half is still missing, so the run is not a no-op.
    assert!(plan.append.contains("rows_by_agent"));
}

#[test]
fn another_plugins_binding_does_not_count_as_ours() {
    let existing = concat!(
        "[[keys.command]]\n",
        "key = \"prefix+g\"\n",
        "type = \"plugin_action\"\n",
        "command = \"someone.else\"\n"
    );
    let text = appended(existing, "prefix+a", false);
    assert!(text.contains(r#"command = "clauth.open""#));
    // Arrays of tables append cleanly, so both bindings survive.
    let doc: toml::Value = toml::from_str(&text).expect("parses");
    let commands = doc["keys"]["command"].as_array().expect("array");
    assert_eq!(commands.len(), 2);
}

#[test]
fn a_claude_row_already_rendering_the_token_is_left_alone() {
    let existing = concat!(
        "[ui.sidebar.agents.rows_by_agent]\n",
        r#"claude = [["state_icon"], ["agent", "$clauth"]]"#,
        "\n"
    );
    let plan = plan_config(existing, "prefix+a", false).expect("plan");
    assert!(!plan.append.contains("rows_by_agent"));
    assert!(plan.notes.iter().any(|n| n.contains("already renders")));
}

/// The duplicate-table case: appending our own `[ui.sidebar.agents.rows_by_agent]`
/// beside theirs is a parse error, so the plan has to hand the line over instead.
#[test]
fn a_claude_row_without_the_token_is_reported_never_duplicated() {
    let existing = concat!(
        "[ui.sidebar.agents.rows_by_agent]\n",
        r#"claude = [["state_icon"], ["agent"]]"#,
        "\n"
    );
    let plan = plan_config(existing, "prefix+a", false).expect("plan");
    assert!(
        !plan.append.contains("rows_by_agent"),
        "would duplicate the table"
    );
    assert!(
        plan.notes
            .iter()
            .any(|n| n.contains("already sets a claude row"))
    );
    appended(existing, "prefix+a", false);
}

#[test]
fn a_rows_by_agent_table_for_other_agents_is_reported_never_duplicated() {
    let existing = concat!(
        "[ui.sidebar.agents.rows_by_agent]\n",
        r#"codex = [["state_icon"], ["agent"]]"#,
        "\n"
    );
    let plan = plan_config(existing, "prefix+a", false).expect("plan");
    assert!(
        !plan.append.contains("rows_by_agent"),
        "would duplicate the table"
    );
    assert!(plan.notes.iter().any(|n| n.contains("covers other agents")));
    appended(existing, "prefix+a", false);
}

/// `[ui.sidebar.agents]` existing without `rows_by_agent` is the common shape
/// (someone who set `row_gap`), and appending the child table is legal there.
#[test]
fn a_sidebar_agents_table_without_rows_by_agent_still_gets_the_block() {
    let existing = "[ui.sidebar.agents]\nrow_gap = 1\n";
    let text = appended(existing, "prefix+a", false);
    assert!(text.contains("[ui.sidebar.agents.rows_by_agent]"));
    let doc: toml::Value = toml::from_str(&text).expect("parses");
    assert_eq!(
        doc["ui"]["sidebar"]["agents"]["row_gap"].as_integer(),
        Some(1)
    );
    assert!(
        doc["ui"]["sidebar"]["agents"]["rows_by_agent"]
            .get("claude")
            .is_some()
    );
}

#[test]
fn a_fully_wired_config_plans_nothing() {
    let existing = appended("", "prefix+a", false);
    let plan = plan_config(&existing, "prefix+a", false).expect("plan");
    assert!(plan.append.is_empty(), "second run would append again");
    assert_eq!(plan.notes.len(), 2);
}

#[test]
fn a_config_that_does_not_parse_fails_before_anything_is_written() {
    assert!(plan_config("this is not toml", "prefix+a", false).is_err());
}

/// A torn herdr config would otherwise quote the source line in the parser's
/// message; the plan names the position alone.
#[test]
fn a_torn_config_names_the_position() {
    let err = match plan_config("api_key = \"sk-c2probe-NOTAKEY", "prefix+a", false) {
        Ok(_) => panic!("a torn config fails the plan"),
        Err(e) => e,
    };
    let rendered = format!("{err:#}");
    assert_eq!(
        rendered,
        "herdr's config.toml does not parse; fix it before wiring clauth into it (line 1, column 30)"
    );
    assert!(
        err.source().is_none(),
        "the parse error must not ride as a source: {err:?}"
    );
}

/// Comments and unrelated keys survive, because the write appends text rather
/// than reserializing a parsed document.
#[test]
fn unrelated_config_survives_verbatim() {
    let existing = "# my herdr config\n[ui]\naccent = \"cyan\"\n";
    let text = appended(existing, "prefix+a", false);
    assert!(text.starts_with(existing));
    assert!(text.contains("# my herdr config"));
}

#[test]
fn a_key_that_would_break_the_file_is_refused() {
    assert!(validate_key("prefix+a").is_ok());
    assert!(
        validate_key(r#"a" , x = ""#).is_err(),
        "a quote would escape the TOML string"
    );
    assert!(validate_key("a\\b").is_err());
    assert!(validate_key("a\nb").is_err());
    assert!(validate_key("").is_err());
    assert!(validate_key(&"x".repeat(65)).is_err());
}

/// The token search walks the row structure, so a rendering change in the toml
/// crate cannot silently turn "already wired" into "wire it again".
#[test]
fn token_detection_walks_nested_groups() {
    let row: toml::Value = toml::from_str(r#"v = [["a"], ["b", "$clauth"]]"#).expect("parse");
    assert!(mentions_token(&row["v"]));
    let plain: toml::Value = toml::from_str(r#"v = [["a"], ["b"]]"#).expect("parse");
    assert!(!mentions_token(&plain["v"]));
    let substring: toml::Value = toml::from_str(r#"v = ["$clauthx"]"#).expect("parse");
    assert!(
        !mentions_token(&substring["v"]),
        "a longer name is a different token"
    );
}

/// `with_append` is the seam between the plan and the file. A config that ends
/// mid-line would otherwise take the first appended line onto that line.
#[test]
fn the_append_seam_never_joins_two_lines() {
    assert_eq!(with_append("a = 1", "\n[b]\n"), "a = 1\n\n[b]\n");
    assert_eq!(with_append("a = 1\n", "\n[b]\n"), "a = 1\n\n[b]\n");
    assert_eq!(with_append("", "\n[b]\n"), "\n[b]\n");
    let joined = with_append(
        "accent = \"cyan\"",
        &plan_config("accent = \"cyan\"", "prefix+a", false)
            .expect("plan")
            .append,
    );
    toml::from_str::<toml::Value>(&joined).expect("a config with no trailing newline still parses");
}

/// Spellings that parse to the same shape but cannot be extended by appending a
/// header. Walking the parsed tree cannot tell these from an absent table, so
/// the plan has to try the text and hand the block over when it does not hold.
#[test]
fn a_table_spelled_inline_is_handed_over_never_appended_onto() {
    for existing in [
        r#"ui = { accent = "cyan" }"#,
        r#"keys = { }"#,
        "[keys.command]\nkey = \"prefix+z\"\n",
        r#"keys.command = [{ key = "prefix+z", type = "shell", command = "ls" }]"#,
        "[ui.sidebar.agents]\nrows_by_agent = { codex = [[\"agent\"]] }\n",
    ] {
        let plan = plan_config(existing, "prefix+a", false).expect("plan");
        let text = with_append(existing, &plan.append);
        toml::from_str::<toml::Value>(&text)
            .unwrap_or_else(|e| panic!("appending onto {existing:?} broke the config: {e}"));
        assert!(
            !plan.notes.is_empty(),
            "{existing:?} was silently left unwired with no note"
        );
    }
}

/// The refusal set is what `write_validated` bails on, so a complaint the config
/// already carried must never land in it.
#[test]
fn only_diagnostics_the_edit_added_are_refused() {
    let before = vec!["unknown config key accent".to_string()];
    let after = vec![
        "unknown config key accent".to_string(),
        "invalid keybinding: keys.command[0].key".to_string(),
    ];
    assert_eq!(
        added_diagnostics(&before, &after),
        vec!["invalid keybinding: keys.command[0].key"]
    );
    assert!(added_diagnostics(&before, &before).is_empty());
    assert!(
        added_diagnostics(&after, &before).is_empty(),
        "a complaint that went away is not ours"
    );
    let twice = vec!["same".to_string(), "same".to_string()];
    assert_eq!(
        added_diagnostics(&[], &twice),
        vec!["same"],
        "one line, reported once"
    );
}

/// herdr prints `<root>/plugins/config/<component>`; anything shorter is not
/// that shape, and guessing a root writes a config herdr never reads. Each
/// absolute fixture is spelled for the platform that runs it: Windows reads a
/// `/`-rooted path as prefixless, so not absolute.
#[test]
fn the_config_root_is_derived_from_herdrs_own_path_or_refused() {
    #[cfg(unix)]
    {
        assert_eq!(
            config_path_from_plugin_dir("/home/u/.config/herdr/plugins/config/clauth"),
            Some(PathBuf::from("/home/u/.config/herdr/config.toml"))
        );
        assert_eq!(
            config_path_from_plugin_dir(
                "/Users/u/Library/Application Support/herdr/plugins/config/clauth"
            ),
            Some(PathBuf::from(
                "/Users/u/Library/Application Support/herdr/config.toml"
            ))
        );
        assert_eq!(
            config_path_from_plugin_dir("/plugins/config/clauth"),
            None,
            "root has no config.toml of herdr's"
        );
    }
    #[cfg(windows)]
    {
        assert_eq!(
            config_path_from_plugin_dir(r"C:\Users\u\AppData\Roaming\herdr\plugins\config\clauth"),
            Some(PathBuf::from(
                r"C:\Users\u\AppData\Roaming\herdr\config.toml"
            ))
        );
        assert_eq!(
            config_path_from_plugin_dir(r"C:\plugins\config\clauth"),
            None,
            "a drive root has no config.toml of herdr's"
        );
        assert_eq!(
            config_path_from_plugin_dir("/home/u/.config/herdr/plugins/config/clauth"),
            None,
            "a prefixless root is not absolute on Windows"
        );
    }
    assert_eq!(config_path_from_plugin_dir(""), None);
    assert_eq!(config_path_from_plugin_dir("clauth"), None);
    assert_eq!(
        config_path_from_plugin_dir("rel/plugins/config/clauth"),
        None,
        "a relative print names a root under herdr's own cwd, refused as not absolute"
    );
    assert_eq!(
        config_path_from_plugin_dir("plugins/config/clauth"),
        None,
        "a print with no root before its last three components names no directory"
    );
}

/// The seam `install` writes through: a plan appended onto its file must strip back to that file, byte for byte. `uninstall`'s strip is knob-agnostic, so the delegate row (knob on) has to round-trip the same as today's.
fn round_trips(orig: &str, delegate_row_text: bool) {
    let plan = plan_config(orig, "prefix+a", delegate_row_text).expect("plan");
    let text = with_append(orig, &plan.append);
    assert_eq!(without_marked_blocks(&text), orig, "round trip lost bytes");
}

#[test]
fn removing_marked_blocks_round_trips() {
    round_trips("", false);
    round_trips(
        "# my config\n[ui]\naccent = \"cyan\"\n[keys]\nleader = \"ctrl+a\"\n",
        false,
    );
    round_trips(
        "[[keys.command]]\nkey = \"prefix+z\"\ntype = \"shell\"\ncommand = \"ls\"\n",
        false,
    );
    round_trips("# my config\n[ui]\naccent = \"cyan\"\n", true);
}

#[test]
fn marked_blocks_mid_file_leave_trailing_content() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    let trailing = format!("{wired}\n[extra]\nx = 1\n");
    assert_eq!(
        without_marked_blocks(&trailing),
        format!("{orig}\n[extra]\nx = 1\n")
    );
}

#[test]
fn nothing_marked_round_trips_unchanged() {
    let existing = "# my config\n[ui]\naccent = \"cyan\"\n[keys]\nleader = \"ctrl+a\"\n";
    assert_eq!(without_marked_blocks(existing), existing);
}

#[test]
fn registry_entry_from_reads_every_real_shape() {
    let linked = registry_entry_from(&plugin_list_json(LINKED)).expect("linked");
    assert!(linked.enabled);
    assert_eq!(linked.version.as_deref(), Some("0.1.0"));
    assert_eq!(linked.min_herdr_version.as_deref(), Some("0.8.0"));
    assert_eq!(
        linked.plugin_root.as_deref(),
        Some("/home/uwuclxdy/repos/rs/clauth/herdr-plugin")
    );
    assert_eq!(linked.source_kind.as_deref(), Some("local"));
    assert!(linked.warnings.is_empty());

    let github = registry_entry_from(&plugin_list_json(GITHUB)).expect("github");
    assert!(github.enabled);
    assert_eq!(github.source_kind.as_deref(), Some("github"));
    assert_eq!(github.plugin_root, None);
    assert_eq!(github.resolved_commit.as_deref(), Some("abc123"));
    assert!(github.warnings.is_empty());

    let disabled = registry_entry_from(&plugin_list_json(DISABLED)).expect("disabled");
    assert!(!disabled.enabled);
    assert_eq!(disabled.source_kind.as_deref(), Some("local"));

    let stale = registry_entry_from(&plugin_list_json(STALE)).expect("stale");
    assert!(stale.enabled);
    assert_eq!(
        stale.plugin_root.as_deref(),
        Some("/gone/clauth/herdr-plugin")
    );
    assert_eq!(
        stale.warnings,
        vec!["manifest unavailable: No such file or directory (os error 2)".to_string()]
    );

    assert!(registry_entry_from("garbage").is_none());
    assert!(registry_entry_from("").is_none());
    assert!(
        registry_entry_from(&plugin_list_json(r#"{"plugin_id":"other","enabled":true}"#)).is_none(),
        "another plugin is not ours"
    );
}

/// The one install refusal: a registered local link is the developer's live
/// tree, herdr refuses a github install over it, and clauth must say so before
/// the fetch, naming the tree and both ways out.
#[test]
fn install_refuses_over_a_registered_local_link() {
    let local = registry_entry_from(&plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","plugin_root":"/tree/herdr-plugin","source":{"kind":"local"}}"#,
    ))
    .expect("entry");
    let err = refuse_over_local_link(Some(&local)).expect_err("a local link refuses");
    let text = format!("{err:#}");
    assert!(
        text.contains("linked from a local checkout: /tree/herdr-plugin"),
        "the error names the tree: {text}"
    );
    assert!(
        text.contains("clauth herdr uninstall"),
        "the error names the way out: {text}"
    );
    assert!(
        text.contains("herdr plugin link /tree/herdr-plugin"),
        "the error names the relink: {text}"
    );

    let github = registry_entry_from(&plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github"}}"#,
    ))
    .expect("entry");
    refuse_over_local_link(Some(&github)).expect("a github entry proceeds");
    refuse_over_local_link(None).expect("an absent entry proceeds");
}

/// `install` refuses before herdr's installer runs: the shim answers a local
/// link, and no other argv may reach it. The refusal saves the doomed fetch,
/// and it lands before the release probe — the git shim would record the
/// probe's argv, and no ruled line is printed.
#[cfg(unix)]
#[test]
fn install_refuses_a_local_link_before_running_herdrs_installer() {
    let home = crate::testutil::HomeSandbox::new();
    let answer = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","plugin_root":"/tree/herdr-plugin","source":{"kind":"local"}}"#,
    );
    let shim = write_shim(
        home.home(),
        "herdr",
        "if [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"list\" ]; then echo \"$ANSWER\"; exit 0; fi; echo \"$@\" >> \"$(dirname \"$0\")/install.log\"; exit 0",
    );
    git_shim(home.home());
    let path = format!(
        "{}:{}",
        home.home().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            (
                "HERDR_BIN_PATH",
                Some(std::ffi::OsStr::new(shim.to_str().expect("utf8 path"))),
            ),
            ("ANSWER", Some(std::ffi::OsStr::new(&answer))),
            ("PATH", Some(std::ffi::OsStr::new(&path))),
        ],
    );
    let capture = InstallLines::new();
    let _capture = capture.capture_here();

    let err = install(None, true, true, false).expect_err("a local link refuses install");
    assert!(
        format!("{err:#}").contains("linked from a local checkout"),
        "the refusal reaches the user: {err:#}"
    );
    assert!(
        !home.home().join("install.log").exists(),
        "herdr's installer never ran"
    );
    assert!(
        !home.home().join("git.log").exists(),
        "the release probe never ran: the refusal lands first"
    );
    assert!(
        capture.snapshot().is_empty(),
        "a refused install printed no ruled line"
    );
}

/// The installing line names the tag only when the release probe picked one;
/// without a tag the line is the unpinned form.
#[test]
fn the_installing_line_names_the_pinned_tag() {
    assert_eq!(
        installing_line(Some("v0.15.1")),
        "clauth: installing uwuclxdy/clauth/herdr-plugin at v0.15.1 into herdr"
    );
    assert_eq!(
        installing_line(None),
        "clauth: installing uwuclxdy/clauth/herdr-plugin into herdr"
    );
}

/// The fallback note names the probe failure and the unpinned fallback, so a
/// probe failure never reads as a silent change of plan.
#[test]
fn the_unpinned_release_note_names_the_error_and_the_fallback() {
    let note = unpinned_release_note(&anyhow::anyhow!("boom"));
    assert!(
        note.contains("could not resolve the latest release (boom)"),
        "the note names the probe failure: {note}"
    );
    assert!(
        note.contains("installing uwuclxdy/clauth/herdr-plugin unpinned"),
        "the note names the fallback: {note}"
    );
}

/// The picked tag is the numeric-component maximum, never the string maximum:
/// `v0.15.10` outranks `v0.15.9`.
#[test]
fn pick_release_prefers_the_numeric_maximum_version() {
    let text = concat!(
        "cccccccccccccccc\trefs/tags/v0.15.9\n",
        "bbbbbbbbbbbbbbbb\trefs/tags/v0.15.10\n",
        "aaaaaaaaaaaaaaaa\trefs/tags/v0.14.5\n",
    );
    assert_eq!(
        pick_release(text, "0.20.0"),
        Some(("v0.15.10".to_string(), "bbbbbbbbbbbbbbbb".to_string()))
    );
}

/// Tags above the running clauth's major are ignored, so a 0.x clauth never
/// installs or heals the plugin to 1.x's code: it takes the newest tag at or
/// below its major, and a 1.x clauth still takes the newest 1.x tag. A remote
/// whose conforming tags are all higher majors has no target at all.
#[test]
fn pick_release_ignores_tags_of_a_higher_major() {
    let text = concat!(
        "cccccccccccccccc\trefs/tags/v0.20.1\n",
        "bbbbbbbbbbbbbbbb\trefs/tags/v0.21.0\n",
        "aaaaaaaaaaaaaaaa\trefs/tags/v1.0.0\n",
        "dddddddddddddddd\trefs/tags/v1.2.3\n",
    );
    assert_eq!(
        pick_release(text, "0.20.0"),
        Some(("v0.21.0".to_string(), "bbbbbbbbbbbbbbbb".to_string()))
    );
    assert_eq!(
        pick_release(text, "1.0.0"),
        Some(("v1.2.3".to_string(), "dddddddddddddddd".to_string()))
    );
    let only_one_x = concat!(
        "aaaaaaaaaaaaaaaa\trefs/tags/v1.0.0\n",
        "dddddddddddddddd\trefs/tags/v1.2.3\n",
    );
    assert_eq!(pick_release(only_one_x, "0.20.0"), None);
}

/// An annotated tag prints both lines: the tag object and its peeled `^{}`
/// commit. The peeled commit is what an install at the tag resolves to, so it
/// is the compare target, never the tag object's sha.
#[test]
fn pick_release_prefers_the_peeled_commit_of_an_annotated_tag() {
    let text = concat!(
        "feedfeedfeedfeedfeedfeedfeedfeed\trefs/tags/v0.15.1\n",
        "bbbbbbbbbbbbbbbb\trefs/tags/v0.15.1^{}\n",
    );
    assert_eq!(
        pick_release(text, "0.20.0"),
        Some(("v0.15.1".to_string(), "bbbbbbbbbbbbbbbb".to_string()))
    );
}

/// A lightweight tag prints only the plain line; it is still a release target.
#[test]
fn pick_release_accepts_a_lightweight_tag_line() {
    let text = "bbbbbbbbbbbbbbbb\trefs/tags/v0.15.1\n";
    assert_eq!(
        pick_release(text, "0.20.0"),
        Some(("v0.15.1".to_string(), "bbbbbbbbbbbbbbbb".to_string()))
    );
}

/// Every line that is not a conforming release tag is skipped, and no tags
/// means `None`: the heal then no-ops and the install proceeds unpinned.
#[test]
fn pick_release_skips_unparseable_lines_and_non_release_tags() {
    let text = concat!(
        "noise\n",
        "cccccccccccccccc\trefs/tags/not-a-version\n",
        "bbbbbbbbbbbbbbbb\trefs/tags/x1.2.3\n",
        "1111111111111111\trefs/tags/v+1.2.3\n",
        "aaaaaaaaaaaaaaaa\trefs/tags/v1.2\n",
        "dddddddddddddddd\trefs/tags/v1.2.3.4\n",
        "eeeeeeeeeeeeeeee\trefs/tags/v1.2.3^{}extra\n",
        "zzzzzzzzzzzzzzzz\trefs/tags/v9.9.9\n",
    );
    // Current major 9 so `v9.9.9` is not skipped as a higher major: its
    // non-hex sha is what rejects it.
    assert_eq!(pick_release(text, "9.0.0"), None);
    assert_eq!(pick_release("", "0.20.0"), None);
}

/// One annotated release tag's `ls-remote --tags` pair, the real git's shape:
/// the tag-object line and its peeled `^{}` commit line.
#[cfg(unix)]
fn annotated_tag(tag: &str, tag_object: &str, commit: &str) -> String {
    format!("{tag_object}\trefs/tags/{tag}\n{commit}\trefs/tags/{tag}^{{}}\n")
}

/// A stale github install (installed commit differs from the newest release
/// tag's commit) reinstalls pinned to that tag, and the success line names
/// the tag and both commits. The numeric-component maximum is the picked tag:
/// `v0.15.10` outranks `v0.15.9`, which a string compare gets backwards. The
/// landed commit is the fresh registry probe's — it wins over the tag's.
#[cfg(unix)]
#[test]
fn plugin_heal_reinstalls_a_github_install_at_an_older_commit() {
    let home = crate::testutil::HomeSandbox::new();
    let before = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
    );
    let after = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"dddddddddddddddd"}}"#,
    );
    let shim = stateful_heal_shim(home.home());
    git_shim(home.home());
    let tags = format!(
        "{}{}",
        lightweight_tag("v0.15.9", "cccccccccccccccc"),
        annotated_tag(
            "v0.15.10",
            "feedfeedfeedfeedfeedfeedfeedfeed",
            "bbbbbbbbbbbbbbbb"
        ),
    );
    let _env = heal_env(&home, &shim, &before, &after, &tags, &[]);

    let line = plugin_heal_line()
        .expect("heal runs")
        .expect("update lands");
    assert!(
        line.contains("reinstalled the herdr plugin from uwuclxdy/clauth/herdr-plugin at v0.15.10"),
        "the line names the release the update landed at: {line}"
    );
    assert!(
        line.contains("aaaaaaa -> ddddddd"),
        "the line names the fresh probe's commit, which wins over the tag's: {line}"
    );

    let log = std::fs::read_to_string(home.home().join("heal.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin install uwuclxdy/clauth/herdr-plugin --ref v0.15.10 --yes",
        "the update is a reinstall pinned to the release tag, preview skipped"
    );
    let git_log = std::fs::read_to_string(home.home().join("git.log")).unwrap_or_default();
    assert_eq!(
        git_log.trim(),
        "ls-remote --tags https://github.com/uwuclxdy/clauth.git",
        "the probe reads the release tags"
    );
}

/// An installed commit equal to the newest release tag's peeled commit is
/// current: the remote probe runs, nothing installs. The peeled `^{}` sha is
/// the compare target — the tag object's sha never equals an install at the
/// tag, and comparing against it would reinstall every tick.
#[cfg(unix)]
#[test]
fn plugin_heal_skips_an_install_at_the_latest_release() {
    let home = crate::testutil::HomeSandbox::new();
    let entry = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"bbbbbbbbbbbbbbbb"}}"#,
    );
    let shim = stateful_heal_shim(home.home());
    git_shim(home.home());
    let tags = annotated_tag(
        "v0.15.1",
        "feedfeedfeedfeedfeedfeedfeedfeed",
        "bbbbbbbbbbbbbbbb",
    );
    let _env = heal_env(&home, &shim, &entry, &entry, &tags, &[]);

    assert!(
        plugin_heal_line().expect("heal runs").is_none(),
        "a current install is a no-op"
    );
    assert!(!home.home().join("heal.log").exists(), "nothing installed");
    assert!(
        home.home().join("git.log").exists(),
        "the probe ran: the no-op verdict came from the tag comparison"
    );
}

/// When the fresh registry probe after a reinstall carries no commit (an
/// older herdr's registration), the line falls back to the picked tag's
/// commit rather than drop the target half.
#[cfg(unix)]
#[test]
fn plugin_heal_reports_the_tag_commit_when_the_fresh_probe_has_no_commit() {
    let home = crate::testutil::HomeSandbox::new();
    let before = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
    );
    let after = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth"}}"#,
    );
    let shim = stateful_heal_shim(home.home());
    git_shim(home.home());
    let tags = lightweight_tag("v0.15.1", "cccccccccccccccc");
    let _env = heal_env(&home, &shim, &before, &after, &tags, &[]);

    let line = plugin_heal_line()
        .expect("heal runs")
        .expect("update lands");
    assert!(
        line.contains("aaaaaaa -> ccccccc"),
        "the fallback names the tag's commit: {line}"
    );
    assert!(
        line.contains("at v0.15.1"),
        "the line still names the tag: {line}"
    );
}

/// Every shape that carries no github commit is skipped before any network
/// call: no clauth entry, a linked checkout, a disabled entry, and a github
/// entry whose commit field is missing.
#[cfg(unix)]
#[test]
fn plugin_heal_skips_every_non_stale_shape() {
    let home = crate::testutil::HomeSandbox::new();
    let stale = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
    );
    let shim = stateful_heal_shim(home.home());
    git_shim(home.home());
    let _env = heal_env(&home, &shim, &stale, &stale, "", &[]);

    let cases = [
        (
            "no clauth entry",
            plugin_list_json(r#"{"plugin_id":"other"}"#),
        ),
        (
            "a linked checkout",
            plugin_list_json(r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"local"}}"#),
        ),
        (
            "a disabled entry",
            plugin_list_json(
                r#"{"enabled":false,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
            ),
        ),
        (
            "a github entry without a commit",
            plugin_list_json(r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github"}}"#),
        ),
        (
            "a fork's install",
            plugin_list_json(
                r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"someone","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
            ),
        ),
        (
            "a fork under a different repo name",
            plugin_list_json(
                r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth-plugins","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
            ),
        ),
    ];
    for (why, answer) in cases {
        let _answer = crate::testutil::EnvPin::new(
            &home,
            &[("ANSWER_BEFORE", Some(std::ffi::OsStr::new(&answer)))],
        );
        assert!(
            plugin_heal_line().expect("heal runs").is_none(),
            "case `{why}` must be a no-op"
        );
    }
    assert!(
        !home.home().join("heal.log").exists(),
        "none of the no-op cases installed anything"
    );
    assert!(
        !home.home().join("git.log").exists(),
        "none of the no-op cases probed the remote"
    );
}

/// A remote probe that fails (git exits nonzero) fails the heal, never skips:
/// a skip would leave a possibly-stale install silent.
#[cfg(unix)]
#[test]
fn plugin_heal_fails_loud_when_the_remote_probe_fails() {
    let home = crate::testutil::HomeSandbox::new();
    let entry = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
    );
    let shim = stateful_heal_shim(home.home());
    write_shim(home.home(), "git", "exit 1");
    let _env = heal_env(&home, &shim, &entry, &entry, "", &[]);

    let err = plugin_heal_line().expect_err("a broken remote probe must fail, not skip");
    assert!(
        format!("{err:#}").contains("ls-remote"),
        "the error names the failing probe: {err:#}"
    );
}

/// A remote with no conforming release tag is nothing to reinstall: the heal
/// is a no-op, never an unpinned HEAD install, and unparseable lines are
/// skipped rather than read as failure.
#[cfg(unix)]
#[test]
fn plugin_heal_skips_when_no_release_tag_exists() {
    let home = crate::testutil::HomeSandbox::new();
    let entry = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
    );
    let shim = stateful_heal_shim(home.home());
    git_shim(home.home());
    let _env = heal_env(&home, &shim, &entry, &entry, "", &[]);

    for tags in [
        "",
        "no commit here\n",
        "cccccccccccccccc\trefs/tags/not-a-release\n",
    ] {
        let _tags = crate::testutil::EnvPin::new(
            &home,
            &[("TAGS_OUTPUT", Some(std::ffi::OsStr::new(tags)))],
        );
        assert!(
            plugin_heal_line().expect("heal runs").is_none(),
            "no conforming tag in {tags:?} is a no-op, never an error"
        );
    }
    assert!(!home.home().join("heal.log").exists(), "nothing installed");
}

/// A failed install's error read: stdout first, stderr appended, so the
/// heal's failure line carries whatever herdr printed.
#[cfg(unix)]
#[test]
fn plugin_heal_fails_loud_when_the_install_fails() {
    let home = crate::testutil::HomeSandbox::new();
    let entry = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
    );
    let shim = write_shim(
        home.home(),
        "herdr",
        "if [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"list\" ]; then echo \"$ANSWER_BEFORE\"; exit 0; fi; echo \"$@\" >> \"$(dirname \"$0\")/heal.log\"; echo 'install broke'; echo 'more stderr' >&2; exit 1",
    );
    git_shim(home.home());
    let tags = lightweight_tag("v0.15.1", "bbbbbbbbbbbbbbbb");
    let _env = heal_env(&home, &shim, &entry, &entry, &tags, &[]);

    let err = plugin_heal_line().expect_err("a failed install must fail the heal");
    let shown = format!("{err:#}");
    assert!(
        shown.contains("install broke"),
        "the error carries stdout: {shown}"
    );
    assert!(
        shown.contains("more stderr"),
        "the error carries stderr: {shown}"
    );
    assert!(
        shown.contains("--ref v0.15.1"),
        "the failure names the pinned install: {shown}"
    );
    let log = std::fs::read_to_string(home.home().join("heal.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin install uwuclxdy/clauth/herdr-plugin --ref v0.15.1 --yes",
        "the failed install was pinned to the tag"
    );
}

/// The heal-level twin of the bound: a stalled install costs the caller the
/// timeout, never a hang — the in-flight claim must not sit on a stalled
/// fetch.
#[cfg(unix)]
#[test]
fn plugin_heal_bounds_a_stalled_install() {
    let home = crate::testutil::HomeSandbox::new();
    let entry = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
    );
    let shim = write_shim(
        home.home(),
        "herdr",
        "if [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"list\" ]; then echo \"$ANSWER_BEFORE\"; exit 0; fi; echo \"$@\" >> \"$(dirname \"$0\")/heal.log\"; exec sleep 10",
    );
    git_shim(home.home());
    let tags = lightweight_tag("v0.15.1", "bbbbbbbbbbbbbbbb");
    let _env = heal_env(&home, &shim, &entry, &entry, &tags, &[]);

    let start = std::time::Instant::now();
    let err = plugin_heal_line_with(std::time::Duration::from_secs(1))
        .expect_err("a stalled install must fail the heal, not hang");
    let shown = format!("{err:#}");
    assert!(
        shown.contains("timed out after 1s"),
        "the error names the bound: {shown}"
    );
    assert!(
        shown.contains("--ref v0.15.1"),
        "the timeout names the pinned install: {shown}"
    );
    let log = std::fs::read_to_string(home.home().join("heal.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin install uwuclxdy/clauth/herdr-plugin --ref v0.15.1 --yes",
        "the stalled install was pinned to the tag"
    );
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "the heal is bounded, not the shim's full sleep"
    );
}

/// `heal_detached` reinstalls once per throttle window: the first attempt
/// installs, a second spawns nothing.
#[cfg(unix)]
#[test]
fn heal_detached_reinstalls_once_and_throttles() {
    use crate::testutil::join_background_tasks;

    let home = crate::testutil::HomeSandbox::new();
    let before = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
    );
    let after = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"bbbbbbbbbbbbbbbb"}}"#,
    );
    let shim = stateful_heal_shim(home.home());
    git_shim(home.home());
    let tags = lightweight_tag("v0.15.1", "bbbbbbbbbbbbbbbb");
    let _env = heal_env(
        &home,
        &shim,
        &before,
        &after,
        &tags,
        &[("HERDR_SHIM_STATE", std::ffi::OsStr::new("1"))],
    );
    reset_heal_throttle_for_test();

    heal_detached(true);
    join_background_tasks();
    let log = std::fs::read_to_string(home.home().join("heal.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin install uwuclxdy/clauth/herdr-plugin --ref v0.15.1 --yes",
        "the first attempt installs"
    );

    // The floor is armed by the first attempt: a second spawns nothing.
    heal_detached(true);
    join_background_tasks();
    let log = std::fs::read_to_string(home.home().join("heal.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin install uwuclxdy/clauth/herdr-plugin --ref v0.15.1 --yes",
        "the floor refuses a second attempt"
    );
}

/// The opt-out gates the network update before the throttle claim.
#[cfg(unix)]
#[test]
fn heal_detached_respects_the_update_optout() {
    use crate::testutil::join_background_tasks;

    let home = crate::testutil::HomeSandbox::new();
    let entry = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
    );
    let shim = stateful_heal_shim(home.home());
    git_shim(home.home());
    let tags = lightweight_tag("v0.15.1", "bbbbbbbbbbbbbbbb");
    let _env = heal_env(
        &home,
        &shim,
        &entry,
        &entry,
        &tags,
        &[
            ("HERDR_SHIM_STATE", std::ffi::OsStr::new("1")),
            ("CLAUTH_NO_UPDATE", std::ffi::OsStr::new("1")),
        ],
    );
    reset_heal_throttle_for_test();

    heal_detached(true);
    join_background_tasks();
    assert!(
        !home.home().join("heal.log").exists(),
        "the opt-out gates the network update"
    );

    // The gate must run BEFORE the throttle claim: if the opted-out call had
    // claimed, the floor would refuse this second, un-gated call. It landing
    // proves the opted-out call never armed the floor.
    let _unset = crate::testutil::EnvPin::new(&home, &[("CLAUTH_NO_UPDATE", None)]);
    heal_detached(true);
    join_background_tasks();
    let log = std::fs::read_to_string(home.home().join("heal.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin install uwuclxdy/clauth/herdr-plugin --ref v0.15.1 --yes",
        "an un-gated call right after an opted-out one still installs"
    );
}

/// The saved `[update].auto_update` toggle gates the network update exactly
/// like the env opt-out: with the env unset, a saved off must suppress the
/// install AND leave the throttle unclaimed (the un-gated follow-up call
/// proves the floor was never armed). Red pre-change — the old gate read the
/// env alone, so this first call installs.
#[cfg(unix)]
#[test]
fn heal_detached_respects_the_saved_update_toggle() {
    use crate::testutil::join_background_tasks;

    let home = crate::testutil::HomeSandbox::new();
    let entry = plugin_list_json(
        r#"{"enabled":true,"plugin_id":"clauth","source":{"kind":"github","owner":"uwuclxdy","repo":"clauth","resolved_commit":"aaaaaaaaaaaaaaaa"}}"#,
    );
    let shim = stateful_heal_shim(home.home());
    git_shim(home.home());
    let tags = lightweight_tag("v0.15.1", "bbbbbbbbbbbbbbbb");
    let _env = heal_env(
        &home,
        &shim,
        &entry,
        &entry,
        &tags,
        &[("HERDR_SHIM_STATE", std::ffi::OsStr::new("1"))],
    );
    reset_heal_throttle_for_test();

    heal_detached(false);
    join_background_tasks();
    assert!(
        !home.home().join("heal.log").exists(),
        "the saved off gates the network update"
    );

    // The gate must run BEFORE the throttle claim: if the saved-off call had
    // claimed, the floor would refuse this second, un-gated call. It landing
    // proves the saved-off call never armed the floor.
    heal_detached(true);
    join_background_tasks();
    let log = std::fs::read_to_string(home.home().join("heal.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin install uwuclxdy/clauth/herdr-plugin --ref v0.15.1 --yes",
        "an un-gated call right after a saved-off one still installs"
    );
}

/// The fail-closed sentinel: `heal_detached` refuses to run when only
/// `HERDR_BIN_PATH` is pinned, because a herdr pane injects that with the
/// operator's real binary. The shim-state var is the sentinel a test fake sets.
#[cfg(unix)]
#[test]
#[should_panic(expected = "Stage a herdr shim beside a `HERDR_SHIM_STATE` pin")]
fn heal_detached_fails_closed_without_the_shim_sentinel() {
    let home = crate::testutil::HomeSandbox::new();
    reset_heal_throttle_for_test();
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            (
                "HERDR_BIN_PATH",
                Some(home.home().join("no-such-herdr").as_os_str()),
            ),
            ("HERDR_SHIM_STATE", None),
            ("CLAUTH_NO_UPDATE", None),
        ],
    );

    heal_detached(true);
}

/// `install`'s herdr shim: answers the plugin list with `$ANSWER` (a registry
/// with no clauth entry, so no local-link refusal fires) and records the
/// install argv.
#[cfg(unix)]
fn install_shim(dir: &Path) -> PathBuf {
    write_shim(
        dir,
        "herdr",
        "if [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"list\" ]; then echo \"$ANSWER\"; exit 0; fi; echo \"$@\" >> \"$(dirname \"$0\")/install.log\"; exit 0",
    )
}

/// The env the install tests share: the herdr shim, the git shim ahead of
/// `PATH`, the registry answer, and the `ls-remote --tags` body.
#[cfg(unix)]
fn install_env<'a>(
    home: &'a crate::testutil::HomeSandbox,
    herdr_shim: &Path,
    answer: &str,
    tags: &str,
) -> crate::testutil::EnvPin<'a> {
    let path = format!(
        "{}:{}",
        home.home().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    crate::testutil::EnvPin::new(
        home,
        &[
            ("HERDR_BIN_PATH", Some(herdr_shim.as_os_str())),
            ("ANSWER", Some(std::ffi::OsStr::new(answer))),
            ("TAGS_OUTPUT", Some(std::ffi::OsStr::new(tags))),
            ("PATH", Some(std::ffi::OsStr::new(&path))),
        ],
    )
}

/// `install` resolves the newest release tag and pins the install to it: the
/// recorded argv carries `--ref <tag>`, and the printed line names the tag.
#[cfg(unix)]
#[test]
fn install_pins_the_latest_release_tag() {
    let home = crate::testutil::HomeSandbox::new();
    let shim = install_shim(home.home());
    git_shim(home.home());
    let tags = annotated_tag(
        "v0.15.1",
        "feedfeedfeedfeedfeedfeedfeedfeed",
        "bbbbbbbbbbbbbbbb",
    );
    let answer = plugin_list_json(r#"{"plugin_id":"other"}"#);
    let _env = install_env(&home, &shim, &answer, &tags);
    let capture = InstallLines::new();
    let _capture = capture.capture_here();

    install(None, true, true, false).expect("install runs");
    let log = std::fs::read_to_string(home.home().join("install.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin install uwuclxdy/clauth/herdr-plugin --ref v0.15.1 --yes",
        "the install is pinned to the release tag"
    );
    let git_log = std::fs::read_to_string(home.home().join("git.log")).unwrap_or_default();
    assert_eq!(
        git_log.trim(),
        "ls-remote --tags https://github.com/uwuclxdy/clauth.git",
        "the probe reads the release tags"
    );
    let printed = capture.snapshot();
    assert_eq!(
        printed,
        ["clauth: installing uwuclxdy/clauth/herdr-plugin at v0.15.1 into herdr"],
        "the printed line names the tag the argv pins"
    );
}

/// A failed release probe never fails the install: it prints the one-line
/// note and proceeds unpinned.
#[cfg(unix)]
#[test]
fn install_proceeds_unpinned_when_the_release_probe_fails() {
    let home = crate::testutil::HomeSandbox::new();
    let shim = install_shim(home.home());
    write_shim(home.home(), "git", "exit 1");
    let answer = plugin_list_json(r#"{"plugin_id":"other"}"#);
    let _env = install_env(&home, &shim, &answer, "");
    let capture = InstallLines::new();
    let _capture = capture.capture_here();

    install(None, true, true, false).expect("the probe failure never fails the install");
    let log = std::fs::read_to_string(home.home().join("install.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin install uwuclxdy/clauth/herdr-plugin --yes",
        "the fallback install is unpinned"
    );
    let printed = capture.snapshot();
    assert_eq!(
        printed.len(),
        2,
        "the note and the line both printed: {printed:?}"
    );
    assert!(
        printed[0].contains("could not resolve the latest release ("),
        "the note names the probe failure: {printed:?}"
    );
    assert!(
        printed[0].contains("installing uwuclxdy/clauth/herdr-plugin unpinned"),
        "the note names the fallback: {printed:?}"
    );
    assert_eq!(
        printed[1], "clauth: installing uwuclxdy/clauth/herdr-plugin into herdr",
        "the unpinned line follows the note: {printed:?}"
    );
}

/// A remote with no conforming release tag installs unpinned, silently.
#[cfg(unix)]
#[test]
fn install_proceeds_unpinned_when_no_release_tag_exists() {
    let home = crate::testutil::HomeSandbox::new();
    let shim = install_shim(home.home());
    git_shim(home.home());
    let answer = plugin_list_json(r#"{"plugin_id":"other"}"#);
    let _env = install_env(&home, &shim, &answer, "no commit here\n");
    let capture = InstallLines::new();
    let _capture = capture.capture_here();

    install(None, true, true, false).expect("install runs");
    let log = std::fs::read_to_string(home.home().join("install.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin install uwuclxdy/clauth/herdr-plugin --yes",
        "an install with no release tag is unpinned"
    );
    assert_eq!(
        capture.snapshot(),
        ["clauth: installing uwuclxdy/clauth/herdr-plugin into herdr"],
        "no tag prints the unpinned line, and no note"
    );
}

/// The order behind one confirm: the config write lands BEFORE the unlink, so
/// a failing unlink leaves a consistent state (no plugin, no binding) and the
/// error names the manual command. The shim fails `plugin uninstall` loudly;
/// the config must already be stripped by then.
#[cfg(unix)]
#[test]
fn uninstall_writes_the_clean_config_before_the_unlink() {
    let home = crate::testutil::HomeSandbox::new();
    let path = home.home().join("config.toml");
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    std::fs::write(&path, &wired).expect("fixture written");

    let shim = write_shim(
        home.home(),
        "herdr",
        "if [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"uninstall\" ]; then echo \"$@\" >> \"$(dirname \"$0\")/uninstall.log\"; echo boom >&2; exit 1; fi; exit 0",
    );
    let _env = crate::testutil::EnvPin::new(
        &home,
        &[
            (
                "HERDR_BIN_PATH",
                Some(std::ffi::OsStr::new(shim.to_str().expect("utf8 path"))),
            ),
            ("HERDR_CONFIG_PATH", Some(path.as_os_str())),
        ],
    );

    let err = uninstall(false, true).expect_err("a failing unlink fails the run");
    let shown = format!("{err:#}");
    assert!(
        shown.contains("boom"),
        "the unlink failure surfaces: {shown}"
    );
    assert!(
        shown.contains("the config was already cleaned"),
        "the error names the residual: {shown}"
    );
    assert!(
        shown.contains("plugin uninstall clauth"),
        "the error names the manual finish: {shown}"
    );
    let text = std::fs::read_to_string(&path).expect("config reads");
    assert!(
        !text.contains("# clauth herdr plugin"),
        "the config was already cleaned when the unlink failed: {text}"
    );
    let log = std::fs::read_to_string(home.home().join("uninstall.log")).unwrap_or_default();
    assert_eq!(
        log.trim(),
        "plugin uninstall clauth",
        "the unlink ran after the config write: {log}"
    );
}

#[test]
fn version_from_parses_the_real_line() {
    assert_eq!(version_from("herdr 0.8.0"), Some("0.8.0".to_string()));
    assert_eq!(version_from("herdr 0.8.0\n"), Some("0.8.0".to_string()));
    assert_eq!(version_from("herdr"), None);
    assert_eq!(version_from("0.8.0"), None);
    assert_eq!(version_from(""), None);
}

#[test]
fn config_status_reads_binding_and_sidebar() {
    let empty = config_status("");
    assert!(empty.parsed);
    assert_eq!(empty.bound_key, None);
    assert_eq!(empty.sidebar, SidebarState::Absent);

    let bound_other_key = config_status(concat!(
        "[[keys.command]]\n",
        "key = \"ctrl+alt+c\"\n",
        "type = \"plugin_action\"\n",
        "command = \"clauth.open\"\n",
    ));
    assert_eq!(bound_other_key.bound_key.as_deref(), Some("ctrl+alt+c"));
    assert_eq!(bound_other_key.sidebar, SidebarState::Absent);

    let templated = config_status(concat!(
        "[ui.sidebar.agents.rows_by_agent]\n",
        r#"claude = [["agent", "$clauth"]]"#,
        "\n",
    ));
    assert_eq!(templated.sidebar, SidebarState::Templated);

    let other_claude = config_status(concat!(
        "[ui.sidebar.agents.rows_by_agent]\n",
        r#"claude = [["agent"]]"#,
        "\n",
    ));
    assert_eq!(other_claude.sidebar, SidebarState::OtherClaudeRow);

    let other_agents = config_status(concat!(
        "[ui.sidebar.agents.rows_by_agent]\n",
        r#"codex = [["agent"]]"#,
        "\n",
    ));
    assert_eq!(other_agents.sidebar, SidebarState::OtherAgentsOnly);

    let broken = config_status("not toml");
    assert!(!broken.parsed);
    assert_eq!(broken.bound_key, None);
    assert_eq!(broken.sidebar, SidebarState::Absent);
}

#[test]
fn plan_config_and_config_status_agree() {
    let configs: &[&str] = &[
        "",
        "[[keys.command]]\nkey = \"prefix+z\"\ntype = \"shell\"\ncommand = \"ls\"\n",
        "[[keys.command]]\nkey = \"ctrl+alt+c\"\ntype = \"plugin_action\"\ncommand = \"clauth.open\"\n",
        "[ui.sidebar.agents.rows_by_agent]\nclaude = [[\"agent\", \"$clauth\"]]\n",
        "[ui.sidebar.agents.rows_by_agent]\nclaude = [[\"agent\"]]\n",
        "[ui.sidebar.agents.rows_by_agent]\ncodex = [[\"agent\"]]\n",
        "[ui.sidebar.agents]\nrow_gap = 1\n",
    ];
    for existing in configs {
        let status = config_status(existing);
        let plan = plan_config(existing, "prefix+a", false).expect("plan");
        assert_eq!(
            status.bound_key.is_some(),
            plan.notes.iter().any(|n| n.contains("already bound")),
            "binding verdicts drifted for {existing:?}"
        );
        assert_eq!(
            status.sidebar == SidebarState::Templated,
            plan.notes.iter().any(|n| n.contains("already renders")),
            "templated verdicts drifted for {existing:?}"
        );
        assert_eq!(
            status.sidebar == SidebarState::OtherClaudeRow,
            plan.notes
                .iter()
                .any(|n| n.contains("already sets a claude row")),
            "other-claude verdicts drifted for {existing:?}"
        );
        assert_eq!(
            status.sidebar == SidebarState::OtherAgentsOnly,
            plan.notes.iter().any(|n| n.contains("covers other agents")),
            "other-agents verdicts drifted for {existing:?}"
        );
    }
}

#[test]
fn a_marker_as_the_last_line_drops_alone() {
    let existing = "# my config\n[ui]\naccent = \"cyan\"\n# clauth herdr plugin";
    assert_eq!(
        without_marked_blocks(existing),
        "# my config\n[ui]\naccent = \"cyan\"\n"
    );
}

#[test]
fn a_marker_before_user_content_keeps_the_content() {
    let existing = "[misc]\n# clauth herdr plugin\n\nsomething = \"user value\"\n";
    assert_eq!(
        without_marked_blocks(existing),
        "[misc]\n\nsomething = \"user value\"\n"
    );
}

#[test]
fn bound_key_reads_the_open_binding_not_the_first_entry() {
    let doc: toml::Value = toml::from_str(concat!(
        "[[keys.command]]\n",
        "key = \"prefix+z\"\n",
        "type = \"shell\"\n",
        "command = \"ls\"\n",
        "\n",
        "[[keys.command]]\n",
        "key = \"prefix+a\"\n",
        "type = \"plugin_action\"\n",
        "command = \"clauth.open\"\n",
    ))
    .expect("parses");
    assert_eq!(bound_key(&doc).as_deref(), Some("prefix+a"));
}

#[test]
fn a_registry_entry_without_enabled_reads_as_enabled() {
    let entry = registry_entry_from(&plugin_list_json(
        r#"{"plugin_id":"clauth","version":"0.1.0"}"#,
    ))
    .expect("entry");
    assert!(entry.enabled);
}

#[test]
fn registry_warnings_skip_non_strings_without_panicking() {
    let entry = registry_entry_from(&plugin_list_json(
        r#"{"plugin_id":"clauth","warnings":["a",1,"b"]}"#,
    ))
    .expect("entry");
    assert_eq!(entry.warnings, vec!["a".to_string(), "b".to_string()]);
}

#[test]
fn version_from_stops_at_the_first_token() {
    assert_eq!(
        version_from("herdr 0.8.0 (abcdef)"),
        Some("0.8.0".to_string())
    );
}

#[test]
fn read_config_treats_absent_as_empty_and_fails_on_non_utf8() {
    let sandbox = crate::testutil::HomeSandbox::new();

    let absent = sandbox.home().join("no-such.toml");
    assert_eq!(read_config(&absent).expect("absent reads empty"), "");

    let garbage = sandbox.home().join("garbage.toml");
    std::fs::write(&garbage, [0xFF, 0xFE, 0x00, 0x00]).expect("write non-utf-8");
    let err = read_config(&garbage).expect_err("non-utf-8 fails, not empty");
    assert!(
        format!("{err:#}").contains("garbage.toml"),
        "names the path: {err:#}"
    );
}

// ── delegate_row_text knob: the row content + the install/heal resync ─────

/// The knob's only effect on the plan: off writes today's row byte for byte,
/// on appends the delegate token to the agent group and nothing else.
#[test]
fn the_delegate_token_rides_the_row_only_when_the_knob_is_on() {
    let off = appended("", "prefix+a", false);
    assert!(
        off.contains(r#"["agent", "$clauth"]"#),
        "the knob off writes today's row exactly: {off}"
    );
    assert!(
        !off.contains("$clauth_delegate"),
        "the delegate token must stay out of the off row: {off}"
    );

    let on = appended("", "prefix+a", true);
    assert!(
        on.contains(r#"["agent", "$clauth", "$clauth_delegate"]"#),
        "the knob on appends the delegate token to the agent group: {on}"
    );
    // The row is otherwise identical.
    let off_row = off.split("rows_by_agent]\n").nth(1).expect("row");
    let on_row = on.split("rows_by_agent]\n").nth(1).expect("row");
    assert_eq!(
        on_row.replace(
            r#"["agent", "$clauth", "$clauth_delegate"]"#,
            r#"["agent", "$clauth"]"#
        ),
        off_row,
        "the on row differs only in the agent group"
    );
}

/// The resync `install`/`heal` run, through the seam they both write through:
/// strip clauth's blocks, plan on the base, append. A knob toggle must
/// rewrite exactly the blocks clauth wrote — the old row goes, the new one
/// lands, nothing user-owned moves — and the toggle back restores the
/// original byte for byte.
#[test]
fn a_knob_toggle_rewrites_exactly_the_marked_blocks() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    // First run, knob off — today's row.
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);

    // The resync a toggle run makes, with the knob on.
    let (text, plan, _) = resync_text(&wired, "prefix+a", true).expect("resync");
    assert!(
        plan.notes.is_empty(),
        "the base the strip left carries nothing hand-owned to report on"
    );
    toml::from_str::<toml::Value>(&text).expect("the rewritten config parses");
    assert!(
        text.starts_with(orig),
        "the user's own content is untouched"
    );
    assert_eq!(
        text.matches("$clauth_delegate").count(),
        1,
        "exactly one delegate token, the new row's: {text}"
    );
    assert_eq!(
        text.matches("rows_by_agent").count(),
        1,
        "the old row was stripped, not duplicated: {text}"
    );
    assert_eq!(
        text.matches("[[keys.command]]").count(),
        1,
        "one binding block survives the strip-and-replan"
    );

    // And the toggle back restores today's row byte for byte.
    let (back, _, _) = resync_text(&text, "prefix+a", false).expect("resync back");
    assert_eq!(back, wired, "off -> on -> off round-trips byte for byte");
}

/// A user key glued directly onto the last line install wrote (no blank
/// separator, valid TOML in the same table) is not part of any block clauth
/// wrote: the strip must end the block before it, so the resync write cannot
/// eat the line.
#[test]
fn a_user_key_glued_to_a_marked_block_survives_the_resync() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    let glued = format!("{wired}row_gap = 1\n");
    toml::from_str::<toml::Value>(&glued).expect("the glued line is valid TOML");
    let (text, _, _) = resync_text(&glued, "prefix+a", false).expect("resync");
    toml::from_str::<toml::Value>(&text).expect("the rewritten config parses");
    assert!(
        text.contains("row_gap = 1"),
        "the user's glued line survives the resync write: {text}"
    );
    assert_eq!(
        text.matches("[[keys.command]]").count(),
        1,
        "the binding block stays in place exactly once: {text}"
    );
}

/// A user line INTERRUPTING clauth's block (a comment or key between the
/// block's own lines) makes the whole block user-owned: the strip must keep
/// the header and every line, or the resync write strands the tail lines
/// under a table whose header was consumed.
#[test]
fn a_user_line_inside_a_marked_block_keeps_the_whole_block() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    // Interrupt the keys block: a comment between key and type.
    let interrupted = wired.replace(
        "key = \"prefix+a\"\ntype = \"plugin_action\"",
        "key = \"prefix+a\"\n# pinned by hand\ntype = \"plugin_action\"",
    );
    let (text, _, _) = resync_text(&interrupted, "prefix+a", false).expect("resync");
    toml::from_str::<toml::Value>(&text).expect("the rewritten config parses");
    // The discriminator that matters: the whole interrupted block survives
    // under its own header. A strip that removes the header while keeping the
    // tail strands `type`/`command`/`description` under `[ui]` — this
    // sequence check catches that, a parse check alone does not.
    assert!(
        text.contains(
            "[[keys.command]]\nkey = \"prefix+a\"\n# pinned by hand\ntype = \"plugin_action\""
        ),
        "the interrupted block stays intact under its header: {text}"
    );
    assert_eq!(
        text.matches("[[keys.command]]").count(),
        1,
        "the interrupted block is not duplicated: {text}"
    );
}

// ── edited marked blocks: the strip keeps what clauth did not write ────────

/// The todo's repro: a user who trims the claude row (drops the `tab` group)
/// owns that row now. The strip must compare the block against every block
/// clauth writes — both knob variants — and keep a mismatch whole, so the
/// resync reconstructs the file byte for byte and the plan reports the row
/// through the hand-owned note instead of silently rewriting it. The toggle
/// direction holds too: an edited row matches neither variant, so a knob
/// change leaves it alone just the same.
#[test]
fn an_edited_sidebar_row_survives_the_resync_byte_for_byte() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    let edited = wired.replace(
        r#"claude = [["state_icon", "workspace", "tab"], ["terminal_title_stripped"], ["agent", "$clauth"]]"#,
        r#"claude = [["state_icon", "workspace"], ["agent", "$clauth"]]"#,
    );
    assert_ne!(edited, wired, "the fixture edit landed");
    for delegate_row_text in [false, true] {
        let (text, plan, removed, noop) =
            install_resync(&edited, "prefix+a", delegate_row_text).expect("resync");
        assert!(
            !removed.iter().any(|line| line.starts_with("claude = ")),
            "the edited row is not in the removal diff: {removed:?}"
        );
        assert_eq!(
            text, edited,
            "the edited row survives a resync byte for byte (knob {delegate_row_text})"
        );
        assert!(
            noop,
            "an edited row is left alone, so the heal write is skipped (knob {delegate_row_text})"
        );
        assert!(
            plan.notes.iter().any(|n| n.contains("already renders")),
            "the row still renders the token, so the hand-owned note fires (knob {delegate_row_text}): {:?}",
            plan.notes
        );
    }
}

/// A binding block edited without touching the command it binds (a
/// description, say) is the user's now: the strip keeps the block, the plan
/// sees `clauth.open` still bound and reports it, and the resync
/// reconstructs the file byte for byte.
#[test]
fn an_edited_binding_block_survives_the_resync_byte_for_byte() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    let edited = wired.replace(
        r#"description = "clauth accounts""#,
        r#"description = "opener""#,
    );
    assert_ne!(edited, wired, "the fixture edit landed");
    let (text, plan, removed, noop) = install_resync(&edited, "prefix+a", false).expect("resync");
    assert!(
        !removed.iter().any(|line| line.starts_with("command = ")),
        "the edited binding is not in the removal diff: {removed:?}"
    );
    assert_eq!(text, edited, "the edited binding survives byte for byte");
    assert!(
        noop,
        "an edited binding is left alone, so the heal write is skipped"
    );
    assert!(
        plan.notes.iter().any(|n| n.contains("already bound")),
        "`clauth.open` is still bound, so the hand-owned note fires: {:?}",
        plan.notes
    );
}

/// An edit that moves the command off `clauth.open` (say `clauth.open
/// --now`) keeps the whole block too, and `bound_key` matches the exact
/// command, so `clauth.open` now reads as unbound: no already-bound note
/// fires, and clauth appends its own binding beside the user's.
#[test]
fn a_binding_edited_off_clauth_open_keeps_the_edit_and_rewires_clauths_own() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    let edited = wired.replace(
        r#"command = "clauth.open""#,
        r#"command = "clauth.open --now""#,
    );
    assert_ne!(edited, wired, "the fixture edit landed");
    let (text, plan, removed, noop) = install_resync(&edited, "prefix+a", false).expect("resync");
    assert!(
        !removed.iter().any(|line| line.starts_with("command = ")),
        "the edited binding is not in the removal diff: {removed:?}"
    );
    assert!(
        text.contains(r#"command = "clauth.open --now""#),
        "the user's command edit survives: {text}"
    );
    assert!(
        text.contains(r#"command = "clauth.open""#),
        "`clauth.open` reads as unbound, so clauth wires its own binding"
    );
    assert_eq!(
        text.matches("[[keys.command]]").count(),
        2,
        "the edited binding and clauth's own both stand: {text}"
    );
    assert!(
        plan.notes.iter().all(|n| !n.contains("already bound")),
        "no already-bound note: the edited command no longer binds `clauth.open`: {:?}",
        plan.notes
    );
    assert!(!noop, "clauth's own binding is added, so the write fires");
}

/// `uninstall` strips with no key in hand, and it must keep the user's edits
/// just the same: an edited sidebar block is absent from the removal diff,
/// while an untouched binding block still comes out.
#[test]
fn an_edited_block_is_absent_from_uninstalls_removal_diff() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    let edited = wired.replace(
        r#"claude = [["state_icon", "workspace", "tab"], ["terminal_title_stripped"], ["agent", "$clauth"]]"#,
        r#"claude = [["state_icon", "workspace"], ["agent", "$clauth"]]"#,
    );
    assert_ne!(edited, wired, "the fixture edit landed");
    let (text, removed, kept_after_stripped) = strip_marked_blocks(&edited);
    assert!(
        kept_after_stripped,
        "the strip reports a kept block following a stripped one"
    );
    assert!(
        removed
            .iter()
            .any(|line| line.starts_with("[[keys.command]]")),
        "the untouched binding block still comes out: {removed:?}"
    );
    assert!(
        !removed.iter().any(|line| line.starts_with("claude = ")),
        "the edited sidebar block is not in the removal diff: {removed:?}"
    );
    assert!(
        text.contains(r#"claude = [["state_icon", "workspace"], ["agent", "$clauth"]]"#),
        "the edited row survives the uninstall strip: {text}"
    );
}

/// A config installed under a custom key: the TUI heal always plans with
/// the default key, and it must still land a knob toggle while keeping the
/// key the user installed under. Drives the real `heal` (a shim herdr
/// accepts the validated write), since the key re-use lives in `heal` itself.
#[cfg(unix)]
#[test]
fn a_heal_keeps_a_custom_key_binding_and_still_toggles_the_row() {
    let home = crate::testutil::HomeSandbox::new();
    let herdr = write_shim(home.home(), "herdr", "exit 0");
    let path = home.home().join("config.toml");
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "ctrl+alt+x", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    std::fs::write(&path, &wired).expect("fixture written");
    let notes = heal(&path, DEFAULT_KEY, herdr.to_str().expect("path"), true).expect("heal");
    assert!(
        notes.is_empty(),
        "nothing hand-owned in the fixture: {notes:?}"
    );
    let text = std::fs::read_to_string(&path).expect("read back");
    assert!(
        text.contains(r#"key = "ctrl+alt+x""#),
        "the heal keeps the installed key: {text}"
    );
    assert!(
        !text.contains(r#"key = "prefix+a""#),
        "the heal does not re-key the binding: {text}"
    );
    assert!(
        text.contains("$clauth_delegate"),
        "the knob toggle still lands: {text}"
    );
}

/// `install --key <new>` over a config wired under another key re-binds:
/// the binding comparison runs modulo the key, so the strip takes the old
/// block and the plan re-adds it under the key just passed.
#[test]
fn an_install_with_a_new_key_rebinds_a_wired_config() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "ctrl+alt+x", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    let (text, plan, _, _) = install_resync(&wired, "prefix+z", false).expect("resync");
    assert!(
        plan.notes.is_empty(),
        "no hand-owned pieces: {:?}",
        plan.notes
    );
    assert!(
        text.contains(r#"key = "prefix+z""#),
        "the new key lands: {text}"
    );
    assert!(
        !text.contains(r#"key = "ctrl+alt+x""#),
        "the old key goes: {text}"
    );
    assert_eq!(
        text.matches("[[keys.command]]").count(),
        1,
        "one binding, rebound: {text}"
    );
}

/// An edited binding is kept but does not freeze the untouched blocks after
/// it: the plan appends at the end, and re-appending the stripped sidebar
/// block lands it in its original slot (binding first, sidebar last). The
/// knob toggle must still rewrite the sidebar row.
#[test]
fn an_edited_binding_does_not_freeze_the_sidebar_toggle() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    let edited = wired.replace(
        r#"description = "clauth accounts""#,
        r#"description = "opener""#,
    );
    assert_ne!(edited, wired, "the fixture edit landed");
    let (text, plan, _, _) = install_resync(&edited, "prefix+a", true).expect("resync");
    assert!(
        text.contains(r#"description = "opener""#),
        "the edited binding survives: {text}"
    );
    assert!(
        text.contains("$clauth_delegate"),
        "the sidebar toggle still lands beside the kept binding: {text}"
    );
    assert_eq!(
        text.matches("[[keys.command]]").count(),
        1,
        "the kept binding is not duplicated: {text}"
    );
    assert!(
        plan.notes.iter().any(|n| n.contains("already bound")),
        "the kept binding keeps its already-bound note: {:?}",
        plan.notes
    );
}

/// `install`'s no-op branch: the verdict skips the write only when the resync
/// reconstructs the file byte for byte. Pinned both ways, since the branch
/// lives where a TTY and herdr's installer keep tests out.
#[test]
fn the_noop_verdict_holds_both_ways() {
    let orig = "# my config\n[ui]\naccent = \"cyan\"\n";
    let plan = plan_config(orig, "prefix+a", false).expect("plan");
    let wired = with_append(orig, &plan.append);
    let (_, _, _, noop) = install_resync(&wired, "prefix+a", false).expect("resync");
    assert!(noop, "an unchanged knob is a no-op");

    // The toggle direction: the write must fire, or the old row survives.
    let (_, _, _, noop) = install_resync(&wired, "prefix+a", true).expect("resync");
    assert!(!noop, "a knob toggle is never a no-op");
}

/// Runs `sed -n <program>` over `input` and returns its stdout. The fit
/// branch's parse runs through the installed sed, so the fixture pins the
/// pattern against real sed semantics rather than a rust re-implementation.
#[cfg(unix)]
fn sed_pipe(input: &str, program: &str) -> String {
    use std::io::Write as _;
    let mut child = std::process::Command::new("sed")
        .args(["-n", program])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("sed spawns");
    child
        .stdin
        .take()
        .expect("stdin piped")
        .write_all(input.as_bytes())
        .expect("snapshot written");
    let out = child.wait_with_output().expect("sed runs");
    assert!(out.status.success(), "sed exited non-zero");
    String::from_utf8(out.stdout).expect("utf8")
}

/// Writes an executable shim named `name` under `dir`, the same shape the
/// report tests use: a probe against a slow herdr must hit the timeout arm.
#[cfg(unix)]
/// The probe bound: a herdr that never answers costs the caller the timeout,
/// never a hang. A 10 s sleep shim must resolve as no version inside roughly
/// the 2 s bound.
#[cfg(unix)]
#[test]
fn a_hung_herdr_bounds_the_probe_at_the_timeout() {
    let home = crate::testutil::HomeSandbox::new();
    let shim = write_shim(home.home(), "slow-herdr", "exec sleep 10");
    let start = std::time::Instant::now();
    let version = version_command(shim.to_str().expect("utf8 path"));
    assert!(version.is_none(), "a hung herdr resolves as no version");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "the probe is bounded, not the shim's full sleep"
    );
}

/// A failing `api snapshot` must not abort the open under `set -e`: the
/// snapshot's failure falls through to the plain call, and the shim's log
/// proves the open attempt ran (the abort path exits before any attempt).
#[cfg(unix)]
#[test]
fn a_failing_snapshot_still_attempts_the_open() {
    let home = crate::testutil::HomeSandbox::new();
    let herdr_shim = write_shim(
        home.home(),
        "herdr",
        "echo \"$@\" >> \"$(dirname \"$0\")/open.log\"; exit 1",
    );
    write_shim(home.home(), "clauth", "echo fit");
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/herdr-plugin/open-pane.sh");
    let out = std::process::Command::new("sh")
        .arg(path)
        .arg("tui")
        .env("HERDR_BIN_PATH", &herdr_shim)
        .env("HERDR_PLUGIN_ID", "clauth")
        .env(
            "PATH",
            format!(
                "{}:{}",
                home.home().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("script runs");
    assert_eq!(
        out.status.code(),
        Some(1),
        "the open fails with the shim's exit, not the snapshot's abort"
    );
    let log = std::fs::read_to_string(home.home().join("open.log")).unwrap_or_default();
    assert!(
        log.contains("--entrypoint tui"),
        "the open attempt ran after the failed snapshot: {log}"
    );
}

/// The fit branch's snapshot parse, pinned against the REAL 0.8.2 shape
/// (captured 2026-08-26): layout rows put `pane_id` right before `rect` and
/// spell the rect `{"height":H,"width":W,...}`; pane records carry no rect at
/// all, and they serialize AFTER the layouts, so the width pattern has to
/// backtrack past the pane record to the layout row. The two sed programs are
/// extracted from `open-pane.sh`'s source, so the pin reds when the script's
/// pattern drifts from the shape instead of leaving a second spelling that
/// can disagree with the script.
#[cfg(unix)]
#[test]
fn the_fit_sed_reads_the_real_snapshot_shape() {
    let script = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/herdr-plugin/open-pane.sh"
    ))
    .expect("open-pane.sh reads");

    // The focused-id line: a single-quoted program, verbatim between the
    // quotes.
    let focused_line = script
        .lines()
        .find(|l| l.contains("focused_pane_id") && l.contains("sed -n"))
        .expect("the focused-id sed line exists");
    let focused_prog = focused_line
        .split_once("sed -n '")
        .expect("single-quoted program")
        .1
        .split('\'')
        .next()
        .expect("closing quote");
    // The width line: a double-quoted program interpolating $focused, so the
    // extracted span gets the shell's double-quote processing (`\"` -> `"`)
    // and the id substituted, exactly as the script would run it.
    let width_line = script
        .lines()
        .find(|l| l.contains(r#"pane_id\":\"$focused"#))
        .expect("the width sed line exists");
    let width_span = width_line
        .split_once("sed -n \"")
        .expect("double-quoted program")
        .1
        .rsplit_once('"')
        .expect("closing quote")
        .0;

    let snap = concat!(
        r#"{"focused_pane_id":"wP:p68","layouts":[{"focused":true,"pane_id":"wP:p68","#,
        r#""rect":{"height":57,"width":206,"x":31,"y":1}}],"panes":[{"focused":true,"#,
        r#""foreground_cwd":"/x","pane_id":"wP:p68","revision":8}]}"#,
    );
    let focused = sed_pipe(snap, focused_prog);
    assert_eq!(focused.trim(), "wP:p68", "the focused id resolves");

    let width_prog = width_span
        .replace("\\\"", "\"")
        .replace("$focused", focused.trim());
    let width = sed_pipe(snap, &width_prog);
    assert_eq!(
        width.trim(),
        "206",
        "the width comes from the focused pane's layout row, not the pane record"
    );
}

/// Runs the real `herdr-plugin/open-pane.sh` with `herdr_body` as the herdr
/// shim (every call logs its argv as one line of `open.log`), the `clauth`
/// shim answering `knob` for `herdr config get popup_width`, and returns
/// (exit code, log).
#[cfg(unix)]
fn run_open_pane(home: &Path, herdr_body: &str, knob: &str) -> (Option<i32>, String) {
    let herdr_shim = write_shim(home, "herdr", herdr_body);
    write_shim(home, "clauth", &format!("echo {knob}"));
    let out = std::process::Command::new("sh")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/herdr-plugin/open-pane.sh"
        ))
        .arg("tui")
        .env("HERDR_BIN_PATH", &herdr_shim)
        .env("HERDR_PLUGIN_ID", "clauth")
        .env(
            "PATH",
            format!(
                "{}:{}",
                home.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("script runs");
    let log = std::fs::read_to_string(home.join("open.log")).unwrap_or_default();
    (out.status.code(), log)
}

/// The `split-right` knob opens a real pane right of the focused one: the
/// open argv carries the placement/direction pair and no sizing flags, a
/// failed open is a failure (no plain-pair retry — that would open the
/// entrypoint's manifest placement, a popup, silently degrading the
/// requested split), and the split arm never reads the snapshot.
#[cfg(unix)]
#[test]
fn the_split_right_knob_opens_a_split_without_sizing_flags_or_a_plain_retry() {
    let home = crate::testutil::HomeSandbox::new();
    let (code, log) = run_open_pane(
        home.home(),
        "echo \"$@\" >> \"$(dirname \"$0\")/open.log\"; exit 1",
        "split-right",
    );
    assert_eq!(
        code,
        Some(1),
        "the shim's failure reaches the script's exit"
    );
    assert_eq!(
        log.matches("plugin pane open").count(),
        1,
        "a split arm never retries the plain pair: {log}"
    );
    assert!(
        !log.contains("api snapshot"),
        "a split arm skips the snapshot read: {log}"
    );
    let open_line = log
        .lines()
        .find(|l| l.contains("plugin pane open"))
        .expect("the open attempt ran: {log}");
    assert!(
        open_line.contains("--placement split --direction right"),
        "the split-right argv: {open_line}"
    );
    for sizing in ["--width", "--height", "--target-pane"] {
        assert!(
            !open_line.contains(sizing),
            "splits size by the pane grid, no {sizing}: {open_line}"
        );
    }
}

/// A split open has no singleton: "popup already open" is a popup-only
/// answer, so a split arm must not take it as success (the popup arms do —
/// the sibling test pins that half).
#[cfg(unix)]
#[test]
fn a_split_open_does_not_take_popup_already_open_as_success() {
    let home = crate::testutil::HomeSandbox::new();
    let (code, log) = run_open_pane(
        home.home(),
        "echo \"$@\" >> \"$(dirname \"$0\")/open.log\"; echo 'popup already open' >&2; exit 1",
        "split-right",
    );
    assert_eq!(
        code,
        Some(1),
        "the split arm does not swallow the popup answer"
    );
    assert_eq!(
        log.matches("plugin pane open").count(),
        1,
        "and it still never retries the plain pair: {log}"
    );
}

/// The popup arms keep the singleton dance: "popup already open" is the same
/// key pressed twice, exit 0.
#[cfg(unix)]
#[test]
fn a_popup_arm_takes_popup_already_open_as_success() {
    let home = crate::testutil::HomeSandbox::new();
    let (code, log) = run_open_pane(
        home.home(),
        "echo \"$@\" >> \"$(dirname \"$0\")/open.log\"; echo 'popup already open' >&2; exit 1",
        "half",
    );
    assert_eq!(
        code,
        Some(0),
        "the singleton answer is success for a popup arm"
    );
    assert!(
        log.contains("--entrypoint tui"),
        "the open attempt ran: {log}"
    );
}

/// The popup arms keep the old-herdr retry: a herdr refusing the sizing
/// flags gets the plain pair as a second attempt — still a popup, the
/// entrypoint's manifest placement — and its success decides the exit.
#[cfg(unix)]
#[test]
fn a_popup_arm_retries_the_plain_pair_when_the_sizing_flags_are_refused() {
    let home = crate::testutil::HomeSandbox::new();
    let (code, log) = run_open_pane(
        home.home(),
        concat!(
            "echo \"$@\" >> \"$(dirname \"$0\")/open.log\"\n",
            // The shim's argv includes the `plugin pane open` prefix, so the
            // sized call is 9 words and the plain pair is 7.
            "case \"$#\" in\n",
            "  9) echo 'unknown option: --height' >&2; exit 1 ;;\n",
            "  7) ;;\n",
            "esac\n",
        ),
        "half",
    );
    assert_eq!(code, Some(0), "the plain-pair retry succeeds");
    assert_eq!(
        log.matches("plugin pane open").count(),
        2,
        "one flagged attempt, one plain retry: {log}"
    );
    assert!(
        log.lines()
            .next()
            .is_some_and(|l| l.contains("--height 50%")),
        "the first attempt carries the sizing flag: {log}"
    );
    assert_eq!(
        log.lines().last(),
        Some("plugin pane open --plugin clauth --entrypoint tui"),
        "the retry is the plain pair alone: {log}"
    );
}

/// The `split-top` knob splits the pane ABOVE the focused one: the shim log
/// shows the neighbor lookup (`pane neighbor --direction up --pane
/// <focused>`) and the open argv targets the neighbor with a downward split,
/// so the new pane lands directly above the focused pane.
#[cfg(unix)]
#[test]
fn the_split_top_knob_splits_the_pane_above_the_focused_one() {
    let home = crate::testutil::HomeSandbox::new();
    let (code, log) = run_open_pane(
        home.home(),
        concat!(
            "case \"$1\" in\n",
            "  api) echo '{\"focused_pane_id\":\"wP:p68\"}'\n",
            "       echo \"$@\" >> \"$(dirname \"$0\")/open.log\"\n",
            "       ;;\n",
            "  pane) echo '{\"result\":{\"neighbor\":{\"pane_id\":\"wP:p68\",\"direction\":\"up\",\"neighbor_pane_id\":\"wP:p70\"}}}'\n",
            "        echo \"$@\" >> \"$(dirname \"$0\")/open.log\"\n",
            "        ;;\n",
            "  *)   echo \"$@\" >> \"$(dirname \"$0\")/open.log\"\n",
            "       ;;\n",
            "esac\n",
        ),
        "split-top",
    );
    assert_eq!(code, Some(0), "the split-top open succeeds");
    assert!(log.contains("api snapshot"), "the snapshot read ran: {log}");
    assert!(
        log.contains("pane neighbor --direction up --pane wP:p68"),
        "the neighbor lookup names the focused pane and the up direction: {log}"
    );
    let open_line = log
        .lines()
        .find(|l| l.contains("plugin pane open"))
        .expect("the open attempt ran: {log}");
    assert!(
        open_line.contains("--target-pane wP:p70 --placement split --direction down"),
        "the open splits the pane above downward: {open_line}"
    );
}

/// No pane above the focused one (`neighbor_pane_id` absent from the
/// answer): split-top splits the focused pane downward instead — the new
/// pane lands below the focused pane, but the knob keeps its split (a popup
/// fallback would abandon the knob).
#[cfg(unix)]
#[test]
fn the_split_top_knob_without_a_neighbor_splits_the_focused_pane_down() {
    let home = crate::testutil::HomeSandbox::new();
    let (code, log) = run_open_pane(
        home.home(),
        concat!(
            "case \"$1\" in\n",
            "  api) echo '{\"focused_pane_id\":\"wP:p68\"}'\n",
            "       echo \"$@\" >> \"$(dirname \"$0\")/open.log\"\n",
            "       ;;\n",
            "  pane) echo '{\"result\":{\"neighbor\":{\"pane_id\":\"wP:p68\",\"direction\":\"up\"}}}'\n",
            "        echo \"$@\" >> \"$(dirname \"$0\")/open.log\"\n",
            "        ;;\n",
            "  *)   echo \"$@\" >> \"$(dirname \"$0\")/open.log\"\n",
            "       ;;\n",
            "esac\n",
        ),
        "split-top",
    );
    assert_eq!(code, Some(0), "the fallback still opens a split");
    let open_line = log
        .lines()
        .find(|l| l.contains("plugin pane open"))
        .expect("the open attempt ran: {log}");
    assert!(
        open_line.contains("--target-pane wP:p68 --placement split --direction down"),
        "no neighbor splits the focused pane downward: {open_line}"
    );
}

/// A failed snapshot on split-top skips the neighbor lookup and the target
/// flag: herdr then splits the active pane downward, the same
/// below-the-focused shape, so the knob keeps its split.
#[cfg(unix)]
#[test]
fn the_split_top_knob_without_a_snapshot_splits_down_without_a_target() {
    let home = crate::testutil::HomeSandbox::new();
    let (code, log) = run_open_pane(
        home.home(),
        "echo \"$@\" >> \"$(dirname \"$0\")/open.log\"; exit 1",
        "split-top",
    );
    assert_eq!(
        code,
        Some(1),
        "the shim's failure reaches the script's exit"
    );
    assert!(
        !log.contains("pane neighbor"),
        "no neighbor lookup without a focused pane id: {log}"
    );
    let open_line = log
        .lines()
        .find(|l| l.contains("plugin pane open"))
        .expect("the open attempt ran: {log}");
    assert!(
        open_line.contains("--placement split --direction down"),
        "the fallback open keeps the downward split: {open_line}"
    );
    assert!(
        !open_line.contains("--target-pane"),
        "no target flag without a focused pane id: {open_line}"
    );
}

/// A hand-owned claude row is never rewritten: the strip removes only marked
/// blocks, so the hand-written row survives the resync and the plan hands the
/// knob-aware line over in a note.
#[test]
fn a_hand_owned_claude_row_survives_the_resync() {
    let existing = concat!(
        "# my config\n",
        "[ui.sidebar.agents.rows_by_agent]\n",
        r#"claude = [["state_icon"], ["agent"]]"#,
        "\n"
    );
    let (text, plan, _) = resync_text(existing, "prefix+a", true).expect("resync");
    assert!(
        !plan.append.contains("rows_by_agent"),
        "never appended beside a hand-owned table"
    );
    assert!(
        plan.notes
            .iter()
            .any(|n| n.contains("already sets a claude row")),
        "the hand-owned row keeps its verdict"
    );
    assert!(
        plan.notes
            .iter()
            .any(|n| n.contains(r#"["agent", "$clauth", "$clauth_delegate"]"#)),
        "the hand-merge line the note suggests carries the knob's token"
    );
    assert_eq!(
        text.matches("rows_by_agent").count(),
        1,
        "the user's own row is the only one: {text}"
    );
    assert!(
        text.contains(r#"claude = [["state_icon"], ["agent"]]"#),
        "the user's row content survives byte for byte: {text}"
    );
}

// ── `[herdr]` knob store + `clauth herdr config get` read path ─────────────

/// Seed a real-shaped profiles.toml through the resolver the app reads
/// (`clauth_dir()`), never a hand-built path, so the fixture pins the parse
/// path `load_config` walks.
fn write_profiles_toml(body: &str) {
    let dir = crate::profile::clauth_dir().expect("clauth dir");
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(dir.join("profiles.toml"), body).expect("write profiles.toml");
}

#[test]
fn herdr_settings_round_trip_through_the_app_load_path() {
    let _home = crate::testutil::HomeSandbox::new();

    // No `[herdr]` table at all: the existing-file shape loads as defaults.
    write_profiles_toml("active_profile = \"acct\"\nprofiles = [\"acct\"]\n");
    let config = crate::profile::load_config().expect("load");
    assert_eq!(config.state.herdr, HerdrSettings::default());

    // A partial table fills the missing knobs from the documented defaults,
    // and the retired `full` popup width loads as Fit — the owner's merge
    // (full and fit resolved identically below the 540-col cap) — so a
    // profiles.toml written before the merge still loads.
    write_profiles_toml(concat!(
        "active_profile = \"acct\"\n",
        "profiles = [\"acct\"]\n",
        "[herdr]\n",
        "popup_width = \"full\"\n",
    ));
    let config = crate::profile::load_config().expect("load");
    assert_eq!(
        config.state.herdr,
        HerdrSettings {
            popup_width: PopupWidth::Fit,
            ..HerdrSettings::default()
        }
    );

    // A full table loads every knob, and a save + reload is a true round trip.
    write_profiles_toml(concat!(
        "active_profile = \"acct\"\n",
        "profiles = [\"acct\"]\n",
        "[herdr]\n",
        "popup_width = \"half\"\n",
        "pane_tag = false\n",
        "tag_watch_secs = 30\n",
        "border_label = true\n",
        "delegate_dot = false\n",
        "delegate_row_text = true\n",
        "restore_notice = false\n",
        "first_landing_done = true\n",
    ));
    let config = crate::profile::load_config().expect("load");
    let want = HerdrSettings {
        popup_width: PopupWidth::Half,
        pane_tag: false,
        tag_watch_secs: 30,
        border_label: true,
        delegate_dot: false,
        delegate_row_text: true,
        restore_notice: false,
        held_question_dot: false,
        first_landing_done: true,
    };
    assert_eq!(config.state.herdr, want);
    crate::profile::save_app_state(&config.state).expect("save");
    let again = crate::profile::load_config().expect("reload");
    assert_eq!(again.state.herdr, want);
}

#[test]
fn saving_default_knobs_omits_the_herdr_block_until_one_moves() {
    let _home = crate::testutil::HomeSandbox::new();
    write_profiles_toml("active_profile = \"acct\"\nprofiles = [\"acct\"]\n");
    let config = crate::profile::load_config().expect("load");

    crate::profile::save_app_state(&config.state).expect("save");
    let text = std::fs::read_to_string(
        crate::profile::clauth_dir()
            .expect("clauth dir")
            .join("profiles.toml"),
    )
    .expect("read");
    assert!(
        !text.contains("[herdr]"),
        "an untouched knob set must not grow a [herdr] block on save: {text}"
    );

    // One knob off its default is enough to persist the whole table.
    let mut moved = config.state.clone();
    moved.herdr.pane_tag = false;
    crate::profile::save_app_state(&moved).expect("save");
    let text = std::fs::read_to_string(
        crate::profile::clauth_dir()
            .expect("clauth dir")
            .join("profiles.toml"),
    )
    .expect("read");
    assert!(
        text.contains("[herdr]"),
        "a moved knob must persist: {text}"
    );
    assert!(
        text.contains("pane_tag = false"),
        "knob value persists: {text}"
    );
}

#[test]
fn herdr_config_get_answers_every_default_with_no_profiles_toml() {
    let _home = crate::testutil::HomeSandbox::new();
    // Nothing written: the get path must answer the defaults, not an error.
    let config = crate::profile::load_config().expect("load");
    for (key, want) in [
        ("popup_width", "fit"),
        ("pane_tag", "on"),
        ("tag_watch_secs", "5"),
        ("border_label", "off"),
        ("delegate_dot", "on"),
        ("delegate_row_text", "off"),
        ("restore_notice", "on"),
    ] {
        assert_eq!(
            herdr_value(&config.state.herdr, key).expect("value"),
            want,
            "default for {key}"
        );
    }
}

#[test]
fn herdr_config_get_honors_written_knobs_through_the_real_load_path() {
    let _home = crate::testutil::HomeSandbox::new();
    write_profiles_toml(concat!(
        "active_profile = \"acct\"\n",
        "profiles = [\"acct\"]\n",
        "[herdr]\n",
        "popup_width = \"half\"\n",
        "pane_tag = false\n",
        "tag_watch_secs = 30\n",
        "border_label = true\n",
        "delegate_dot = false\n",
        "delegate_row_text = true\n",
        "restore_notice = false\n",
    ));
    let config = crate::profile::load_config().expect("load");
    for (key, want) in [
        ("popup_width", "half"),
        ("pane_tag", "off"),
        ("tag_watch_secs", "30"),
        ("border_label", "on"),
        ("delegate_dot", "off"),
        ("delegate_row_text", "on"),
        ("restore_notice", "off"),
    ] {
        assert_eq!(
            herdr_value(&config.state.herdr, key).expect("value"),
            want,
            "written value for {key}"
        );
    }
}

#[test]
fn popup_width_round_trips_all_four_spellings_through_the_real_load_path() {
    let _home = crate::testutil::HomeSandbox::new();
    for spelling in ["fit", "half", "split-right", "split-top"] {
        write_profiles_toml(&format!(
            "active_profile = \"acct\"\nprofiles = [\"acct\"]\n\
             [herdr]\npopup_width = \"{spelling}\"\n"
        ));
        let config = crate::profile::load_config().expect("load");
        assert_eq!(
            herdr_value(&config.state.herdr, "popup_width").expect("value"),
            spelling,
            "the get path answers the written spelling"
        );
        crate::profile::save_app_state(&config.state).expect("save");
        let again = crate::profile::load_config().expect("reload");
        assert_eq!(
            again.state.herdr.popup_width, config.state.herdr.popup_width,
            "the {spelling} value survives a save + reload"
        );
        assert_eq!(
            herdr_value(&again.state.herdr, "popup_width").expect("value"),
            spelling,
            "the reloaded get path still answers {spelling}"
        );
    }
}

#[test]
fn home_tab_round_trips_through_the_app_load_path() {
    let _home = crate::testutil::HomeSandbox::new();

    // A bogus spelling must refuse to load: `home_tab` is a typed enum, so a
    // typo cannot silently read as the overview default.
    write_profiles_toml("active_profile = \"acct\"\nprofiles = [\"acct\"]\nhome_tab = \"bogus\"\n");
    assert!(
        crate::profile::load_config().is_err(),
        "a bogus home_tab must refuse to load"
    );

    // Absent key: the overview default, and a default renders no key.
    write_profiles_toml("active_profile = \"acct\"\nprofiles = [\"acct\"]\n");
    let config = crate::profile::load_config().expect("load");
    assert_eq!(
        config.state.home_tab(),
        HomeTab::Overview,
        "an absent home_tab is the overview default"
    );
    let rendered = toml::to_string_pretty(&config.state).expect("render");
    assert!(
        !rendered.contains("home_tab"),
        "a default home_tab renders no key: {rendered}"
    );

    // The retired `plugin` spelling loads as the Services tab (the
    // `#[serde(alias = "plugin")]` on the variant) and writes back `services`.
    write_profiles_toml(
        "active_profile = \"acct\"\nprofiles = [\"acct\"]\nhome_tab = \"plugin\"\n",
    );
    let config = crate::profile::load_config().expect("load");
    assert_eq!(
        config.state.home_tab(),
        HomeTab::Services,
        "the retired `plugin` spelling loads as the Services tab"
    );
    let rendered = toml::to_string_pretty(&config.state).expect("render");
    assert!(
        rendered.contains("home_tab = \"services\""),
        "the alias writes back the canonical spelling, never `plugin`: {rendered}"
    );
    assert!(
        !rendered.contains("home_tab = \"plugin\""),
        "the retired spelling is not round-tripped: {rendered}"
    );
    assert!(
        !rendered.contains("[herdr]"),
        "the home_tab key is top-level, never inside [herdr]: {rendered}"
    );
    crate::profile::save_app_state(&config.state).expect("save");
    let again = crate::profile::load_config().expect("reload");
    assert_eq!(
        again.state.home_tab(),
        HomeTab::Services,
        "the home_tab survives a save + reload"
    );

    // Beside its siblings: with both keys off-default, the top-level keys
    // render in field order, home_tab after reset_display.
    let state = crate::profile::AppState {
        reset_display: Some(crate::profile::ResetDisplay::Clock),
        home_tab: Some(HomeTab::Config),
        ..crate::profile::AppState::default()
    };
    let rendered = toml::to_string_pretty(&state).expect("render");
    let reset_at = rendered
        .find("reset_display")
        .expect("reset_display renders");
    let home_at = rendered.find("home_tab").expect("home_tab renders");
    assert!(
        home_at > reset_at,
        "home_tab renders beside its siblings, after reset_display: {rendered}"
    );
}

/// `clauth herdr config get` reads `[herdr]` from profiles.toml alone: a
/// corrupt per-profile config.toml, which `load_config` fails on, does not
/// cost the plugin its knob answer — the read path pays no per-profile loads.
#[test]
fn herdr_config_get_reads_profiles_toml_without_loading_profiles() {
    let home = crate::testutil::HomeSandbox::new();
    write_profiles_toml(concat!(
        "active_profile = \"acct\"\n",
        "profiles = [\"acct\"]\n",
        "[herdr]\n",
        "pane_tag = false\n",
        "border_label = true\n",
    ));
    let profile_dir = home.home().join(".clauth/profiles/acct");
    std::fs::create_dir_all(&profile_dir).expect("profile dir");
    std::fs::write(profile_dir.join("config.toml"), "not = [valid").expect("broken profile");
    assert!(
        crate::profile::load_config().is_err(),
        "fixture control: the full load fails on the corrupt profile"
    );
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        config_get("pane_tag").expect("config get reads profiles.toml alone");
        config_get("border_label").expect("config get reads profiles.toml alone");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "off\non\n",
        "the written knobs answer without loading any profile"
    );
}

/// `clauth herdr config get` keeps the base `load_config` answer on a missing
/// and a broken profiles.toml: the shipped default on a missing file, and the
/// same parse error and exit 1 on a broken one, with nothing on stdout.
#[test]
fn herdr_config_get_keeps_the_base_answer_on_missing_and_broken_profiles_toml() {
    let _home = crate::testutil::HomeSandbox::new();
    let out = crate::out::OutCapture::new();
    {
        let _capture = out.capture_here();
        config_get("pane_tag").expect("a missing profiles.toml answers the default");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf8"),
        "on\n",
        "a missing profiles.toml answers the default"
    );

    write_profiles_toml("not = [valid\n");
    let base_err = crate::profile::load_config()
        .err()
        .expect("the base load fails to parse");
    let out = crate::out::OutCapture::new();
    let err = {
        let _capture = out.capture_here();
        config_get("pane_tag").expect_err("a broken profiles.toml must fail")
    };
    assert!(out.snapshot().is_empty(), "nothing prints on a broken file");
    assert_eq!(
        err.to_string(),
        base_err.to_string(),
        "the same parse error as the base load"
    );
    let mut stderr = Vec::new();
    let code = crate::exit_code_to(Err(err), &mut stderr);
    assert_eq!(
        String::from_utf8(stderr).expect("utf8"),
        format!("Error: {base_err:?}\n"),
        "the base error line"
    );
    assert_eq!(code, 1, "a broken profiles.toml is exit 1");
}

#[test]
fn herdr_config_get_unknown_key_is_a_usage_error_naming_the_valid_keys() {
    let _home = crate::testutil::HomeSandbox::new();
    let err = config_get("popup-width").expect_err("an unknown key must fail");
    let msg = err.to_string();
    for key in [
        "popup_width",
        "pane_tag",
        "tag_watch_secs",
        "border_label",
        "delegate_dot",
        "delegate_row_text",
        "restore_notice",
    ] {
        assert!(msg.contains(key), "the error must name {key}: {msg}");
    }
    assert_eq!(crate::exit_code(Err(err)), 2, "a bad key is a usage error");
}

#[test]
fn herdr_config_get_parses_and_stays_out_of_herdrs_help() {
    let Cli {
        command:
            Some(Command::Herdr {
                cmd:
                    HerdrCommand::Config {
                        cmd: HerdrConfigCommand::Get { key },
                    },
            }),
        ..
    } = Cli::try_parse_from(["clauth", "herdr", "config", "get", "popup_width"])
        .expect("`herdr config get` must parse")
    else {
        panic!("`herdr config get` must select the get arm");
    };
    assert_eq!(key, "popup_width");

    // A bare `config` names no operation, and `get` takes exactly one key.
    assert!(Cli::try_parse_from(["clauth", "herdr", "config"]).is_err());
    assert!(Cli::try_parse_from(["clauth", "herdr", "config", "get"]).is_err());

    // Hidden-ish: parseable, completable, but absent from herdr's help.
    let help = Cli::command()
        .find_subcommand_mut("herdr")
        .expect("herdr subcommand")
        .render_long_help()
        .to_string();
    assert!(
        !help.contains("Print one herdr knob"),
        "the scripts' read path must stay out of the help surface"
    );
}

// ── report-profile.sh knob-off overrides, driven through the real script ────

/// Runs the real `herdr-plugin/report-profile.sh` against a shimmed `herdr`
/// and `clauth`: the herdr shim logs every `pane report-metadata` argv as one
/// line and fails both `process-info` and `pane get` (the latter makes a
/// spawned watcher end on its retry budget without re-reporting), the clauth
/// shim answers `which` with `fit` and dispatches `herdr config get <key>` to
/// the knob values baked in at write time. HOME, the state dir and the pane id
/// all point into the sandbox, so no live pane or real tree is touched.
/// Returns the logged report lines and whether the watcher pidfile appeared,
/// observed before the helper joins that watcher so it never outlives the
/// sandbox. `agent_json` is the event hook's `agent` field; the knob tests
/// pass `{"agent":"claude"}`, whose pane publishes the claude-arm `fit` answer.
#[cfg(unix)]
fn report_profile_run(
    pane_tag: &str,
    border_label: &str,
    agent_json: Option<&str>,
) -> (Vec<String>, bool) {
    let home = crate::testutil::HomeSandbox::new();
    write_shim(
        home.home(),
        "herdr",
        "if [ \"$1\" = pane ] && [ \"$2\" = report-metadata ]; then echo \"$*\" >> \"$(dirname \"$0\")/report.log\"; exit 0; fi\nif [ \"$1\" = pane ] && [ \"$2\" = process-info ]; then printf '%s\\n' '{\"process_info\":{\"foreground_process_group_id\":1000}}'; exit 0; fi\nif [ \"$1\" = pane ] && [ \"$2\" = get ]; then exit 1; fi\nexit 0\n",
    );
    write_shim(
        home.home(),
        "clauth",
        &clauth_shim(&[(1000, "fit", "global", "claude")], pane_tag, border_label),
    );
    let mut cmd = std::process::Command::new("sh");
    cmd.arg(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/herdr-plugin/report-profile.sh"
    ))
    .env("HERDR_BIN_PATH", home.home().join("herdr"))
    .env("HERDR_PLUGIN_ID", "clauth")
    .env("HERDR_PANE_ID", "p1")
    .env("HERDR_PLUGIN_STATE_DIR", home.home().join("state"))
    // Never the host's /proc: see `report_profile_resolve_run_in`.
    .env("CLAUTH_PROC_ROOT", home.home().join("proc"))
    .env("HOME", home.home())
    .env(
        "PATH",
        format!(
            "{}:{}",
            home.home().display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    if let Some(agent) = agent_json {
        cmd.env("HERDR_PLUGIN_EVENT_JSON", agent);
    }
    let out = cmd.output().expect("report-profile.sh runs");
    assert!(
        out.status.success(),
        "the script exits 0: stderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "fit\n",
        "the resolve prints the profile and nothing else"
    );
    let lines: Vec<String> = std::fs::read_to_string(home.home().join("report.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    for line in &lines {
        assert!(
            line.starts_with("pane report-metadata p1 --source "),
            "the pane id stays the first positional: {line}"
        );
    }
    let pidfile = home.home().join("state/watch-p1.pid");
    let spawned = pidfile.exists();
    // A claude arm on a live pane spawns the watcher; join it before the
    // sandbox drops (its `pane get` fails here, so it ends on its retry budget
    // without re-reporting).
    join_watcher(&home.home().join("state"), "p1");
    (lines, spawned)
}

/// `pane_tag` off publishes the token clear instead of silently skipping the
/// report, and still skips the watcher: one report-metadata call carrying
/// `--clear-token clauth` and no `--token`, and no pidfile under the state
/// dir. The agent reads as claude, so a watcher WOULD spawn if the off path
/// leaked past the gate.
#[cfg(unix)]
#[test]
fn pane_tag_off_publishes_the_token_clear_and_spawns_no_watcher() {
    let (lines, watcher_spawned) = report_profile_run("off", "on", Some(r#"{"agent":"claude"}"#));
    assert_eq!(
        lines.len(),
        1,
        "exactly one report-metadata call: {lines:?}"
    );
    let line = &lines[0];
    assert!(
        line.contains("--clear-token clauth"),
        "the token clear is published: {line}"
    );
    assert!(
        !line.contains("--token"),
        "no token publish beside the clear: {line}"
    );
    assert!(
        !watcher_spawned,
        "pane_tag off still skips the watcher spawn (no pidfile under the state dir)"
    );
}

/// `border_label` off publishes the display-agent clear instead of omitting
/// the artifact: the one-shot argv carries `--clear-display-agent` and no
/// `--display-agent`, while the on pane_tag still publishes the token.
#[cfg(unix)]
#[test]
fn border_label_off_publishes_the_display_agent_clear() {
    let (lines, _watcher_spawned) = report_profile_run("on", "off", Some(r#"{"agent":"claude"}"#));
    assert_eq!(
        lines.len(),
        1,
        "exactly one report-metadata call: {lines:?}"
    );
    let line = &lines[0];
    assert!(
        line.contains("--clear-display-agent"),
        "the display-agent clear is published: {line}"
    );
    assert!(
        !line.contains("--display-agent"),
        "no display-agent publish beside the clear: {line}"
    );
    assert!(
        line.contains("--token clauth=fit"),
        "the on pane_tag still publishes the token: {line}"
    );
}

/// Regression control: both knobs on publishes today's artifacts unchanged —
/// `--token clauth=<profile>` and `--display-agent <profile>`, no clear flags.
#[cfg(unix)]
#[test]
fn both_knobs_on_publish_the_token_and_display_agent_unchanged() {
    let (lines, _watcher_spawned) = report_profile_run("on", "on", Some(r#"{"agent":"claude"}"#));
    assert_eq!(
        lines.len(),
        1,
        "exactly one report-metadata call: {lines:?}"
    );
    let line = &lines[0];
    assert!(
        line.contains("--token clauth=fit"),
        "the token publish stays: {line}"
    );
    assert!(
        line.contains("--display-agent fit"),
        "the display-agent publish stays: {line}"
    );
    assert!(
        !line.contains("--clear-token"),
        "no clears on the on path: {line}"
    );
    assert!(
        !line.contains("--clear-display-agent"),
        "no clears on the on path: {line}"
    );
}

/// Both knobs off: herdr's one report-metadata call can carry both clears
/// (0.8.2 pane.rs refuses only set+clear of the SAME field), so the script
/// makes exactly one call and it publishes `--clear-token clauth` AND
/// `--clear-display-agent`.
#[cfg(unix)]
#[test]
fn both_knobs_off_publish_both_clears_in_one_call() {
    let (lines, _watcher_spawned) = report_profile_run("off", "off", Some(r#"{"agent":"claude"}"#));
    assert_eq!(lines.len(), 1, "both clears ride the one call: {lines:?}");
    let line = &lines[0];
    assert!(
        line.contains("--clear-token clauth"),
        "the token clear is published: {line}"
    );
    assert!(
        line.contains("--clear-display-agent"),
        "the display-agent clear is published: {line}"
    );
    assert!(
        !line.contains("--token"),
        "no publishes on the off path: {line}"
    );
    assert!(
        !line.contains("--display-agent"),
        "no publishes on the off path: {line}"
    );
}

// ── report-profile.sh pane resolution, driven through the real script ────────

/// One scripted `clauth which --pid` answer: `(pid, profile, source,
/// harness)`, the triple the real resolver would name for that process.
#[cfg(unix)]
type WhichAnswer<'a> = (u32, &'a str, &'a str, &'a str);

/// The shimmed `clauth` every script test runs against: `which --pid <pid>`
/// answers from the caller's map (JSON when `--json` is passed, the bare name
/// otherwise, nothing for a pid the map misses) and the config knobs answer
/// the caller's values. The join itself is the Rust resolver's, pinned by
/// `which::tests`; these tests pin what the SCRIPT decides: which pid it asks
/// for, the sweep's mcp-parent skip, the row-over-bare-login preference and
/// the publish.
#[cfg(unix)]
fn clauth_shim(answers: &[WhichAnswer<'_>], pane_tag: &str, border_label: &str) -> String {
    let mut body = String::from("if [ \"$1\" = which ]; then\n  case \"$3\" in\n");
    for &(pid, profile, source, harness) in answers {
        body.push_str(&format!(
            "    {pid}) if [ \"$4\" = --json ]; then printf '%s\\n' '{{\"profile\":\"{profile}\",\"source\":\"{source}\",\"harness\":\"{harness}\"}}'; else printf '%s\\n' '{profile}'; fi ;;\n"
        ));
    }
    body.push_str(
        "    *) if [ \"$4\" = --json ]; then printf '%s\\n' '{\"profile\":null,\"source\":null,\"harness\":null}'; else :; fi ;;\n  esac\n  exit 0\nfi\n",
    );
    body.push_str(&format!(
        "case \"$1:$4\" in\n  herdr:pane_tag) echo {pane_tag} ;;\n  herdr:border_label) echo {border_label} ;;\n  herdr:tag_watch_secs) echo 1 ;;\nesac\nexit 0\n"
    ));
    body
}

/// A `clauth` shim whose `which --pid` exits 2 — a binary that predates the
/// flag, the skew a plugin fetched at a newer release can hit — while the knob
/// reads still answer.
#[cfg(unix)]
fn clauth_which_fails_shim() -> String {
    String::from(
        "if [ \"$1\" = which ]; then exit 2; fi\ncase \"$1:$4\" in\n  herdr:pane_tag) echo on ;;\n  herdr:border_label) echo off ;;\n  herdr:tag_watch_secs) echo 1 ;;\nesac\nexit 0\n",
    )
}

/// Runs the real `herdr-plugin/report-profile.sh` against shimmed `herdr`,
/// `ps` and `clauth`. The herdr shim answers `pane process-info` ONCE (its
/// second caller is the detached watcher, which must fail it three times so it
/// ends itself) and logs every `pane report-metadata` argv; the ps shim
/// answers ppid/args from the caller's scripted map; the clauth shim answers
/// `which --pid` from `answers`. Returns the logged report lines.
#[cfg(unix)]
fn report_profile_resolve_run(
    info_json: &str,
    ps_body: &str,
    answers: &[WhichAnswer<'_>],
) -> Vec<String> {
    report_profile_resolve_run_as(r#"{"agent":"claude"}"#, "off", info_json, ps_body, answers).0
}

/// [`report_profile_resolve_run`] with the event hook's `agent` field and the
/// `border_label` knob spelled by the caller. The shim's `pane get` fails, so
/// a spawned watcher ends on its retry budget without re-reporting; the helper
/// joins that watcher (the pidfile disappears) before the sandbox drops.
/// Returns the report lines and whether the watcher pidfile appeared, observed
/// before the join: it is created synchronously before the detached spawn, so
/// it exists here exactly when the script's watcher path ran.
#[cfg(unix)]
fn report_profile_resolve_run_as(
    agent_json: &str,
    border_label: &str,
    info_json: &str,
    ps_body: &str,
    answers: &[WhichAnswer<'_>],
) -> (Vec<String>, bool) {
    let (lines, watcher, _) =
        report_profile_resolve_run_in(agent_json, border_label, info_json, ps_body, None, answers);
    (lines, watcher)
}

/// A faked `/proc`: one `(pid, ppid, argv)` per process, `argv` space-joined
/// the way `ps -o args=` prints it.
#[cfg(unix)]
type ProcTree<'a> = &'a [(u32, u32, &'a str)];

/// [`report_profile_resolve_run`] on the Linux path: the script's sweep reads
/// the process tree from a faked `/proc` instead of asking `ps`. The `ps` shim
/// only logs its argv and fails, so a `ps` call both shows up and breaks the
/// sweep. Returns the report lines and every logged `ps` call.
#[cfg(unix)]
fn report_profile_resolve_run_proc(
    info_json: &str,
    tree: ProcTree<'_>,
    answers: &[WhichAnswer<'_>],
) -> (Vec<String>, Vec<String>) {
    let (lines, _, ps_calls) = report_profile_resolve_run_in(
        r#"{"agent":"claude"}"#,
        "off",
        info_json,
        "echo \"$*\" >> \"$(dirname \"$0\")/ps.log\"\nexit 1\n",
        Some(tree),
        answers,
    );
    (lines, ps_calls)
}

/// The shared body of the resolve runs above. `proc_tree = None` points
/// `CLAUTH_PROC_ROOT` at a directory that does not exist, so the script's
/// sweep takes its `ps` path (the one macOS runs) and the scripted `ps` shim
/// answers. Either way the variable is set: left unset, the script would read
/// the HOST's `/proc`, where the fake pids these tests use may be real
/// processes.
#[cfg(unix)]
fn report_profile_resolve_run_in(
    agent_json: &str,
    border_label: &str,
    info_json: &str,
    ps_body: &str,
    proc_tree: Option<ProcTree<'_>>,
    answers: &[WhichAnswer<'_>],
) -> (Vec<String>, bool, Vec<String>) {
    let clauth_body = clauth_shim(answers, "on", border_label);
    report_profile_resolve_run_with(agent_json, info_json, ps_body, proc_tree, &clauth_body)
}

/// [`report_profile_resolve_run_in`] with the `clauth` shim spelled by the
/// caller. `CLAUTH_REPORT_PROFILE_SH` points the run at another copy of the
/// script, so a planted mutation is measured against the same tests.
#[cfg(unix)]
fn report_profile_resolve_run_with(
    agent_json: &str,
    info_json: &str,
    ps_body: &str,
    proc_tree: Option<ProcTree<'_>>,
    clauth_body: &str,
) -> (Vec<String>, bool, Vec<String>) {
    let home = crate::testutil::HomeSandbox::new();
    let proc_root = home.home().join("proc");
    for (pid, ppid, argv) in proc_tree.unwrap_or_default() {
        let dir = proc_root.join(pid.to_string());
        std::fs::create_dir_all(&dir).expect("proc dir");
        // The comm field holds ") " itself, as a real one may: a parser that
        // cuts at the FIRST ") " reads the state letter as the ppid.
        std::fs::write(
            dir.join("stat"),
            format!("{pid} (a) b) S {ppid} {pid} {pid} 0 -1\n"),
        )
        .expect("stat written");
        let mut cmdline = argv.replace(' ', "\0");
        cmdline.push('\0');
        std::fs::write(dir.join("cmdline"), cmdline).expect("cmdline written");
    }
    write_shim(
        home.home(),
        "herdr",
        &format!(
            "if [ \"$1\" = pane ] && [ \"$2\" = report-metadata ]; then echo \"$*\" >> \"$(dirname \"$0\")/report.log\"; exit 0; fi\nif [ \"$1\" = pane ] && [ \"$2\" = process-info ]; then if [ -f \"$(dirname \"$0\")/answered\" ]; then exit 1; fi; touch \"$(dirname \"$0\")/answered\"; printf '%s\\n' '{info_json}'; exit 0; fi\nif [ \"$1\" = pane ] && [ \"$2\" = get ]; then exit 1; fi\nexit 0\n"
        ),
    );
    write_shim(home.home(), "ps", ps_body);
    write_shim(home.home(), "clauth", clauth_body);
    let script = std::env::var_os("CLAUTH_REPORT_PROFILE_SH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/herdr-plugin/report-profile.sh"
            ))
        });
    let mut cmd = std::process::Command::new("sh");
    cmd.arg(script)
        .env("HERDR_BIN_PATH", home.home().join("herdr"))
        .env("HERDR_PLUGIN_ID", "clauth")
        .env("HERDR_PANE_ID", "p1")
        .env("HERDR_PLUGIN_EVENT_JSON", agent_json)
        .env_remove("CODEX_HOME")
        .env("HERDR_PLUGIN_STATE_DIR", home.home().join("state"))
        .env("CLAUTH_PROC_ROOT", &proc_root)
        .env("HOME", home.home())
        .env(
            "PATH",
            format!(
                "{}:{}",
                home.home().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        );
    let out = cmd.output().expect("report-profile.sh runs");
    assert!(
        out.status.success(),
        "the script exits 0: stderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let read_lines = |name: &str| -> Vec<String> {
        std::fs::read_to_string(home.home().join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    };
    let pidfile = home.home().join("state/watch-p1.pid");
    let spawned = pidfile.exists();
    join_watcher(&home.home().join("state"), "p1");
    (read_lines("report.log"), spawned, read_lines("ps.log"))
}

/// Waits for a spawned watcher's pidfile to disappear, so the detached watcher
/// never outlives its sandbox (whose shims vanish at drop, sending the
/// watcher's probes to the installed `clauth`). Bounded as a hang detector,
/// never a fixed sleep; the watcher removes the pidfile in its EXIT trap.
#[cfg(unix)]
fn join_watcher(state_dir: &std::path::Path, pane: &str) {
    let pidfile = state_dir.join(format!("watch-{pane}.pid"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        if !pidfile.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the detached watcher did not end within the join bound: {pidfile:?}");
}

/// The token the resolve published; the four resolution tests below pin the
/// profile herdr would show on the pane, so the token value IS the verdict.
#[cfg(unix)]
fn token_line(lines: &[String]) -> String {
    assert_eq!(
        lines.len(),
        1,
        "exactly one report-metadata call: {lines:?}"
    );
    lines[0].clone()
}

/// The pane's own session resolves FIRST, off `foreground_process_group_id`:
/// the script asks `clauth which --pid` at the foreground pid, and the sweep
/// (which would name the delegate's account, D3) never runs.
#[cfg(unix)]
#[test]
fn the_foreground_chain_beats_a_delegate_row_in_the_sweep() {
    let info = r#"{"process_info":{"foreground_process_group_id":1000,"foreground_processes":[{"pid":1001,"ppid":1002,"command":"claude"},{"pid":1002,"ppid":1000,"command":"clauth"},{"pid":1000,"ppid":1,"command":"clauth"}]}}"#;
    let ps = "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1000') echo 1;; *' 1001') echo 1002;; *' 1002') echo 1000;; esac;;\n  *'-o args='*) case \"$*\" in *' 1002') echo 'clauth mcp';; *) echo other;; esac;;\nesac\nexit 0\n";
    let lines = report_profile_resolve_run(
        info,
        ps,
        &[
            (1000, "uwuclxdy", "live_session", "claude"),
            (1002, "D3", "live_session", "claude"),
        ],
    );
    assert!(
        token_line(&lines).contains("--token clauth=uwuclxdy"),
        "the pane's own session wins over the delegate row: {}",
        lines[0]
    );
}

/// A bare `claude` pane (foreground present, no registered session) answers
/// the global account, never the account of a delegate it happens to host:
/// the foreground answer stands and the sweep must not run.
#[cfg(unix)]
#[test]
fn a_bare_pane_hosting_a_delegate_still_answers_the_global_account() {
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1002,"ppid":1003,"command":"claude"},{"pid":1003,"ppid":1001,"command":"clauth"},{"pid":1001,"ppid":1,"command":"claude"}]}}"#;
    let ps = "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1002') echo 1003;; *' 1003') echo 1001;; *' 1001') echo 1;; esac;;\n  *'-o args='*) case \"$*\" in *' 1003') echo 'clauth mcp';; *) echo other;; esac;;\nesac\nexit 0\n";
    let lines = report_profile_resolve_run(
        info,
        ps,
        &[
            (1001, "fit", "global", "claude"),
            (1003, "D3", "live_session", "claude"),
        ],
    );
    assert!(
        token_line(&lines).contains("--token clauth=fit"),
        "the bare pane answers the global account: {}",
        lines[0]
    );
}

/// A `clauth` binary predating `--pid` answers the foreground call with exit
/// 2. That is "could not read", not "nothing resolved": the last tag stands,
/// so the pane gets no report and no watcher.
#[cfg(unix)]
#[test]
fn a_failed_foreground_which_publishes_nothing_for_a_claude_pane() {
    let info = r#"{"process_info":{"foreground_process_group_id":1000,"foreground_processes":[{"pid":1000,"ppid":1,"command":"claude"}]}}"#;
    let ps =
        "case \"$*\" in\n  *'-o ppid='*) echo 1;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (lines, watcher_spawned, _) = report_profile_resolve_run_with(
        r#"{"agent":"claude"}"#,
        info,
        ps,
        None,
        &clauth_which_fails_shim(),
    );
    assert!(
        lines.is_empty(),
        "a failed `which --pid` publishes nothing: {lines:?}"
    );
    assert!(!watcher_spawned, "and spawns no watcher");
}

/// The same skew on a codex pane: the failed call must not read as the
/// definitive empty that publishes the token clear.
#[cfg(unix)]
#[test]
fn a_failed_foreground_which_publishes_nothing_for_a_codex_pane() {
    let info = r#"{"process_info":{"foreground_process_group_id":1000,"foreground_processes":[{"pid":1000,"ppid":1,"command":"codex"}]}}"#;
    let ps =
        "case \"$*\" in\n  *'-o ppid='*) echo 1;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (lines, watcher_spawned, _) = report_profile_resolve_run_with(
        r#"{"agent":"codex"}"#,
        info,
        ps,
        None,
        &clauth_which_fails_shim(),
    );
    assert!(
        lines.is_empty(),
        "a failed `which --pid` publishes nothing: {lines:?}"
    );
    assert!(!watcher_spawned, "and spawns no watcher");
}

/// A failed `pane process-info` could not read the pane: a codex pane keeps
/// its last tag instead of taking the definitive-empty clear.
#[cfg(unix)]
#[test]
fn a_failed_process_info_publishes_nothing_for_a_codex_pane() {
    let home = crate::testutil::HomeSandbox::new();
    write_shim(
        home.home(),
        "herdr",
        "if [ \"$1\" = pane ] && [ \"$2\" = report-metadata ]; then echo \"$*\" >> \"$(dirname \"$0\")/report.log\"; exit 0; fi\nif [ \"$1\" = pane ] && [ \"$2\" = process-info ]; then exit 1; fi\nif [ \"$1\" = pane ] && [ \"$2\" = get ]; then exit 1; fi\nexit 0\n",
    );
    write_shim(
        home.home(),
        "clauth",
        &clauth_shim(&[(1000, "cx", "codex_adopted", "codex")], "on", "off"),
    );
    let out = std::process::Command::new("sh")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/herdr-plugin/report-profile.sh"
        ))
        .env("HERDR_BIN_PATH", home.home().join("herdr"))
        .env("HERDR_PLUGIN_ID", "clauth")
        .env("HERDR_PANE_ID", "p1")
        .env("HERDR_PLUGIN_EVENT_JSON", r#"{"agent":"codex"}"#)
        .env_remove("CODEX_HOME")
        .env("HERDR_PLUGIN_STATE_DIR", home.home().join("state"))
        .env("CLAUTH_PROC_ROOT", home.home().join("proc"))
        .env("HOME", home.home())
        .env(
            "PATH",
            format!(
                "{}:{}",
                home.home().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("report-profile.sh runs");
    assert!(
        out.status.success(),
        "the script exits 0: stderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = std::fs::read_to_string(home.home().join("report.log")).unwrap_or_default();
    assert_eq!(report, "", "a failed process-info publishes nothing");
    assert!(
        !home.home().join("state/watch-p1.pid").exists(),
        "and spawns no watcher"
    );
}

/// The compat sweep skips each failing call; when every call failed it could
/// read nothing either, so it publishes nothing instead of the codex clear.
#[cfg(unix)]
#[test]
fn a_sweep_whose_every_call_failed_publishes_nothing() {
    let info =
        r#"{"process_info":{"foreground_processes":[{"pid":1001,"ppid":1,"command":"codex"}]}}"#;
    let ps =
        "case \"$*\" in\n  *'-o ppid='*) echo 1;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (lines, watcher_spawned, _) = report_profile_resolve_run_with(
        r#"{"agent":"codex"}"#,
        info,
        ps,
        None,
        &clauth_which_fails_shim(),
    );
    assert!(
        lines.is_empty(),
        "a sweep that read nothing publishes nothing: {lines:?}"
    );
    assert!(!watcher_spawned, "and spawns no watcher");
}

/// A codex pane never takes a foreground answer from another harness: the
/// Claude Code global login on a codex pane is that harness's account, and the
/// pane stays a definitive empty instead.
#[cfg(unix)]
#[test]
fn a_codex_pane_never_takes_a_claude_harness_foreground_answer() {
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1001,"ppid":1,"command":"codex"}]}}"#;
    let ps = "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1001') echo 1;; esac;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (lines, _watcher_spawned) = report_profile_resolve_run_as(
        r#"{"agent":"codex"}"#,
        "off",
        info,
        ps,
        &[(1001, "fit", "global", "claude")],
    );
    let line = token_line(&lines);
    assert!(
        !line.contains("clauth=fit"),
        "another harness's account never reaches a codex pane: {line}"
    );
}

/// A profile literally named `unknown` is a profile: the foreground answer
/// publishes it.
#[cfg(unix)]
#[test]
fn a_foreground_answer_naming_the_profile_unknown_is_a_profile() {
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1001,"ppid":1,"command":"claude"}]}}"#;
    let ps = "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1001') echo 1;; esac;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (lines, _watcher_spawned) = report_profile_resolve_run_as(
        r#"{"agent":"claude"}"#,
        "off",
        info,
        ps,
        &[(1001, "unknown", "live_session", "claude")],
    );
    assert!(
        token_line(&lines).contains("--token clauth=unknown"),
        "a profile named unknown is published: {}",
        lines[0]
    );
}

/// When the foreground field names a pid at all, its answer stands: an
/// unresolved one never falls back to the sweep, so a delegate the pane hosts
/// cannot paint its account on the pane.
#[cfg(unix)]
#[test]
fn an_unresolved_foreground_answer_never_falls_back_to_the_sweep() {
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1001,"ppid":1,"command":"claude"},{"pid":1002,"ppid":1,"command":"claude"}]}}"#;
    let ps =
        "case \"$*\" in\n  *'-o ppid='*) echo 1;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (lines, watcher_spawned) = report_profile_resolve_run_as(
        r#"{"agent":"claude"}"#,
        "off",
        info,
        ps,
        &[(1002, "delegate", "live_session", "claude")],
    );
    assert!(
        lines.is_empty(),
        "the pane takes no account from a delegate when the foreground answer is unresolved: {lines:?}"
    );
    assert!(!watcher_spawned, "and spawns no watcher");
}

/// The compat sweep (a process-info without the foreground field) skips a pid
/// whose parent is `clauth mcp`, so a delegate child's own row never names the
/// pane; the mcp pid itself resolves to the pane's own session.
#[cfg(unix)]
#[test]
fn the_compat_sweep_climbs_through_an_mcp_without_matching_its_rows() {
    let info = r#"{"process_info":{"foreground_processes":[{"pid":1002,"ppid":1003,"command":"claude"},{"pid":1003,"ppid":1001,"command":"clauth"},{"pid":1001,"ppid":1000,"command":"claude"},{"pid":1000,"ppid":1,"command":"clauth"}]}}"#;
    let ps = "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1002') echo 1003;; *' 1003') echo 1001;; *' 1001') echo 1000;; *' 1000') echo 1;; esac;;\n  *'-o args='*) case \"$*\" in *' 1003') echo 'clauth mcp';; *) echo other;; esac;;\nesac\nexit 0\n";
    let lines = report_profile_resolve_run(
        info,
        ps,
        &[
            (1002, "D3", "live_session", "claude"),
            (1003, "uwuclxdy", "live_session", "claude"),
        ],
    );
    assert!(
        token_line(&lines).contains("--token clauth=uwuclxdy"),
        "the sweep skips the delegate child and climbs through the mcp: {}",
        lines[0]
    );
}

/// The sweep's mcp-parent skip also matches an mcp server launched by its
/// full path, with or without arguments.
#[cfg(unix)]
#[test]
fn the_compat_sweep_skips_a_full_path_mcp_parent() {
    let info = r#"{"process_info":{"foreground_processes":[{"pid":1002,"ppid":1003,"command":"claude"},{"pid":1003,"ppid":1001,"command":"clauth"},{"pid":1001,"ppid":1000,"command":"claude"},{"pid":1000,"ppid":1,"command":"clauth"}]}}"#;
    for mcp in ["/usr/bin/clauth mcp", "/usr/bin/clauth mcp --stdio"] {
        let ps = format!(
            "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1002') echo 1003;; *' 1003') echo 1001;; *' 1001') echo 1000;; *' 1000') echo 1;; esac;;\n  *'-o args='*) case \"$*\" in *' 1003') echo '{mcp}';; *) echo other;; esac;;\nesac\nexit 0\n"
        );
        let lines = report_profile_resolve_run(
            info,
            &ps,
            &[
                (1002, "D3", "live_session", "claude"),
                (1003, "uwuclxdy", "live_session", "claude"),
            ],
        );
        assert!(
            token_line(&lines).contains("--token clauth=uwuclxdy"),
            "the sweep skips the delegate child under {mcp:?}: {}",
            lines[0]
        );
    }
}

/// The compat sweep on the `/proc` path: the mcp-parent check reads `/proc`
/// and never runs `ps` (each `ps -o ... -p` scans every process on the host).
/// The delegate child 1002 answers a row of its own, so the parent check is
/// what keeps its account off the pane.
#[cfg(unix)]
#[test]
fn the_proc_walk_compat_sweep_climbs_through_an_mcp_without_ps() {
    let info = r#"{"process_info":{"foreground_processes":[{"pid":1002,"ppid":1003,"command":"claude"},{"pid":1003,"ppid":1001,"command":"clauth"},{"pid":1001,"ppid":1000,"command":"claude"},{"pid":1000,"ppid":1,"command":"clauth"}]}}"#;
    let (lines, ps_calls) = report_profile_resolve_run_proc(
        info,
        &[
            (1000, 1, "clauth start uwuclxdy"),
            (1001, 1000, "claude"),
            (1002, 1003, "claude"),
            (1003, 1001, "clauth mcp --stdio"),
        ],
        &[
            (1002, "D3", "live_session", "claude"),
            (1003, "uwuclxdy", "live_session", "claude"),
        ],
    );
    assert!(
        ps_calls.is_empty(),
        "no ps call on the /proc path: {ps_calls:?}"
    );
    assert!(
        token_line(&lines).contains("--token clauth=uwuclxdy"),
        "the sweep skips the delegate child and climbs through the mcp: {}",
        lines[0]
    );
}

/// The sweep keeps a bare login's answer only while no pid gives a row: a
/// global answer earlier in the process list loses to the session's own row.
#[cfg(unix)]
#[test]
fn the_compat_sweep_prefers_a_row_over_a_global_answer() {
    let info = r#"{"process_info":{"foreground_processes":[{"pid":1001,"ppid":1,"command":"claude"},{"pid":1002,"ppid":1,"command":"clauth"}]}}"#;
    let ps =
        "case \"$*\" in\n  *'-o ppid='*) echo 1;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let lines = report_profile_resolve_run(
        info,
        ps,
        &[
            (1001, "fit", "global", "claude"),
            (1002, "work", "live_session", "claude"),
        ],
    );
    assert!(
        token_line(&lines).contains("--token clauth=work"),
        "the session row outranks the bare login: {}",
        lines[0]
    );
}

/// With no pid giving a row, the sweep takes the first bare-login answer of
/// the pane's own harness rather than falling through to silence.
#[cfg(unix)]
#[test]
fn the_compat_sweep_takes_a_global_answer_when_no_pid_gives_a_row() {
    let info =
        r#"{"process_info":{"foreground_processes":[{"pid":1001,"ppid":1,"command":"claude"}]}}"#;
    let ps =
        "case \"$*\" in\n  *'-o ppid='*) echo 1;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let lines = report_profile_resolve_run(info, ps, &[(1001, "fit", "global", "claude")]);
    assert!(
        token_line(&lines).contains("--token clauth=fit"),
        "the bare login is the compat answer: {}",
        lines[0]
    );
}

/// A codex pane running `clauth start <name>` names that profile: the pid join
/// is harness-blind, and a codex pane gets a watcher like a claude pane, since
/// a codex chain rotates between sessions with no herdr event either.
#[cfg(unix)]
#[test]
fn a_codex_pane_running_a_clauth_session_names_its_profile() {
    let info = r#"{"process_info":{"foreground_process_group_id":1000,"foreground_processes":[{"pid":1000,"ppid":1,"command":"codex"}]}}"#;
    let ps = "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1000') echo 1;; esac;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (lines, watcher_spawned) = report_profile_resolve_run_as(
        r#"{"agent":"codex"}"#,
        "off",
        info,
        ps,
        &[(1000, "work", "live_session", "codex")],
    );
    assert!(
        token_line(&lines).contains("--token clauth=work"),
        "the codex session's profile is published: {}",
        lines[0]
    );
    assert!(watcher_spawned, "a codex pane gets a watcher too");
}

/// A bare codex pane (foreground present, no registered session) answers the
/// ADOPTED login and never the Claude Code account (`fit` here): that is a
/// different harness's account painted on a codex pane.
#[cfg(unix)]
#[test]
fn a_bare_codex_pane_answers_the_adopted_login_never_the_claude_account() {
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1001,"ppid":1,"command":"codex"}]}}"#;
    let ps = "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1001') echo 1;; esac;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (lines, _) = report_profile_resolve_run_as(
        r#"{"agent":"codex"}"#,
        "off",
        info,
        ps,
        &[(1001, "work", "codex_adopted", "codex")],
    );
    assert!(
        token_line(&lines).contains("--token clauth=work"),
        "the adopted profile is published, not the claude account: {}",
        lines[0]
    );
}

/// A bare codex pane whose login is NOT adopted publishes the token clear
/// instead of leaving a stale tag standing: the empty resolution flows through
/// the off-side clear branch, and the Claude Code account (`fit`) never leaks
/// onto it.
#[cfg(unix)]
#[test]
fn an_unadopted_codex_pane_publishes_the_token_clear() {
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1001,"ppid":1,"command":"codex"}]}}"#;
    let ps = "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1001') echo 1;; esac;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (lines, _watcher_spawned) =
        report_profile_resolve_run_as(r#"{"agent":"codex"}"#, "off", info, ps, &[]);
    let line = token_line(&lines);
    assert!(
        line.contains("--clear-token clauth"),
        "an unadopted codex login publishes the token clear: {line}"
    );
    assert!(
        !line.contains("--token"),
        "no token publish beside the clear: {line}"
    );
    assert!(
        !line.contains("clauth=fit"),
        "the claude account never leaks onto a codex pane: {line}"
    );
}

/// The empty resolution still spawns the per-pane watcher through the pidfile
/// gate, so a mid-pane `clauth login <name> --codex` is picked up on the next
/// tick instead of waiting for a herdr event.
#[cfg(unix)]
#[test]
fn an_unadopted_codex_pane_spawns_a_watcher() {
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1001,"ppid":1,"command":"codex"}]}}"#;
    let ps = "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1001') echo 1;; esac;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (_lines, watcher_spawned) =
        report_profile_resolve_run_as(r#"{"agent":"codex"}"#, "off", info, ps, &[]);
    assert!(
        watcher_spawned,
        "an unadopted codex pane still gets a watcher (the spawn gates on pane, not profile)"
    );
}

/// Writes the shared herdr shim for the report→spawned-watcher chain tests:
/// `pane report-metadata` logs its argv and remembers what it published (the
/// `token` and `label` files, cleared by the matching clears), so a later
/// `pane get` reports the metadata herdr now holds; `pane process-info`
/// answers `process_info_answers` times (then fails); and `pane get` answers
/// `get_answers` times with the sandbox's current `agent` file (default
/// `codex`) and that metadata, then fails. The two counters are separate
/// files, so a test bounds the watcher's ticks independently of the resolve
/// probes.
///
/// `pane get` emits the real v0.8.0 shape so a parse regression reds: the
/// `SuccessResponse { id, result }` envelope with `ResponseResult::PaneInfo`
/// (`src/api/schema/response.rs`, `#[serde(tag = "type", rename_all =
/// "snake_case")]`), and inside `pane` the `PaneInfo` fields `agent`
/// (`Option<String>`, omitted when absent), `display_agent`, `tokens` (the
/// `clauth` key omitted when no token stands), and a nested `agent_session`
/// whose `agent` is always present
/// (`src/api/schema/agents.rs` `AgentSessionInfo`) — the nested agent that
/// must never be read. The CLI re-serializes the response through
/// `serde_json::Value` (`src/cli.rs` `print_response`), so every object's
/// keys print SORTED (serde_json has no `preserve_order` here); the shim
/// mirrors that order, not `PaneInfo`'s struct order. The agent file is empty
/// for an idle pane (no top-level `agent`).
#[cfg(unix)]
fn write_herdr_shim(
    home: &crate::testutil::HomeSandbox,
    info: &str,
    process_info_answers: u32,
    get_answers: u32,
) {
    let body = r#"d=$(dirname "$0")
if [ "$1" = pane ] && [ "$2" = report-metadata ]; then
    echo "$*" >> "$d/report.log"
    shift 2
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --token) case "$2" in clauth=*) printf '%s' "${2#clauth=}" > "$d/token" ;; esac; shift 2 ;;
            --clear-token) [ "${2:-}" = clauth ] && rm -f "$d/token"; shift 2 ;;
            --display-agent) printf '%s' "$2" > "$d/label"; shift 2 ;;
            --clear-display-agent) rm -f "$d/label"; shift ;;
            *) shift ;;
        esac
    done
    exit 0
fi
if [ "$1" = pane ] && [ "$2" = process-info ]; then n=$(cat "$d/answered" 2>/dev/null || echo 0); if [ "$n" -ge {PI_ANSWERS} ]; then exit 1; fi; echo $((n+1)) > "$d/answered"; printf '%s\n' '{INFO}'; exit 0; fi
if [ "$1" = pane ] && [ "$2" = get ]; then
    n=$(cat "$d/getcount" 2>/dev/null || echo 0)
    if [ "$n" -ge {GET_ANSWERS} ]; then exit 1; fi
    echo $((n+1)) > "$d/getcount"
    a=$(cat "$d/agent" 2>/dev/null || echo codex)
    tok=$(cat "$d/token" 2>/dev/null || :)
    lab=$(cat "$d/label" 2>/dev/null || :)
    af=""
    [ -n "$a" ] && af="\"agent\":\"$a\","
    lf=""
    [ -n "$lab" ] && lf="\"display_agent\":\"$lab\","
    tf=""
    [ -n "$tok" ] && tf=",\"tokens\":{\"clauth\":\"$tok\"}"
    printf '{"id":"g","result":{"pane":{%s"agent_session":{"agent":"codex","kind":"id","source":"codex","value":"x"},"agent_status":"idle",%s"pane_id":"p1","revision":1%s},"type":"pane_info"}}\n' "$af" "$lf" "$tf"
    exit 0
fi
exit 0
"#;
    write_shim(
        home.home(),
        "herdr",
        &body
            .replace("{INFO}", info)
            .replace("{PI_ANSWERS}", &process_info_answers.to_string())
            .replace("{GET_ANSWERS}", &get_answers.to_string()),
    );
}

/// A sandbox armed for a report→spawned-watcher chain: herdr/ps/clauth shims,
/// a state dir, and the `agent` file the herdr shim's `pane get` reads (the
/// pane's live agent, mutable mid-run to model a harness transition).
#[cfg(unix)]
struct ChainSetup {
    home: crate::testutil::HomeSandbox,
    report: std::path::PathBuf,
    agent_file: std::path::PathBuf,
}

/// The chain tests' `clauth` shim: `which --pid` answers what the real
/// resolver would for the pane's CURRENT live agent (the sandbox's `agent`
/// file, which the watcher re-reads every tick), with the base three-field
/// `--json` shape; the config knobs answer the sandbox's `pane_tag` and
/// `border_label` files. Every call appends its argv to `clauth-calls`, so a
/// test counts the starts a round makes. The chain tests pin the watcher's
/// re-report, its quiet unchanged round, and the clear, never the join.
#[cfg(unix)]
fn chain_clauth_shim(border_label: &str) -> String {
    format!(
        r#"d=$(dirname "$0")
echo "$*" >> "$d/clauth-calls"
if [ "$1" = which ]; then
    agent=$(cat "$d/agent" 2>/dev/null)
    profile=""
    source=""
    harness=""
    case "$agent" in
        claude) profile=$(cat "$d/claude_profile" 2>/dev/null || echo fit); source=global; harness=claude ;;
        codex)
            harness=codex
            link=$(readlink "$HOME/.codex/auth.json" 2>/dev/null) || link=""
            case "$link" in
                "$HOME/.clauth/profiles/"*/auth.json)
                    p=${{link#"$HOME/.clauth/profiles/"}}
                    p=${{p%/auth.json}}
                    case "$p" in '' | */*) ;; *) profile=$p source=codex_adopted ;; esac
                    ;;
            esac
            ;;
    esac
    if [ "$4" = --json ]; then
        if [ -n "$profile" ]; then
            printf '{{"profile":"%s","source":"%s","harness":"%s"}}\n' "$profile" "$source" "$harness"
        else
            printf '{{"profile":null,"source":null,"harness":null}}\n'
        fi
    elif [ -n "$profile" ]; then
        printf '%s\n' "$profile"
    fi
    exit 0
fi
case "$1:$4" in
  herdr:pane_tag) cat "$d/pane_tag" 2>/dev/null || echo on ;;
  herdr:border_label) cat "$d/border_label" 2>/dev/null || echo {border_label} ;;
  herdr:tag_watch_secs) echo 1 ;;
esac
exit 0
"#
    )
}

#[cfg(unix)]
fn chain_setup(adopted_codex: Option<&str>, initial_agent: &str) -> ChainSetup {
    chain_setup_labeled(adopted_codex, initial_agent, "off")
}

/// [`chain_setup`] with the `border_label` knob spelled by the caller: `on`
/// makes the report publish (and clear) the display-agent artifact, the knob
/// whose label is what herdr reacts to when the watcher clears an idle pane.
#[cfg(unix)]
fn chain_setup_labeled(
    adopted_codex: Option<&str>,
    initial_agent: &str,
    border_label: &str,
) -> ChainSetup {
    let home = crate::testutil::HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".clauth/live_sessions")).expect("sessions dir");
    if let Some(name) = adopted_codex {
        let store = home.home().join(".clauth/profiles").join(name);
        std::fs::create_dir_all(&store).expect("profile store");
        std::fs::write(store.join("auth.json"), "{}").expect("chain written");
        let codex = home.home().join(".codex");
        std::fs::create_dir_all(&codex).expect("codex home");
        std::os::unix::fs::symlink(store.join("auth.json"), codex.join("auth.json"))
            .expect("adopted link");
    }
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1001,"ppid":1,"command":"codex"}]}}"#;
    write_herdr_shim(&home, info, 50, 50);
    let agent_file = home.home().join("agent");
    std::fs::write(&agent_file, initial_agent).expect("agent written");
    std::fs::write(home.home().join("pane_tag"), "on").expect("pane_tag knob written");
    std::fs::write(home.home().join("border_label"), border_label)
        .expect("border_label knob written");
    write_shim(
        home.home(),
        "ps",
        "case \"$*\" in\n  *'-o ppid='*) echo 1;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n",
    );
    write_shim(home.home(), "clauth", &chain_clauth_shim(border_label));
    std::fs::create_dir_all(home.home().join("state")).expect("state dir");
    let report = home.home().join("report.log");
    ChainSetup {
        home,
        report,
        agent_file,
    }
}

#[cfg(unix)]
fn chain_report(setup: &ChainSetup, event_json: &str) {
    let _ = chain_report_out(setup, event_json);
}

/// [`chain_report`], returning the script's stdout: the profile name it
/// printed, empty for an agentless pane (which is what the `clauth.which`
/// action shows).
#[cfg(unix)]
fn chain_report_out(setup: &ChainSetup, event_json: &str) -> String {
    let out = std::process::Command::new("sh")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/herdr-plugin/report-profile.sh"
        ))
        .env("HERDR_BIN_PATH", setup.home.home().join("herdr"))
        .env("HERDR_PLUGIN_ID", "clauth")
        .env("HERDR_PANE_ID", "p1")
        .env("HERDR_PLUGIN_EVENT_JSON", event_json)
        .env("HERDR_PLUGIN_CONTEXT_JSON", "")
        .env("HERDR_PLUGIN_STATE_DIR", setup.home.home().join("state"))
        // Never the host's /proc: see `report_profile_resolve_run_in`.
        .env("CLAUTH_PROC_ROOT", setup.home.home().join("proc"))
        .env("HOME", setup.home.home())
        .env_remove("CODEX_HOME")
        .env(
            "PATH",
            format!(
                "{}:{}",
                setup.home.home().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("report-profile.sh runs");
    assert!(
        out.status.success(),
        "the report exits 0: stderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

#[cfg(unix)]
fn chain_lines(setup: &ChainSetup) -> Vec<String> {
    std::fs::read_to_string(&setup.report)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// Ends a chain test's watcher: the pane now runs something other than claude
/// or codex, so the watcher clears the tag and exits on its next tick,
/// releasing the pidfile. Joined before the sandbox drops (see `join_watcher`).
#[cfg(unix)]
fn chain_stop(setup: &ChainSetup) {
    std::fs::write(&setup.agent_file, "shell").expect("agent switched");
    join_watcher(&setup.home.home().join("state"), "p1");
}

/// Waits (bounded, as a hang detector) until `pred` holds over the report
/// log's current lines, returning the lines it last read.
#[cfg(unix)]
fn wait_until(setup: &ChainSetup, pred: impl Fn(&[String]) -> bool) -> Vec<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut lines = Vec::new();
    while std::time::Instant::now() < deadline {
        lines = chain_lines(setup);
        if pred(&lines) {
            return lines;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    lines
}

/// Every `clauth` shim call logged through `chain_clauth_shim`: one argv line
/// per process start.
#[cfg(unix)]
fn clauth_calls(setup: &ChainSetup) -> Vec<String> {
    std::fs::read_to_string(setup.home.home().join("clauth-calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// How many `sleep <secs>` calls the watcher's `sleep` shim has logged: with
/// [`write_sleep_shim`] installed, one per finished round.
#[cfg(unix)]
fn sleep_calls(setup: &ChainSetup, secs: &str) -> usize {
    std::fs::read_to_string(setup.home.home().join("sleeps"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.split_once(' ').is_some_and(|(s, _)| s == secs))
        .count()
}

/// Waits (bounded, as a hang detector) until the watcher has started at least
/// `at_least` interval sleeps of `secs`, i.e. finished that many rounds.
#[cfg(unix)]
fn wait_for_sleeps(setup: &ChainSetup, secs: &str, at_least: usize) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while sleep_calls(setup, secs) < at_least && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        sleep_calls(setup, secs) >= at_least,
        "the watcher finished {at_least} rounds"
    );
}

/// A pane that ran an unadopted codex and then a bare `claude` keeps the
/// Claude Code account on its tag: the watcher spawned for the codex pane's
/// empty resolution resets to the live claude agent and leaves the claude
/// hook's tag standing. Each tick the watcher re-reads the pane's live agent,
/// resolves claude for it, and sees the pane already shows `clauth=fit`, so it
/// never publishes the codex clear on top.
#[cfg(unix)]
#[test]
fn a_codex_watcher_never_clears_the_claude_tag_that_follows_it() {
    let setup = chain_setup(None, "codex");
    chain_report(&setup, r#"{"agent":"codex"}"#);
    std::fs::write(&setup.agent_file, "claude").expect("agent switched");
    chain_report(&setup, r#"{"agent":"claude"}"#);
    let ticked = pane_get_calls(&setup) + 2;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while pane_get_calls(&setup) < ticked && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        pane_get_calls(&setup) >= ticked,
        "the watcher ticked twice after the claude hook"
    );
    let lines = chain_lines(&setup);
    assert!(
        lines
            .first()
            .is_some_and(|l| l.contains("--clear-token clauth")),
        "the unadopted codex hook cleared first: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .skip(1)
            .all(|l| l.contains("--token clauth=fit") && !l.contains("--clear-token")),
        "every publish after the codex clear is the claude tag, never a clear: {lines:?}"
    );
    chain_stop(&setup);
}

/// A watcher spawned under claude follows the pane to codex: once the pane's
/// live agent reads codex, the watcher re-reports the adopted codex profile,
/// never the claude-arm `fit` it was spawned with.
#[cfg(unix)]
#[test]
fn a_claude_watcher_reports_the_codex_pane_as_codex() {
    let setup = chain_setup(Some("work"), "claude");
    chain_report(&setup, r#"{"agent":"claude"}"#);
    std::fs::write(&setup.agent_file, "codex").expect("agent switched");
    let lines = wait_until(&setup, |ls| {
        ls.last().is_some_and(|l| l.contains("--token clauth=work"))
    });
    assert!(
        lines
            .last()
            .is_some_and(|l| l.contains("--token clauth=work")),
        "the claude-spawned watcher follows the pane to codex: {lines:?}"
    );
    chain_stop(&setup);
}

/// A watcher whose pane now runs an agent other than claude or codex publishes
/// the clear and exits, releasing its pidfile: an idle pane stops showing an
/// account instead of keeping a stale one forever.
#[cfg(unix)]
#[test]
fn the_watcher_clears_and_exits_when_the_pane_runs_another_agent() {
    let setup = chain_setup(Some("work"), "codex");
    chain_report(&setup, r#"{"agent":"codex"}"#);
    std::fs::write(&setup.agent_file, "cursor").expect("agent switched");
    let lines = wait_until(&setup, |ls| {
        ls.last()
            .is_some_and(|l| l.contains("--clear-token clauth"))
    });
    assert!(
        lines
            .last()
            .is_some_and(|l| l.contains("--clear-token clauth")),
        "the watcher clears the tag when the pane runs another agent: {lines:?}"
    );
    join_watcher(&setup.home.home().join("state"), "p1");
}

/// An idle pane whose `pane get` record carries a persisted `agent_session`
/// (its own `agent` field omitted as `None`) reads as having NO live agent:
/// the watcher clears the tag and exits rather than answering the session's
/// `codex`. The shim's `pane get` prints `agent_session.agent = "codex"` with
/// no top-level `agent`, the exact shape a greedy `.*"agent":"` misreads.
#[cfg(unix)]
#[test]
fn an_idle_pane_with_a_persisted_codex_session_clears_and_exits() {
    let setup = chain_setup(Some("work"), "codex");
    chain_report(&setup, r#"{"agent":"codex"}"#);
    std::fs::write(&setup.agent_file, "").expect("agent cleared");
    let lines = wait_until(&setup, |ls| {
        ls.last()
            .is_some_and(|l| l.contains("--clear-token clauth"))
    });
    assert!(
        lines
            .last()
            .is_some_and(|l| l.contains("--clear-token clauth")),
        "the idle pane clears the tag instead of answering the session's codex: {lines:?}"
    );
    join_watcher(&setup.home.home().join("state"), "p1");
}

/// G1: with `border_label` on, the watcher's exit clear on an idle pane makes
/// herdr re-emit an agentless `pane.agent_status_changed` event (its own
/// display-agent label changed). The hook re-runs the report; it must publish
/// the clear again, never the claude-arm account, so the idle pane stays
/// untagged. Drives the real report → watcher chain, then the follow-on event.
#[cfg(unix)]
#[test]
fn an_agentless_status_event_after_the_watchers_exit_clear_leaves_the_pane_untagged() {
    let setup = chain_setup_labeled(Some("work"), "codex", "on");
    chain_report(&setup, r#"{"agent":"codex"}"#);
    assert!(
        chain_lines(&setup)
            .first()
            .is_some_and(|l| l.contains("--token clauth=work")),
        "the adopted codex pane is tagged first: {:?}",
        chain_lines(&setup)
    );
    // The pane goes idle; the watcher clears both artifacts and exits on its
    // next tick (its pidfile disappears, the join's outcome wait).
    std::fs::write(&setup.agent_file, "").expect("pane goes idle");
    let cleared = wait_until(&setup, |ls| {
        ls.last()
            .is_some_and(|l| l.contains("--clear-token clauth"))
    });
    assert!(
        cleared
            .last()
            .is_some_and(|l| l.contains("--clear-token clauth")),
        "the watcher clears the tag on the idle pane: {cleared:?}"
    );
    join_watcher(&setup.home.home().join("state"), "p1");
    // herdr answers the display-agent clear with an agentless status event; the
    // hook re-runs and must not re-paint the global claude account.
    chain_report(
        &setup,
        r#"{"event":"pane_agent_status_changed","data":{"type":"pane_agent_status_changed","pane_id":"p1","workspace_id":"w1","agent_status":"unknown"}}"#,
    );
    let lines = chain_lines(&setup);
    assert_eq!(
        lines.last().map(String::as_str),
        Some("pane report-metadata p1 --source clauth --clear-token clauth --clear-display-agent"),
        "the agentless event after the watcher's exit clear leaves the pane untagged: {lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("clauth=fit")),
        "the claude-arm account never reaches the idle pane: {lines:?}"
    );
}

/// A pane whose own `agent` is `claude` but whose persisted `agent_session` is
/// `codex` tags as claude: the live-agent read must return the pane's own
/// top-level `agent`, never the nested session record.
#[cfg(unix)]
#[test]
fn a_claude_pane_with_a_persisted_codex_session_tags_as_claude() {
    let setup = chain_setup(Some("work"), "claude");
    chain_report(&setup, "");
    let lines = chain_lines(&setup);
    assert!(
        lines
            .first()
            .is_some_and(|l| l.contains("--token clauth=fit")),
        "the pane's own claude agent wins over the codex session record: {lines:?}"
    );
    assert!(
        lines.iter().all(|l| !l.contains("clauth=work")),
        "the codex session record never reaches the tag: {lines:?}"
    );
    chain_stop(&setup);
}

/// The `clauth.which` action carries no event agent (only the focused pane),
/// so a codex pane would fall to the claude arm and get the Claude Code
/// account. The pane's live agent is read instead: the action tags a codex
/// pane with its adopted codex profile, never `fit`.
#[cfg(unix)]
#[test]
fn the_which_action_tags_a_codex_pane_with_the_codex_account() {
    let setup = chain_setup(Some("work"), "codex");
    chain_report(&setup, "");
    let lines = chain_lines(&setup);
    assert!(
        lines
            .first()
            .is_some_and(|l| l.contains("--token clauth=work")),
        "the which action tags the codex pane with the codex account: {lines:?}"
    );
    assert!(
        lines.iter().all(|l| !l.contains("clauth=fit")),
        "the claude account never reaches a codex pane: {lines:?}"
    );
    chain_stop(&setup);
}

/// The `clauth.which` action carries no event agent and reads the focused
/// pane's live agent; a plain shell (none) publishes both clears, spawns no
/// watcher, and prints nothing — where it once named the global claude
/// account.
#[cfg(unix)]
#[test]
fn the_which_action_on_an_agentless_pane_publishes_the_clears_and_prints_nothing() {
    let setup = chain_setup(None, "");
    let stdout = chain_report_out(&setup, "");
    assert_eq!(stdout, "", "an agentless pane shows no account: {stdout:?}");
    assert_eq!(
        chain_lines(&setup),
        vec![
            "pane report-metadata p1 --source clauth --clear-token clauth --clear-display-agent"
                .to_string()
        ],
        "the which action clears both artifacts instead of painting the global account"
    );
    assert!(
        !setup.home.home().join("state/watch-p1.pid").exists(),
        "and spawns no watcher"
    );
}

/// The TUI knob push re-runs the reporter per pane with the pane id set and
/// the event/context JSON cleared (`rerun_pane_report`); on a pane running
/// another agent (cursor, which spends no clauth account) it publishes the
/// same clears and spawns no watcher, so toggling a knob never paints the
/// global account onto a non-claude/codex pane.
#[cfg(unix)]
#[test]
fn the_tui_knob_push_rerun_on_an_agentless_pane_publishes_the_clears() {
    let setup = chain_setup(None, "cursor");
    let stdout = chain_report_out(&setup, "");
    assert_eq!(
        stdout, "",
        "the knob push's resolve prints nothing: {stdout:?}"
    );
    assert_eq!(
        chain_lines(&setup),
        vec![
            "pane report-metadata p1 --source clauth --clear-token clauth --clear-display-agent"
                .to_string()
        ],
        "the knob push clears both artifacts instead of painting the global account"
    );
    assert!(
        !setup.home.home().join("state/watch-p1.pid").exists(),
        "and spawns no watcher"
    );
}

/// A hooked event that names no agent (herdr's `pane.agent_status_changed`
/// with `agent` omitted on an idle pane) publishes the clears and spawns no
/// watcher, never the claude-arm account.
#[cfg(unix)]
#[test]
fn a_hook_on_an_agentless_event_publishes_the_clears() {
    let setup = chain_setup_labeled(None, "", "on");
    chain_report(
        &setup,
        r#"{"event":"pane_agent_status_changed","data":{"type":"pane_agent_status_changed","pane_id":"p1","workspace_id":"w1","agent_status":"unknown"}}"#,
    );
    assert_eq!(
        chain_lines(&setup),
        vec![
            "pane report-metadata p1 --source clauth --clear-token clauth --clear-display-agent"
                .to_string()
        ],
        "an agentless event clears both artifacts, never the claude arm"
    );
    assert!(
        !setup.home.home().join("state/watch-p1.pid").exists(),
        "and spawns no watcher"
    );
}

/// A release event names the agent that just exited (herdr's
/// `pane.agent_detected {agent, released:true}`), so the hook must trust the
/// pane's live agent over the event's: when `pane get` names no agent, the
/// exited agent's account is not re-published — the pane gets the clears and
/// no watcher.
#[cfg(unix)]
#[test]
fn a_released_event_on_a_pane_that_now_runs_no_agent_publishes_the_clears() {
    let setup = chain_setup(None, "");
    chain_report(
        &setup,
        r#"{"event":"pane_agent_detected","data":{"type":"pane_agent_detected","pane_id":"p1","workspace_id":"w1","agent":"claude","released":true}}"#,
    );
    let lines = chain_lines(&setup);
    assert_eq!(
        lines,
        vec![
            "pane report-metadata p1 --source clauth --clear-token clauth --clear-display-agent"
                .to_string()
        ],
        "the released event's exited agent is not re-published: {lines:?}"
    );
    assert!(
        !setup.home.home().join("state/watch-p1.pid").exists(),
        "and spawns no watcher"
    );
}

/// A failed `pane get` (non-zero exit) is not a definitive "no agent": the
/// `clauth.which` action (no event agent) must keep the pane's last tag rather
/// than clear it. It publishes nothing and spawns no watcher.
#[cfg(unix)]
#[test]
fn a_pane_get_failure_on_a_tagged_pane_publishes_nothing() {
    let home = crate::testutil::HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".clauth/live_sessions")).expect("sessions dir");
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1001,"ppid":1,"command":"claude"}]}}"#;
    write_shim(
        home.home(),
        "herdr",
        &format!(
            "if [ \"$1\" = pane ] && [ \"$2\" = report-metadata ]; then echo \"$*\" >> \"$(dirname \"$0\")/report.log\"; exit 0; fi\nif [ \"$1\" = pane ] && [ \"$2\" = process-info ]; then printf '%s\\n' '{info}'; exit 0; fi\nif [ \"$1\" = pane ] && [ \"$2\" = get ]; then exit 1; fi\nexit 0\n"
        ),
    );
    write_shim(
        home.home(),
        "ps",
        "case \"$*\" in\n  *'-o ppid='*) echo 1;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n",
    );
    write_shim(
        home.home(),
        "clauth",
        &clauth_shim(&[(1001, "fit", "global", "claude")], "on", "off"),
    );
    let out = std::process::Command::new("sh")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/herdr-plugin/report-profile.sh"
        ))
        .env("HERDR_BIN_PATH", home.home().join("herdr"))
        .env("HERDR_PLUGIN_ID", "clauth")
        .env("HERDR_PANE_ID", "p1")
        .env_remove("HERDR_PLUGIN_EVENT_JSON")
        .env("HERDR_PLUGIN_STATE_DIR", home.home().join("state"))
        // Never the host's /proc: see `report_profile_resolve_run_in`.
        .env("CLAUTH_PROC_ROOT", home.home().join("proc"))
        .env("HOME", home.home())
        .env_remove("CODEX_HOME")
        .env(
            "PATH",
            format!(
                "{}:{}",
                home.home().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("report-profile.sh runs");
    assert!(
        out.status.success(),
        "the report exits 0: stderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty(),
        "a failed pane get prints nothing: {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
    let lines: Vec<String> = std::fs::read_to_string(home.home().join("report.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    assert!(
        lines.is_empty(),
        "a failed pane get publishes nothing, so the last tag stays: {lines:?}"
    );
    assert!(
        !home.home().join("state/watch-p1.pid").exists(),
        "and spawns no watcher"
    );
}

/// A claude-arm failure (`clauth which --pid` exiting non-zero) is not a
/// definitive empty resolution: it publishes nothing and spawns no watcher,
/// whatever the caller. A non-zero exit is the answer that could not be read,
/// where an exit-0 JSON answer with a null profile is the definitive empty.
#[cfg(unix)]
#[test]
fn a_claude_arm_failure_publishes_nothing_and_spawns_no_watcher() {
    let home = crate::testutil::HomeSandbox::new();
    std::fs::create_dir_all(home.home().join(".clauth/live_sessions")).expect("sessions dir");
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1001,"ppid":1,"command":"claude"}]}}"#;
    write_shim(
        home.home(),
        "herdr",
        &format!(
            "if [ \"$1\" = pane ] && [ \"$2\" = report-metadata ]; then echo \"$*\" >> \"$(dirname \"$0\")/report.log\"; exit 0; fi\nif [ \"$1\" = pane ] && [ \"$2\" = process-info ]; then printf '%s\\n' '{info}'; exit 0; fi\nif [ \"$1\" = pane ] && [ \"$2\" = get ]; then exit 1; fi\nexit 0\n"
        ),
    );
    write_shim(
        home.home(),
        "ps",
        "case \"$*\" in\n  *'-o ppid='*) echo 1;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n",
    );
    write_shim(
        home.home(),
        "clauth",
        "if [ \"$1\" = which ]; then exit 1; fi\ncase \"$1:$4\" in\n  herdr:pane_tag) echo on ;;\n  herdr:border_label) echo off ;;\n  herdr:tag_watch_secs) echo 1 ;;\nesac\nexit 0\n",
    );
    let out = std::process::Command::new("sh")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/herdr-plugin/report-profile.sh"
        ))
        .env("HERDR_BIN_PATH", home.home().join("herdr"))
        .env("HERDR_PLUGIN_ID", "clauth")
        .env("HERDR_PANE_ID", "p1")
        .env("HERDR_PLUGIN_EVENT_JSON", r#"{"agent":"claude"}"#)
        .env("HERDR_PLUGIN_STATE_DIR", home.home().join("state"))
        // Never the host's /proc: see `report_profile_resolve_run_in`.
        .env("CLAUTH_PROC_ROOT", home.home().join("proc"))
        .env("HOME", home.home())
        .env_remove("CODEX_HOME")
        .env(
            "PATH",
            format!(
                "{}:{}",
                home.home().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .expect("report-profile.sh runs");
    assert!(
        out.status.success(),
        "the report exits 0: stderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<String> = std::fs::read_to_string(home.home().join("report.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    assert!(
        lines.is_empty(),
        "a claude-arm failure publishes nothing: {lines:?}"
    );
    assert!(
        !home.home().join("state/watch-p1.pid").exists(),
        "and spawns no watcher"
    );
}

/// An empty (definitive) codex resolution with `border_label` on publishes the
/// display-agent clear too: the argv is pinned by equality, so a dropped
/// `[ -n "$profile" ]` guard on the display-agent branch reds.
#[cfg(unix)]
#[test]
fn an_empty_codex_resolution_with_border_label_on_publishes_the_display_agent_clear() {
    let info = r#"{"process_info":{"foreground_process_group_id":1001,"foreground_processes":[{"pid":1001,"ppid":1,"command":"codex"}]}}"#;
    let ps = "case \"$*\" in\n  *'-o ppid='*) case \"$*\" in *' 1001') echo 1;; esac;;\n  *'-o args='*) echo other;;\nesac\nexit 0\n";
    let (lines, _watcher_spawned) =
        report_profile_resolve_run_as(r#"{"agent":"codex"}"#, "on", info, ps, &[]);
    let line = token_line(&lines);
    assert_eq!(
        line, "pane report-metadata p1 --source clauth --clear-token clauth --clear-display-agent",
        "the empty resolution publishes both clears in one call: {line}"
    );
}

/// A `clauth delete <name>` detaches the adopted login's link with no herdr
/// event, so the stale `clauth=<name>` tag would stand until the pane closed.
/// The spawned watcher's re-report resolves the now-empty profile and
/// publishes the token clear on its next tick. Drives the real
/// `report-profile.sh` → spawned `watch-profile.sh` chain and removes the
/// sandbox link mid-run, modeling `detach_operator_auth_slot`'s `remove_file`.
#[cfg(unix)]
#[test]
fn a_deleted_adopted_login_clears_the_tag_on_the_watchers_next_tick() {
    let setup = chain_setup(Some("work"), "codex");
    chain_report(&setup, r#"{"agent":"codex"}"#);
    let before = chain_lines(&setup);
    assert!(
        before
            .first()
            .is_some_and(|l| l.contains("--token clauth=work")),
        "the adopted login was tagged before the delete: {before:?}"
    );
    std::fs::remove_file(setup.home.home().join(".codex/auth.json"))
        .expect("detach removes the link");
    let lines = wait_until(&setup, |ls| {
        ls.last()
            .is_some_and(|l| l.contains("--clear-token clauth"))
    });
    assert!(
        lines
            .last()
            .is_some_and(|l| l.contains("--clear-token clauth")),
        "the deleted adoption clears the tag on the watcher's next tick: {lines:?}"
    );
    chain_stop(&setup);
}

/// A mid-pane `clauth login <name> --codex` creates the adopted link with no
/// herdr event. With a watcher already spawned for the empty resolution, the
/// adoption is picked up on its next tick and the token publish replaces the
/// earlier clear. Drives the real `report-profile.sh` → spawned
/// `watch-profile.sh` chain and creates the sandbox link mid-run.
#[cfg(unix)]
#[test]
fn the_spawned_watcher_picks_up_a_mid_pane_adoption() {
    let setup = chain_setup(None, "codex");
    chain_report(&setup, r#"{"agent":"codex"}"#);
    let before = chain_lines(&setup);
    assert!(
        before
            .first()
            .is_some_and(|l| l.contains("--clear-token clauth")),
        "the empty resolution cleared the tag before the adoption: {before:?}"
    );
    let store = setup.home.home().join(".clauth/profiles/work");
    std::fs::create_dir_all(&store).expect("profile store");
    std::fs::write(store.join("auth.json"), "{}").expect("chain written");
    let codex = setup.home.home().join(".codex");
    std::fs::create_dir_all(&codex).expect("codex home");
    std::os::unix::fs::symlink(store.join("auth.json"), codex.join("auth.json"))
        .expect("adopted link");
    let lines = wait_until(&setup, |ls| {
        ls.last().is_some_and(|l| l.contains("--token clauth=work"))
    });
    assert!(
        lines
            .last()
            .is_some_and(|l| l.contains("--token clauth=work")),
        "the spawned watcher picks up the mid-pane adoption: {lines:?}"
    );
    chain_stop(&setup);
}

/// The foreground-field parse, pinned against the REAL 0.8.2 process-info
/// shape (captured 2026-09-03): the sed program is extracted from
/// `report-profile.sh`'s source, so the pin reds when the script's pattern
/// drifts from the shape instead of leaving a second spelling that can
/// disagree with the script.
#[cfg(unix)]
#[test]
fn the_fg_sed_reads_the_real_process_info_shape() {
    let script = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/herdr-plugin/report-profile.sh"
    ))
    .expect("report-profile.sh reads");
    let fg_line = script
        .lines()
        .find(|l| l.contains("foreground_process_group_id") && l.contains("sed -n"))
        .expect("the fg sed line exists");
    let fg_prog = fg_line
        .split_once("sed -n '")
        .expect("single-quoted program")
        .1
        .split('\'')
        .next()
        .expect("program body");

    // The real 0.8.2 bytes: `process_info` carries the field before the
    // process array, compact JSON, one line.
    let real = r#"{"id":"cli:pane:process_info","result":{"process_info":{"foreground_process_group_id":1822495,"foreground_processes":[{"argv":["clauth","start","uwuclxdy","--effort","max","/handoff reusable: resume nyatrade queue. read @docs/handoff-state.md first, then the handoff skill's runner protocol from step 1."],"cmdline":"clauth start uwuclxdy --effort max /handoff reusable: resume nyatrade queue. read @docs/handoff-state.md first, then the handoff skill's runner protocol from step 1.","pid":1822495,"ppid":2719707,"cwd":"/home/uwuclxdy/repos/py/nyatrade"}]}}}"#;
    // The capture ends without a trailing newline, and the script consumes the
    // answer through command substitution, so the pin compares trimmed.
    assert_eq!(
        sed_pipe(real, fg_prog).trim(),
        "1822495",
        "the fg sed resolves the real shape"
    );
}

#[test]
fn snapshot_rects_read_herdr_091_layouts() {
    // herdr 0.9.1 (measured 2026-09-26): `panes[]` carries no rect, each pane's
    // rect lives under `layouts[].panes[]`. Without the fallback every pane
    // reads as rect-less and the terminal stream route answers 404.
    let real = r#"{"id":"cli:api:snapshot","result":{"snapshot":{"layouts":[{"panes":[{"focused":true,"pane_id":"w1:p2","rect":{"height":40,"width":120,"x":0,"y":0}}]}],"panes":[{"agent":"claude","agent_status":"blocked","pane_id":"w1:p2","tab_id":"w1:t2","workspace_id":"w1"},{"pane_id":"w1:p9"}]}}}"#;
    let rects = parse_snapshot_rects(real.as_bytes()).expect("the envelope parses");
    let rect = |id: &str| {
        rects
            .iter()
            .find(|(pane, _)| pane == id)
            .and_then(|(_, rect)| rect.as_ref())
            .map(|r| (r.width, r.height))
    };
    assert_eq!(rect("w1:p2"), Some((120, 40)), "the layout rect is found");
    assert_eq!(rect("w1:p9"), None, "a pane with no layout stays rect-less");

    // The older shape, a rect on the pane itself, still wins.
    let older = r#"{"result":{"snapshot":{"panes":[{"pane_id":"w1:p1","rect":{"width":80,"height":24}}]}}}"#;
    let rects = parse_snapshot_rects(older.as_bytes()).expect("the older envelope parses");
    assert_eq!(
        rects[0].1.as_ref().map(|r| (r.width, r.height)),
        Some((80, 24))
    );
}

// ── watcher rounds: quiet when unchanged, re-publish on change or loss ──────

/// A round in which nothing changed sends no `report-metadata`, and reads the
/// account and both knob settings through the base clauth calls: one
/// `which --pid --json` and one `herdr config get` per knob. Pinned over three
/// finished rounds: no publish line appears, and every logged clauth call is
/// those three.
#[cfg(unix)]
#[test]
fn an_unchanged_watcher_round_sends_no_report_metadata() {
    let setup = chain_setup_labeled(Some("work"), "claude", "on");
    write_sleep_shim(&setup);
    chain_report(&setup, r#"{"agent":"claude"}"#);
    wait_for_sleeps(&setup, "1", 1);
    let lines_before = chain_lines(&setup).len();
    let calls_before = clauth_calls(&setup).len();
    wait_for_sleeps(&setup, "1", 4);
    assert_eq!(
        chain_lines(&setup).len(),
        lines_before,
        "an unchanged round sends no report-metadata: {:?}",
        chain_lines(&setup)
    );
    let calls = clauth_calls(&setup);
    let round_calls = &calls[calls_before..];
    let complete = round_calls.len() / 3 * 3;
    assert!(complete >= 3, "the watcher ran a round: {round_calls:?}");
    for chunk in round_calls[..complete].chunks(3) {
        assert_eq!(
            chunk,
            [
                "which --pid 1001 --json",
                "herdr config get pane_tag",
                "herdr config get border_label",
            ],
            "each round reads the account and both knobs: {round_calls:?}"
        );
    }
    chain_stop(&setup);
}

/// Flipping `border_label` or `pane_tag` reaches the pane on the next watcher
/// round: label on adds `--display-agent`, `pane_tag` off clears only the
/// token, and both off clears both artifacts.
#[cfg(unix)]
#[test]
fn a_knob_flip_publishes_on_the_next_watcher_round() {
    let setup = chain_setup_labeled(Some("work"), "claude", "off");
    write_sleep_shim(&setup);
    chain_report(&setup, r#"{"agent":"claude"}"#);
    wait_for_sleeps(&setup, "1", 1);
    let lines_before = chain_lines(&setup).len();

    std::fs::write(setup.home.home().join("border_label"), "on").expect("knob flipped");
    let sleeps = sleep_calls(&setup, "1");
    wait_for_sleeps(&setup, "1", sleeps + 1);
    let after_label = wait_until(&setup, |ls| ls.len() > lines_before);
    assert_eq!(
        after_label.len(),
        lines_before + 1,
        "the flip publishes once: {after_label:?}"
    );
    assert!(
        after_label
            .last()
            .is_some_and(|l| l.contains("--token clauth=fit") && l.contains("--display-agent fit")),
        "the border label lands on the next round: {after_label:?}"
    );

    let sleeps = sleep_calls(&setup, "1");
    std::fs::write(setup.home.home().join("pane_tag"), "off").expect("knob flipped");
    wait_for_sleeps(&setup, "1", sleeps + 1);
    let after_tag = wait_until(&setup, |ls| ls.len() > after_label.len());
    assert_eq!(
        after_tag.len(),
        after_label.len() + 1,
        "the flip publishes once: {after_tag:?}"
    );
    assert!(
        after_tag.last().is_some_and(
            |l| l.contains("--clear-token clauth") && l.contains("--display-agent fit")
        ),
        "pane_tag off clears the token and keeps the label: {after_tag:?}"
    );

    let sleeps = sleep_calls(&setup, "1");
    std::fs::write(setup.home.home().join("border_label"), "off").expect("knob flipped");
    wait_for_sleeps(&setup, "1", sleeps + 1);
    let after_off = wait_until(&setup, |ls| ls.len() > after_tag.len());
    assert!(
        after_off.last().is_some_and(
            |l| l.contains("--clear-token clauth") && l.contains("--clear-display-agent")
        ),
        "both knobs off clears both artifacts on the next round: {after_off:?}"
    );
    chain_stop(&setup);
}

/// A claude pane's account changing with no herdr event (a bare `claude`
/// following a `clauth switch`) reaches the tag on the next watcher round.
#[cfg(unix)]
#[test]
fn a_claude_account_change_publishes_on_the_next_watcher_round() {
    let setup = chain_setup(Some("work"), "claude");
    write_sleep_shim(&setup);
    chain_report(&setup, r#"{"agent":"claude"}"#);
    wait_for_sleeps(&setup, "1", 1);
    let lines_before = chain_lines(&setup).len();
    std::fs::write(setup.home.home().join("claude_profile"), "second").expect("account switched");
    let sleeps = sleep_calls(&setup, "1");
    wait_for_sleeps(&setup, "1", sleeps + 1);
    let lines = wait_until(&setup, |ls| ls.len() > lines_before);
    assert_eq!(
        lines.len(),
        lines_before + 1,
        "the account change publishes once: {lines:?}"
    );
    assert!(
        lines
            .last()
            .is_some_and(|l| l.contains("--token clauth=second")),
        "the new account lands on the next round: {lines:?}"
    );
    chain_stop(&setup);
}

/// A tag herdr lost by itself (metadata cleared, as after a herdr restart)
/// reads missing from `pane get`, so the next watcher round restores both
/// artifacts at once — inside the 60 s bound with room to spare.
#[cfg(unix)]
#[test]
fn a_tag_herdr_lost_returns_on_the_next_watcher_round() {
    let setup = chain_setup_labeled(Some("work"), "codex", "on");
    write_sleep_shim(&setup);
    chain_report(&setup, r#"{"agent":"codex"}"#);
    let first = chain_lines(&setup);
    assert_eq!(first.len(), 1, "the hook publishes once: {first:?}");
    assert!(
        first[0].contains("--token clauth=work") && first[0].contains("--display-agent work"),
        "the adopted codex pane is tagged and labelled first: {first:?}"
    );
    wait_for_sleeps(&setup, "1", 1);
    let lost_at = std::time::Instant::now();
    std::fs::remove_file(setup.home.home().join("token")).expect("token lost");
    std::fs::remove_file(setup.home.home().join("label")).expect("label lost");
    let lines = wait_until(&setup, |ls| ls.len() > 1);
    let elapsed = lost_at.elapsed();
    assert_eq!(
        lines.len(),
        2,
        "one round restores the lost artifacts: {lines:?}"
    );
    assert!(
        lines[1].contains("--token clauth=work") && lines[1].contains("--display-agent work"),
        "the lost tag and border come back together: {lines:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(60),
        "restored within 60 s, took {elapsed:?}"
    );
    chain_stop(&setup);
}

/// An event-driven run (the hooks, the actions, the TUI knob push) publishes
/// even when `pane get` already shows exactly the artifacts it would publish;
/// only a watcher round skips an unchanged pane.
#[cfg(unix)]
#[test]
fn an_event_report_publishes_even_when_the_pane_already_shows_it() {
    let setup = chain_setup_labeled(Some("work"), "codex", "on");
    chain_report(&setup, r#"{"agent":"codex"}"#);
    chain_report(&setup, r#"{"agent":"codex"}"#);
    let lines = chain_lines(&setup);
    assert_eq!(lines.len(), 2, "each event run publishes: {lines:?}");
    assert_eq!(
        lines[0], lines[1],
        "the second run publishes the same artifacts: {lines:?}"
    );
    chain_stop(&setup);
}

// ── watcher pidfile ownership: one watch per pane ───────────────────────────

/// The `tag_watch_secs` arm of [`chain_clauth_shim`], which the pidfile tests
/// replace to log each watcher's start (a watcher asks for its interval once,
/// as it starts) and to slow the answer.
#[cfg(unix)]
const TAG_WATCH_SECS_ARM: &str = "  herdr:tag_watch_secs) echo 1 ;;";

/// A [`chain_setup`] sandbox whose `clauth` shim logs every watcher start to
/// `watcher-starts` and answers `tag_watch_secs` with `interval_secs` after
/// `interval_delay_secs`.
#[cfg(unix)]
fn pidfile_setup(interval_delay_secs: &str, interval_secs: &str) -> ChainSetup {
    let setup = chain_setup(None, "claude");
    let shim = chain_clauth_shim("off");
    assert!(
        shim.contains(TAG_WATCH_SECS_ARM),
        "the shim arm this setup replaces"
    );
    let logged_arm = format!(
        "  herdr:tag_watch_secs) echo start >> \"$(dirname \"$0\")/watcher-starts\"; sleep {interval_delay_secs}; echo {interval_secs} ;;"
    );
    write_shim(
        setup.home.home(),
        "clauth",
        &shim.replace(TAG_WATCH_SECS_ARM, &logged_arm),
    );
    setup
}

#[cfg(unix)]
fn watcher_starts(setup: &ChainSetup) -> usize {
    std::fs::read_to_string(setup.home.home().join("watcher-starts"))
        .unwrap_or_default()
        .lines()
        .count()
}

/// How many `pane get` calls the herdr shim has answered (its `getcount`):
/// one per hook run, and one per watcher tick.
#[cfg(unix)]
fn pane_get_calls(setup: &ChainSetup) -> u32 {
    std::fs::read_to_string(setup.home.home().join("getcount"))
        .ok()
        .and_then(|count| count.trim().parse().ok())
        .unwrap_or(0)
}

/// Puts a `sleep` shim first on the sandbox's PATH. It logs each call as
/// `<seconds> <pid>` to `sleeps`, then `exec`s the real `sleep` (found past the
/// sandbox dir, which [`spawn_watcher`] puts first), so the logged pid is the
/// sleep's own. A test reads it to tell when a watcher is inside an interval's
/// sleep, and which process that sleep is.
#[cfg(unix)]
fn write_sleep_shim(setup: &ChainSetup) {
    write_shim(
        setup.home.home(),
        "sleep",
        "echo \"$1 $$\" >> \"$(dirname \"$0\")/sleeps\"\nPATH=${PATH#*:}\nexec sleep \"$@\"",
    );
}

/// Waits (bounded, as a hang detector) until the [`write_sleep_shim`] log shows
/// a sleep of `interval_secs`, and returns that sleep's pid.
#[cfg(unix)]
fn wait_for_interval_sleep(setup: &ChainSetup, interval_secs: &str) -> u32 {
    let sleeps = setup.home.home().join("sleeps");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        let logged = std::fs::read_to_string(&sleeps).unwrap_or_default();
        let interval_sleep_pid = logged.lines().find_map(|line| {
            let (seconds, pid) = line.split_once(' ')?;
            if seconds != interval_secs {
                return None;
            }
            pid.parse().ok()
        });
        if let Some(pid) = interval_sleep_pid {
            return pid;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the watcher never started its {interval_secs} s interval sleep: {sleeps:?}");
}

/// Whether process `pid` has ended: `ps` lists it no longer, or only as a
/// zombie that its new parent has yet to reap.
#[cfg(unix)]
fn process_has_ended(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps runs");
    let state = String::from_utf8_lossy(&out.stdout);
    let state = state.trim();
    state.is_empty() || state.starts_with('Z')
}

/// Starts the real `watch-profile.sh` for pane `p1` directly, as two hook runs
/// that both found a stale pidfile would. Its `$$` is the child's pid.
#[cfg(unix)]
fn spawn_watcher(setup: &ChainSetup) -> std::process::Child {
    std::process::Command::new("sh")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/herdr-plugin/watch-profile.sh"
        ))
        .arg("p1")
        .arg(setup.home.home().join("state/watch-p1.pid"))
        .env("HERDR_BIN_PATH", setup.home.home().join("herdr"))
        .env("HERDR_PLUGIN_ID", "clauth")
        .env("HERDR_PLUGIN_STATE_DIR", setup.home.home().join("state"))
        // Never the host's /proc: see `report_profile_resolve_run_in`.
        .env("CLAUTH_PROC_ROOT", setup.home.home().join("proc"))
        .env("HOME", setup.home.home())
        .env_remove("CODEX_HOME")
        .env(
            "PATH",
            format!(
                "{}:{}",
                setup.home.home().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("watch-profile.sh starts")
}

/// Waits (bounded, as a hang detector) until the pane's pidfile names `pid`.
#[cfg(unix)]
fn wait_for_pidfile_naming(setup: &ChainSetup, pid: u32) {
    let pidfile = setup.home.home().join("state/watch-p1.pid");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if std::fs::read_to_string(&pidfile).is_ok_and(|text| text.trim() == pid.to_string()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the pidfile never named watcher {pid}: {pidfile:?}");
}

/// Waits (bounded, as a hang detector) for a child to exit.
#[cfg(unix)]
fn wait_for_exit(child: &mut std::process::Child) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Some(status) = child.try_wait().expect("the watcher's status reads") {
            return Some(status);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    None
}

/// A hook run while the pane's watcher is still starting spawns no second
/// watcher. The first run claims the pidfile with its own pid, which dies when
/// it exits; when the watcher wrote its own only after asking for its interval,
/// a run in between read a dead pid and spawned a second watcher that lived as
/// long as the pane. The slowed interval answer holds that window open.
#[cfg(unix)]
#[test]
fn a_hook_while_the_watcher_starts_spawns_no_second_watcher() {
    let setup = pidfile_setup("1", "1");
    chain_report(&setup, r#"{"agent":"claude"}"#);
    chain_report(&setup, r#"{"agent":"claude"}"#);
    // Wait for the first watcher's second tick instead of a fixed time. A
    // second watcher would be spawned moments after the first, and by the
    // first's second tick it has had the first's whole start (the slowed
    // interval answer included) and an interval to log its own. The wait grows
    // with the runner's load, where a fixed one let a loaded runner pass a
    // regression.
    let pane_gets_by_the_hook_runs = pane_get_calls(&setup);
    let two_ticks_later = pane_gets_by_the_hook_runs + 2;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while pane_get_calls(&setup) < two_ticks_later && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        pane_get_calls(&setup) >= two_ticks_later,
        "the watcher ticked twice within the hang bound"
    );
    assert_eq!(
        watcher_starts(&setup),
        1,
        "one watcher for the pane, never one per hook run"
    );
    chain_stop(&setup);
}

/// Of two watchers on one pane (two hook runs that both found a stale
/// pidfile), the one the pidfile does not name ends on its next tick and
/// leaves the pidfile to the other: it never deletes a pidfile it lost.
#[cfg(unix)]
#[test]
fn a_watcher_the_pidfile_does_not_name_ends_and_leaves_the_pidfile() {
    let setup = pidfile_setup("0", "1");
    let pidfile = setup.home.home().join("state/watch-p1.pid");
    let mut losing_watcher = spawn_watcher(&setup);
    wait_for_pidfile_naming(&setup, losing_watcher.id());
    let mut winning_watcher = spawn_watcher(&setup);
    wait_for_pidfile_naming(&setup, winning_watcher.id());

    let losing_status = wait_for_exit(&mut losing_watcher);
    assert!(
        losing_status.is_some_and(|status| status.success()),
        "the watcher the pidfile no longer names ends cleanly: {losing_status:?}"
    );
    assert!(
        winning_watcher
            .try_wait()
            .expect("the watcher's status reads")
            .is_none(),
        "the watcher the pidfile names keeps watching"
    );
    assert_eq!(
        std::fs::read_to_string(&pidfile)
            .expect("the pidfile is still there")
            .trim(),
        winning_watcher.id().to_string(),
        "the ending watcher left the winner's pidfile alone"
    );
    chain_stop(&setup);
    let _ = wait_for_exit(&mut winning_watcher);
}

/// Sends SIGTERM to process `pid` with the system `kill`.
#[cfg(unix)]
fn send_sigterm(pid: u32) {
    let kill_status = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .expect("kill runs");
    assert!(kill_status.success(), "process {pid} was signalled");
}

/// SIGTERM to a watcher releases its pidfile. dash and busybox ash (the `sh`
/// of Debian, Ubuntu and Alpine) skip the EXIT trap when a signal they do not
/// trap kills them, so the pidfile outlived the watcher and named a pid the
/// system could later give an unrelated process.
#[cfg(unix)]
#[test]
fn a_watcher_ended_by_sigterm_releases_its_pidfile() {
    let setup = pidfile_setup("0", "1");
    let pidfile = setup.home.home().join("state/watch-p1.pid");
    let mut watcher = spawn_watcher(&setup);
    wait_for_pidfile_naming(&setup, watcher.id());
    send_sigterm(watcher.id());
    assert!(
        wait_for_exit(&mut watcher).is_some(),
        "the watcher ends on SIGTERM"
    );
    assert!(
        !pidfile.exists(),
        "a watcher ended by SIGTERM releases its pidfile: {pidfile:?}"
    );
}

/// The interval the mid-interval SIGTERM test answers: far past the 10 s bound
/// that [`wait_for_exit`] gives the watcher to end.
#[cfg(unix)]
const LONG_INTERVAL_SECS: &str = "60";

/// SIGTERM ends a watcher at once even mid-interval, and the watcher ends its
/// interval's `sleep` too. A trapped signal acts on a foreground command only
/// once it returns, so a watcher that slept in the foreground waited out the
/// interval before it stopped: up to an hour at the `tag_watch_secs` cap.
#[cfg(unix)]
#[test]
fn a_watcher_sigtermed_mid_interval_ends_at_once_with_its_sleep() {
    let setup = pidfile_setup("0", LONG_INTERVAL_SECS);
    write_sleep_shim(&setup);
    let pidfile = setup.home.home().join("state/watch-p1.pid");
    let mut watcher = spawn_watcher(&setup);
    let interval_sleep_pid = wait_for_interval_sleep(&setup, LONG_INTERVAL_SECS);
    send_sigterm(watcher.id());
    let exit_status = wait_for_exit(&mut watcher);
    if exit_status.is_none() {
        // Do not leave a failed run's watcher polling after the test.
        let _ = watcher.kill();
        let _ = watcher.wait();
    }
    assert!(
        exit_status.is_some(),
        "a watcher SIGTERMed mid-interval ends at once, not after its {LONG_INTERVAL_SECS} s sleep"
    );
    assert!(
        !pidfile.exists(),
        "the watcher released its pidfile: {pidfile:?}"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !process_has_ended(interval_sleep_pid) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        process_has_ended(interval_sleep_pid),
        "the watcher ended its interval's sleep (pid {interval_sleep_pid}) on its way out"
    );
}
