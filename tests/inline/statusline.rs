use super::*;

#[test]
fn should_read_the_status_line_input_shape() {
    let input = br#"{"session_id":"s","model":{"id":"m"},"rate_limits":{
        "five_hour":{"used_percentage":12.5,"resets_at":1794010000},
        "seven_day":{"used_percentage":43,"resets_at":1794301200}}}"#;
    let parsed: StatusInput = serde_json::from_slice(input).expect("parses");
    let limits = parsed.rate_limits.expect("rate limits");
    assert_eq!(
        limits.five_hour.as_ref().and_then(Period::reading),
        Reading::new(12.5, 1_794_010_000.0)
    );
    assert_eq!(
        limits.seven_day.as_ref().and_then(Period::reading),
        Reading::new(43.0, 1_794_301_200.0)
    );
}

#[test]
fn should_read_an_input_without_rate_limits() {
    let parsed: StatusInput = serde_json::from_slice(br#"{"session_id":"s"}"#).expect("parses");
    assert!(parsed.rate_limits.is_none());
}

#[test]
fn should_date_a_reading_by_the_last_assistant_entry() {
    let jsonl = concat!(
        r#"{"type":"user","timestamp":"2026-11-07T11:00:00.000Z"}"#,
        "\n",
        r#"{"type":"assistant","timestamp":"2026-11-07T11:00:05.000Z","message":{"content":"the word \"assistant\" again"}}"#,
        "\n",
        r#"{"type":"system","timestamp":"2026-11-07T11:30:00.000Z"}"#,
        "\n",
        r#"{"type":"user","timestamp":"2026-11-07T11:31:00.000Z","message":"type assistant"}"#,
        "\n",
    );
    // 2026-11-07T11:00:05Z
    assert_eq!(last_reply_in(jsonl.as_bytes(), false), Some(1_794_049_205));
}

#[test]
fn should_skip_the_cut_first_line_of_a_partial_tail() {
    // the cut line still looks like an assistant entry's end
    let tail = b"ssistant\",\"timestamp\":\"2026-11-07T12:00:00Z\"}\n{\"type\":\"user\"}\n";
    assert_eq!(last_reply_in(tail, true), None);
    let whole = br#"{"type":"assistant","timestamp":"2026-11-07T12:00:00Z"}"#;
    assert!(last_reply_in(whole, false).is_some());
}

#[test]
fn should_find_a_reply_in_a_transcript_file_past_the_first_tail() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("t.jsonl");
    let big = "x".repeat(300 * 1024);
    let reply = r#"{"type":"assistant","timestamp":"2026-11-07T10:00:00Z"}"#;
    let filler = format!(r#"{{"type":"user","message":"{big}"}}"#);
    std::fs::write(&path, format!("{reply}\n{filler}\n")).expect("writes");
    // 2026-11-07T10:00:00Z
    assert_eq!(last_reply_secs(&path), Some(1_794_045_600));
    assert_eq!(last_reply_secs(&dir.path().join("missing.jsonl")), None);
}

// ── whose reading it is ─────────────────────────────────────────────────────

/// `~/.clauth/profiles/<name>/<leaf>`, created, with `<name>` on the claude
/// roster.
fn tree(home: &crate::testutil::HomeSandbox, name: &str, leaf: &str) -> std::path::PathBuf {
    crate::testutil::register_names(&[name]);
    let dir = home.home().join(".clauth/profiles").join(name).join(leaf);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A stored login, the `claudeAiOauth` block `credentials.json` and a
/// `session-token.json` sidecar both carry.
fn store(access: &str, refresh: Option<&str>) -> String {
    let mut oauth = serde_json::json!({"accessToken": access});
    if let Some(refresh) = refresh {
        oauth["refreshToken"] = serde_json::json!(refresh);
    }
    serde_json::json!({"claudeAiOauth": oauth}).to_string()
}

/// The spool file `record` writes for a reading of the `2026-11-07T11:00:05Z`
/// transcript, under `a`'s profile dir.
fn spooled_reading(home: &crate::testutil::HomeSandbox) -> std::path::PathBuf {
    home.home()
        .join(".clauth/profiles/a")
        .join(crate::usage::observed::SPOOL_DIR)
        .join("00000001794049205000.json")
}

#[test]
fn a_runtime_tree_of_either_flavor_names_its_profile() {
    let home = crate::testutil::HomeSandbox::new();
    for leaf in [
        "runtime-12-3",
        "runtime-isolated-12-4",
        "runtime",
        "runtime-bg",
    ] {
        let dir = tree(&home, "work", leaf);
        assert_eq!(tree_owner(&dir), Some(ProfileName::from("work")), "{leaf}");
    }
}

#[test]
fn a_name_holding_at_or_plus_names_its_profile() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "me+work@example.com", "runtime-12-3");
    assert_eq!(
        tree_owner(&dir),
        Some(ProfileName::from("me+work@example.com"))
    );
}

#[cfg(unix)]
#[test]
fn a_tree_spelled_through_a_symlink_names_its_profile() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "work", "runtime-12-3");
    let link = home.home().join("linked-runtime");
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    assert_eq!(tree_owner(&link), Some(ProfileName::from("work")));
}

#[test]
fn only_an_exact_tree_of_a_configured_profile_has_an_owner() {
    let home = crate::testutil::HomeSandbox::new();
    let inside = tree(&home, "work", "runtime-12-3");
    // the same shape outside clauth's home
    let elsewhere = home.home().join("elsewhere/profiles/work/runtime-12-3");
    std::fs::create_dir_all(&elsewhere).unwrap();
    assert_eq!(tree_owner(&elsewhere), None);
    // a dir inside the tree, and a profile dir that is no runtime
    let nested = inside.join("projects");
    std::fs::create_dir_all(&nested).unwrap();
    assert_eq!(tree_owner(&nested), None);
    assert_eq!(tree_owner(&tree(&home, "work", "codex-home")), None);
    assert_eq!(tree_owner(inside.parent().unwrap()), None);
    // a name that only starts like a configured one, and one off the roster
    let near = home.home().join(".clauth/profiles/work2/runtime-12-3");
    std::fs::create_dir_all(&near).unwrap();
    assert_eq!(tree_owner(&near), None);
    // a tree that is gone
    assert_eq!(
        tree_owner(&home.home().join(".clauth/profiles/work/runtime-9-9")),
        None
    );
}

/// The swap executor moves a live session to another account by repointing
/// only `<tree>/.credentials.json`: the tree and its `CLAUDE_CONFIG_DIR` stay
/// under the launch profile's dir. A reading from such a tree belongs to the
/// account behind the credentials, which the dir name no longer names, so it
/// is dropped rather than landed on the launch profile — and a link back into
/// its own profile dir spools again (a session swapped A -> B -> A included).
#[cfg(unix)]
#[test]
fn a_credential_link_pointing_out_of_the_owners_dir_drops_the_reading() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "a", "runtime-12-3");
    let owner = home.home().join(".clauth/profiles/a");
    let other = home.home().join(".clauth/profiles/b");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(owner.join("credentials.json"), store("at-a", Some("rt-a"))).unwrap();
    std::fs::write(other.join("credentials.json"), store("at-b", Some("rt-b"))).unwrap();
    let link = dir.join(".credentials.json");
    let input = input_for(&transcript(&home, "2026-11-07T11:00:05.000Z"));
    let reading = spooled_reading(&home);

    std::os::unix::fs::symlink(other.join("credentials.json"), &link).unwrap();
    let before = clauth_tree(&home);
    record(&input, Some(dir.as_os_str()));
    assert_eq!(
        clauth_tree(&home),
        before,
        "the session swapped to b: nothing spooled for a"
    );

    // A dangling link names no account at all, so it fails closed too.
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(other.join("gone.json"), &link).unwrap();
    let before = clauth_tree(&home);
    record(&input, Some(dir.as_os_str()));
    assert_eq!(
        clauth_tree(&home),
        before,
        "the link resolves nowhere: nothing spooled for a"
    );

    // Linked back into the owner's own dir, the tree is a's again.
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink(owner.join("credentials.json"), &link).unwrap();
    record(&input, Some(dir.as_os_str()));
    assert!(reading.is_file(), "linked back to a: spools for a");

    // A plain copy of the owner's own store is the copy-host shape, and a tree
    // with none is the api-key shape: both spool as before.
    std::fs::remove_file(&link).unwrap();
    std::fs::write(&link, store("at-a", Some("rt-a"))).unwrap();
    std::fs::remove_file(&reading).unwrap();
    record(&input, Some(dir.as_os_str()));
    assert!(
        reading.is_file(),
        "a plain copy of a's own store: the owner's reading"
    );

    // A link out of the owner's dir names another account whatever bytes it
    // holds: even a copy of the owner's own login there is not the owner's
    // store, so it spools nothing either.
    std::fs::remove_file(&link).unwrap();
    std::fs::write(other.join("credentials.json"), store("at-a", Some("rt-a"))).unwrap();
    std::os::unix::fs::symlink(other.join("credentials.json"), &link).unwrap();
    std::fs::remove_file(&reading).unwrap();
    let before = clauth_tree(&home);
    record(&input, Some(dir.as_os_str()));
    assert_eq!(
        clauth_tree(&home),
        before,
        "a link outside the owner's dir: nothing spooled for a, the owner's login or not"
    );

    std::fs::remove_file(&link).unwrap();
    record(&input, Some(dir.as_os_str()));
    assert!(reading.is_file(), "no credentials file: spools as before");
}

/// A plain `<tree>/.credentials.json` holding another account's store is what
/// the Windows swap leaves when `symlink_file` is denied and the install
/// copies: the file's own login decides the account, so the reading is
/// dropped rather than landed on the tree's launch profile.
#[test]
fn a_plain_credential_copy_of_another_accounts_store_drops_the_reading() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "a", "runtime-12-3");
    let owner = home.home().join(".clauth/profiles/a");
    let other = home.home().join(".clauth/profiles/b");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(owner.join("credentials.json"), store("at-a", Some("rt-a"))).unwrap();
    std::fs::write(other.join("credentials.json"), store("at-b", Some("rt-b"))).unwrap();
    std::fs::write(dir.join(".credentials.json"), store("at-b", Some("rt-b"))).unwrap();
    let input = input_for(&transcript(&home, "2026-11-07T11:00:05.000Z"));
    let before = clauth_tree(&home);

    record(&input, Some(dir.as_os_str()));
    assert_eq!(
        clauth_tree(&home),
        before,
        "a plain copy of b's store in a's tree: nothing spooled for a"
    );
}

/// The fail-closed arm a plain file takes when its login names no stored
/// account: no profile holds it, so the reading has no owner to be landed on.
#[test]
fn a_plain_credential_file_naming_no_profile_drops_the_reading() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "a", "runtime-12-3");
    let owner = home.home().join(".clauth/profiles/a");
    std::fs::write(owner.join("credentials.json"), store("at-a", Some("rt-a"))).unwrap();
    let input = input_for(&transcript(&home, "2026-11-07T11:00:05.000Z"));
    let link = dir.join(".credentials.json");

    for (case, body) in [
        ("an unknown login", store("at-x", Some("rt-x"))),
        ("no login block", "{}".to_string()),
        ("unparseable bytes", "not json".to_string()),
    ] {
        std::fs::write(&link, &body).unwrap();
        let before = clauth_tree(&home);
        record(&input, Some(dir.as_os_str()));
        assert_eq!(
            clauth_tree(&home),
            before,
            "{case}: no stored account names it, so nothing spooled for a"
        );
    }
}

/// A store that cannot be read as a regular file fails closed, and the
/// wrapped command still runs on the whole input.
#[cfg(unix)]
#[test]
fn an_unreadable_credential_store_drops_the_reading_and_still_relays() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "a", "runtime-12-3");
    let owner = home.home().join(".clauth/profiles/a");
    std::fs::write(owner.join("credentials.json"), store("at-a", Some("rt-a"))).unwrap();
    // A directory: the path exists, but it is no regular file to read a login
    // from, and the reading must not spool on a guess.
    std::fs::create_dir_all(dir.join(".credentials.json")).unwrap();
    let reading = input_for(&transcript(&home, "2026-11-07T11:00:05.000Z"));
    let out = home.home().join("relayed");
    let command = [
        "sh".to_owned(),
        "-c".to_owned(),
        "cat > \"$1\"".to_owned(),
        "sh".to_owned(),
        out.display().to_string(),
    ];
    let before = clauth_tree(&home);

    relay(reading.as_slice(), Some(dir.as_os_str()), &command)
        .unwrap()
        .unwrap();
    assert_eq!(
        clauth_tree(&home),
        before,
        "an unreadable credential store: nothing spooled"
    );
    assert!(
        std::fs::read(&out).unwrap() == reading,
        "the wrapped command still got the whole input"
    );
}

/// A profile split onto a long-lived session token stores the access token in
/// its sidecar: a plain copy of that token is the owner's, another account's
/// is not.
#[test]
fn a_plain_session_token_copy_names_its_own_profile_only() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "a", "runtime-12-3");
    let owner = home.home().join(".clauth/profiles/a");
    let other = home.home().join(".clauth/profiles/b");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(owner.join("session-token.json"), store("at-a", None)).unwrap();
    std::fs::write(other.join("session-token.json"), store("at-b", None)).unwrap();
    let link = dir.join(".credentials.json");
    let input = input_for(&transcript(&home, "2026-11-07T11:00:05.000Z"));
    let reading = spooled_reading(&home);

    std::fs::write(&link, store("at-b", None)).unwrap();
    let before = clauth_tree(&home);
    record(&input, Some(dir.as_os_str()));
    assert_eq!(
        clauth_tree(&home),
        before,
        "b's session token: nothing spooled for a"
    );

    std::fs::remove_file(&link).unwrap();
    std::fs::write(&link, store("at-a", None)).unwrap();
    if reading.exists() {
        std::fs::remove_file(&reading).unwrap();
    }
    record(&input, Some(dir.as_os_str()));
    assert!(reading.is_file(), "a's own session token: spools for a");
}

/// Two profiles can hold one account's login (a duplicated account): the
/// file names the owner when it names any profile's stored login, so each
/// tree keeps spooling its own readings.
#[test]
fn a_login_two_profiles_share_names_each_of_their_trees() {
    let home = crate::testutil::HomeSandbox::new();
    let a_dir = tree(&home, "a", "runtime-12-3");
    let b_dir = home.home().join(".clauth/profiles/b/runtime-12-4");
    crate::testutil::register_names(&["b"]);
    std::fs::create_dir_all(&b_dir).unwrap();
    let shared = store("at-shared", Some("rt-shared"));
    std::fs::write(
        home.home().join(".clauth/profiles/a/credentials.json"),
        &shared,
    )
    .unwrap();
    std::fs::write(
        home.home().join(".clauth/profiles/b/credentials.json"),
        &shared,
    )
    .unwrap();
    std::fs::write(a_dir.join(".credentials.json"), &shared).unwrap();
    std::fs::write(b_dir.join(".credentials.json"), &shared).unwrap();
    let input = input_for(&transcript(&home, "2026-11-07T11:00:05.000Z"));

    record(&input, Some(a_dir.as_os_str()));
    assert!(
        spooled_reading(&home).is_file(),
        "the shared login names a: spools for a"
    );
    let b_reading = home
        .home()
        .join(".clauth/profiles/b")
        .join(crate::usage::observed::SPOOL_DIR)
        .join("00000001794049205000.json");
    record(&input, Some(b_dir.as_os_str()));
    assert!(
        b_reading.is_file(),
        "the shared login names b: spools for b"
    );
}

/// A profile whose own config cannot be loaded names no login, so a plain
/// credential file in its tree is not attributed on a guess.
#[test]
fn an_unloadable_profile_config_fails_a_plain_credential_closed() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "a", "runtime-12-3");
    let owner = home.home().join(".clauth/profiles/a");
    std::fs::write(owner.join("credentials.json"), store("at-a", Some("rt-a"))).unwrap();
    crate::testutil::break_profile_config("a");
    std::fs::write(dir.join(".credentials.json"), store("at-a", Some("rt-a"))).unwrap();
    let input = input_for(&transcript(&home, "2026-11-07T11:00:05.000Z"));
    let before = clauth_tree(&home);

    record(&input, Some(dir.as_os_str()));
    assert_eq!(
        clauth_tree(&home),
        before,
        "the profile's config cannot be read: nothing spooled"
    );
}

// ── what a render writes ────────────────────────────────────────────────────

const INPUT: &str = r#"{"session_id":"s","transcript_path":"TRANSCRIPT","rate_limits":{
    "five_hour":{"used_percentage":12.5,"resets_at":1794010000},
    "seven_day":{"used_percentage":43,"resets_at":1794301200.5}}}"#;

fn input_for(transcript: &Path) -> Vec<u8> {
    INPUT
        .replace(
            "TRANSCRIPT",
            &transcript.display().to_string().replace('\\', "\\\\"),
        )
        .into_bytes()
}

fn transcript(home: &crate::testutil::HomeSandbox, at: &str) -> std::path::PathBuf {
    let path = home.home().join("t.jsonl");
    std::fs::write(
        &path,
        format!("{{\"type\":\"assistant\",\"timestamp\":\"{at}\"}}\n"),
    )
    .unwrap();
    path
}

/// Every path under `~/.clauth`, relative, sorted.
fn clauth_tree(home: &crate::testutil::HomeSandbox) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            out.push(path.strip_prefix(root).unwrap().display().to_string());
            if path.is_dir() {
                walk(root, &path, out);
            }
        }
    }
    let root = home.home().join(".clauth");
    let mut out = Vec::new();
    walk(&root, &root, &mut out);
    out.sort();
    out
}

#[test]
fn a_render_spools_one_reading_for_its_tree_and_writes_nothing_else() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "work", "runtime-12-3");
    let input = input_for(&transcript(&home, "2026-11-07T11:00:05.000Z"));
    let before = clauth_tree(&home);

    record(&input, Some(dir.as_os_str()));
    // a repaint of the same reply
    record(&input, Some(dir.as_os_str()));

    let spool = Path::new("profiles")
        .join("work")
        .join(crate::usage::observed::SPOOL_DIR);
    let file = spool.join("00000001794049205000.json");
    let mut expected = before;
    expected.push(spool.display().to_string());
    expected.push(file.display().to_string());
    expected.sort();
    assert_eq!(clauth_tree(&home), expected);
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.home().join(".clauth").join(&file)).unwrap())
            .unwrap();
    assert_eq!(
        written,
        serde_json::json!({
            "schema": 1,
            "5h": {"used_percentage": 12.5, "resets_at": 1_794_010_000},
            "7d": {"used_percentage": 43.0, "resets_at": 1_794_301_200},
            "seen_at_ms": 1_794_049_205_000u64,
        })
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| {
            std::fs::metadata(home.home().join(".clauth").join(p))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(&spool), 0o700);
        assert_eq!(mode(&file), 0o600);
    }
}

#[test]
fn a_render_off_a_runtime_tree_spools_nothing() {
    let home = crate::testutil::HomeSandbox::new();
    let _work = tree(&home, "work", "runtime-12-3");
    let mut state = crate::profile::load_app_state().unwrap();
    state.active_profile = Some(ProfileName::from("work"));
    crate::profile::save_app_state(&state).unwrap();
    let input = input_for(&transcript(&home, "2026-11-07T11:00:05.000Z"));
    let claude = home.home().join(".claude");
    std::fs::create_dir_all(&claude).unwrap();
    let before = clauth_tree(&home);

    // no config dir (the global login), the global dir spelled out, an empty
    // one, and a custom dir clauth does not manage
    record(&input, None);
    record(&input, Some(claude.as_os_str()));
    record(&input, Some(std::ffi::OsStr::new("")));
    record(&input, Some(home.home().as_os_str()));

    assert_eq!(clauth_tree(&home), before);
}

/// `input` padded with trailing whitespace, still the same JSON, to `len`
/// bytes.
#[cfg(unix)]
fn padded(input: &[u8], len: u64) -> Vec<u8> {
    let mut out = input.to_vec();
    out.resize(usize::try_from(len).unwrap(), b' ');
    out
}

/// clauth parses at most [`INPUT_CAP`] bytes for its own reading, and the
/// wrapped command gets every byte either way: an input at the cap is read
/// and spooled, and one past it spools nothing. The over-cap input runs past
/// the cap by more than the byte that decides it, so the relay's remainder
/// copy is exercised too.
#[cfg(unix)]
#[test]
fn the_wrapped_command_gets_the_whole_input_and_clauth_parses_at_most_the_cap() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "work", "runtime-12-3");
    let reading = input_for(&transcript(&home, "2026-11-07T11:00:05.000Z"));
    let out = home.home().join("relayed");
    let command = [
        "sh".to_owned(),
        "-c".to_owned(),
        "cat > \"$1\"".to_owned(),
        "sh".to_owned(),
        out.display().to_string(),
    ];
    let spool = home
        .home()
        .join(".clauth/profiles/work")
        .join(crate::usage::observed::SPOOL_DIR);
    let before = clauth_tree(&home);

    let over = padded(&reading, INPUT_CAP + 4096);
    let status = relay(over.as_slice(), Some(dir.as_os_str()), &command)
        .unwrap()
        .unwrap();
    assert!(status.success());
    assert!(std::fs::read(&out).unwrap() == over, "every byte relayed");
    assert_eq!(clauth_tree(&home), before, "over the cap: nothing spooled");

    let at_cap = padded(&reading, INPUT_CAP);
    relay(at_cap.as_slice(), Some(dir.as_os_str()), &command)
        .unwrap()
        .unwrap();
    assert!(std::fs::read(&out).unwrap() == at_cap, "every byte relayed");
    assert!(
        spool.join("00000001794049205000.json").is_file(),
        "at the cap: read and spooled"
    );
}

#[test]
fn a_render_with_no_datable_reply_or_no_figure_spools_nothing() {
    let home = crate::testutil::HomeSandbox::new();
    let dir = tree(&home, "work", "runtime-12-3");
    let before = clauth_tree(&home);
    let missing = home.home().join("missing.jsonl");
    record(&input_for(&missing), Some(dir.as_os_str()));
    let dated = transcript(&home, "2026-11-07T11:00:05.000Z");
    let no_figures = format!(
        r#"{{"transcript_path":"{}","rate_limits":{{"five_hour":{{"used_percentage":12.5}}}}}}"#,
        dated.display().to_string().replace('\\', "\\\\")
    );
    record(no_figures.as_bytes(), Some(dir.as_os_str()));
    assert_eq!(clauth_tree(&home), before);
}
