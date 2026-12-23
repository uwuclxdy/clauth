//! The CLI grammar, driven through the derived clap parser rather than any
//! hand-rolled shape check — a grammar edit in `src/cli.rs` reds these. Arms
//! whose success path spawns a browser, a `claude` process, or a scheduler are
//! asserted at the parse layer only; the side-effecting handlers keep their own
//! coverage (`tests/inline/actions.rs` for model persistence, the
//! `disabled_target_refusal` module below for the refusal chokepoints).

use super::*;

use clap::CommandFactory as _;

use crate::cli::StartArgs;

/// A stored model id is free text, so the old-id column sizes and pads by
/// drawn cells, never bytes: a four-glyph id (twelve bytes, eight cells)
/// pushes the arrow to the same column on every row.
#[test]
fn a_wide_script_old_model_id_keeps_the_rebind_arrows_aligned() {
    use crate::presets::{AccountOffers, RowMove};
    let offers = [AccountOffers {
        account: "D1".to_string(),
        rows: vec![
            RowMove {
                row: "default",
                old: Some("模型漢字".to_string()),
                new: Some("deepseek-v4-pro".to_string()),
            },
            RowMove {
                row: "opus",
                old: Some("abc".to_string()),
                new: None,
            },
        ],
    }];
    assert_eq!(
        rebind_list_body(&offers),
        "D1  default  模型漢字  → deepseek-v4-pro\n\
         D1  opus     abc       → (unset)\n"
    );
}

/// Parse an argv WITHOUT the binary name, the way `main` does (it passes
/// `args_os()`, whose first element is the binary).
fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(std::iter::once("clauth").chain(args.iter().copied()))
}

/// Parse and unwrap to the subcommand, for the arms that must parse.
fn command(args: &[&str]) -> Command {
    parse(args)
        .unwrap_or_else(|e| panic!("{args:?} must parse, got: {e}"))
        .command
        .unwrap_or_else(|| panic!("{args:?} must select a subcommand"))
}

/// clap's half of the exit contract: the parse-error code on a malformed argv,
/// 0 on a successful parse. Only the first of `main`'s two stages; it never
/// runs `crate::dispatch`, so an argv that parses but fails in dispatch reads 0
/// here. For the full parse -> dispatch -> exit_code mapping see
/// `dispatch_exit_code`.
fn parse_exit_code(args: &[&str]) -> i32 {
    parse(args).err().map(|e| e.exit_code()).unwrap_or(0)
}

// ── the three shapes that are not plain subcommands ─────────────────────────

/// A bare `clauth` selects no subcommand, which is what routes `dispatch` to
/// the TUI (on a terminal; a piped stdout prints the help instead — pinned
/// against the real binary in `tests/bare_non_tty.rs`, since the arm reads
/// `stdout().is_terminal()` live and an in-process pin would depend on the
/// runner's own terminal).
#[test]
fn bare_invocation_selects_no_subcommand() {
    let cli = parse(&[]).expect("bare clauth must parse");
    assert!(
        cli.command.is_none(),
        "no subcommand is what sends dispatch to the TUI"
    );
    assert_eq!(cli.theme, None);
}

/// A bare unrecognized word is a profile name, captured as the external
/// subcommand so `dispatch` can switch to it.
#[test]
fn bare_word_is_captured_as_a_profile_name() {
    match command(&["acme"]) {
        Command::External(words) => assert_eq!(words, ["acme"]),
        other => panic!("a bare word must reach the external arm, got {other:?}"),
    }
}

/// A real subcommand shadows a same-named profile in the bare-word position —
/// the precedence the hand-rolled dispatcher had, kept deliberately.
#[test]
fn a_subcommand_name_shadows_a_same_named_profile() {
    assert!(
        matches!(command(&["which"]), Command::Which { .. }),
        "`clauth which` must stay the subcommand even if a profile is named `which`"
    );
    assert!(
        matches!(command(&["mcp"]), Command::Mcp),
        "`clauth mcp` must stay the subcommand"
    );
    // clap generates a `help` subcommand, so `clauth help` prints the command
    // table (exit 0) where it used to try switching to a profile named `help`.
    // That follows the same precedence rather than breaking it, and `clauth
    // help <cmd>` is worth the one name; pinned so it stays a decision.
    let err = parse(&["help"]).expect_err("clap reports its help subcommand as an Err");
    assert_eq!(err.exit_code(), 0);
}

// ── clauth switch: one verb, two forms split by arity ───────────────────────

/// `--list` takes no name and `--json` only rides `--list`; without `--list` a
/// name is required. Each refusal is a clap usage error (exit 2).
#[test]
fn switch_list_parses_alone_and_refuses_the_other_forms() {
    let Command::Switch {
        name,
        profile,
        list,
        json,
    } = command(&["switch", "--list", "--json"])
    else {
        panic!("`switch --list --json` must parse as the listing");
    };
    assert_eq!((name, profile, list, json), (None, None, true, true));

    let Command::Switch {
        name,
        profile,
        list,
        json,
    } = command(&["switch", "--list"])
    else {
        panic!("`switch --list` must parse as the table listing");
    };
    assert_eq!((name, profile, list, json), (None, None, true, false));

    for argv in [
        &["switch"][..],
        &["switch", "--json"][..],
        &["switch", "acme", "--json"][..],
        &["switch", "--list", "work"][..],
        &["switch", "--list", "4242-0", "spare"][..],
    ] {
        assert_eq!(parse_exit_code(argv), 2, "{argv:?} is a usage error");
    }
}

/// One positional is the global form (the bare-word act under its own verb),
/// two positionals the session form — arity alone decides, so a sid-shaped
/// first value is never guessed at.
#[test]
fn switch_splits_the_forms_on_arity_alone() {
    let Command::Switch { name, profile, .. } = command(&["switch", "acme"]) else {
        panic!("one positional must parse as the global form");
    };
    assert_eq!(name.as_deref(), Some("acme"));
    assert_eq!(profile, None, "one positional is the global form");

    let Command::Switch { name, profile, .. } = command(&["switch", "4242-0"]) else {
        panic!("a sid-shaped single name still parses as the global form");
    };
    assert_eq!(name.as_deref(), Some("4242-0"));
    assert_eq!(
        profile, None,
        "arity alone decides, never the first value's shape"
    );

    let Command::Switch { name, profile, .. } = command(&["switch", "4242-0", "spare"]) else {
        panic!("two positionals must parse as the session form");
    };
    assert_eq!(name.as_deref(), Some("4242-0"));
    assert_eq!(profile.as_deref(), Some("spare"));

    let err = parse(&["switch", "a", "b", "c"]).expect_err("three positionals is a usage error");
    assert_eq!(err.exit_code(), 2);
}

/// `start` hands `claude` everything after the profile byte-identically,
/// leading hyphens included, so a passthrough `-p`/`--model` is never eaten as
/// a clauth flag.
#[test]
fn start_forwards_claude_args_verbatim_including_leading_hyphens() {
    let Command::Start(a) = command(&["start", "acme", "-p", "hi", "--model", "opus"]) else {
        panic!("start must parse");
    };
    assert_eq!(a.profile.as_deref(), Some("acme"));
    assert_eq!(a.claude_args, ["-p", "hi", "--model", "opus"]);
    assert_eq!(a.isolation(), Isolation::Shared);
}

/// Where clauth's half of the grammar actually ends, pinned because it MOVED in
/// the clap port and the difference is silent. The hand-rolled parser stopped at
/// the profile name and forwarded every later token; clap keeps recognizing
/// `start`'s own flags past it, and only hands over on a token `start` does not
/// declare. `claude` has no `--isolated`/`--with-fallback`, so the only spelling
/// this reaches in practice is `--help`, and `--` forwards even that.
#[test]
fn clauths_own_start_flags_are_still_recognized_after_the_profile_name() {
    let Command::Start(a) = command(&["start", "acme", "--isolated"]) else {
        panic!("start must parse");
    };
    assert!(
        a.isolated,
        "clap keeps parsing start's own flags past the name"
    );
    assert!(a.claude_args.is_empty());

    // A token `start` does not declare hands over, and everything behind it
    // follows verbatim even when it collides later.
    let Command::Start(b) = command(&["start", "acme", "-p", "hi", "--isolated"]) else {
        panic!("start must parse");
    };
    assert!(
        !b.isolated,
        "once the passthrough starts, a clauth spelling is claude's"
    );
    assert_eq!(b.claude_args, ["-p", "hi", "--isolated"]);

    // `--` is the escape for the collision, and the shape the README documents.
    let Command::Start(c) = command(&["start", "acme", "--", "--isolated"]) else {
        panic!("start must parse");
    };
    assert!(!c.isolated);
    assert_eq!(c.claude_args, ["--isolated"]);
}

/// The README documents `clauth start <profile> -- <claude args>`. clap eats a
/// first bare `--` as its end-of-flags marker, so it does NOT reach `claude`;
/// every arg after it does, unchanged. Pinned because the separator is a
/// documented spelling and its handling is silent either way.
#[test]
fn start_consumes_a_leading_double_dash_separator_and_forwards_the_rest() {
    let Command::Start(a) = command(&["start", "acme", "--", "--model", "haiku"]) else {
        panic!("start must parse");
    };
    assert_eq!(a.profile.as_deref(), Some("acme"));
    assert_eq!(
        a.claude_args,
        ["--model", "haiku"],
        "the separator is clap's, the args behind it are claude's"
    );
}

// ── --auto ──────────────────────────────────────────────────────────

/// `--auto` defers the account to selection and takes the profile's place, so
/// there is no name to read back.
#[test]
fn start_auto_defers_the_account_and_keeps_the_positional_free() {
    let Command::Start(a) = command(&["start", "--auto"]) else {
        panic!("start --auto must parse with no profile");
    };
    assert!(a.auto);
    assert_eq!(a.target(), crate::cli::StartTarget::Auto);
    assert!(a.passthrough().is_empty());
}

/// The trap `passthrough` exists for: clap still binds the first trailing value
/// to the (now unused) profile slot, so without the fold `claude` would receive
/// `hi` and lose the `-p` in front of it.
#[test]
fn start_auto_folds_the_positional_back_into_claude_args() {
    let Command::Start(a) = command(&["start", "--auto", "--", "-p", "hi", "--model", "opus"])
    else {
        panic!("start must parse");
    };
    assert_eq!(
        a.passthrough(),
        ["-p", "hi", "--model", "opus"],
        "--auto leaves no profile, so nothing may be eaten as one"
    );
}

/// A non-hyphen first argument needs no separator, and is folded the same way.
#[test]
fn start_auto_folds_a_bare_first_argument_too() {
    let Command::Start(a) = command(&["start", "--auto", "do the thing"]) else {
        panic!("start must parse");
    };
    assert_eq!(a.target(), crate::cli::StartTarget::Auto);
    assert_eq!(a.passthrough(), ["do the thing"]);
}

/// Why the `--` is documented rather than worked around: with no name in the
/// profile slot, clap has nothing to tell a passthrough `-p` from a misspelled
/// clauth flag, so it refuses instead of guessing. Pinned so the day someone
/// makes the positional take hyphen values, this says what it costs.
#[test]
fn start_auto_refuses_a_bare_hyphen_argument_without_a_separator() {
    parse(&["start", "--auto", "-p", "hi"])
        .expect_err("a leading-hyphen claude arg after --auto needs the `--` separator");
}

/// Without `--auto` the positional is the profile and nothing is folded.
#[test]
fn start_without_auto_keeps_the_named_target() {
    let Command::Start(a) = command(&["start", "acme", "-p", "hi"]) else {
        panic!("start must parse");
    };
    assert_eq!(
        a.target(),
        crate::cli::StartTarget::Named("acme".to_owned())
    );
    assert_eq!(a.passthrough(), ["-p", "hi"]);
}

/// A bare `start` still has to name an account.
#[test]
fn start_without_auto_requires_a_profile() {
    parse(&["start"]).expect_err("a start with neither a profile nor --auto must be refused");
}

/// `--auto` and `--with-fallback` compose: pick the best entry point, then let
/// the chain rescue it if that account runs out.
#[test]
fn start_auto_composes_with_with_fallback() {
    let Command::Start(a) = command(&["start", "--auto", "--with-fallback"]) else {
        panic!("start must parse");
    };
    assert!(a.auto && a.with_fallback);
    assert_eq!(a.target(), crate::cli::StartTarget::Auto);
}

// ── start's own flags ───────────────────────────────────────────────────────

#[test]
fn start_isolated_flag_precedes_the_name() {
    let Command::Start(a) = command(&["start", "--isolated", "acme", "-p", "hi"]) else {
        panic!("start must parse");
    };
    assert_eq!(a.profile.as_deref(), Some("acme"));
    assert_eq!(a.isolation(), Isolation::Isolated);
    assert_eq!(a.claude_args, ["-p", "hi"]);
}

/// `--with-fallback` is the whole opt-in: it is the only thing that sets a
/// registry row's `follows_chain`, and the decision leg is gated on that field.
/// Off by default, or landing the flag would move every already-running session
/// off the account it launched on.
#[test]
fn start_with_fallback_flag_parses_and_defaults_off() {
    let Command::Start(on) = command(&["start", "--with-fallback", "acme"]) else {
        panic!("must parse");
    };
    assert!(on.with_fallback, "the flag must reach StartArgs");
    assert_eq!(on.profile.as_deref(), Some("acme"));

    let Command::Start(off) = command(&["start", "acme"]) else {
        panic!("must parse");
    };
    assert!(
        !off.with_fallback,
        "a bare start must not opt into the chain"
    );
}

/// An `--isolated` run gets a throwaway tree deliberately outside every chain,
/// and the swap executor refuses it at its own chokepoint. Rejected by the
/// parser so the user hears it instead of getting a flag that does nothing.
#[test]
fn start_with_fallback_conflicts_with_isolated() {
    for args in [
        ["start", "--with-fallback", "--isolated", "acme"].as_slice(),
        ["start", "--isolated", "--with-fallback", "acme"].as_slice(),
    ] {
        let err = parse(args).expect_err("--with-fallback with --isolated must be refused");
        assert_eq!(err.exit_code(), 2, "a bad flag combination exits 2");
        let text = err.to_string();
        assert!(
            text.contains("--with-fallback") && text.contains("--isolated"),
            "the error must name both flags, got: {err}"
        );
    }
}

/// Every isolated run rescues now, so the pair that used to decide it is gone
/// from the grammar. Refused, not accepted-and-ignored: a flag that parses and
/// changes nothing is how a `--no-rescue` in someone's shell alias keeps reading
/// as a working opt-out long after it stopped being one. `--isolated` is on the
/// second half because that was the accepted spelling, so it is the one a script
/// carries.
#[test]
fn start_no_longer_takes_the_removed_rescue_flags() {
    for args in [
        ["start", "--rescue", "acme"].as_slice(),
        ["start", "--no-rescue", "acme"].as_slice(),
        ["start", "--isolated", "--rescue", "acme"].as_slice(),
        ["start", "--isolated", "--no-rescue", "acme"].as_slice(),
    ] {
        let err = parse(args).expect_err("a removed rescue flag must be refused");
        assert_eq!(err.exit_code(), 2, "an unknown flag exits 2");
        assert!(
            err.to_string().contains("rescue"),
            "the error must name the flag it does not know, got: {err}"
        );
    }
}

/// Missing-required-argument failures like this one exited 1 before the port
/// (a plain `anyhow::bail!` carrying a `usage:` string) while only the
/// sessions/resume/info surface used the `UsageError` 2. clap normalizes the
/// whole grammar onto 2, so a caller no longer has to know which command it
/// typed wrong to read the code.
#[test]
fn start_requires_a_profile_name() {
    for args in [
        ["start"].as_slice(),
        ["start", "--isolated"].as_slice(),
        ["start", "--with-fallback"].as_slice(),
    ] {
        assert_eq!(
            parse_exit_code(args),
            2,
            "{args:?}: flags without a name must be a usage error"
        );
    }
}

/// `isolation()` is the whole of what `dispatch` derives from `StartArgs` before
/// handing it to `start::run`, and the runtime flavor it picks is what the
/// teardown's rescue leg reads.
#[test]
fn start_args_accessors_map_flags_to_the_runtime_types() {
    let shared = StartArgs {
        isolated: false,
        with_fallback: false,
        auto: false,
        explain: false,
        profile: Some("acme".into()),
        claude_args: Vec::new(),
    };
    assert_eq!(shared.isolation(), Isolation::Shared);

    let isolated = StartArgs {
        isolated: true,
        with_fallback: false,
        auto: false,
        explain: false,
        profile: Some("acme".into()),
        claude_args: Vec::new(),
    };
    assert_eq!(isolated.isolation(), Isolation::Isolated);
}

// ── login ───────────────────────────────────────────────────────────────────

fn login(args: &[&str]) -> LoginArgs {
    match command(args) {
        Command::Login(a) => a,
        other => panic!("{args:?} must reach login, got {other:?}"),
    }
}

#[test]
fn login_bare_name_is_oauth_mode() {
    let a = login(&["login", "acme"]);
    assert_eq!(a.profile, "acme");
    assert_eq!(a.model, None);
    assert!(!a.is_api_mode());
    assert!(!a.setup_token);
    assert!(!a.yes);
}

// ── capture ──────────────────────────────────────────────────────────────────

#[test]
fn capture_parses_with_a_profile_argument() {
    let Command::Capture { profile, new } = command(&["capture", "acme"]) else {
        panic!("capture must parse");
    };
    assert_eq!(profile, "acme");
    assert!(!new, "a bare capture is no --new capture");
    let Command::Capture { new, .. } = command(&["capture", "acme", "--new"]) else {
        panic!("capture --new must parse");
    };
    assert!(new, "--new reaches the capture");
}

#[test]
fn login_accepts_a_short_alias_or_a_full_custom_model_id() {
    assert_eq!(
        login(&["login", "acme", "--model", "opus"])
            .model
            .as_deref(),
        Some("opus")
    );
    assert_eq!(
        login(&["login", "acme", "--model", "claude-opus-4-8"])
            .model
            .as_deref(),
        Some("claude-opus-4-8")
    );
}

#[test]
fn login_setup_token_flag_and_its_unprompted_replace() {
    let a = login(&["login", "acme", "--setup-token"]);
    assert!(a.setup_token);
    assert!(!a.yes);
    assert!(login(&["login", "acme", "--setup-token", "--yes"]).yes);
    assert!(
        login(&["login", "acme", "--setup-token", "-y"]).yes,
        "-y is the short spelling"
    );
}

/// The sidecar capture and the API-key pair are different logins — the
/// combination is a contradiction, not a preference. `--yes` means nothing
/// outside the capture flow.
#[test]
fn login_setup_token_excludes_api_mode_and_bare_yes() {
    let err = parse(&["login", "acme", "--setup-token", "--base-url", "https://x"])
        .expect_err("setup-token + api mode must be refused");
    assert!(
        err.to_string().contains("cannot be used with"),
        "must read as a conflict, got: {err}"
    );
    assert_eq!(err.exit_code(), 2);

    let err = parse(&["login", "acme", "--yes"]).expect_err("bare --yes must be refused");
    assert!(
        err.to_string().contains("--setup-token"),
        "the error must name what --yes requires, got: {err}"
    );
}

fn static_token(args: &[&str]) -> (String, bool, bool) {
    match command(args) {
        Command::StaticToken {
            profile,
            clear,
            yes,
        } => (profile, clear, yes),
        other => panic!("{args:?} must reach static-token, got {other:?}"),
    }
}

/// The clear half of the sidecar is a VERB, not a flag on `login`: it removes a
/// credential, and `login` is the command that adds one. The bare verb is the
/// restore (the inverse of `rolling-token`), `--clear` selects the removal, and
/// `--yes` belongs to the clear alone — the restore never prompts, so a `--yes`
/// beside the bare form would be accepted noise that later grew a meaning.
#[test]
fn static_token_bare_restores_and_clear_takes_an_unprompted_yes() {
    let (profile, clear, yes) = static_token(&["static-token", "acme"]);
    assert_eq!(profile, "acme");
    assert!(!clear, "the bare verb is the restore, not the clear");
    assert!(!yes);

    let (profile, clear, yes) = static_token(&["static-token", "acme", "--clear"]);
    assert_eq!(profile, "acme");
    assert!(clear);
    assert!(!yes);
    assert!(static_token(&["static-token", "acme", "--clear", "--yes"]).2);
    assert!(
        static_token(&["static-token", "acme", "--clear", "-y"]).2,
        "-y is the short spelling"
    );

    let err = parse(&["static-token", "acme", "--yes"])
        .expect_err("--yes without --clear must be refused");
    assert!(
        err.to_string().contains("--clear"),
        "the error must name what --yes requires, got: {err}"
    );
    assert_eq!(err.exit_code(), 2);
}

/// `login` no longer carries a clear flag, and its `--yes` means only "replace
/// the stored token unprompted" again.
#[test]
fn login_has_no_clear_flag_and_bare_yes_still_needs_setup_token() {
    let err = parse(&["login", "acme", "--clear-setup-token"])
        .expect_err("the retired flag must not parse");
    assert_eq!(err.exit_code(), 2);

    let err = parse(&["login", "acme", "--yes"]).expect_err("bare --yes must be refused");
    assert!(
        err.to_string().contains("--setup-token"),
        "the error must name what --yes requires, got: {err}"
    );
}

#[test]
fn login_api_mode_takes_both_endpoint_flags_in_any_order_with_model() {
    let a = login(&[
        "login",
        "deepseek",
        "--api-key",
        "sk-x",
        "--model",
        "deepseek-chat",
        "--base-url",
        "https://api.deepseek.com",
    ]);
    assert_eq!(a.profile, "deepseek");
    assert_eq!(a.base_url.as_deref(), Some("https://api.deepseek.com"));
    assert_eq!(a.api_key.as_deref(), Some("sk-x"));
    assert_eq!(a.model.as_deref(), Some("deepseek-chat"));
    assert!(a.is_api_mode());
}

/// Only one endpoint flag still selects API-key mode; the other is prompted at
/// runtime by `collect_api_endpoint`.
#[test]
fn login_api_mode_one_flag_leaves_the_other_for_the_prompt() {
    let a = login(&["login", "acme", "--api-key", "sk-x"]);
    assert_eq!(a.base_url, None);
    assert_eq!(a.api_key.as_deref(), Some("sk-x"));
    assert!(a.is_api_mode());
}

/// A value flag with nothing after it, and one whose "value" is the next flag
/// (`--base-url --api-key` is a forgotten base-url value), are both refused
/// rather than swallowing the following token.
#[test]
fn login_value_flags_reject_a_missing_or_flag_shaped_value() {
    for args in [
        ["login", "acme", "--model"].as_slice(),
        ["login", "acme", "--base-url"].as_slice(),
        ["login", "acme", "--api-key"].as_slice(),
        ["login", "acme", "--base-url", "--api-key", "sk-x"].as_slice(),
    ] {
        assert_eq!(
            parse_exit_code(args),
            2,
            "{args:?}: a missing or flag-shaped value must be a usage error"
        );
    }
}

/// `clauth login --model` (value forgotten, name missing) must be refused
/// instead of creating a profile literally named `--model`.
#[test]
fn login_rejects_flag_shaped_profile_names_and_a_second_positional() {
    for args in [
        ["login"].as_slice(),
        ["login", "--model"].as_slice(),
        ["login", "--model", "--model", "opus"].as_slice(),
        ["login", "acme", "--bogus", "x"].as_slice(),
        ["login", "acme", "--model", "opus", "extra"].as_slice(),
    ] {
        assert_eq!(parse_exit_code(args), 2, "{args:?} must be a usage error");
    }
}

/// `--cert`/`--key` come as a pair, and only alongside `--listen`.
///
/// Both halves matter. A lone `--cert` would otherwise be accepted and then
/// silently fall back to the lego certificate at startup, which is the failure
/// the flag exists to avoid — the operator would be told the host has no
/// certificate for a name they never asked it to use. And without `--listen`
/// there is no listener for either file to serve, so accepting them would be a
/// no-op that reads like configuration.
#[test]
fn cert_and_key_are_required_together_and_only_with_listen() {
    for args in [
        ["daemon", "--listen", "--cert", "/tmp/a.crt"].as_slice(),
        ["daemon", "--listen", "--key", "/tmp/a.key"].as_slice(),
        ["daemon", "--cert", "/tmp/a.crt", "--key", "/tmp/a.key"].as_slice(),
    ] {
        assert_eq!(parse_exit_code(args), 2, "{args:?} must be a usage error");
    }

    let Command::Daemon {
        listen, cert, key, ..
    } = command(&[
        "daemon",
        "--listen",
        "--cert",
        "/tmp/a.crt",
        "--key",
        "/tmp/a.key",
    ])
    else {
        panic!("must parse");
    };
    assert!(
        listen.is_some(),
        "bare --listen still takes the default bind"
    );
    assert_eq!(
        (cert.as_deref(), key.as_deref()),
        (
            Some(std::path::Path::new("/tmp/a.crt")),
            Some(std::path::Path::new("/tmp/a.key"))
        )
    );
}

// ── delete / disable / enable ───────────────────────────────────────────────

/// `rename` takes the profile then the new name, both positional.
#[test]
fn rename_takes_the_profile_then_the_new_name() {
    let Command::Rename {
        profile,
        new_name,
        dry_run,
        ..
    } = command(&["rename", "acme", "work"])
    else {
        panic!("must parse");
    };
    assert_eq!((profile.as_str(), new_name.as_str()), ("acme", "work"));
    assert!(!dry_run, "the flag is off unless passed");
}

/// `--dry-run` before, between or after the positionals parses, and the
/// retired `--force` is clap's unknown-argument error (exit 2) with no shim.
#[test]
fn rename_takes_dry_run_in_any_position_and_refuses_force() {
    for args in [
        &["rename", "--dry-run", "acme", "work"][..],
        &["rename", "acme", "--dry-run", "work"][..],
        &["rename", "acme", "work", "--dry-run"][..],
    ] {
        let Command::Rename {
            profile,
            new_name,
            dry_run,
            ..
        } = command(args)
        else {
            panic!("{args:?} must parse");
        };
        assert_eq!((profile.as_str(), new_name.as_str()), ("acme", "work"));
        assert!(dry_run, "{args:?}");
    }
    for args in [
        &["rename", "acme", "work", "--force"][..],
        &["rename", "--force", "acme", "work"][..],
    ] {
        let err = parse(args).expect_err("a retired flag must not parse");
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::UnknownArgument,
            "{args:?}"
        );
        assert_eq!(err.exit_code(), 2, "{args:?}");
    }
}

#[test]
fn delete_takes_yes_and_force_independently_in_any_order() {
    let Command::Delete {
        profile,
        yes,
        force,
    } = command(&["delete", "acme"])
    else {
        panic!("must parse");
    };
    assert_eq!((profile.as_str(), yes, force), ("acme", false, false));

    // --force overrides the live-session guard but does NOT skip the confirm.
    let Command::Delete { yes, force, .. } = command(&["delete", "acme", "--force"]) else {
        panic!("must parse");
    };
    assert_eq!(
        (yes, force),
        (false, true),
        "--force alone leaves yes unset"
    );

    let Command::Delete {
        profile,
        yes,
        force,
    } = command(&["delete", "--force", "-y", "acme"])
    else {
        panic!("must parse");
    };
    assert_eq!((profile.as_str(), yes, force), ("acme", true, true));
}

#[test]
fn delete_requires_a_name_and_rejects_an_unknown_flag_or_second_name() {
    for args in [
        ["delete"].as_slice(),
        ["delete", "--yes"].as_slice(),
        ["delete", "acme", "--bogus"].as_slice(),
        ["delete", "acme", "other"].as_slice(),
    ] {
        assert_eq!(parse_exit_code(args), 2, "{args:?} must be a usage error");
    }
}

#[test]
fn disable_takes_yes_but_has_no_force_override() {
    let Command::Disable { profile, yes } = command(&["disable", "-y", "acme"]) else {
        panic!("must parse");
    };
    assert_eq!((profile.as_str(), yes), ("acme", true));

    assert_eq!(
        parse_exit_code(&["disable", "acme", "--force"]),
        2,
        "disable has no --force override, unlike delete"
    );
    assert_eq!(parse_exit_code(&["disable"]), 2);
    assert_eq!(parse_exit_code(&["disable", "acme", "other"]), 2);
}

#[test]
fn enable_takes_exactly_one_name() {
    let Command::Enable { profile } = command(&["enable", "acme"]) else {
        panic!("must parse");
    };
    assert_eq!(profile, "acme");
    assert_eq!(parse_exit_code(&["enable"]), 2);
    assert_eq!(parse_exit_code(&["enable", "acme", "other"]), 2);
}

// ── which / sessions / resume / info ────────────────────────────────────────

#[test]
fn which_and_sessions_take_only_json() {
    assert!(matches!(
        command(&["which"]),
        Command::Which {
            json: false,
            pid: None
        }
    ));
    assert!(matches!(
        command(&["which", "--json"]),
        Command::Which {
            json: true,
            pid: None
        }
    ));
    assert!(matches!(
        command(&["sessions", "--json"]),
        Command::Sessions {
            json: true,
            tokens: false,
            live: false
        }
    ));
    // The costly annotation is opt-in and independent of the output format.
    assert!(matches!(
        command(&["sessions", "--tokens"]),
        Command::Sessions {
            json: false,
            tokens: true,
            live: false
        }
    ));
    assert_eq!(parse_exit_code(&["which", "extra"]), 2);
    assert_eq!(parse_exit_code(&["sessions", "extra"]), 2);
}

#[test]
fn resume_and_info_take_a_target_with_resume_alone_taking_a_profile() {
    let Command::Resume {
        target, profile, ..
    } = command(&["resume", "latest"])
    else {
        panic!("must parse");
    };
    assert_eq!((target.as_str(), profile), ("latest", None));

    let Command::Resume {
        target, profile, ..
    } = command(&["resume", "abc123", "--profile", "acme"])
    else {
        panic!("must parse");
    };
    assert_eq!(target, "abc123");
    assert_eq!(profile.as_deref(), Some("acme"));

    let Command::Info { target } = command(&["info", "latest"]) else {
        panic!("must parse");
    };
    assert_eq!(target, "latest");

    assert_eq!(parse_exit_code(&["resume"]), 2);
    assert_eq!(parse_exit_code(&["info"]), 2);
    assert_eq!(
        parse_exit_code(&["info", "latest", "--profile", "acme"]),
        2,
        "info never launches, so it takes no profile"
    );
}

// ── daemon / status ─────────────────────────────────────────────────────────

#[test]
fn daemon_modes_are_mutually_exclusive_and_default_to_exit_if_running() {
    let Command::Daemon {
        standby,
        no_standby,
        replace,
        status,
        listen,
        cert,
        key,
        dump_openapi,
        exec_handover,
    } = command(&["daemon"])
    else {
        panic!("must parse");
    };
    assert_eq!(
        (standby, no_standby, replace, status),
        (false, false, false, false),
        "bare `clauth daemon` picks no mode, which dispatch reads as exit-if-running"
    );
    assert!(
        !dump_openapi,
        "the document dump is opt-in exactly like the listener"
    );
    assert!(
        !exec_handover,
        "the hidden probe argument is opt-in like the document dump"
    );
    assert_eq!(
        listen, None,
        "the REST API is off unless an address is asked for"
    );
    assert_eq!(
        (cert, key),
        (None, None),
        "TLS comes from this host's lego certificate unless both files are named"
    );

    for (args, flag) in [
        (["daemon", "--standby"].as_slice(), "standby"),
        (["daemon", "--no-standby"].as_slice(), "no_standby"),
        (["daemon", "--replace"].as_slice(), "replace"),
        (["daemon", "--status"].as_slice(), "status"),
    ] {
        let Command::Daemon {
            standby,
            no_standby,
            replace,
            status,
            listen,
            cert: _,
            key: _,
            dump_openapi: _,
            exec_handover: _,
        } = command(args)
        else {
            panic!("{args:?} must parse");
        };
        let set = [
            ("standby", standby),
            ("no_standby", no_standby),
            ("replace", replace),
            ("status", status),
        ];
        for (name, value) in set {
            assert_eq!(
                value,
                name == flag,
                "{args:?}: {name} should be {}",
                name == flag
            );
        }
        assert_eq!(listen, None, "{args:?} asks for no listener");
    }

    // Every pair conflicts, so no invocation can ask for two start modes, and
    // the one-shot `--status` cannot be asked for alongside one.
    for pair in [
        ["--standby", "--no-standby"],
        ["--standby", "--replace"],
        ["--standby", "--status"],
        ["--no-standby", "--replace"],
        ["--no-standby", "--status"],
        ["--replace", "--status"],
    ] {
        assert_eq!(
            parse_exit_code(&["daemon", pair[0], pair[1]]),
            2,
            "daemon {pair:?} must be refused as a conflict"
        );
    }
    assert_eq!(parse_exit_code(&["daemon", "--nope"]), 2);
}

/// `--listen` is orthogonal to the start modes (a supervised daemon still
/// serves the API) but not to the one-shots, which print and exit.
#[test]
fn listen_parses_an_address_and_composes_with_the_start_modes() {
    let Command::Daemon { listen, .. } = command(&["daemon", "--listen", "0.0.0.0:8443"]) else {
        panic!("must parse");
    };
    assert_eq!(
        listen,
        Some(std::net::SocketAddr::from(([0, 0, 0, 0], 8443))),
        "clap parses the address, so a typo fails before the daemon starts"
    );

    let Command::Daemon { listen, .. } = command(&["daemon", "--listen", "127.0.0.1:9000"]) else {
        panic!("must parse");
    };
    assert_eq!(
        listen,
        Some(std::net::SocketAddr::from(([127, 0, 0, 1], 9000)))
    );

    for mode in ["--standby", "--no-standby", "--replace"] {
        let Command::Daemon { listen, .. } = command(&["daemon", mode, "--listen", "0.0.0.0:8443"])
        else {
            panic!("daemon {mode} --listen must parse");
        };
        assert!(listen.is_some(), "{mode} should not conflict with --listen");
    }

    assert_eq!(
        parse_exit_code(&["daemon", "--status", "--listen", "0.0.0.0:8443"]),
        2,
        "daemon --status --listen must be refused as a conflict"
    );

    for bad in ["8443", "not-an-address", "0.0.0.0", "0.0.0.0:99999"] {
        assert_eq!(
            parse_exit_code(&["daemon", "--listen", bad]),
            2,
            "--listen {bad:?} must be refused at parse time"
        );
    }
}

/// A value-less `--listen` binds [`crate::cli::DEFAULT_LISTEN`], and taking no
/// value must not make the flag start swallowing the argument after it.
#[test]
fn bare_listen_defaults_to_every_interface_without_eating_the_next_flag() {
    let default = crate::cli::DEFAULT_LISTEN
        .parse::<std::net::SocketAddr>()
        .expect("DEFAULT_LISTEN must be a parseable address");

    let Command::Daemon { listen, .. } = command(&["daemon", "--listen"]) else {
        panic!("bare `daemon --listen` must parse");
    };
    assert_eq!(
        listen,
        Some(default),
        "a value-less --listen takes the documented default"
    );

    // The flag is still opt-in: nothing about the default leaks into a `daemon`
    // that never asked for a listener.
    let Command::Daemon { listen, .. } = command(&["daemon"]) else {
        panic!("must parse");
    };
    assert_eq!(listen, None, "no --listen still means no listener");

    // `num_args = 0..=1` is the risk here: a following flag must be read as a
    // flag, not consumed as the address, in either order.
    for mode in ["--standby", "--no-standby", "--replace"] {
        let Command::Daemon {
            listen,
            standby,
            no_standby,
            replace,
            ..
        } = command(&["daemon", "--listen", mode])
        else {
            panic!("daemon --listen {mode} must parse");
        };
        assert_eq!(
            listen,
            Some(default),
            "--listen {mode} must default, not swallow {mode}"
        );
        assert!(
            standby || no_standby || replace,
            "{mode} must still register as a start mode after a bare --listen"
        );

        let Command::Daemon { listen, .. } = command(&["daemon", mode, "--listen"]) else {
            panic!("daemon {mode} --listen must parse");
        };
        assert_eq!(
            listen,
            Some(default),
            "{mode} then a bare --listen defaults"
        );
    }

    // The one-shot conflicts with the shorthand exactly as it does with the
    // spelled-out address.
    assert_eq!(
        parse_exit_code(&["daemon", "--status", "--listen"]),
        2,
        "daemon --status --listen must be refused as a conflict"
    );
}

/// The global token's flags are gone with no shim, so a script still passing
/// either gets clap's own unknown-argument error, alone or beside another flag.
#[test]
fn the_retired_token_flags_are_unknown_arguments() {
    for args in [
        ["daemon", "--print-token"].as_slice(),
        ["daemon", "--rotate-token"].as_slice(),
        ["daemon", "--listen", "--print-token"].as_slice(),
        ["daemon", "--status", "--rotate-token"].as_slice(),
    ] {
        let err = parse(args).expect_err("a retired flag must not parse");
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::UnknownArgument,
            "{args:?}"
        );
        assert_eq!(err.exit_code(), 2, "{args:?}");
    }
}

/// `--dump-openapi` writes the exact bytes `GET /api/v1/openapi.json` serves.
/// Driven through `write_openapi_document` into a buffer, never the real
/// stdout: the document is ~27 KB and printing it on every selecting run is
/// noise. The no-home pin and the gone-reader exit live in
/// `tests/dump_openapi.rs`, which spawns the real binary.
#[test]
fn dump_openapi_writes_the_served_bytes_verbatim() {
    let mut buf: Vec<u8> = Vec::new();
    crate::write_openapi_document(&mut buf).expect("dump must write");
    assert_eq!(
        buf,
        crate::daemon::api::routes::openapi_document_bytes().expect("document serializes"),
        "the dump must be the exact bytes GET /api/v1/openapi.json serves"
    );
}

/// A reader that left mid-dump ends the dump at `Ok` — exit 0 at the real
/// entry — because the pipeline reported what the reader returned, not this run
/// failing.
#[test]
fn dump_openapi_ends_ok_when_the_reader_is_gone() {
    struct BrokenPipe;
    impl std::io::Write for BrokenPipe {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    crate::write_openapi_document(&mut BrokenPipe)
        .expect("a gone reader ends the dump at Ok, not an error");
}

/// `--dump-openapi` refuses every flag that starts or probes a daemon, so no
/// invocation can ask for both a document dump and a listener/certificate/probe.
#[test]
fn dump_openapi_conflicts_with_every_daemon_starting_or_probing_flag() {
    for (other, value) in [
        ("--standby", None),
        ("--no-standby", None),
        ("--replace", None),
        ("--status", None),
        ("--listen", None),
        ("--cert", Some("/tmp/a.crt")),
        ("--key", Some("/tmp/a.key")),
    ] {
        let mut args = vec!["daemon", "--dump-openapi", other];
        if let Some(v) = value {
            args.push(v);
        }
        let err = parse(&args).expect_err("--dump-openapi must refuse this flag");
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::ArgumentConflict,
            "--dump-openapi + {other}"
        );
        assert_eq!(err.exit_code(), 2, "--dump-openapi + {other}");
    }
}

// ── devices ─────────────────────────────────────────────────────────────────

/// `devices` parses its five verbs: bare lists, with or without `--json`;
/// `pair` and `add` take a name and an optional `--control` plus
/// `--control`-gated `--sessions`; `revoke` and `allow-sessions` a name.
#[test]
fn devices_parses_its_five_verbs() {
    use crate::cli::DevicesCommand;

    assert!(matches!(
        command(&["devices"]),
        Command::Devices {
            json: false,
            cmd: None
        }
    ));
    assert!(matches!(
        command(&["devices", "--json"]),
        Command::Devices {
            json: true,
            cmd: None
        }
    ));
    for (args, want_control, want_sessions) in [
        (["devices", "pair", "phone"].as_slice(), false, false),
        (
            ["devices", "pair", "phone", "--control"].as_slice(),
            true,
            false,
        ),
        (
            ["devices", "pair", "--control", "phone"].as_slice(),
            true,
            false,
        ),
        (
            ["devices", "pair", "phone", "--control", "--sessions"].as_slice(),
            true,
            true,
        ),
    ] {
        let Command::Devices {
            cmd:
                Some(DevicesCommand::Pair {
                    name,
                    control,
                    sessions,
                    ..
                }),
            ..
        } = command(args)
        else {
            panic!("{args:?} must parse as pair");
        };
        assert_eq!(
            (name.as_str(), control, sessions),
            ("phone", want_control, want_sessions),
            "{args:?}"
        );
    }
    // `--json` reads the same before or after the verb; `--no-qr` is pair's own.
    for (args, want_json, want_no_qr) in [
        (
            ["devices", "--json", "pair", "phone"].as_slice(),
            true,
            false,
        ),
        (
            ["devices", "pair", "phone", "--json"].as_slice(),
            true,
            false,
        ),
        (
            ["devices", "pair", "phone", "--no-qr"].as_slice(),
            false,
            true,
        ),
        (
            ["devices", "pair", "--json", "--no-qr", "phone"].as_slice(),
            true,
            true,
        ),
    ] {
        let Command::Devices {
            json,
            cmd: Some(DevicesCommand::Pair { name, no_qr, .. }),
        } = command(args)
        else {
            panic!("{args:?} must parse as pair");
        };
        assert_eq!(
            (name.as_str(), json, no_qr),
            ("phone", want_json, want_no_qr),
            "{args:?}"
        );
    }
    for (args, want_control, want_sessions) in [
        (["devices", "add", "tray"].as_slice(), false, false),
        (
            ["devices", "add", "tray", "--control"].as_slice(),
            true,
            false,
        ),
        (
            ["devices", "add", "tray", "--control", "--sessions"].as_slice(),
            true,
            true,
        ),
    ] {
        let Command::Devices {
            cmd:
                Some(DevicesCommand::Add {
                    name,
                    control,
                    sessions,
                }),
            ..
        } = command(args)
        else {
            panic!("{args:?} must parse as add");
        };
        assert_eq!(
            (name.as_str(), control, sessions),
            ("tray", want_control, want_sessions),
            "{args:?}"
        );
    }
    let Command::Devices {
        cmd: Some(DevicesCommand::Revoke { name }),
        ..
    } = command(&["devices", "revoke", "phone"])
    else {
        panic!("revoke must parse");
    };
    assert_eq!(name, "phone");

    let Command::Devices {
        cmd: Some(DevicesCommand::AllowSessions { name }),
        ..
    } = command(&["devices", "allow-sessions", "phone"])
    else {
        panic!("allow-sessions must parse");
    };
    assert_eq!(name, "phone");

    for args in [
        ["devices", "pair"].as_slice(),
        ["devices", "add"].as_slice(),
        ["devices", "revoke"].as_slice(),
        ["devices", "allow-sessions"].as_slice(),
        ["devices", "revoke", "phone", "--control"].as_slice(),
        ["devices", "pair", "phone", "extra"].as_slice(),
        ["devices", "list"].as_slice(),
        ["devices", "pair", "phone", "--sessions"].as_slice(),
        ["devices", "add", "tray", "--sessions"].as_slice(),
    ] {
        assert_eq!(parse_exit_code(args), 2, "{args:?} must be a usage error");
    }
}

/// `--json` serves the listing and `pair` alone: on the three other verbs it
/// is a usage error naming where it applies, never a flag that parses and
/// does nothing (which would leave a script reading a bare token as JSON).
#[test]
fn devices_json_is_refused_on_the_verbs_it_does_not_serve() {
    let _home = crate::testutil::HomeSandbox::new();
    for (args, verb) in [
        (["devices", "add", "tray", "--json"].as_slice(), "add"),
        (["devices", "--json", "add", "tray"].as_slice(), "add"),
        (
            ["devices", "revoke", "phone", "--json"].as_slice(),
            "revoke",
        ),
        (
            ["devices", "--json", "revoke", "phone"].as_slice(),
            "revoke",
        ),
        (
            ["devices", "allow-sessions", "phone", "--json"].as_slice(),
            "allow-sessions",
        ),
        (
            ["devices", "--json", "allow-sessions", "phone"].as_slice(),
            "allow-sessions",
        ),
    ] {
        // The refusal is the command's own usage error, so the grammar
        // accepts the argv (clap's own code stays 0 here).
        let cli = parse(args)
            .unwrap_or_else(|e| panic!("{args:?} must parse; the refusal comes after: {e}"));
        let mut line = Vec::new();
        let code = crate::exit_code_to(crate::dispatch(cli), &mut line);
        assert_eq!(code, 2, "{args:?} must be a usage error");
        assert_eq!(
            String::from_utf8_lossy(&line),
            format!(
                "Error: `--json` applies to the listing and to `pair`, not to `devices {verb}`\n"
            ),
            "{args:?}"
        );
    }
}

/// `revoke` of a name no device holds is a plain failure naming it: exit 1,
/// not the usage code.
#[test]
fn revoking_an_unknown_device_exits_one_naming_it() {
    let _home = crate::testutil::HomeSandbox::new();
    let err = dispatch(Cli {
        theme: None,
        command: Some(Command::Devices {
            json: false,
            cmd: Some(crate::cli::DevicesCommand::Revoke {
                name: "ghost".to_string(),
            }),
        }),
    })
    .expect_err("no device holds that name");
    assert_eq!(
        err.to_string(),
        "no device named 'ghost'; `clauth devices` lists the paired ones"
    );
    assert_eq!(crate::exit_code(Err(err)), 1);
}

/// Every machine channel keeps the load notices off, arm by arm, and a
/// user-facing command arms them. The exclusions match `load_notices_apply`
/// one-for-one, so dropping one arm reds here. `load_notices_apply` is a
/// deny-list: a machine-channel command added later arms by default, so this
/// list must grow with it.
#[test]
fn machine_channels_never_arm_the_load_notices() {
    for argv in [
        &["daemon"][..],
        &["mcp"],
        &["mcp-await-job"],
        &["hook-profile-changed-note"],
        &["hook-read-exempt"],
        &["hook-foreground-spawn"],
        &["self-heal"],
        &["__complete"],
        &["__api-key", "p"],
        &["__oauth-token", "p"],
        &["run", "x"],
        &["herdr", "config", "get", "pane_tag"],
    ] {
        assert!(
            !crate::load_notices_apply(&command(argv)),
            "{argv:?} is a machine channel"
        );
    }
    assert!(crate::load_notices_apply(&command(&["list"])));
}

#[test]
fn status_requires_json_and_treats_disabled_as_an_alias_for_all() {
    let Command::Status {
        json,
        all,
        disabled,
    } = command(&["status", "--json"])
    else {
        panic!("must parse");
    };
    assert!(json);
    assert!(!all && !disabled);

    let Command::Status { all, disabled, .. } = command(&["status", "--json", "--disabled"]) else {
        panic!("must parse");
    };
    assert!(
        !all && disabled,
        "--disabled is its own flag, ORed with --all"
    );

    assert_eq!(
        parse_exit_code(&["status"]),
        2,
        "status has no output mode other than --json"
    );
    assert_eq!(parse_exit_code(&["status", "--all"]), 2);
    assert_eq!(parse_exit_code(&["status", "--json", "--bogus"]), 2);
}

/// `list` mirrors `status`'s hide-by-default posture: bare shows only enabled
/// profiles, `--all` and its `--disabled` alias each reveal the disabled ones.
/// Unlike `status` it has no required `--json` — the table is its only output.
#[test]
fn list_takes_all_and_disabled_flags_with_neither_required() {
    let Command::List { all, disabled } = command(&["list"]) else {
        panic!("bare `list` must parse");
    };
    assert!(!all && !disabled, "bare list reveals nothing");

    let Command::List { all, disabled } = command(&["list", "--all"]) else {
        panic!("must parse");
    };
    assert!(all && !disabled);

    let Command::List { all, disabled } = command(&["list", "--disabled"]) else {
        panic!("must parse");
    };
    assert!(
        !all && disabled,
        "--disabled is its own flag, ORed with --all"
    );

    let Command::List { all, disabled } = command(&["list", "--all", "--disabled"]) else {
        panic!("must parse");
    };
    assert!(all && disabled);

    assert_eq!(
        parse_exit_code(&["list", "--json"]),
        2,
        "list has no --json"
    );
    assert_eq!(
        parse_exit_code(&["list", "extra"]),
        2,
        "list takes no positional"
    );
}

// ── theme ───────────────────────────────────────────────────────────────────

/// Both spellings work, and the flag applies ahead of a subcommand the way the
/// peel-based predecessor did.
#[test]
fn theme_accepts_both_spellings_ahead_of_a_subcommand() {
    assert_eq!(
        parse(&["--theme=full"]).expect("= spelling").theme,
        Some(ThemeArg::Full)
    );
    assert_eq!(
        parse(&["--theme", "compatible"])
            .expect("space spelling")
            .theme,
        Some(ThemeArg::Compatible),
        "the space-separated spelling is new and must work"
    );
    let cli = parse(&["--theme=compatible", "which", "--json"]).expect("ahead of a subcommand");
    assert_eq!(cli.theme, Some(ThemeArg::Compatible));
    assert!(matches!(
        cli.command,
        Some(Command::Which {
            json: true,
            pid: None
        })
    ));

    assert_eq!(
        parse_exit_code(&["--theme", "bogus"]),
        2,
        "an unknown tier is a usage error, not a profile named --theme=bogus"
    );
}

// ── the hidden entry points ─────────────────────────────────────────────────

/// The six internal entry points must still dispatch when invoked directly
/// (CC's `apiKeyHelper`, a script reading an OAuth token, the bundled
/// `asyncRewake` hook, the bundled profile-change note hook, the bundled
/// SessionStart self-heal hook, and the completion scripts' name shellout all
/// run them by name) while staying out of every help surface. The spelling is
/// the contract: `plugins/hooks/hooks.json` invokes three of them by the exact
/// string clap derives from the variant name.
#[test]
fn hidden_entry_points_parse_but_never_appear_in_help() {
    assert!(matches!(
        command(&["__complete"]),
        Command::Complete {
            codex: false,
            live_sessions: false,
            resumable: false
        }
    ));
    assert!(matches!(
        command(&["__complete", "--codex"]),
        Command::Complete {
            codex: true,
            live_sessions: false,
            resumable: false
        }
    ));
    assert!(matches!(
        command(&["__complete", "--live-sessions"]),
        Command::Complete {
            codex: false,
            live_sessions: true,
            resumable: false
        }
    ));
    assert!(matches!(
        command(&["__complete", "--resumable"]),
        Command::Complete {
            codex: false,
            live_sessions: false,
            resumable: true
        }
    ));
    assert!(matches!(command(&["mcp-await-job"]), Command::McpAwaitJob));
    assert!(matches!(
        command(&["hook-profile-changed-note"]),
        Command::HookProfileChangedNote
    ));
    assert!(matches!(command(&["self-heal"]), Command::SelfHeal));
    assert!(matches!(
        command(&[crate::cc_exempt::READ_HOOK_SUBCOMMAND]),
        Command::HookReadExempt
    ));
    assert!(matches!(
        command(&[crate::cc_exempt::FOREGROUND_SPAWN_HOOK_SUBCOMMAND]),
        Command::HookForegroundSpawn
    ));
    match command(&["__api-key", "acme"]) {
        Command::ApiKey { profile } => assert_eq!(profile, "acme"),
        other => panic!("__api-key must parse, got {other:?}"),
    }
    match command(&["__oauth-token", "acme"]) {
        Command::OauthToken { profile } => assert_eq!(profile, "acme"),
        other => panic!("__oauth-token must parse, got {other:?}"),
    }
    match command(&["__restore", "sid-1"]) {
        Command::Restore { session_id } => assert_eq!(session_id, "sid-1"),
        other => panic!("__restore must parse, got {other:?}"),
    }
    assert!(matches!(command(&["run"]), Command::Run { .. }));

    let help = Cli::command().render_help().to_string();
    let long = Cli::command().render_long_help().to_string();
    for hidden in [
        "__complete",
        "__api-key",
        "__oauth-token",
        "__restore",
        "mcp-await-job",
        "hook-profile-changed-note",
        "self-heal",
        crate::cc_exempt::READ_HOOK_SUBCOMMAND,
        crate::cc_exempt::FOREGROUND_SPAWN_HOOK_SUBCOMMAND,
    ] {
        assert!(
            !help.contains(hidden) && !long.contains(hidden),
            "{hidden} must stay out of both help surfaces"
        );
    }
    assert!(
        !help.contains("\n  run "),
        "the `run` redirect must stay out of the command table"
    );
}

/// `__complete` prints one list per call: two mode flags at once are a usage
/// error, never a silent pick of one of the lists.
#[test]
fn the_complete_mode_flags_refuse_each_other() {
    for pair in [
        ["--codex", "--live-sessions"],
        ["--codex", "--resumable"],
        ["--live-sessions", "--resumable"],
    ] {
        let args = ["__complete", pair[0], pair[1]];
        let err = parse(&args).expect_err("two `__complete` modes must not parse");
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::ArgumentConflict,
            "{args:?}"
        );
    }
}

/// The bundled plugin manifest spells clauth subcommands as strings, and a
/// rename on either side is silent: the hook keeps being registered and just
/// exits non-zero on every fire. Derives both sides and compares, rather than
/// asserting one side's spelling.
#[test]
fn every_bundled_hook_command_parses_as_a_subcommand() {
    let manifest =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plugins/hooks/hooks.json");
    let text = std::fs::read_to_string(&manifest)
        .unwrap_or_else(|e| panic!("read {}: {e}", manifest.display()));
    let json: serde_json::Value = serde_json::from_str(&text).expect("hooks.json must be JSON");

    let mut seen = 0;
    for (event, matchers) in json["hooks"]
        .as_object()
        .expect("hooks.json must carry a `hooks` object")
    {
        for entry in matchers.as_array().expect("each event holds an array") {
            for hook in entry["hooks"].as_array().expect("each entry holds hooks") {
                let command = hook["command"].as_str().expect("each hook has a command");
                let argv: Vec<&str> = command.split_whitespace().collect();
                assert_eq!(argv.first(), Some(&"clauth"), "{event}: {command}");
                parse(&argv[1..]).unwrap_or_else(|e| {
                    panic!("{event} runs `{command}`, which no longer parses: {e}")
                });
                seen += 1;
            }
        }
    }
    assert!(seen >= 4, "expected the bundled hooks, found {seen}");
}

/// Every command a user is meant to reach is in the root table, so a resync of
/// the docs or the completion scripts has one source to read.
#[test]
fn every_visible_subcommand_is_listed_in_the_root_help() {
    let help = Cli::command().render_help().to_string();
    for name in [
        "start",
        "login",
        "delete",
        "disable",
        "enable",
        "which",
        "list",
        "switch",
        "sessions",
        "resume",
        "info",
        "daemon",
        "status",
        "mcp",
        "completions",
    ] {
        assert!(help.contains(name), "`{name}` must appear in the root help");
    }
}

/// The bare `clauth <profile>` act is deprecated in favour of `clauth switch
/// <name>` — said in the help and the wiki, never as a runtime warning on the
/// most-used path.
#[test]
fn the_bare_profile_form_is_deprecated_in_the_help() {
    let help = Cli::command().render_help().to_string();
    assert!(
        help.contains("deprecated, use `clauth switch <name>`"),
        "the root help must name the replacement for the bare form: {help}"
    );
}

// ── the exit-code contract ──────────────────────────────────────────────────

/// `-h` / `--help` / `-V` print and exit 0; a real parse failure exits 2. This
/// is clap's half of what `main` maps, so it is asserted through clap's own
/// `exit_code` rather than [`crate::exit_code`].
#[test]
fn help_and_version_exit_zero_while_parse_failures_exit_two() {
    for args in [
        ["-h"].as_slice(),
        ["--help"].as_slice(),
        ["-V"].as_slice(),
        ["--version"].as_slice(),
        ["start", "--help"].as_slice(),
    ] {
        let err = parse(args).expect_err("clap reports help/version as an Err");
        assert_eq!(err.exit_code(), 0, "{args:?} must exit 0");
    }
    for args in [["--bogus"].as_slice(), ["which", "extra"].as_slice()] {
        assert_eq!(parse_exit_code(args), 2, "{args:?} must exit 2");
    }
}

/// `clauth start --help` prints the subcommand's own prose, not the root block
/// — the whole point of moving the copy onto the variants.
#[test]
fn per_subcommand_help_carries_that_commands_prose() {
    let mut start = Cli::command();
    let start = start
        .find_subcommand_mut("start")
        .expect("start subcommand")
        .render_long_help()
        .to_string();
    assert!(
        start.contains("--isolated") && start.contains("--with-fallback"),
        "start --help must document its own flags"
    );
    assert!(
        start.contains("untouched"),
        "start --help must keep the passthrough prose"
    );
    assert!(
        !start.contains("completions"),
        "start --help must not reprint the root command list"
    );
}

/// The one fact `--isolated`'s help has to carry now that every isolated run is
/// rescued: the runtime tree is thrown away, the session is not. No flag and no
/// config key says so any more, so this copy is where a reader learns it up
/// front — `sessions_cli::held_refusal` says it too, for the narrower case of a
/// resume blocked on a live isolated run. Matched over whitespace-normalized output,
/// because clap rewraps the paragraph to the terminal it renders for — and
/// without the final period, which clap strips off an arg's last sentence.
///
/// Narrowed 2026-08-20 from the whole sentence to its two load-bearing halves,
/// after the owner's copy pass reworded it. A full-sentence needle reds on every
/// rewrite regardless of whether the claim survived, which is the failure this
/// file's sibling pins already learned once.
///
/// The third needle is the HEDGE, and it is pinned as hard as the promise. The
/// lift runs in `start::run`'s teardown after `child.wait()` returns, so a hard
/// kill of `clauth start` itself skips it and the store goes with the runtime.
/// A help that promises the lift without that clause is a flat overclaim.
#[test]
fn the_isolated_help_says_the_session_outlives_the_runtime() {
    let mut start = Cli::command();
    let help = start
        .find_subcommand_mut("start")
        .expect("start subcommand")
        .render_long_help()
        .to_string();
    let flat = help.split_whitespace().collect::<Vec<_>>().join(" ");
    for phrase in [
        "lifted into the global store",
        "stays resumable",
        "A hard kill skips that",
    ] {
        assert!(
            flat.contains(phrase),
            "--isolated's help must say the session survives its runtime \
             ({phrase:?}): {flat}"
        );
    }
}

/// `--auto`'s help names the walk, not a fixed first: under a ranked
/// `walk_order` the pick is not the chain's first member, so the copy must say
/// "taken in your `walk_order`" and spell the two ranked modes. Matched over
/// whitespace-normalized output, because clap rewraps the paragraph to the
/// terminal it renders for — and without the final period, which clap strips
/// off an arg's last sentence. The first needle doubles as the negative pin:
/// "the first fallback-chain member" fails it, so a revert to the chain-order
/// wording reds.
#[test]
fn the_auto_help_names_the_configured_walk_order() {
    let mut start = Cli::command();
    let help = start
        .find_subcommand_mut("start")
        .expect("start subcommand")
        .render_long_help()
        .to_string();
    let flat = help.split_whitespace().collect::<Vec<_>>().join(" ");
    for phrase in [
        "the fallback-chain member with headroom",
        "taken in your `walk_order`",
        "chain position by default, else the soonest weekly reset or the most weekly headroom",
    ] {
        assert!(
            flat.contains(phrase),
            "--auto's help must describe the pick by the configured walk order \
             ({phrase:?}): {flat}"
        );
    }
}

/// The capture help names the switch verb in full: a bare `clauth <name>`
/// reads as a flag for a dash-led name and as clauth's own command for a
/// subcommand name. Pinned by equality over the about block, which clap
/// renders from the same doc comment `capture --help` prints.
#[test]
fn the_capture_help_names_the_switch_command_in_full() {
    let mut root = Cli::command();
    let capture = root
        .find_subcommand_mut("capture")
        .expect("capture subcommand");
    let help = capture.render_long_help().to_string();
    let about = help.split("\n\nUsage:").next().expect("the about block");
    let flat = about.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        flat,
        "Save the login Claude Code is using now as a profile Reads the login Claude Code is \
         using (on macOS the Keychain's unsaved one first, else the live \
         ~/.claude/.credentials.json), plus whatever endpoint and api key it is running on, and \
         stores it under <name>, with no browser flow. This is the way to adopt a login `claude` \
         already minted, including the one a first account is refused over because no profile \
         owns it. The first profile becomes the active \
         account; a later one needs `clauth switch <name>` to switch to. An existing name is \
         refused unless the login looks like that account's, which saves it into it. \
         Re-authenticating one is `clauth login <name>`."
    );
}

/// A multi-word unrecognized invocation is a usage error (exit 2), not the old
/// help-plus-exit-0 that a calling script could not tell from success.
#[test]
fn an_unrecognized_multi_word_invocation_is_a_usage_error() {
    let _home = crate::testutil::HomeSandbox::new();
    let Command::External(words) = command(&["strat", "acme"]) else {
        panic!("an unknown multi-word invocation lands on the external arm");
    };
    assert_eq!(words, ["strat", "acme"]);

    let err = dispatch(Cli {
        theme: None,
        command: Some(Command::External(vec!["strat".into(), "acme".into()])),
    })
    .expect_err("more than one bare word is nothing clauth knows");
    assert_eq!(crate::exit_code(Err(err)), 2);
}

/// `clauth daemon --status` with no daemon up is a plain failure (exit 1), not
/// a usage error — a spawner branches on the code alone.
#[test]
fn an_absent_daemon_reports_exit_one_not_the_usage_code() {
    let _home = crate::testutil::HomeSandbox::new();
    let err = dispatch(Cli {
        theme: None,
        command: Some(Command::Daemon {
            standby: false,
            no_standby: false,
            replace: false,
            status: true,
            listen: None,
            cert: None,
            key: None,
            dump_openapi: false,
            exec_handover: false,
        }),
    })
    .expect_err("no daemon is running in the sandbox");
    assert!(
        err.to_string().contains("no clauth daemon is running"),
        "the failure must name the absence, not some incidental error: {err}"
    );
    assert_eq!(crate::exit_code(Err(err)), 1);
}

// ── completions: two positionals under one subcommand ───────────────────────

#[test]
fn completions_prints_for_a_shell_and_installs_with_an_optional_shell() {
    let Command::Completions { target, shell } = command(&["completions", "bash"]) else {
        panic!("must parse");
    };
    assert_eq!((target.as_str(), shell), ("bash", None));

    let Command::Completions { target, shell } = command(&["completions", "install"]) else {
        panic!("must parse");
    };
    assert_eq!((target.as_str(), shell), ("install", None));

    let Command::Completions { target, shell } = command(&["completions", "install", "zsh"]) else {
        panic!("must parse");
    };
    assert_eq!(target, "install");
    assert_eq!(shell.as_deref(), Some("zsh"));

    assert_eq!(parse_exit_code(&["completions"]), 2);
}

/// A second value after a shell name is a typo, not an install target.
#[test]
fn completions_rejects_a_second_value_after_a_shell_name() {
    let err = cmd_completions("bash", Some("extra")).expect_err("a stray second value must error");
    assert_eq!(crate::exit_code(Err(err)), 2);
    assert!(
        cmd_completions("powershell", None).is_err(),
        "an unsupported shell still routes to print_script's own rejection"
    );
}

// ── cmd_delete / cmd_switch name the claude half of a both-rosters name ─────

/// The both-rosters collision note, pinned by equality so the `. This` joint
/// cannot drift back to a semicolon: `delete` and `switch` each name their own
/// verb, and both name the claude half.
#[test]
fn the_delete_collision_note_names_the_claude_half() {
    assert_eq!(
        codex_collision_note(&crate::profile::ProfileName::from("work"), "deletes"),
        "clauth: note: 'work' also names a codex profile. This deletes the CLAUDE one"
    );
}

#[test]
fn the_switch_collision_note_names_the_claude_half() {
    assert_eq!(
        codex_collision_note(&crate::profile::ProfileName::from("work"), "switches"),
        "clauth: note: 'work' also names a codex profile. This switches the CLAUDE one"
    );
}

// ── cmd_switch / cmd_start refuse a disabled target ─────────────────────────

mod disabled_target_refusal {
    use super::*;
    use crate::testutil::HomeSandbox;

    fn seed_disabled_profile(name: &str) {
        let mut config = crate::profile::AppConfig {
            state: crate::profile::AppState::default(),
            profiles: Vec::new(),
        };
        seed_blank_profile(&mut config, name);
        crate::actions::disable_profile(&mut config, &crate::profile::ProfileName::from(name))
            .expect("disable profile");
    }

    #[test]
    fn cmd_switch_refuses_disabled_target_with_no_side_effects() {
        let _home = HomeSandbox::new();
        seed_disabled_profile("off");

        let err = cmd_switch("off").expect_err("a disabled target must be refused");
        assert_eq!(err.to_string(), "'off': account is disabled");

        let reloaded = crate::profile::load_config().expect("reload");
        assert_eq!(
            reloaded.state.active_profile, None,
            "a refused switch must not change the active profile"
        );
    }

    /// The one-name form reaches the exact function the bare word reaches, so
    /// its refusals are byte-identical — pinned through the dispatch seam, not
    /// by calling `cmd_switch` directly.
    #[test]
    fn switch_refuses_a_disabled_target_through_dispatch() {
        let _home = HomeSandbox::new();
        seed_disabled_profile("off");

        let cli = parse(&["switch", "off"]).expect("one positional parses as the global form");
        let err = crate::dispatch(cli).expect_err("a disabled target must be refused");
        assert_eq!(
            err.to_string(),
            "'off': account is disabled",
            "the refusal copy is the bare form's, byte for byte"
        );

        let reloaded = crate::profile::load_config().expect("reload");
        assert_eq!(
            reloaded.state.active_profile, None,
            "a refused switch must not change the active profile"
        );
    }

    #[test]
    fn cmd_start_refuses_disabled_target_before_acquiring_a_runtime() {
        let home = HomeSandbox::new();
        seed_disabled_profile("off");

        let err = cmd_start(
            &crate::cli::StartTarget::Named("off".to_owned()),
            &[],
            crate::runtime::Isolation::Shared,
            false,
            false,
        )
        .expect_err("a disabled target must be refused");
        assert_eq!(err.to_string(), "'off': account is disabled");

        assert!(
            !home
                .home()
                .join(".clauth")
                .join("profiles")
                .join("off")
                .join("runtime")
                .exists(),
            "the refusal must happen before any runtime is acquired"
        );
    }

    #[test]
    fn cmd_start_explain_refuses_a_disabled_target() {
        let _home = HomeSandbox::new();
        seed_disabled_profile("off");

        let err = cmd_start(
            &crate::cli::StartTarget::Named("off".to_owned()),
            &[],
            crate::runtime::Isolation::Shared,
            false,
            true,
        )
        .expect_err("explain must run the same refusals as a launch");
        assert_eq!(err.to_string(), "'off': account is disabled");
    }
}

// ── a bad profile name is a usage error, not a runtime failure ──────────────
// A typo'd subcommand is clap's `external` arm (dispatch routes it to
// `cmd_switch`); a typo'd profile name on `disable`/`enable`/`rolling-token`/
// `static-token` reaches `resolve_or_bail` while `switch`/`delete`/`start`
// resolve by hand, so either reads as "you named something that isn't there"
// to a calling script: exit 2, distinguishable from success.
mod bad_profile_name_is_a_usage_error {
    use super::*;
    use crate::testutil::HomeSandbox;

    fn dispatch_exit_code(args: &[&str]) -> i32 {
        let cli = parse(args).unwrap_or_else(|e| panic!("argv must parse: {e}"));
        crate::exit_code(crate::dispatch(cli))
    }

    #[test]
    fn a_bare_unknown_word_exits_2() {
        let _home = HomeSandbox::new();
        assert_eq!(
            dispatch_exit_code(&["strat"]),
            2,
            "a typo'd subcommand (a bare unknown word) is a usage error, not exit 1"
        );
    }

    /// `clauth switch <name>` is the bare-word act under its own verb, so an
    /// unknown name is the same usage error through the same seam.
    #[test]
    fn switch_with_an_unknown_name_exits_2() {
        let _home = HomeSandbox::new();
        assert_eq!(
            dispatch_exit_code(&["switch", "strat"]),
            2,
            "an unknown name on the one-arg form is a usage error, not exit 1"
        );
    }

    #[test]
    fn delete_with_an_unknown_profile_exits_2() {
        let _home = HomeSandbox::new();
        assert_eq!(
            dispatch_exit_code(&["delete", "strat"]),
            2,
            "naming a profile that isn't there is a usage error, not exit 1"
        );
    }
}

// ── collect_api_endpoint: flag values get the prompt's trim + empty-reject ──
// Both flags present means no stdin read, so these run headless.

#[test]
fn collect_api_endpoint_trims_flag_values() {
    let (base, key) = collect_api_endpoint(Some("  https://api.x  "), Some("  sk-y  "), false)
        .expect("both flags present, no prompt");
    assert_eq!(base.as_deref(), Some("https://api.x"));
    assert_eq!(key.as_deref(), Some("sk-y"));
}

#[test]
fn collect_api_endpoint_rejects_empty_flag_values() {
    assert!(
        collect_api_endpoint(Some("   "), Some("sk"), false).is_err(),
        "a blank --base-url must bail, not create an empty-endpoint profile"
    );
    assert!(
        collect_api_endpoint(Some("https://x"), Some(""), false).is_err(),
        "a blank --api-key must bail, not store an empty key"
    );
}

#[test]
fn collect_api_endpoint_rejects_control_chars_in_key() {
    // The key is minted verbatim into a request header; a CRLF would inject one.
    assert!(
        collect_api_endpoint(Some("https://x"), Some("sk-a\r\nX-Evil: 1"), false).is_err(),
        "a control-char key must bail at capture, not persist a header-injecting value"
    );
    assert!(
        collect_api_endpoint(Some("https://x"), Some("sk a b"), false).is_err(),
        "interior whitespace in a key is a bad paste"
    );
}

// ── api-mode reauth arm: pure routing pins ──────────────────────────────────
// The arm's two decisions are extracted pure (`resolve_reauth_base_url`,
// `collect_api_reauth_snapshot`) so the routing is pinned without touching stdin: a
// test whose outcome depended on the runner's terminal red under a pty
// (the confirm prompt eats libtest's capture and declines) and hung on a
// developer terminal.

fn acme_with_chain() -> crate::profile::Profile {
    let mut acme = crate::profile::Profile::new(
        "acme".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-old".to_string()),
    );
    acme.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "stored-access".to_string(),
            refresh_token: Some("stored-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    acme
}

#[test]
fn resolve_reauth_base_url_flag_wins_empty_included_and_ignores_the_terminal() {
    let acme = acme_with_chain();
    for tty in [false, true] {
        assert_eq!(
            resolve_reauth_base_url(Some("https://flag"), Some(&acme), tty).as_deref(),
            Some("https://flag"),
            "the flag wins over the stored endpoint, TTY or not"
        );
        assert_eq!(
            resolve_reauth_base_url(Some(""), Some(&acme), tty).as_deref(),
            Some(""),
            "an empty flag passes through; collect_api_endpoint's empty-reject turns it into the bail"
        );
    }
}

#[test]
fn resolve_reauth_base_url_a_tty_prompts() {
    let acme = acme_with_chain();
    assert_eq!(
        resolve_reauth_base_url(None, Some(&acme), true),
        None,
        "a TTY keeps the prompt: None lets collect_api_endpoint ask"
    );
}

#[test]
fn resolve_reauth_base_url_headless_reuses_the_stored_endpoint() {
    let acme = acme_with_chain();
    assert_eq!(
        resolve_reauth_base_url(None, Some(&acme), false).as_deref(),
        Some("https://api.deepseek.com/anthropic"),
        "a non-TTY re-key without --base-url takes the stored endpoint (owner ruling)"
    );
}

#[test]
fn resolve_reauth_base_url_headless_with_no_stored_endpoint_bails() {
    let bare = crate::profile::Profile::new("acme".to_string(), None, None);
    assert_eq!(
        resolve_reauth_base_url(None, Some(&bare), false),
        None,
        "None reaches collect_api_endpoint, whose non-interactive refusal fires"
    );
    assert_eq!(
        resolve_reauth_base_url(None, None, false),
        None,
        "a vanished profile reads the same as one with no endpoint stored"
    );
}

/// An api re-key keeps the stored OAuth chain, so its anchor action is
/// `Unchanged` — never a read-back of the anchor, and never `Unproven`, either
/// of which could clear a correct anchor. The anchor is simply not spelled,
/// and the chain is the landing's to keep, so the snapshot carries none.
#[test]
fn an_api_reauth_snapshot_leaves_the_anchor_and_the_chain_to_the_landing() {
    let _home = crate::testutil::HomeSandbox::new();
    let acme = acme_with_chain();
    let snap = collect_api_reauth_snapshot(
        Some("https://api.deepseek.com/anthropic"),
        Some("sk-new"),
        Some(&acme),
        false,
    )
    .expect("a headless re-key with both flags never prompts");
    assert_eq!(
        snap.anchor,
        crate::actions::AnchorAction::Unchanged,
        "an api re-key leaves the stored chain's anchor untouched"
    );
    assert!(snap.credentials.is_none());
}

/// The confirm an api re-key asks refuses an unreadable store before any
/// `[y/N]`: consent is never asked for a write the landing refuses anyway.
#[test]
fn the_api_rekey_confirm_refuses_an_unreadable_store_before_asking() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p1");
    let mut p1 = acme_with_chain();
    p1.name = name.clone();
    crate::profile::save_profile(&p1).expect("save p1");
    std::fs::write(
        crate::profile::profile_dir(&name)
            .expect("profile dir")
            .join("credentials.json"),
        "{\"claudeAiOauth\": {\"accessToken\": ",
    )
    .expect("write torn credentials.json");
    let claimed = crate::profile::load_profile(&name).expect("a torn store loads");

    let err = confirm_claimed_reauth(&name, &claimed, true)
        .expect_err("an api re-key over an unreadable chain refuses before asking");
    assert_eq!(
        err.to_string(),
        "p1: its stored login could not be read (credentials.json does not parse); log in again with `clauth login p1` first, or the re-key would drop it"
    );
}

/// An api re-key keeps the stored chain. When that chain cannot be read the
/// landing cannot keep it, so the re-key refuses before anything is written,
/// naming the account, the file and the way out, and the unreadable store
/// stays on disk.
#[test]
fn an_api_reauth_over_an_unreadable_store_refuses_and_keeps_it() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p1");
    let mut p1 = acme_with_chain();
    p1.name = name.clone();
    crate::profile::save_profile(&p1).expect("save p1");
    crate::testutil::register_names(&["p1"]);
    let store = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join("credentials.json");
    let torn = "{\"claudeAiOauth\": {\"accessToken\": ";
    std::fs::write(&store, torn).expect("write torn credentials.json");

    let err = reauth_profile(
        &name,
        None,
        |_| Ok(true),
        |claimed| {
            collect_api_reauth_snapshot(
                Some("https://api.deepseek.com/anthropic"),
                Some("sk-new"),
                Some(claimed),
                false,
            )
        },
    )
    .err()
    .expect("a re-key over an unreadable chain refuses");

    assert_eq!(
        err.to_string(),
        "p1: its stored login could not be read (credentials.json does not parse); log in again with `clauth login p1` first, or the re-key would drop it"
    );
    assert_eq!(
        std::fs::read_to_string(&store).expect("read store"),
        torn,
        "the refusal leaves the unreadable store as it was"
    );
}

// The composed helper, driving the real collect_api_endpoint so its
// validation actually fires. interactive = false throughout: the helper
// passes its own tty param through to collect_api_endpoint, so these pins
// exercise the non-interactive arms under ANY runner stdin (pinned under a
// pseudo-TTY, where the old stdin-keyed arm read the prompt leg instead).
// The interactive arms (prompt, read stdin) stay pinned at the router level
// only — driving them here would hang the suite.

#[test]
fn collect_api_reauth_snapshot_headless_reuses_endpoint_and_key() {
    let _home = crate::testutil::HomeSandbox::new();
    let acme = acme_with_chain();
    let snap = collect_api_reauth_snapshot(None, Some("sk-new"), Some(&acme), false)
        .expect("a headless re-key with a stored endpoint must not prompt");
    assert_eq!(
        snap.base_url.as_deref(),
        acme.base_url.as_deref(),
        "the snapshot carries the STORED endpoint"
    );
    assert_eq!(snap.api_key.as_deref(), Some("sk-new"), "and the fresh key");
}

#[test]
fn collect_api_reauth_snapshot_headless_with_no_stored_endpoint_refuses() {
    let bare = crate::profile::Profile::new("acme".to_string(), None, None);
    let err = collect_api_reauth_snapshot(None, Some("sk-new"), Some(&bare), false)
        .expect_err("nothing to reuse and no way to prompt must refuse");
    assert!(
        err.to_string()
            .contains("non-interactive stdin: pass --base-url"),
        "the refusal must name the non-interactive bail: {err}"
    );
}

#[test]
fn collect_api_reauth_snapshot_empty_flag_refuses() {
    let acme = acme_with_chain();
    let err = collect_api_reauth_snapshot(Some(""), Some("sk-new"), Some(&acme), false)
        .expect_err("an empty --base-url must bail, not store an empty endpoint");
    assert!(
        err.to_string().contains("base url is required"),
        "the refusal must name the empty-reject: {err}"
    );
}

// ── login_route: `clauth login <existing>` re-authenticates instead of bailing ──

fn config_with(names: &[&str]) -> crate::profile::AppConfig {
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    for n in names {
        config.add(crate::profile::Profile::new((*n).to_string(), None, None));
    }
    config
}

#[test]
fn login_route_new_name_creates() {
    let config = config_with(&["acme"]);
    assert_eq!(
        login_route(&config, "fresh"),
        LoginRoute::New("fresh".to_string())
    );
}

#[test]
fn login_route_existing_name_reauths() {
    let config = config_with(&["acme"]);
    assert_eq!(
        login_route(&config, "acme"),
        LoginRoute::Reauth("acme".to_string())
    );
}

// A case variant must land on the STORED canonical spelling — otherwise the
// collision validator would bail "already exists" and the reauth path is
// unreachable for anyone who types `ACME` for stored `acme` (the #7 report).
#[test]
fn login_route_case_variant_reauths_canonical_spelling() {
    let config = config_with(&["acme"]);
    assert_eq!(
        login_route(&config, "ACME"),
        LoginRoute::Reauth("acme".to_string())
    );
    assert_eq!(
        login_route(&config, "  acme  "),
        LoginRoute::Reauth("acme".to_string()),
        "surrounding whitespace is trimmed before matching"
    );
}

// The New arm must trim too, symmetric with Reauth: a stored `"  new  "` would
// be unreachable by the no-trim lookups every later command uses.
#[test]
fn login_route_new_name_trims_surrounding_whitespace() {
    let config = config_with(&["acme"]);
    assert_eq!(
        login_route(&config, "  fresh  "),
        LoginRoute::New("fresh".to_string())
    );
}

// Reauth overwrite confirm is default-NO: only an explicit y/yes proceeds.
#[test]
fn reauth_confirmed_only_on_explicit_yes() {
    for yes in ["y", "Y", "yes", "YES", "  y  ", "Yes\n"] {
        assert!(reauth_confirmed(yes), "{yes:?} should confirm");
    }
    for no in ["", "  ", "n", "no", "nope", "\n", "yeah", "ok"] {
        assert!(!reauth_confirmed(no), "{no:?} should decline");
    }
}

// ── hidden `clauth __api-key <profile>` (CC's apiKeyHelper body) ──────────────
//
// The hidden subcommand is what CC's `apiKeyHelper` runs to obtain an auth
// value for an api-key profile (see `src/claude.rs`
// `build_claude_settings_json`). It reads the key from `config.toml` and
// prints it to stdout; on a missing profile or a profile with no api_key it
// fails closed with no stdout. The key never reaches argv (the helper command
// line carries only the profile name). The value is the profile's stored
// STATIC key — the helper reads, never mints, so the same bytes come back on
// every call until a re-login or the divergence adopt re-captures the key.

#[cfg(unix)]
mod api_key_helper_tests {
    use super::*;
    use crate::profile::save_profile;
    use crate::testutil::HomeSandbox;

    /// Write a profile to the sandboxed home with the given api_key (or none),
    /// then save it so the helper's reader finds it.
    fn save_profile_with_key(name: &str, api_key: Option<&str>) {
        let mut profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from(name));
        profile.api_key = api_key.map(str::to_string);
        save_profile(&profile).expect("save_profile");
    }

    /// Dispatch a hidden `__api-key <profile>` the way `main` would.
    fn dispatch_api_key(profile: &str) -> Result<()> {
        dispatch(
            Cli::try_parse_from(["clauth", "__api-key", profile]).expect("hidden arm must parse"),
        )
    }

    /// `api_key_for_profile` returns the stored key verbatim for a profile that
    /// has one — the read CC's `apiKeyHelper` relies on.
    #[test]
    fn api_key_for_profile_returns_stored_key() {
        let _home = HomeSandbox::new();
        save_profile_with_key("acme", Some("sk-test-12345"));
        let key = api_key_for_profile("acme").expect("read key");
        assert_eq!(key.as_deref(), Some("sk-test-12345"));
    }

    /// Two consecutive loads return the SAME key: the helper is a pure reader
    /// with no per-call minting or rotation, so the value handed to a child
    /// session stays valid — the "token survives a child session" half of the
    /// api-key surface contract. A rotation introduced here reds this test
    /// while the stored-key pin above still passes.
    #[test]
    fn api_key_for_profile_is_static_across_calls() {
        let _home = HomeSandbox::new();
        save_profile_with_key("acme", Some("sk-test-12345"));
        let first = api_key_for_profile("acme").expect("read key");
        let second = api_key_for_profile("acme").expect("reload");
        assert_eq!(
            first, second,
            "the helper must return the stored key verbatim on every call, \
             never a rotated or single-use value"
        );
    }

    /// A profile that exists but has no api_key yields `Ok(None)`, which
    /// `cmd_api_key` turns into an Err (no stdout). This is the fail-closed
    /// path for a misconfigured helper.
    #[test]
    fn api_key_for_profile_none_when_profile_has_no_key() {
        let _home = HomeSandbox::new();
        save_profile_with_key("oauth-profile", None);
        let key = api_key_for_profile("oauth-profile").expect("read key");
        assert!(
            key.is_none(),
            "a profile with no api_key must yield Ok(None), not a blank Some"
        );
    }

    /// A missing profile surfaces as `Err`, not `Ok(None)` — so `cmd_api_key`
    /// fails for a helper string pointing at a profile name that no longer
    /// exists, rather than silently printing nothing.
    #[test]
    fn api_key_for_profile_err_for_missing_profile() {
        let _home = HomeSandbox::new();
        let err = api_key_for_profile("no-such-profile").expect_err("missing profile");
        assert!(
            err.to_string().contains("no-such-profile")
                || err.to_string().contains("failed to read"),
            "error must name the missing profile; got: {err}"
        );
    }

    /// A whitespace-only api_key reads as `None`: the helper must fail closed
    /// rather than emit a blank line CC would send as a credential. The trim
    /// also forgives a config.toml hand-edit with a trailing newline inside
    /// the quotes, which serde would otherwise preserve.
    #[test]
    fn api_key_for_profile_treats_blank_key_as_absent() {
        let _home = HomeSandbox::new();
        save_profile_with_key("blank", Some("   "));
        let key = api_key_for_profile("blank").expect("read key");
        assert!(key.is_none(), "a whitespace-only key must read as None");
    }

    /// The key lives in `config.toml` alone, so a torn `credentials.json`
    /// beside it must not cost the account its key: the helper is the only
    /// way Claude Code gets one.
    #[test]
    fn api_key_for_profile_reads_the_key_beside_a_torn_credentials_file() {
        let _home = HomeSandbox::new();
        save_profile_with_key("acme", Some("sk-test-12345"));
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("acme"))
            .expect("profile dir");
        std::fs::write(
            dir.join("credentials.json"),
            "{\"claudeAiOauth\": {\"accessToken\": ",
        )
        .expect("write torn credentials");
        let key =
            api_key_for_profile("acme").expect("a torn credentials.json is not the key's store");
        assert_eq!(key.as_deref(), Some("sk-test-12345"));
        dispatch_api_key("acme").expect("the helper exits 0 beside a torn credentials.json");
    }

    /// The store the key lives in failing to parse still fails closed: the
    /// helper prints nothing and names that file.
    #[test]
    fn api_key_for_profile_err_for_an_unparseable_config() {
        let _home = HomeSandbox::new();
        save_profile_with_key("acme", Some("sk-test-12345"));
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("acme"))
            .expect("profile dir");
        std::fs::write(
            dir.join("config.toml"),
            "api_key = \"sk-test-12345\"\nbase_url = [",
        )
        .expect("write torn config");
        let err = api_key_for_profile("acme").expect_err("a torn config.toml fails closed");
        assert_eq!(
            format!("{err:#}"),
            "failed to parse acme/config.toml at line 2, column 13",
            "the error names config.toml and the position"
        );
    }

    /// A `config.toml` the helper cannot open fails closed naming it.
    #[test]
    fn api_key_for_profile_err_for_an_unreadable_config() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let _home = HomeSandbox::new();
        save_profile_with_key("acme", Some("sk-test-12345"));
        let config = crate::profile::profile_dir(&crate::profile::ProfileName::from("acme"))
            .expect("profile dir")
            .join("config.toml");
        if std::fs::metadata(&config).expect("stat").uid() == 0 {
            eprintln!("SKIPPING: running as root, which can read any file");
            return;
        }
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let result = api_key_for_profile("acme");
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600))
            .expect("chmod back");
        let err = result.expect_err("an unreadable config.toml fails closed");
        assert_eq!(
            format!("{err:#}"),
            "failed to read acme/config.toml: Permission denied (os error 13)"
        );
    }

    /// A key carrying a control char would reach Claude Code as a header
    /// value: the helper refuses it instead of printing it.
    #[test]
    fn api_key_for_profile_refuses_a_key_with_control_chars() {
        let _home = HomeSandbox::new();
        save_profile_with_key("acme", Some("sk-test-12345"));
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("acme"))
            .expect("profile dir");
        std::fs::write(
            dir.join("config.toml"),
            "api_key = \"sk-test\\r\\nX-Injected: y\"\n",
        )
        .expect("write poisoned config");
        let err = api_key_for_profile("acme").expect_err("a poisoned key is refused");
        assert_eq!(
            format!("{err:#}"),
            "api key contains whitespace or control characters, likely a bad paste or an \
             edited config"
        );
    }

    /// A legacy `credentials.json.pending` that a full profile load would land
    /// as `credentials.json` stays where it is: the helper writes no
    /// credential store. `load_profile`'s other write, the `config.toml`
    /// rewrite, and the state flock both take are pinned by
    /// `api_key_for_profile_never_rewrites_config_toml` and
    /// `api_key_for_profile_never_waits_on_the_state_flock`.
    #[test]
    fn api_key_for_profile_lands_no_pending_credentials() {
        let _home = HomeSandbox::new();
        save_profile_with_key("acme", Some("sk-test-12345"));
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("acme"))
            .expect("profile dir");
        let pending = dir.join("credentials.json.pending");
        let staged = "{\"claudeAiOauth\": {\"accessToken\": \"at-pending\", \
                      \"refreshToken\": \"rt-pending\", \"expiresAt\": 4102444800000}}";
        std::fs::write(&pending, staged).expect("write legacy pending");
        let key = api_key_for_profile("acme").expect("read key");
        assert_eq!(key.as_deref(), Some("sk-test-12345"));
        assert!(
            !dir.join("credentials.json").exists(),
            "the helper lands no pending credentials"
        );
        assert_eq!(
            std::fs::read_to_string(&pending).expect("pending kept"),
            staged,
            "the legacy sidecar keeps its bytes"
        );
    }

    /// The helper never rewrites `config.toml`, and never lands a legacy
    /// `.pending` sidecar: it reads the config alone. The closing `load_profile`
    /// is the control: a non-canonical hand edit (`check_weekly = true`) makes a
    /// full load normalize it away, and the adoptable sidecar makes it land as
    /// `credentials.json`, so both no-rewrite assertions stay armed.
    #[test]
    fn api_key_for_profile_never_rewrites_config_toml() {
        let _home = HomeSandbox::new();
        save_profile_with_key("acme", Some("sk-test-12345"));
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("acme"))
            .expect("profile dir");
        let config = dir.join("config.toml");
        let raw = "api_key = \"sk-test-12345\"\ncheck_weekly = true\n";
        std::fs::write(&config, raw).expect("write config");
        // An adoptable legacy `.pending` sidecar (no `credentials.json` to be
        // newer than): a full load takes the state flock and writes it through.
        let pending = dir.join("credentials.json.pending");
        let pending_json =
            "{\"claudeAiOauth\":{\"accessToken\":\"new-access\",\"refreshToken\":\"new-refresh\"}}";
        std::fs::write(&pending, pending_json).expect("write the legacy sidecar");
        let key = api_key_for_profile("acme").expect("read key");
        assert_eq!(key.as_deref(), Some("sk-test-12345"));
        assert_eq!(
            std::fs::read_to_string(&config).expect("re-read config"),
            raw,
            "the helper never rewrites config.toml"
        );
        assert!(
            !dir.join("credentials.json").exists(),
            "the helper never lands the sidecar"
        );
        assert_eq!(
            std::fs::read_to_string(&pending).expect("re-read the sidecar"),
            pending_json,
            "the helper leaves the sidecar"
        );
        let _ = crate::profile::load_profile(&crate::profile::ProfileName::from("acme"));
        assert_eq!(
            std::fs::read_to_string(&config).expect("re-read config after the control load"),
            "api_key = \"sk-test-12345\"\n",
            "control: a full profile load normalizes the hand edit away"
        );
        assert!(
            dir.join("credentials.json").exists(),
            "control: a full profile load still lands the sidecar"
        );
    }

    /// The helper never waits on the state flock: with a peer holding it, a
    /// read still answers at once rather than after the lock's timeout.
    #[test]
    fn api_key_for_profile_never_waits_on_the_state_flock() {
        let _home = HomeSandbox::new();
        save_profile_with_key("acme", Some("sk-test-12345"));
        let config = crate::profile::profile_dir(&crate::profile::ProfileName::from("acme"))
            .expect("profile dir")
            .join("config.toml");
        std::fs::write(
            &config,
            "api_key = \"sk-test-12345\"\n\n[env]\n\"A:B\" = \"x\"\n",
        )
        .expect("write config");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(
                crate::profile::clauth_dir()
                    .expect("clauth dir")
                    .join(".lock"),
            )
            .expect("open the state lock");
        lock.try_lock().expect("take the state flock");
        crate::lock::set_state_lock_timeout_override(Some(std::time::Duration::from_secs(10)));
        let started = std::time::Instant::now();
        let key = api_key_for_profile("acme");
        let waited = started.elapsed();
        crate::lock::set_state_lock_timeout_override(None);
        assert_eq!(key.expect("read key").as_deref(), Some("sk-test-12345"));
        assert!(
            waited < std::time::Duration::from_secs(5),
            "the helper waited {waited:?} on a held state flock"
        );
    }

    /// End-to-end through `dispatch`: the helper dispatch arm reaches
    /// `cmd_api_key` for a profile that has a key and returns Ok (CC sees exit
    /// 0; the printed bytes are asserted separately by `write_api_key_*`
    /// below, since stdout can't be captured cleanly from a same-process
    /// `dispatch` call).
    #[test]
    fn dispatch_api_key_helper_returns_ok_for_profile_with_key() {
        let _home = HomeSandbox::new();
        save_profile_with_key("acme", Some("sk-dispatch-xyz"));
        dispatch_api_key("acme").expect("a profile with a key must exit 0");
    }

    /// `write_api_key` emits the key bytes VERBATIM with no trailing newline
    /// or other framing. CC's `apiKeyHelper` contract does not document
    /// trimming, so a trailing `\n` would be correct only under the unverified
    /// trim assumption; the bare-key form is correct either way. Pinned as a
    /// byte-exact assertion so a regression that reintroduces `println!`-style
    /// framing fails loudly instead of leaking a `\n`-suffixed credential.
    #[test]
    fn write_api_key_emits_no_trailing_newline() {
        let mut buf: Vec<u8> = Vec::new();
        write_api_key(&mut buf, "sk-test-12345", "api_key").expect("write");
        assert_eq!(
            buf,
            b"sk-test-12345".to_vec(),
            "must emit exactly the key bytes — no newline, no framing"
        );

        // An empty-key call is structurally unreachable (`cmd_api_key` bails
        // before this fn on None), but the writer itself handles it without
        // inventing output.
        let mut empty: Vec<u8> = Vec::new();
        write_api_key(&mut empty, "", "api_key").expect("write empty");
        assert!(empty.is_empty(), "an empty key writes zero bytes");
    }

    /// End-to-end through `dispatch`: the helper returns Err for a profile with
    /// no api_key — a helper pointing at a non-api profile must surface as a
    /// non-zero exit so CC's request fails loudly rather than sending a blank
    /// credential.
    #[test]
    fn dispatch_api_key_helper_fails_closed_for_profile_without_key() {
        let _home = HomeSandbox::new();
        save_profile_with_key("oauth-profile", None);
        dispatch_api_key("oauth-profile").expect_err("profile without a key must fail closed");
    }

    /// End-to-end through `dispatch`: the helper returns Err for a profile name
    /// that doesn't exist. A stale helper string from a deleted profile must
    /// surface as a request failure, not silently exit 0.
    #[test]
    fn dispatch_api_key_helper_fails_closed_for_missing_profile() {
        let _home = HomeSandbox::new();
        dispatch_api_key("ghost-profile").expect_err("missing profile must fail closed");
    }
}

// ── hidden `clauth __oauth-token <profile>` (the OAuth twin of `__api-key`) ────
//
// Every refresh here goes to a loopback stub through `EndpointSandbox`; the
// printed bytes themselves are pinned against the real binary in
// `tests/oauth_token_cli.rs`, since stdout can't be captured from a
// same-process `dispatch` call.

#[cfg(unix)]
mod oauth_token_helper_tests {
    use super::*;
    use crate::profile::{ClaudeCredentials, OAuthToken, Profile, save_profile};
    use crate::testutil::{EndpointSandbox, HomeSandbox};
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;

    /// 2001-09-09: long past, so the gate must refresh.
    const PAST_EXPIRY_MS: i64 = 1_000_000_000_000;

    const FRESH_PAIR: &str =
        r#"{"access_token":"at-new","refresh_token":"rt-new","expires_in":28800}"#;

    fn stored_pair(expires_at: i64) -> ClaudeCredentials {
        ClaudeCredentials {
            claude_ai_oauth: Some(OAuthToken {
                access_token: "at-old".into(),
                refresh_token: Some("rt-old".into()),
                expires_at: Some(expires_at),
                scopes: None,
                subscription_type: None,
                ..OAuthToken::default_extra()
            }),
        }
    }

    fn oauth_profile(name: &str) -> Profile {
        oauth_profile_expiring_at(name, PAST_EXPIRY_MS)
    }

    fn oauth_profile_expiring_at(name: &str, expires_at: i64) -> Profile {
        let mut profile = crate::testutil::blank_profile(&ProfileName::from(name));
        profile.credentials = Some(stored_pair(expires_at));
        profile
    }

    /// Epoch-ms `minutes` from now.
    fn minutes_from_now(minutes: i64) -> i64 {
        crate::usage::now_ms() as i64 + minutes * 60_000
    }

    /// Save `profile` and register it, so `load_config` inside the command
    /// finds it the way a real roster would.
    fn save_registered(profile: &Profile) {
        save_profile(profile).expect("save profile");
        crate::testutil::register_names(&[profile.name.as_str()]);
    }

    /// Save `profile`, register it, and make it the globally active profile.
    fn save_registered_active(profile: &Profile) {
        save_registered(profile);
        let mut state = crate::profile::load_app_state().expect("load app state");
        state.active_profile = Some(profile.name.clone());
        crate::profile::save_app_state(&state).expect("save app state");
    }

    /// Install a re-login over `name`'s store mid-refresh (the 2696d84b shape):
    /// the store moves under the gate, whose persist then refuses and answers
    /// for the new login.
    fn relogin_into(name: &str, expires_at: i64) {
        let mut cfg = crate::profile::load_config().expect("load config");
        crate::actions::overwrite_captured_profile(
            &mut cfg,
            &ProfileName::from(name),
            &crate::testutil::profile_id(name),
            crate::actions::CaptureSnapshot {
                credentials: Some(ClaudeCredentials {
                    claude_ai_oauth: Some(OAuthToken {
                        access_token: "at-relogin".to_string(),
                        refresh_token: Some("rt-relogin".to_string()),
                        expires_at: Some(expires_at),
                        scopes: None,
                        subscription_type: None,
                        ..OAuthToken::default_extra()
                    }),
                }),
                base_url: None,
                api_key: None,
                anchor: crate::actions::AnchorAction::Unproven,
                plan: None,
            },
        )
        .expect("install the re-login");
    }

    fn dispatch_oauth_token(profile: &str) -> Result<()> {
        dispatch(
            Cli::try_parse_from(["clauth", "__oauth-token", profile])
                .expect("hidden arm must parse"),
        )
    }

    fn token_endpoint_answering(
        status: u16,
        body: &'static str,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        // One above the single refresh a correct run makes, so a second spend
        // is recorded rather than refused.
        crate::testutil::serve_endpoints(2, move |path, _| {
            if path.starts_with("/v1/oauth/token") {
                (status, body.to_string())
            } else {
                (404, String::new())
            }
        })
    }

    /// A token with 30 minutes left, which a switch would install as-is, is
    /// inside the command's hour: one POST to the token endpoint, and the
    /// rotated pair is what the store holds afterwards.
    #[test]
    fn dispatch_oauth_token_refreshes_a_token_with_under_an_hour_left() {
        let home = HomeSandbox::new();
        save_registered(&oauth_profile_expiring_at("acme", minutes_from_now(30)));
        let (base, server) = token_endpoint_answering(200, FRESH_PAIR);
        let endpoints = EndpointSandbox::new(&home, &base);

        let result = dispatch_oauth_token("acme");
        assert!(
            result.is_ok(),
            "a token with 30 minutes left refreshes and prints: {result:?}"
        );

        drop(endpoints);
        let seen = server.join().expect("listener");
        assert_eq!(seen, vec!["/v1/oauth/token".to_string()]);
        let stored = crate::profile::load_profile(&ProfileName::from("acme")).expect("reload");
        assert_eq!(stored.access_token(), Some("at-new"));
        assert_eq!(stored.refresh_token(), Some("rt-new"));
    }

    /// A token with 90 minutes left is outside the hour: nothing is sent and
    /// the stored pair stays.
    #[test]
    fn dispatch_oauth_token_leaves_a_token_with_over_an_hour_left() {
        let home = HomeSandbox::new();
        save_registered(&oauth_profile_expiring_at("acme", minutes_from_now(90)));
        let (listener, base) = crate::testutil::deaf_listener();
        let _endpoints = EndpointSandbox::new(&home, &base);

        let result = dispatch_oauth_token("acme");
        assert!(
            result.is_ok(),
            "a token with 90 minutes left prints as-is: {result:?}"
        );
        crate::testutil::assert_nothing_sent(&listener);
        let stored = crate::profile::load_profile(&ProfileName::from("acme")).expect("reload");
        assert_eq!(stored.access_token(), Some("at-old"));
    }

    /// A disabled profile is refused by name with the wording every other
    /// disabled refusal uses, and its chain is never spent.
    #[test]
    fn dispatch_oauth_token_refuses_a_disabled_profile() {
        let home = HomeSandbox::new();
        let mut profile = oauth_profile("parked");
        profile.disabled = true;
        save_registered(&profile);
        let (listener, base) = crate::testutil::deaf_listener();
        let _endpoints = EndpointSandbox::new(&home, &base);

        let err = dispatch_oauth_token("parked").expect_err("a disabled profile must fail");
        assert_eq!(err.to_string(), "'parked': account is disabled");
        crate::testutil::assert_nothing_sent(&listener);
    }

    /// The refresh takes the profile's rotation lock: while another holder has
    /// it the command cannot finish, and once it is released the refresh runs.
    #[test]
    fn dispatch_oauth_token_waits_for_a_held_rotation_lock() {
        let home = HomeSandbox::new();
        save_registered(&oauth_profile("acme"));
        let (base, server) = token_endpoint_answering(200, FRESH_PAIR);
        let endpoints = EndpointSandbox::new(&home, &base);
        let holder = crate::testutil::hold_rotation_lock("acme");

        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = tx.send(dispatch_oauth_token("acme").map_err(|e| e.to_string()));
        });
        assert!(
            matches!(
                rx.recv_timeout(Duration::from_millis(500)),
                Err(RecvTimeoutError::Timeout)
            ),
            "the refresh must wait for the profile's rotation lock"
        );
        drop(holder);
        let result = rx
            .recv()
            .expect("the command finishes once the lock is free");
        worker.join().expect("worker");
        assert_eq!(result, Ok(()));

        drop(endpoints);
        let seen = server.join().expect("listener");
        assert_eq!(seen, vec!["/v1/oauth/token".to_string()]);
    }

    /// An endpoint profile that also holds an OAuth pair is still an endpoint
    /// profile: refused by name, and its pair is never refreshed.
    #[test]
    fn dispatch_oauth_token_refuses_an_endpoint_profile_holding_a_pair() {
        let home = HomeSandbox::new();
        let mut profile = oauth_profile("hybrid");
        profile.base_url = Some("https://api.deepseek.com/anthropic".into());
        profile.api_key = Some("sk-fixture-key".into());
        save_registered(&profile);
        let (listener, base) = crate::testutil::deaf_listener();
        let _endpoints = EndpointSandbox::new(&home, &base);

        let err = dispatch_oauth_token("hybrid").expect_err("an endpoint profile must fail");
        assert_eq!(err.to_string(), "profile 'hybrid' has no OAuth login");
        crate::testutil::assert_nothing_sent(&listener);
    }

    /// A profile routed through `[env] ANTHROPIC_BASE_URL` with no `base_url` is
    /// an endpoint profile too: refused by name, its pair never refreshed.
    #[test]
    fn dispatch_oauth_token_refuses_an_env_routed_profile_holding_a_pair() {
        let home = HomeSandbox::new();
        let mut profile = oauth_profile("routed");
        profile.env.insert(
            "ANTHROPIC_BASE_URL".to_string(),
            "https://api.deepseek.com/anthropic".to_string(),
        );
        save_registered(&profile);
        let (listener, base) = crate::testutil::deaf_listener();
        let _endpoints = EndpointSandbox::new(&home, &base);

        let err = dispatch_oauth_token("routed").expect_err("an env-routed profile must fail");
        assert_eq!(err.to_string(), "profile 'routed' has no OAuth login");
        crate::testutil::assert_nothing_sent(&listener);
    }

    /// Where a live session's Claude Code holds a Keychain item clauth can't
    /// write (macOS; forced here through the override seam), the gate leaves the
    /// refresh to that session, so a token with 30 minutes left, inside the
    /// command's hour, prints as-is and nothing is sent.
    #[test]
    fn dispatch_oauth_token_prints_as_is_when_a_live_session_owns_the_refresh() {
        let home = HomeSandbox::new();
        save_registered(&oauth_profile_expiring_at("acme", minutes_from_now(30)));
        let (listener, base) = crate::testutil::deaf_listener();
        let _endpoints = EndpointSandbox::new(&home, &base);

        crate::runtime::set_rotation_blocked_override(Some(true));
        let result = dispatch_oauth_token("acme");
        crate::runtime::set_rotation_blocked_override(None);

        assert!(
            result.is_ok(),
            "a refusal the session owns prints the stored token: {result:?}"
        );
        crate::testutil::assert_nothing_sent(&listener);
        let stored = crate::profile::load_profile(&ProfileName::from("acme")).expect("reload");
        assert_eq!(stored.access_token(), Some("at-old"));
    }

    /// The same live-session arm on an already-expired token: it is never
    /// refreshed here, and it never prints; the refusal names the `claude` run
    /// that refreshes it.
    #[test]
    fn dispatch_oauth_token_refuses_an_expired_token_a_live_session_owns() {
        let home = HomeSandbox::new();
        save_registered(&oauth_profile("acme"));
        let (listener, base) = crate::testutil::deaf_listener();
        let _endpoints = EndpointSandbox::new(&home, &base);

        crate::runtime::set_rotation_blocked_override(Some(true));
        let result = dispatch_oauth_token("acme");
        crate::runtime::set_rotation_blocked_override(None);

        let err = result.expect_err("an expired token must never print");
        assert_eq!(
            err.to_string(),
            "'acme': its token has expired and a running `claude` owns its refresh, run `claude` \
             on it once and retry"
        );
        crate::testutil::assert_nothing_sent(&listener);
    }

    /// A refresh the server rejects as `invalid_grant` refuses with the shared
    /// re-login line, never a token.
    #[test]
    fn dispatch_oauth_token_refuses_a_dead_chain_with_the_login_hint() {
        let home = HomeSandbox::new();
        save_registered(&oauth_profile("acme"));
        let (base, _server) = token_endpoint_answering(400, r#"{"error": "invalid_grant"}"#);
        let _endpoints = EndpointSandbox::new(&home, &base);

        let err = dispatch_oauth_token("acme").expect_err("a dead chain must fail");
        assert_eq!(
            err.to_string(),
            "login for 'acme' has expired: refresh token revoked or invalid: run `clauth login acme`"
        );
    }

    /// A transient refresh failure refuses with the status and the retry advice.
    #[test]
    fn dispatch_oauth_token_refuses_a_transient_failure_with_its_status() {
        let home = HomeSandbox::new();
        save_registered(&oauth_profile("acme"));
        let (base, _server) = token_endpoint_answering(503, "<html>down</html>");
        let _endpoints = EndpointSandbox::new(&home, &base);

        let err = dispatch_oauth_token("acme").expect_err("a 503 must fail");
        assert_eq!(
            err.to_string(),
            "could not refresh 'acme': anthropic is having trouble (HTTP 503): retry in a moment"
        );
    }

    /// A re-login lands mid-refresh: the store moved, so the persist refuses
    /// and the gate answers for the new login, which is itself inside the hour.
    /// The refresh DID land, so the sentence stands alone with no `could not
    /// refresh` head — the same line the switch CLI prints for the same event.
    #[test]
    fn dispatch_oauth_token_shows_a_login_change_with_no_failure_head() {
        let _home = HomeSandbox::new();
        save_registered(&oauth_profile_expiring_at("acme", minutes_from_now(30)));
        let refresher = |rt: &str, _scopes: Option<&str>| {
            assert_eq!(rt, "rt-old", "the gate spends the store's token");
            relogin_into("acme", minutes_from_now(30));
            Ok(crate::oauth::TokenResponse {
                access_token: "at-new".to_string(),
                refresh_token: "rt-new".to_string(),
                expires_in: 28800,
                scope: None,
            })
        };
        let err =
            oauth_token_for_profile("acme", refresher).expect_err("a login change defers the read");
        assert_eq!(
            err.to_string(),
            "'acme' login changed during its refresh and the new login expires soon. Retry in a moment"
        );
    }

    /// The globally active profile is never refreshed, even when it holds a
    /// refreshable pair inside the hour: a refresh would race the running
    /// `claude` on the active chain, so nothing is sent and the stored token
    /// prints unchanged.
    #[test]
    fn dispatch_oauth_token_never_refreshes_the_active_profile() {
        let home = HomeSandbox::new();
        save_registered_active(&oauth_profile_expiring_at("acme", minutes_from_now(30)));
        let (listener, base) = crate::testutil::deaf_listener();
        let _endpoints = EndpointSandbox::new(&home, &base);

        let result = dispatch_oauth_token("acme");
        assert!(
            result.is_ok(),
            "the active profile prints its stored token without refreshing: {result:?}"
        );
        crate::testutil::assert_nothing_sent(&listener);
        let stored = crate::profile::load_profile(&ProfileName::from("acme")).expect("reload");
        assert_eq!(stored.access_token(), Some("at-old"));
    }

    /// The value handed back after a refresh is the NEW access token: neither
    /// the stale one the profile loaded with nor the refresh token.
    #[test]
    fn oauth_token_for_profile_returns_the_refreshed_access_token() {
        let _home = HomeSandbox::new();
        save_registered(&oauth_profile("acme"));
        let refresher = |_rt: &str, _scopes: Option<&str>| {
            Ok(crate::oauth::TokenResponse {
                access_token: "at-new".to_string(),
                refresh_token: "rt-new".to_string(),
                expires_in: 28800,
                scope: None,
            })
        };
        let token = oauth_token_for_profile("acme", refresher).expect("refreshed token");
        assert_eq!(token, "at-new");
    }
}

/// `clauth proxy check`: both secret files are flags holding paths, never the
/// secrets themselves, and `--destructive` takes the account it may consume.
/// Both files are optional to the parser: a registered service's come from
/// clauth, and the URL form refuses a missing one by name at run time.
#[test]
fn proxy_check_parses_its_paths_and_the_destructive_account() {
    let safe = command(&[
        "proxy",
        "check",
        "http://127.0.0.1:9101",
        "--admin-token-file",
        "/t/admin",
        "--key-file",
        "/t/key",
    ]);
    let Command::Proxy {
        cmd:
            crate::cli::ProxyCommand::Check {
                target,
                admin_token_file,
                key_file,
                destructive,
            },
    } = safe
    else {
        panic!("`proxy check` must select the check arm");
    };
    assert_eq!(target, "http://127.0.0.1:9101");
    assert_eq!(admin_token_file, Some(std::path::PathBuf::from("/t/admin")));
    assert_eq!(key_file, Some(std::path::PathBuf::from("/t/key")));
    assert_eq!(destructive, None);

    let Command::Proxy {
        cmd: crate::cli::ProxyCommand::Check { destructive, .. },
    } = command(&[
        "proxy",
        "check",
        "http://127.0.0.1:9101",
        "--admin-token-file",
        "/t/admin",
        "--key-file",
        "/t/key",
        "--destructive",
        "acct-ci-1",
    ])
    else {
        panic!("the destructive form must select the check arm");
    };
    assert_eq!(destructive.as_deref(), Some("acct-ci-1"));

    let bare = parse(&["proxy", "check", "zcode"]).map(|cli| match cli.command {
        Some(Command::Proxy {
            cmd:
                crate::cli::ProxyCommand::Check {
                    target,
                    admin_token_file,
                    key_file,
                    destructive,
                },
        }) => Some((target, admin_token_file, key_file, destructive)),
        _ => None,
    });
    assert_eq!(
        bare.map_err(|e| e.kind()),
        Ok(Some(("zcode".to_string(), None, None, None))),
        "a service needs neither file"
    );
}

/// `clauth proxy enable <service> [--port N]` and `disable <service>`; a port
/// outside 1..=65535 is refused by the parser.
#[test]
fn proxy_enable_and_disable_parse_their_service_and_port() {
    let Command::Proxy {
        cmd: crate::cli::ProxyCommand::Enable { service, port },
    } = command(&["proxy", "enable", "zcode", "--port", "9101"])
    else {
        panic!("`proxy enable` must select the enable arm");
    };
    assert_eq!((service.as_str(), port), ("zcode", Some(9101)));

    let Command::Proxy {
        cmd: crate::cli::ProxyCommand::Enable { port, .. },
    } = command(&["proxy", "enable", "zcode"])
    else {
        panic!("`proxy enable` must select the enable arm");
    };
    assert_eq!(port, None);

    let Command::Proxy {
        cmd: crate::cli::ProxyCommand::Disable { service },
    } = command(&["proxy", "disable", "zcode"])
    else {
        panic!("`proxy disable` must select the disable arm");
    };
    assert_eq!(service, "zcode");

    for port in ["0", "65536"] {
        let err = <crate::cli::Cli as clap::Parser>::try_parse_from([
            "clauth", "proxy", "enable", "zcode", "--port", port,
        ])
        .expect_err(port);
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::ValueValidation,
            "{port}"
        );
    }
}

/// `clauth proxy list` and its `--json` flag.
#[test]
fn proxy_list_parses_its_json_flag() {
    let Command::Proxy {
        cmd: crate::cli::ProxyCommand::List { json },
    } = command(&["proxy", "list"])
    else {
        panic!("`proxy list` must select the list arm");
    };
    assert!(!json);

    let Command::Proxy {
        cmd: crate::cli::ProxyCommand::List { json },
    } = command(&["proxy", "list", "--json"])
    else {
        panic!("`proxy list --json` must select the list arm");
    };
    assert!(json);
}

/// `clauth herdr install` and its flags. The grammar is what makes the setup a
/// single command, so a rename or a dropped flag reds here rather than in a
/// user's shell.
#[test]
fn herdr_install_parses_with_every_flag() {
    let bare = command(&["herdr", "install"]);
    let Command::Herdr {
        cmd:
            crate::cli::HerdrCommand::Install {
                key,
                no_config,
                yes,
            },
    } = bare
    else {
        panic!("`herdr install` must select the install arm");
    };
    assert_eq!(
        key, None,
        "an omitted key is prompted for, never defaulted at the parser"
    );
    assert!(!no_config);
    assert!(!yes);

    let full = command(&[
        "herdr",
        "install",
        "--key",
        "prefix+a",
        "--no-config",
        "--yes",
    ]);
    let Command::Herdr {
        cmd:
            crate::cli::HerdrCommand::Install {
                key,
                no_config,
                yes,
            },
    } = full
    else {
        panic!("flagged form must select the install arm");
    };
    assert_eq!(key.as_deref(), Some("prefix+a"));
    assert!(no_config);
    assert!(yes);

    // `-y` is the short spelling every other confirm-gated command uses.
    let short = command(&["herdr", "install", "-y"]);
    let Command::Herdr {
        cmd: crate::cli::HerdrCommand::Install { yes, .. },
    } = short
    else {
        panic!("`-y` must select the install arm");
    };
    assert!(yes);

    // A bare `clauth herdr` names no operation, and `install` is not the only
    // one it will ever have, so it must stay a usage error rather than a default.
    assert!(parse(&["herdr"]).is_err());
    assert!(parse(&["herdr", "instal"]).is_err());
}

/// `clauth herdr uninstall` and its flags, mirroring the install grammar so the two stay siblings rather than drifting apart.
#[test]
fn herdr_uninstall_parses_with_every_flag() {
    let bare = command(&["herdr", "uninstall"]);
    let Command::Herdr {
        cmd: crate::cli::HerdrCommand::Uninstall { no_config, yes },
    } = bare
    else {
        panic!("`herdr uninstall` must select the uninstall arm");
    };
    assert!(!no_config);
    assert!(!yes);

    let full = command(&["herdr", "uninstall", "--no-config", "--yes"]);
    let Command::Herdr {
        cmd: crate::cli::HerdrCommand::Uninstall { no_config, yes },
    } = full
    else {
        panic!("flagged form must select the uninstall arm");
    };
    assert!(no_config);
    assert!(yes);

    let short = command(&["herdr", "uninstall", "-y"]);
    let Command::Herdr {
        cmd: crate::cli::HerdrCommand::Uninstall { yes, .. },
    } = short
    else {
        panic!("`-y` must select the uninstall arm");
    };
    assert!(yes);
}

/// The `static-token` verdicts, distinguished by what the sidecar HOLDS — a
/// profile already on its mint is a successful no-op, a rolling bearer left
/// with nothing re-stamping it is exit-non-zero, and an expired backup is
/// named rather than left for the operator to hunt down. This module is also
/// the exit-contract pin the review measured as missing: reverting any bail
/// to a print + `Ok(())` reds here.
mod static_token_verdicts {
    use super::*;
    use crate::testutil::HomeSandbox;

    fn seeded_profile(name: &str, rolling_flag: bool) {
        let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
        profile.rolling_token = rolling_flag;
        crate::profile::save_profile(&profile).expect("save profile");
        let state = crate::profile::AppState {
            profiles: vec![profile.name.clone()],
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("save state");
    }

    fn rolling_sidecar(name: &str, exp_in_ms: i64) {
        crate::claude::stamp_rolling_token(
            &crate::profile::ProfileName::from(name),
            &crate::profile::OAuthToken {
                access_token: "at-rolled".to_string(),
                refresh_token: None,
                expires_at: Some(crate::usage::now_ms() as i64 + exp_in_ms),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:profile".to_string(),
                ]),
                subscription_type: Some("max".into()),
                ..crate::profile::OAuthToken::default_extra()
            },
        )
        .expect("stamp");
    }

    #[test]
    fn a_mint_profile_is_a_noop_success() {
        let _home = HomeSandbox::new();
        seeded_profile("st-mint", false);
        crate::claude::write_session_token(
            &crate::profile::ProfileName::from("st-mint"),
            "sk-ant-oat01-static-verdicts-mint-000",
            crate::usage::now_ms() as i64,
        )
        .expect("mint");
        cmd_static_token("st-mint").expect("already on the mint is a no-op, not a failure");
    }

    #[test]
    fn a_rolling_bearer_with_no_backup_fails_loud() {
        let _home = HomeSandbox::new();
        seeded_profile("st-roll", true);
        rolling_sidecar("st-roll", 8 * 3_600_000);
        let err = cmd_static_token("st-roll")
            .expect_err("a bearer left with nothing re-stamping it is a failed restore");
        assert!(
            format!("{err:#}").contains("no live static mint to restore"),
            "{err:#}"
        );
        assert!(
            format!("{err:#}").contains("this command is what stopped its re-stamping"),
            "the copy owns the state the flag flip created, not just describes it: {err:#}"
        );
        // The flag flip IS durable on this path — stopping the re-stamps is
        // what the operator asked for; the missing mint is the error.
        let p = crate::profile::load_profile(&crate::profile::ProfileName::from("st-roll"))
            .expect("reload");
        assert!(
            !p.rolling_token,
            "the rolling flag turns off even when the restore fails"
        );
    }

    #[test]
    fn an_expired_backup_is_named_and_kept() {
        let _home = HomeSandbox::new();
        seeded_profile("st-aged", true);
        rolling_sidecar("st-aged", 8 * 3_600_000);
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("st-aged"))
            .expect("dir");
        let expired = crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "sk-ant-oat01-aged".to_string(),
                refresh_token: None,
                expires_at: Some(crate::usage::now_ms() as i64 - 86_400_000),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:sessions:claude_code".to_string(),
                ]),
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        };
        std::fs::write(
            dir.join("session-token.static.json"),
            serde_json::to_vec_pretty(&expired).expect("ser"),
        )
        .expect("write backup");
        let err = cmd_static_token("st-aged").expect_err("an expired backup restores nothing");
        assert!(
            format!("{err:#}").contains("expired"),
            "the backup that exists but cannot serve is NAMED: {err:#}"
        );
        assert!(
            dir.join("session-token.static.json").exists(),
            "and left on disk"
        );
    }

    /// `rolling-token` on a quarantined chain bails BEFORE anything
    /// destructive: the sidecar (even a mis-filled one) is untouched and the
    /// flag stays off — a failed command leaves nothing durable behind.
    #[test]
    fn rolling_token_on_a_dead_chain_touches_nothing() {
        let _home = HomeSandbox::new();
        let mut profile = crate::profile::Profile::new("rt-dead".to_string(), None, None);
        profile.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "at-dead".to_string(),
                refresh_token: Some("rt-dead".to_string()),
                expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:profile".to_string(),
                ]),
                subscription_type: Some("max".into()),
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        crate::profile::save_profile(&profile).expect("save profile");
        let state = crate::profile::AppState {
            profiles: vec![profile.name.clone()],
            auth_broken: vec![profile.name.clone()],
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("save state");
        // A mis-filled sidecar that the pre-clear would have quarantined away.
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("rt-dead"))
            .expect("dir");
        std::fs::write(
            dir.join("session-token.json"),
            serde_json::to_vec_pretty(&profile.credentials).expect("ser"),
        )
        .expect("write misfill");

        let err = cmd_rolling_token("rt-dead").expect_err("a dead chain refuses up front");
        assert!(
            format!("{err:#}").contains("usage chain is dead"),
            "{err:#}"
        );
        assert!(
            dir.join("session-token.json").exists(),
            "the mis-fill is NOT quarantined away by a command that then failed"
        );
        let p = crate::profile::load_profile(&crate::profile::ProfileName::from("rt-dead"))
            .expect("reload");
        assert!(!p.rolling_token, "nothing durable from a failed arm");
    }

    fn reauth_profile(name: &str) -> crate::profile::Profile {
        crate::testutil::blank_profile(&crate::profile::ProfileName::from(name))
    }

    fn with_pair(mut p: crate::profile::Profile) -> crate::profile::Profile {
        p.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: format!("at-{}", p.name),
                refresh_token: Some(format!("rt-{}", p.name)),
                expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:profile".to_string(),
                ]),
                subscription_type: Some("max".into()),
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        p
    }

    /// A long-lived sidecar on disk, the fact the prompt reads for itself.
    fn with_mint(p: crate::profile::Profile) -> crate::profile::Profile {
        std::fs::create_dir_all(crate::profile::profile_dir(&p.name).expect("profile dir"))
            .expect("mkdir profile");
        crate::claude::write_session_token(
            &p.name,
            "sk-ant-oat01-reauth-copy-mint-000",
            crate::usage::now_ms() as i64,
        )
        .expect("mint");
        p
    }

    fn rolling(mut p: crate::profile::Profile) -> crate::profile::Profile {
        p.rolling_token = true;
        p
    }

    fn with_endpoint(mut p: crate::profile::Profile, key: bool) -> crate::profile::Profile {
        p.base_url = Some("https://proxy.example/v1".to_string());
        if key {
            p.api_key = Some("sk-proxy-reauth-copy".to_string());
        }
        p
    }

    fn prompt(p: &crate::profile::Profile, is_api: bool) -> String {
        reauth_prompt(&p.name, Some(p), is_api)
    }

    /// The whole `[y/N]` line `clauth login <existing>` prints, read off real
    /// profiles and the sidecar on disk, so every fact the wording keys on is
    /// read where `cmd_login` reads it. Each shape is pinned by equality: the
    /// verb, the object, the survivor clause and the session-token sentence are
    /// separate claims, and a dropped or swapped fact changes exactly one.
    #[test]
    fn the_reauth_prompt_says_what_the_login_does_to_each_profile_shape() {
        let _home = HomeSandbox::new();

        // The setup-token-only shape the Fallback card sends people here with:
        // no pair to replace, so the login adds one.
        assert_eq!(
            prompt(&with_mint(reauth_profile("st-plain")), false),
            "clauth: profile 'st-plain' already exists. Re-authenticating adds an OAuth login \
             beside its long-lived token. Sessions keep running on its long-lived token. This \
             login only feeds usage polling. Continue? [y/N] "
        );
        // With `rolling_token` on, the sessions move onto this login at the
        // next rotation, the opposite of the plain promise.
        assert_eq!(
            prompt(&with_mint(rolling(reauth_profile("st-roll"))), false),
            "clauth: profile 'st-roll' already exists. Re-authenticating adds an OAuth login \
             beside its long-lived token. Its rolling token re-stamps from the stored login, so \
             its sessions move onto this login at the next rotation, even if it is another \
             account. Continue? [y/N] "
        );
        assert_eq!(
            prompt(&with_mint(with_pair(reauth_profile("pair-plain"))), false),
            "clauth: profile 'pair-plain' already exists. Re-authenticating replaces its stored \
             credentials. Sessions keep running on its long-lived token. This login only feeds \
             usage polling. Continue? [y/N] "
        );
        assert_eq!(
            prompt(
                &with_mint(rolling(with_pair(reauth_profile("pair-roll")))),
                false
            ),
            "clauth: profile 'pair-roll' already exists. Re-authenticating replaces its stored \
             credentials. Its rolling token re-stamps from the stored login, so its sessions \
             move onto this login at the next rotation, even if it is another account. \
             Continue? [y/N] "
        );
        assert_eq!(
            prompt(&with_pair(reauth_profile("pair-only")), false),
            "clauth: profile 'pair-only' already exists. Re-authenticating replaces its stored \
             credentials. Continue? [y/N] "
        );
        assert_eq!(
            prompt(&reauth_profile("bare"), false),
            "clauth: profile 'bare' already exists. Re-authenticating adds an OAuth login. \
             Continue? [y/N] "
        );
        // The flag alone promises nothing: with no sidecar there is nothing to
        // re-stamp.
        assert_eq!(
            prompt(&rolling(reauth_profile("bare-roll")), false),
            "clauth: profile 'bare-roll' already exists. Re-authenticating adds an OAuth login. \
             Continue? [y/N] "
        );
    }

    /// The survivor clause is the prompt's only promise that something is KEPT,
    /// and it is destructive to get wrong in either direction. It follows the
    /// overwrite's preserve arm: an endpoint with a key behind it survives an
    /// OAuth reauth, pair or no pair; an endpoint SHELL (a `base_url` with
    /// neither key nor pair, what logging an api account out leaves behind)
    /// loses its `base_url`, so it is told the login replaces rather than adds;
    /// an api-mode login writes the endpoint and key outright.
    #[test]
    fn the_reauth_prompt_promises_a_survivor_only_where_one_survives() {
        let _home = HomeSandbox::new();

        assert_eq!(
            prompt(&with_endpoint(reauth_profile("ep-keyed"), true), false),
            "clauth: profile 'ep-keyed' already exists. Re-authenticating adds an OAuth login, \
             keeping its endpoint and api key. Continue? [y/N] "
        );
        assert_eq!(
            prompt(
                &with_mint(with_endpoint(reauth_profile("ep-mint"), true)),
                false
            ),
            "clauth: profile 'ep-mint' already exists. Re-authenticating adds an OAuth login \
             beside its long-lived token, keeping its endpoint and api key. Sessions keep \
             running on its long-lived token. This login only feeds usage polling. Continue? \
             [y/N] "
        );
        assert_eq!(
            prompt(
                &with_pair(with_endpoint(reauth_profile("ep-paired"), true)),
                false
            ),
            "clauth: profile 'ep-paired' already exists. Re-authenticating replaces its stored \
             subscription login, keeping its endpoint and api key. Continue? [y/N] "
        );
        assert_eq!(
            prompt(&with_endpoint(reauth_profile("ep-shell"), false), false),
            "clauth: profile 'ep-shell' already exists. Re-authenticating replaces its stored \
             credentials. Continue? [y/N] "
        );
        // api mode: the endpoint set is replaced whatever the profile holds,
        // and a sidecar beside it is no part of what this login touches.
        assert_eq!(
            prompt(&with_endpoint(reauth_profile("api-keyed"), true), true),
            "clauth: profile 'api-keyed' already exists. Re-authenticating replaces its \
             endpoint + API key. Continue? [y/N] "
        );
        assert_eq!(
            prompt(&with_mint(reauth_profile("api-mint")), true),
            "clauth: profile 'api-mint' already exists. Re-authenticating replaces its \
             endpoint + API key. Continue? [y/N] "
        );
    }

    /// The NOTE after the login splits on the same facts as the prompt before
    /// it, read the same way, so the operator is never told one thing while
    /// answering and the other once it landed.
    #[test]
    fn the_login_note_says_what_the_sidecar_does_to_the_sessions() {
        let _home = HomeSandbox::new();
        let note = |p: &crate::profile::Profile, is_api: bool| login_note(&p.name, Some(p), is_api);

        assert_eq!(
            note(&with_mint(reauth_profile("note-plain")), false).as_deref(),
            Some(
                "clauth: NOTE 'note-plain' still holds a long-lived token, and that is what \
                 switches install. This login only feeds usage polling. Drop it with:  clauth \
                 static-token note-plain --clear"
            )
        );
        assert_eq!(
            note(&with_mint(rolling(reauth_profile("note-roll"))), false).as_deref(),
            Some(
                "clauth: NOTE 'note-roll' holds a rolling token, and that is what switches \
                 install. It re-stamps from the stored login, so its sessions move onto this \
                 login at the next rotation, even if it is another account. Drop it with:  \
                 clauth static-token note-roll --clear"
            )
        );
        assert_eq!(note(&with_pair(reauth_profile("note-none")), false), None);
        assert_eq!(note(&rolling(reauth_profile("note-flag")), false), None);
        assert_eq!(note(&with_mint(reauth_profile("note-api")), true), None);
    }

    /// "Name the split state" (owner ruling, 2026-08-30): a quarantined
    /// third-party hybrid's dead chain sits beside a working api key, and the
    /// bail says so instead of prescribing the bare browser login.
    #[test]
    fn rolling_token_on_a_flagged_third_party_hybrid_names_the_split_state() {
        let _home = HomeSandbox::new();
        let mut profile = crate::profile::Profile::new(
            "rt-hybrid".to_string(),
            Some("https://api.deepseek.com/anthropic".to_string()),
            Some("sk-live".to_string()),
        );
        profile.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "at-dead".to_string(),
                refresh_token: Some("rt-dead".to_string()),
                expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        crate::profile::save_profile(&profile).expect("save profile");
        let state = crate::profile::AppState {
            profiles: vec![profile.name.clone()],
            auth_broken: vec![profile.name.clone()],
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("save state");

        let err = cmd_rolling_token("rt-hybrid").expect_err("a flagged hybrid refuses up front");
        assert_eq!(
            format!("{err:#}"),
            "stored OAuth chain is dead, its api key still works: rt-hybrid (run \
             `clauth login rt-hybrid --api-key <key>` to clear the quarantine)"
        );

        // The keyless leg of the same bail. Its one reachable shape past the
        // load boundary: a key non-empty after trim (so `effective_base_url`
        // keeps the endpoint) that `validate_api_key` rejects — a hand-edited
        // `config.toml` or a bad paste, the `ds-ctrl` shape the MCP surface
        // fixtures. Without this the mirror can drift with nothing reddening.
        let mut unusable = crate::profile::Profile::new(
            "rt-badkey".to_string(),
            Some("https://api.deepseek.com/anthropic".to_string()),
            Some("sk-test\r\nInjected: x".to_string()),
        );
        unusable.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "at-dead".to_string(),
                refresh_token: Some("rt-dead-badkey".to_string()),
                expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        crate::profile::save_profile(&unusable).expect("save profile");
        let state = crate::profile::AppState {
            profiles: vec![profile.name.clone(), unusable.name.clone()],
            auth_broken: vec![profile.name.clone(), unusable.name.clone()],
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("save state");
        #[allow(clippy::expect_used, reason = "test")]
        let reloaded =
            crate::profile::load_profile(&crate::profile::ProfileName::from("rt-badkey"))
                .expect("reload");
        assert!(
            reloaded.is_third_party() && !crate::claude::has_inference_auth(&reloaded),
            "fixture: the shape must survive the load boundary as keyless third-party",
        );

        let err = cmd_rolling_token("rt-badkey").expect_err("a flagged keyless hybrid refuses");
        assert_eq!(
            format!("{err:#}"),
            "profile has no api key: rt-badkey (run `clauth login rt-badkey --api-key <key>`)"
        );
    }

    /// "Copy-only: name why not" (owner ruling, 2026-08-30): an api-key
    /// third-party profile has no chain to roll, so the bail names that and
    /// prescribes nothing — a bare login would mint one, but that turns an
    /// api-key account into an Anthropic login rather than answering the
    /// request. An OAuth profile keeps the hint, where it IS the recovery.
    #[test]
    fn rolling_token_on_an_api_key_profile_names_the_missing_chain() {
        let _home = HomeSandbox::new();
        let ds = crate::profile::Profile::new(
            "rt-keyed".to_string(),
            Some("https://api.deepseek.com/anthropic".to_string()),
            Some("sk-live".to_string()),
        );
        crate::profile::save_profile(&ds).expect("save ds");
        let logged_out = crate::profile::Profile::new("rt-oauth".to_string(), None, None);
        crate::profile::save_profile(&logged_out).expect("save oauth");
        let state = crate::profile::AppState {
            profiles: vec![
                crate::profile::ProfileName::from("rt-keyed"),
                crate::profile::ProfileName::from("rt-oauth"),
            ],
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("save state");

        let err = cmd_rolling_token("rt-keyed").expect_err("no chain, no roll");
        assert_eq!(
            format!("{err:#}"),
            "'rt-keyed' has no usage OAuth chain to roll from"
        );

        let err = cmd_rolling_token("rt-oauth").expect_err("no chain either");
        assert!(
            format!("{err:#}").contains("run `clauth login rt-oauth` first"),
            "an OAuth profile keeps the recovery hint: {err:#}"
        );
    }

    /// A mint chain shape for the arm tests: a real access token whose grant
    /// was never recorded (setup scopes only, no plan stamp) — the shape
    /// `roll_from_stored_chain` refuses pre-stamp, so the arm fails AFTER the
    /// flag persist without touching the network.
    fn unrecorded_chain_profile(name: &str, rolling_flag: bool) {
        let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
        profile.rolling_token = rolling_flag;
        profile.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "at-unrecorded".to_string(),
                refresh_token: Some(format!("rt-unrecorded-{name}")),
                expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:sessions:claude_code".to_string(),
                ]),
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        crate::profile::save_profile(&profile).expect("save profile");
        let state = crate::profile::AppState {
            profiles: vec![profile.name.clone()],
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("save state");
    }

    /// The persist-before-arm shape's other half: a failed arm rolls the flag
    /// back to the value it FOUND — off stays off, and a flag that was
    /// already on is not stolen by the rollback. Reaches past the up-front
    /// pre-checks (the dead-chain test pins those) to the persist + rollback
    /// pair itself.
    #[test]
    fn a_failed_arm_rolls_the_flag_back_to_what_it_found() {
        let _home = HomeSandbox::new();
        unrecorded_chain_profile("rt-back", false);
        let err = cmd_rolling_token("rt-back").expect_err("an unrecorded grant refuses the arm");
        assert!(format!("{err:#}").contains("no recorded grant"), "{err:#}");
        let p = crate::profile::load_profile(&crate::profile::ProfileName::from("rt-back"))
            .expect("reload");
        assert!(
            !p.rolling_token,
            "the flag persisted for the arm is rolled back when the arm fails"
        );

        unrecorded_chain_profile("rt-keep", true);
        cmd_rolling_token("rt-keep").expect_err("same refusal");
        let p = crate::profile::load_profile(&crate::profile::ProfileName::from("rt-keep"))
            .expect("reload");
        assert!(
            p.rolling_token,
            "a flag that was already on is left on — rollback restores the PRIOR value, \
             never a hardcoded one"
        );
    }

    /// The read-back classification refuses to claim success it cannot
    /// verify: no readable sidecar is an error, and a sidecar re-filled with
    /// a rotating pair mid-arm is an error — neither may decay into an
    /// `Ok(())` print.
    #[test]
    fn the_arming_report_fails_on_what_it_cannot_verify() {
        let _home = HomeSandbox::new();
        seeded_profile("rt-report", true);
        let err = crate::actions::classify_armed_sidecar(
            &crate::profile::ProfileName::from("rt-report"),
            false,
        )
        .expect_err("no readable sidecar must not report armed");
        assert!(
            err.sentence(&crate::profile::ProfileName::from("rt-report"))
                .contains("no readable sidecar"),
            "{err:?}"
        );

        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("rt-report"))
            .expect("dir");
        let pair = crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "at-raced".to_string(),
                refresh_token: Some("rt-raced".to_string()),
                expires_at: Some(crate::usage::now_ms() as i64 + 3_600_000),
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        };
        std::fs::write(
            dir.join("session-token.json"),
            serde_json::to_vec_pretty(&pair).expect("ser"),
        )
        .expect("write misfill");
        let err = crate::actions::classify_armed_sidecar(
            &crate::profile::ProfileName::from("rt-report"),
            false,
        )
        .expect_err("a raced-in rotating pair must not report armed");
        assert!(
            err.sentence(&crate::profile::ProfileName::from("rt-report"))
                .contains("rotating pair while arming"),
            "{err:?}"
        );
    }

    /// The production printer's report lines, pinned by equality: the armed
    /// line, the mint-kept line, the two warning lines and the two install
    /// lines come from the same fns `cmd_rolling_token` calls, so a word
    /// edited in the printer reds here.
    #[test]
    fn the_rolling_arm_lines_match_the_base_bytes() {
        let canonical = crate::profile::ProfileName::from("rt-lines");
        assert_eq!(
            rolling_token_armed_line(
                &canonical,
                &["user:inference".to_string(), "user:profile".to_string(),],
                &Some("max".to_string()),
                crate::daemon::DaemonHealth::Absent,
            ),
            "clauth: rolling token armed for 'rt-lines'. Sessions now hold the usage \
             chain's access token: 2 scope(s) (user:inference, user:profile), plan \
             max, and no refresh token. No daemon appears to be running. Nothing \
             re-stamps it until `clauth daemon` starts."
        );
        assert_eq!(
            rolling_token_mint_kept_line(&canonical),
            "clauth: 'rt-lines' usage chain could not be read just now, so sessions \
             stay on the static mint. The flag is set. The daemon re-stamps on its \
             next rotation."
        );
        assert_eq!(
            plan_incapable_warning(&canonical),
            "clauth: warning: the usage chain for 'rt-lines' is missing the user:profile \
             scope or a subscriptionType stamp. Rolling tokens may not unlock plan-gated \
             models. A fresh `clauth login rt-lines` browser sign-in fixes that."
        );
        assert_eq!(
            misfill_quarantined_line(&canonical),
            "clauth: 'rt-lines' had a mis-filled sidecar (a rotating pair). It was \
             quarantined under the profile's quarantine/ dir before arming."
        );
        assert_eq!(
            installed_live_line(),
            "clauth: installed live. New sessions run on it immediately."
        );
        assert_eq!(
            next_switch_install_line(&canonical),
            "clauth: it installs on the next switch:  clauth switch rt-lines"
        );
    }

    /// One drive of `cmd_rolling_token` through a real arm to SUCCESS: the
    /// production printer's success path (armed line, disclosure, next-switch
    /// line) runs and prints the base's bytes, and the flag and a rolling
    /// sidecar land.
    #[test]
    fn a_successful_rolling_token_arm_prints_the_report_lines() {
        let _home = HomeSandbox::new();
        let mut profile = crate::profile::Profile::new("rt-ok".to_string(), None, None);
        profile.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "at-ok".to_string(),
                refresh_token: Some("rt-ok".to_string()),
                expires_at: Some(crate::usage::now_ms() as i64 + 86_400_000),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:profile".to_string(),
                ]),
                subscription_type: Some("max".into()),
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        crate::profile::save_profile(&profile).expect("save profile");
        let state = crate::profile::AppState {
            profiles: vec![profile.name.clone()],
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("save state");

        let out = crate::out::OutCapture::new();
        {
            let _capture = out.capture_here();
            cmd_rolling_token("rt-ok").expect("the arm succeeds");
        }
        assert_eq!(
            String::from_utf8(out.snapshot()).expect("utf8"),
            "clauth: rolling token armed for 'rt-ok'. Sessions now hold the usage \
             chain's access token: 2 scope(s) (user:inference, user:profile), plan \
             max, and no refresh token. No daemon appears to be running. Nothing \
             re-stamps it until `clauth daemon` starts.\n\
             clauth: that is wider than the setup-token mint it supersedes, which \
             carried two. Anything that can read this profile's session credential \
             can now use every one of those scopes. `clauth static-token rt-ok` puts \
             the mint back.\n\
             clauth: it installs on the next switch:  clauth switch rt-ok\n"
        );
        let p = crate::profile::load_profile(&crate::profile::ProfileName::from("rt-ok"))
            .expect("reload");
        assert!(p.rolling_token, "the flag is on");
        let (kind, _) = crate::claude::sidecar_summary(&crate::profile::ProfileName::from("rt-ok"))
            .expect("a readable sidecar");
        assert_eq!(kind, crate::claude::SidecarKind::Rolling);
    }

    /// A failed live install still reports the arm: the armed lines print
    /// BEFORE the relink, whose failure exits non-zero after them, and the
    /// flag stays on — a script still sees the arm landed.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_rolling_token_live_install_still_reports_the_arm() {
        let home = HomeSandbox::new();
        let mut profile = crate::profile::Profile::new("rt-live".to_string(), None, None);
        profile.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "at-live".to_string(),
                refresh_token: Some("rt-live".to_string()),
                expires_at: Some(crate::usage::now_ms() as i64 + 86_400_000),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:profile".to_string(),
                ]),
                subscription_type: Some("max".into()),
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        crate::profile::save_profile(&profile).expect("save profile");
        let name = profile.name.clone();
        let state = crate::profile::AppState {
            profiles: vec![name.clone()],
            active_profile: Some(name.clone()),
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("save state");
        // The live slot's parent goes read-only: the publish fails, the only
        // write left in the command.
        let claude = home.home().join(".claude");
        std::fs::create_dir_all(&claude).expect("mkdir .claude");
        let mut perms = std::fs::metadata(&claude).expect("meta").permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&claude, perms).expect("read-only .claude");

        let out = crate::out::OutCapture::new();
        let err = {
            let _capture = out.capture_here();
            cmd_rolling_token("rt-live").expect_err("the live install fails")
        };
        let printed = String::from_utf8(out.snapshot()).expect("utf8");
        assert!(
            printed.starts_with("clauth: rolling token armed for 'rt-live'."),
            "the armed line prints before the failure: {printed}"
        );
        assert!(
            printed.contains("clauth: that is wider than the setup-token mint"),
            "the disclosure prints before the failure: {printed}"
        );
        assert!(
            !printed.contains("installed live"),
            "the install line never prints when the relink failed: {printed}"
        );
        assert!(
            format!("{err:#}").contains("credential symlink"),
            "the failure is the relink itself: {err:#}"
        );
        let p = crate::profile::load_profile(&name).expect("reload");
        assert!(p.rolling_token, "the arm landed: the flag stays on");
    }

    /// "Already on its mint" is only a no-op success while the mint is ALIVE:
    /// an expired one signs sessions out on the next switch, which is a
    /// failed restore whatever the file layout says.
    #[test]
    fn an_expired_mint_in_the_sidecar_is_a_failed_restore() {
        let _home = HomeSandbox::new();
        seeded_profile("st-deadmint", false);
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("st-deadmint"))
            .expect("dir");
        let dead = crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "sk-ant-oat01-clock-dead".to_string(),
                refresh_token: None,
                expires_at: Some(crate::usage::now_ms() as i64 - 1_000),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:sessions:claude_code".to_string(),
                ]),
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        };
        std::fs::write(
            dir.join("session-token.json"),
            serde_json::to_vec_pretty(&dead).expect("ser"),
        )
        .expect("write sidecar");
        let err = cmd_static_token("st-deadmint").expect_err("an expired mint is not a no-op");
        assert!(format!("{err:#}").contains("EXPIRED"), "{err:#}");

        // Same verdict on the same grace the restore rule uses: a mint inside
        // Claude Code's five-minute refresh window is dead-on-arrival, and
        // identical bytes must not read as dead in the backup slot but fine
        // in the live one.
        seeded_profile("st-window", false);
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("st-window"))
            .expect("dir");
        let closing = crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "sk-ant-oat01-two-minutes".to_string(),
                refresh_token: None,
                expires_at: Some(crate::usage::now_ms() as i64 + 2 * 60 * 1000),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:sessions:claude_code".to_string(),
                ]),
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        };
        std::fs::write(
            dir.join("session-token.json"),
            serde_json::to_vec_pretty(&closing).expect("ser"),
        )
        .expect("write sidecar");
        let err = cmd_static_token("st-window")
            .expect_err("a mint inside CC's refresh window is not a no-op either");
        assert!(format!("{err:#}").contains("EXPIRED"), "{err:#}");
    }

    /// A restore that ERRORS (backup unreadable, not merely absent) exits
    /// after the flag flip already persisted, so the error must own that
    /// state the way the bail verdicts do — a raw filesystem error read as
    /// though the command had done nothing.
    #[test]
    fn a_failed_restore_error_owns_the_flag_it_flipped() {
        let _home = HomeSandbox::new();
        seeded_profile("st-eio", true);
        rolling_sidecar("st-eio", 8 * 3_600_000);
        let dir =
            crate::profile::profile_dir(&crate::profile::ProfileName::from("st-eio")).expect("dir");
        // A directory where the backup goes: reads fail with a non-NotFound
        // error on every platform.
        std::fs::create_dir(dir.join("session-token.static.json")).expect("block the backup path");
        let err = cmd_static_token("st-eio").expect_err("an unreadable backup is loud");
        assert!(
            format!("{err:#}").contains("is off the rolling token now"),
            "the error owns the flag state the command already changed: {err:#}"
        );
        let p = crate::profile::load_profile(&crate::profile::ProfileName::from("st-eio"))
            .expect("reload");
        assert!(!p.rolling_token, "the flip it owns is real");
    }

    /// The trap a corrupt backup used to spring: `static-token` flipped the
    /// flag off, errored on the unparseable file, and the re-mint it
    /// prescribed ran with the flag off — the no-backup write path — so the
    /// file survived to fail the next attempt identically. The way out was
    /// `rolling-token`, re-arming the mode being left. Now the corrupt slot
    /// is quarantined (evidence kept under the profile) and the prescribed
    /// recovery actually recovers.
    #[test]
    fn a_corrupt_backup_is_quarantined_and_the_recovery_path_stays_open() {
        let _home = HomeSandbox::new();
        seeded_profile("st-corrupt", true);
        rolling_sidecar("st-corrupt", 8 * 3_600_000);
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("st-corrupt"))
            .expect("dir");
        std::fs::write(dir.join("session-token.static.json"), b"not json at all")
            .expect("corrupt backup");

        let err = cmd_static_token("st-corrupt").expect_err("nothing restorable yet");
        assert!(
            format!("{err:#}").contains("no live static mint to restore"),
            "{err:#}"
        );
        assert!(
            !dir.join("session-token.static.json").exists(),
            "the corrupt slot-holder is cleared, not left to fail the next attempt"
        );
        let quarantined = std::fs::read_dir(dir.join("quarantine"))
            .expect("quarantine dir")
            .filter_map(|e| e.ok())
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .ends_with(".session-token.static.json")
            });
        assert!(quarantined, "the bytes survive as evidence");

        // The prescribed recovery: re-mint (the flag is off, so this is the
        // plain no-backup write — exactly what `clauth login --setup-token`
        // runs), then the command reports the mint as already in front.
        crate::claude::write_session_token(
            &crate::profile::ProfileName::from("st-corrupt"),
            "sk-ant-oat01-fresh-recovery-mint",
            crate::usage::now_ms() as i64,
        )
        .expect("re-mint");
        cmd_static_token("st-corrupt").expect("the recovery path converges instead of looping");
    }
}

/// The arm-report copy surfaces the round-6 review measured as silently
/// deletable or interchangeable, pinned as CONTENT (the print sites can no
/// longer lose them silently either — each fn has exactly one caller, so a
/// deleted print is a dead-code error under `-D warnings`).
mod armed_report_copy {
    use super::*;
    use crate::testutil::HomeSandbox;

    /// The active account's confirm line promises what the clear will do, so
    /// each of its three arms is pinned whole.
    #[test]
    fn the_active_clear_prompt_names_what_the_account_falls_back_to() {
        assert_eq!(
            clear_active_note("acme", true, false),
            "clauth: 'acme' is active. Clearing relinks the live credentials onto its stored \
             OAuth login, and running sessions follow."
        );
        assert_eq!(
            clear_active_note("acme", false, true),
            "clauth: 'acme' is active and stores no OAuth login. Clearing signs Claude Code \
             out, leaving 'acme' on its api key, and running sessions follow."
        );
        assert_eq!(
            clear_active_note("acme", false, false),
            "clauth: 'acme' is active and stores no login at all. Clearing signs Claude Code \
             out, and running sessions follow."
        );
    }

    /// An ACTIVE api-key account with a long-lived sidecar and the rolling flag
    /// as given: the shape whose confirm line promises the api-key fall-back.
    fn active_api_key_profile(name: &str, rolling_flag: bool) {
        let mut profile = crate::profile::Profile::new(
            name.to_string(),
            None,
            Some("sk-ant-api03-confirm-fixture".to_string()),
        );
        profile.rolling_token = rolling_flag;
        crate::profile::save_profile(&profile).expect("save profile");
        crate::profile::save_app_state(&crate::profile::AppState {
            profiles: vec![profile.name.clone()],
            active_profile: Some(profile.name.clone()),
            ..Default::default()
        })
        .expect("activate");
        crate::claude::write_session_token(
            &crate::profile::ProfileName::from(name),
            "sk-ant-oat01-clear-confirm-mint000000",
            crate::usage::now_ms() as i64 + 300 * 24 * 3_600_000,
        )
        .expect("mint the sidecar");
    }

    /// An ACTIVE account holding nothing but the rolling flag: the third arm of
    /// the confirm line, and the shape with no other login to refuse over.
    fn active_flag_only_profile(name: &str) {
        let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
        profile.rolling_token = true;
        crate::profile::save_profile(&profile).expect("save profile");
        crate::profile::save_app_state(&crate::profile::AppState {
            profiles: vec![profile.name.clone()],
            active_profile: Some(profile.name.clone()),
            ..Default::default()
        })
        .expect("activate");
    }

    /// ANSWERING NO: the TTY-only prompt arm runs, the account keeps its
    /// long-lived token and its flag. The seam stands in for both the TTY check
    /// and the read, so this arm is reachable in-process.
    #[test]
    fn the_active_clear_prompt_declines_on_n_without_touching_anything() {
        let home = HomeSandbox::new();
        active_api_key_profile("cl-confirm-n", true);
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("cl-confirm-n"))
            .expect("dir");
        let _confirm = ClearConfirmAnswer::set(&home, "n\n");
        let out = crate::out::OutCapture::new();
        let _capture = out.capture_here();

        cmd_static_token_clear("cl-confirm-n", false).expect("declining the prompt is a success");

        let stdout = String::from_utf8(out.snapshot()).expect("utf-8 stdout");
        assert_eq!(
            stdout,
            format!(
                "clauth: 'cl-confirm-n' is active and stores no OAuth login. Clearing signs \
                 Claude Code out, leaving 'cl-confirm-n' on its api key, and running sessions \
                 follow.\n{}\nClear the long-lived token for 'cl-confirm-n'? [y/N] clauth: \
                 aborted. 'cl-confirm-n' left unchanged.\n",
                clear_disarm_note("cl-confirm-n")
            )
        );
        assert!(
            dir.join("session-token.json").exists(),
            "a declined clear leaves the long-lived token on disk"
        );
        let reloaded =
            crate::profile::load_profile(&crate::profile::ProfileName::from("cl-confirm-n"))
                .expect("reload");
        assert!(
            reloaded.rolling_token,
            "a declined clear leaves the rolling flag armed"
        );
    }

    /// ANSWERING YES: the same arm runs past the prompt and the token is gone.
    #[test]
    fn the_active_clear_prompt_clears_the_token_on_y() {
        let home = HomeSandbox::new();
        active_api_key_profile("cl-confirm-y", false);
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("cl-confirm-y"))
            .expect("dir");
        let _confirm = ClearConfirmAnswer::set(&home, "y\n");

        cmd_static_token_clear("cl-confirm-y", false).expect("the confirmed clear succeeds");

        assert!(
            !dir.join("session-token.json").exists(),
            "a confirmed clear removes the long-lived token"
        );
    }

    /// The flag-only active account is the arm that must not promise an api key
    /// it does not hold; answering yes still clears the flag it does hold.
    #[test]
    fn the_flag_only_active_clear_prompt_clears_the_flag_on_y() {
        let home = HomeSandbox::new();
        active_flag_only_profile("cl-confirm-flag");
        let _confirm = ClearConfirmAnswer::set(&home, "y\n");
        let out = crate::out::OutCapture::new();
        let _capture = out.capture_here();

        cmd_static_token_clear("cl-confirm-flag", false).expect("the confirmed clear succeeds");

        let stdout = String::from_utf8(out.snapshot()).expect("utf-8 stdout");
        assert_eq!(
            stdout.lines().next(),
            Some(
                "clauth: 'cl-confirm-flag' is active and stores no login at all. Clearing signs \
                 Claude Code out, and running sessions follow."
            )
        );
        let reloaded =
            crate::profile::load_profile(&crate::profile::ProfileName::from("cl-confirm-flag"))
                .expect("reload");
        assert!(
            !reloaded.rolling_token,
            "a confirmed clear disarms the flag and nothing re-stamps the sidecar"
        );
    }

    /// With no answer to read, the clear refuses before touching anything. The
    /// real terminal check is pinned on the binary
    /// (`a_clear_off_a_terminal_without_yes_refuses`).
    #[test]
    fn a_clear_with_no_answer_and_no_yes_refuses() {
        let _home = HomeSandbox::new();
        active_api_key_profile("cl-confirm-tty", false);
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("cl-confirm-tty"))
            .expect("dir");

        let err = cmd_static_token_clear("cl-confirm-tty", false).expect_err("no terminal");

        assert_eq!(
            err.to_string(),
            "pass --yes to clear the long-lived token for 'cl-confirm-tty' non-interactively"
        );
        assert!(dir.join("session-token.json").exists());
    }

    /// The four clear copy lines, pinned on CONTENT like every other line in
    /// this mod: single-caller keeps a deleted print a dead-code error, and the
    /// behavioral tests above reach the active and disarm lines through the
    /// confirm seam, but only a pin keeps the WORDS — and the two postscripts are the
    /// operator's only confirmation of what actually moved.
    #[test]
    fn the_clear_copy_names_the_disarm_the_backup_and_both_postscripts() {
        let disarm = clear_disarm_note("acme");
        assert!(
            disarm.contains("Clearing also turns its re-stamping off"),
            "{disarm}"
        );
        let backup = clear_backup_note("acme");
        assert!(
            backup.contains("the preserved mint at session-token.static.json goes with it"),
            "{backup}"
        );
        assert!(
            backup.contains("`clauth static-token acme` will have nothing to restore"),
            "{backup}"
        );
        let disarmed = clear_disarmed_postscript("acme");
        assert!(disarmed.contains("rolling-token is off"), "{disarmed}");
        assert!(
            disarmed.contains("Nothing re-stamps a sidecar for 'acme' now"),
            "{disarmed}"
        );
        let swept = clear_backup_postscript("acme");
        assert!(
            swept.contains("the preserved mint at session-token.static.json is gone"),
            "{swept}"
        );
        assert!(
            swept.contains("`clauth static-token acme` has nothing to restore now"),
            "{swept}"
        );
    }

    /// The post-clear report's GATING, pinned as a value since no stdout
    /// capture exists: each line rides exactly its own fact — the disarm line
    /// the flag, the backup line the removal — and a clear that moved neither
    /// reports neither. An unconditional backup line would tell every ordinary
    /// clear a year-scale credential was destroyed when none existed.
    #[test]
    fn the_clear_postscripts_ride_exactly_what_moved() {
        assert!(clear_postscripts("acme", false, false).is_empty());
        let disarm_only = clear_postscripts("acme", true, false);
        assert_eq!(disarm_only.len(), 1, "{disarm_only:?}");
        assert!(disarm_only[0].contains("rolling-token is off"));
        let backup_only = clear_postscripts("acme", false, true);
        assert_eq!(backup_only.len(), 1, "{backup_only:?}");
        assert!(backup_only[0].contains("is gone"));
        let both = clear_postscripts("acme", true, true);
        assert_eq!(both.len(), 2, "{both:?}");
        assert!(
            both[0].contains("rolling-token is off") && both[1].contains("is gone"),
            "{both:?}"
        );
    }

    /// The disclosure is the feature's entire security posture in user-facing
    /// copy — there is no confirm prompt by design — so the widening, its
    /// consequence, and the way back must each survive verbatim.
    #[test]
    fn the_scope_widening_disclosure_names_the_widening_and_the_way_back() {
        let line = scope_widening_disclosure("acme");
        assert!(
            line.contains("wider than the setup-token mint it supersedes"),
            "{line}"
        );
        assert!(
            line.contains("Anything that can read this profile's session credential"),
            "{line}"
        );
        assert!(
            line.contains("`clauth static-token acme` puts the mint back"),
            "{line}"
        );
    }

    /// Each health state makes its OWN claim: `Fresh` promising while no
    /// daemon runs reads the arm as durable when nothing will re-stamp it.
    #[test]
    fn each_daemon_health_state_makes_its_own_restamp_claim() {
        let absent = restamp_promise(crate::daemon::DaemonHealth::Absent);
        let stale = restamp_promise(crate::daemon::DaemonHealth::Stale);
        let fresh = restamp_promise(crate::daemon::DaemonHealth::Fresh);
        assert!(
            absent.contains("No daemon appears to be running"),
            "{absent}"
        );
        assert!(absent.contains("`clauth daemon` starts"), "{absent}");
        assert!(stale.contains("looks stale"), "{stale}");
        assert!(stale.contains("`clauth daemon --status`"), "{stale}");
        assert!(fresh.contains("re-stamps it before it expires"), "{fresh}");
        assert!(
            !fresh.contains("No daemon") && !fresh.contains("stale"),
            "the healthy claim carries no warning language: {fresh}"
        );
    }

    /// The warning for a failed arm whose rollback also failed to save: the
    /// only line telling the operator a durable flag-on-with-nothing-armed
    /// state exists. It owns the state, carries the save error, and names the
    /// exit.
    #[test]
    fn the_stranded_rollback_warning_owns_the_flag_and_the_exit() {
        let w = rollback_stranded_warning("acme", &anyhow::anyhow!("read-only file system"));
        assert!(
            w.contains("could not roll the rolling-token flag back for 'acme'"),
            "{w}"
        );
        assert!(w.contains("read-only file system"), "{w}");
        assert!(w.contains("`clauth static-token acme` to clear it"), "{w}");
        assert_eq!(
            w,
            "clauth: warning: could not roll the rolling-token flag back for 'acme' \
             (read-only file system). Once ~/.clauth is writable, run \
             `clauth static-token acme` to clear it"
        );
    }

    /// A rollback the writer refused over a line it cannot read names that
    /// line and says to fix it, never "once ~/.clauth is writable": the
    /// directory is writable, the file's shape is what stopped the save.
    #[test]
    fn the_stranded_rollback_warning_names_a_refused_line() {
        let _home = crate::testutil::HomeSandbox::new();
        let profile = crate::profile::Profile::new("acme".to_string(), None, None);
        let dir = crate::profile::profile_dir(&profile.name).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), "env = \"x\"\n").unwrap();
        let save_err = crate::profile::save_profile_config(&profile).expect_err("refused");
        assert_eq!(
            rollback_stranded_warning("acme", &save_err),
            "clauth: warning: could not roll the rolling-token flag back for 'acme': \
             config.toml has `env` in a shape clauth cannot read. Fix or remove that \
             line, then run `clauth static-token acme` to clear it"
        );
    }

    /// A rollback the writer refused because `config.toml` is not TOML names
    /// the parse position and says to fix it, never "once ~/.clauth is
    /// writable".
    #[test]
    fn the_stranded_rollback_warning_names_a_parse_position() {
        let _home = crate::testutil::HomeSandbox::new();
        let profile = crate::profile::Profile::new("acme".to_string(), None, None);
        let dir = crate::profile::profile_dir(&profile.name).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.toml"),
            "# notes\nfallback_threshold = 9 0\n",
        )
        .unwrap();
        let load_err = crate::profile::load_profile(&profile.name).expect_err("the load refuses");
        let position = load_err
            .to_string()
            .strip_prefix("failed to parse acme/config.toml at ")
            .map(str::to_string)
            .expect("the load names a position");
        assert!(position.starts_with("line 2, column "), "{position}");
        let save_err = crate::profile::save_profile_config(&profile).expect_err("refused");
        assert_eq!(
            rollback_stranded_warning("acme", &save_err),
            format!(
                "clauth: warning: could not roll the rolling-token flag back for 'acme': \
                 config.toml does not parse ({position}). Fix that line, then run \
                 `clauth static-token acme` to clear it"
            )
        );
    }
}

/// `static-token --clear` as the FULL exit from the long-lived token: all three
/// pieces of that state go together (sidecar, preserved mint, `rolling_token`
/// flag), because each one left behind resurrects what the operator was told is
/// gone — a lingering flag has the daemon re-stamp a fresh sidecar, and a
/// lingering backup keeps the actual year-scale credential on disk under a
/// command that just printed "cleared".
mod static_token_clear {
    use super::*;
    use crate::testutil::HomeSandbox;

    /// A profile with a stored OAuth pair (so the other-login guard passes),
    /// the rolling flag as given, saved into app state.
    fn cleared_profile(name: &str, rolling_flag: bool, with_login: bool) {
        let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
        profile.rolling_token = rolling_flag;
        if with_login {
            profile.credentials = Some(crate::profile::ClaudeCredentials {
                claude_ai_oauth: Some(crate::profile::OAuthToken {
                    access_token: "at-usage".to_string(),
                    refresh_token: Some("rt-usage".to_string()),
                    expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
                    scopes: None,
                    subscription_type: None,
                    ..crate::profile::OAuthToken::default_extra()
                }),
            });
        }
        crate::profile::save_profile(&profile).expect("save profile");
        let state = crate::profile::AppState {
            profiles: vec![profile.name.clone()],
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("save state");
    }

    #[test]
    fn clear_takes_the_sidecar_the_backup_and_the_flag_together() {
        let _home = HomeSandbox::new();
        cleared_profile("cl-roll", true, true);
        // A mint first, then the rolling stamp: the first stamp preserves the
        // mint into `session-token.static.json`, which is exactly the two-file
        // state a rolling profile carries in production.
        crate::claude::write_session_token(
            &crate::profile::ProfileName::from("cl-roll"),
            "sk-ant-oat01-clear-full-exit-mint",
            crate::usage::now_ms() as i64,
        )
        .expect("mint");
        crate::claude::stamp_rolling_token(
            &crate::profile::ProfileName::from("cl-roll"),
            &crate::profile::OAuthToken {
                access_token: "at-rolled".to_string(),
                refresh_token: None,
                expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
                scopes: Some(vec![
                    "user:inference".to_string(),
                    "user:profile".to_string(),
                ]),
                subscription_type: Some("max".into()),
                ..crate::profile::OAuthToken::default_extra()
            },
        )
        .expect("stamp");
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("cl-roll"))
            .expect("dir");
        assert!(dir.join("session-token.static.json").exists(), "fixture");

        cmd_static_token_clear("cl-roll", true).expect("the clear succeeds");

        assert!(
            !dir.join("session-token.json").exists(),
            "the sidecar is gone"
        );
        assert!(
            !dir.join("session-token.static.json").exists(),
            "the preserved mint is a long-lived credential and goes with the clear"
        );
        let p = crate::profile::load_profile(&crate::profile::ProfileName::from("cl-roll"))
            .expect("reload");
        assert!(
            !p.rolling_token,
            "the flag goes too, or the daemon re-stamps a sidecar over the clear"
        );
    }

    /// The other-login refusal is re-checked UNDER the rotation guard, not only
    /// on the pre-prompt snapshot: the prompt is an unbounded wait, and a
    /// log-out (the TUI's row, or `rm credentials.json` by hand) can land
    /// inside it — the one interleaving where this command strips a profile's
    /// last credential. Driven here through the guard itself: the test holds
    /// the profile's rotation lock, deletes the stored login while the clear is
    /// parked on `acquire`, and only then releases.
    ///
    /// Green is deliberately timing-proof (WHICHEVER check catches the state,
    /// nothing may be stripped); the sleep only makes the under-guard check the
    /// one that fires, which is what the mutation sweep measures.
    #[test]
    fn the_other_login_refusal_is_rechecked_under_the_guard() {
        let home = HomeSandbox::new();
        cleared_profile("cl-race", false, true);
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("cl-race"))
            .expect("dir");

        // One attempt of the race. NOTHING between the guard acquire and the
        // join may panic: an unwound attempt would detach the worker, release
        // the flock, and drop the sandbox out from under a thread that then
        // resolves the REAL home — the exact hazard `HomeSandbox`'s drop-order
        // doc exists for. Every fallible step in the window reports through
        // the return value instead.
        let attempt = || -> (bool, String) {
            crate::claude::write_session_token(
                &crate::profile::ProfileName::from("cl-race"),
                "sk-ant-oat01-clear-race-mint0000",
                crate::usage::now_ms() as i64 + 300 * 24 * 3_600_000,
            )
            .expect("mint");
            std::fs::write(
                dir.join("credentials.json"),
                serde_json::to_vec(&crate::profile::ClaudeCredentials {
                    claude_ai_oauth: Some(crate::profile::OAuthToken {
                        access_token: "at-race".to_string(),
                        refresh_token: Some("rt-race".to_string()),
                        expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
                        scopes: None,
                        subscription_type: None,
                        ..crate::profile::OAuthToken::default_extra()
                    }),
                })
                .expect("serialize login"),
            )
            .expect("store the login");
            let guard = crate::runtime::RotationGuard::acquire(&crate::profile::ProfileName::from(
                "cl-race",
            ))
            .expect("hold the lock");
            let worker = std::thread::spawn(move || super::cmd_static_token_clear("cl-race", true));
            // Give the clear time to pass its pre-guard snapshot and park on
            // the guard; then take the login away and let it through.
            std::thread::sleep(std::time::Duration::from_millis(250));
            let logged_out = std::fs::remove_file(dir.join("credentials.json")).is_ok();
            drop(guard);
            let result = worker.join().expect("the clear thread survives");
            assert!(logged_out, "the fixture's login vanished before the race");
            // WHICHEVER check catches the state, nothing may be stripped —
            // green is timing-proof even when the worker loses the 250ms race
            // and its pre-guard check fires instead.
            let err = result.expect_err("clearing the last credential must refuse");
            assert!(
                format!("{err:#}").contains("stores no other login"),
                "the refusal names the reason: {err:#}"
            );
            assert!(
                dir.join("session-token.json").exists(),
                "a refused clear removes nothing"
            );
            // "anymore" appears ONLY in the under-guard re-check's message —
            // the discriminator that says the race was actually won.
            (
                format!("{err:#}").contains("stores no other login anymore"),
                format!("{err:#}"),
            )
        };

        // The under-guard leg is what this test is FOR, so retry a lost race
        // instead of silently degrading into a second pin of the pre-guard
        // check: five parked-thread attempts losing 250ms each is not a
        // plausible machine, it is a broken re-check.
        let mut last = String::new();
        for _ in 0..5 {
            let (under_guard, err) = attempt();
            last = err;
            if under_guard {
                break;
            }
        }
        assert!(
            last.contains("stores no other login anymore"),
            "the UNDER-GUARD re-check never fired across five attempts: {last}"
        );
        drop(home);
    }

    /// The "nothing to clear" re-check is UNDER the guard, not only on the
    /// pre-prompt snapshot: a disarm landing inside the wait leaves nothing to
    /// act on, and the fall-through would relink the live slot for a clear that
    /// touched nothing. Driven through the guard itself: the test holds the
    /// profile's rotation lock, disarms the flag while the clear is parked on
    /// `acquire`, and releases. The skipped relink is the discriminator — the
    /// live slot stays byte-for-byte the fixture's regular file, where the
    /// fall-through repoints it at the stored login.
    #[test]
    fn the_nothing_to_clear_check_is_rechecked_under_the_guard() {
        let home = HomeSandbox::new();
        cleared_profile("cl-nothing", true, true);
        let name = crate::profile::ProfileName::from("cl-nothing");
        let dir = crate::profile::profile_dir(&name).expect("dir");
        let state = crate::profile::AppState {
            profiles: vec!["cl-nothing".into()],
            active_profile: Some("cl-nothing".into()),
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("activate");
        crate::claude::force_link_profile_credentials(&name).expect("link");
        let live = home.home().join(".claude").join(".credentials.json");
        assert_eq!(
            std::fs::read_link(&live).expect("live is a symlink"),
            dir.join("credentials.json"),
            "fixture: the live slot starts on the stored login, so the fall-through \
             would move it"
        );

        // One attempt of the race. NOTHING between the guard acquire and the
        // join may panic: an unwound attempt would detach the worker, release
        // the flock, and drop the sandbox out from under a thread that then
        // resolves the REAL home. Every fallible step in the window reports
        // through the return value instead.
        let attempt = || -> (bool, String) {
            // A lost attempt took the fall-through, which relinks the live
            // slot and lands the stage; restore every fixture fact for the
            // next try. The stage's base is fp("rt-usage"), hand-computed: the
            // first 8 bytes of its SHA-256, hex.
            crate::profile::update_profile_config(&name, |p| {
                p.rolling_token = true;
                Ok(())
            })
            .expect("re-arm");
            std::fs::remove_file(&live).expect("drop the live link");
            std::fs::write(&live, b"fixture live bytes").expect("regular live file");
            std::fs::write(
                dir.join("credentials.json"),
                r#"{"claudeAiOauth":{"accessToken":"at-usage","refreshToken":"rt-usage"}}"#,
            )
            .expect("reset the store");
            std::fs::write(
                dir.join("credentials.json.staged"),
                r#"{"base":"b4c7820f3e3e5e70","base_access":"at-usage",
                    "creds":{"claudeAiOauth":{"accessToken":"at-stage","refreshToken":"rt-stage"}}}"#,
            )
            .expect("seed the stage");
            let guard = crate::runtime::RotationGuard::acquire(&name).expect("hold the lock");
            let worker =
                std::thread::spawn(move || super::cmd_static_token_clear("cl-nothing", true));
            std::thread::sleep(std::time::Duration::from_millis(250));
            // Parked on the flock = past every pre-guard read. A worker that
            // already finished took the pre-prompt path and proves nothing.
            let parked = !worker.is_finished();
            let disarmed = crate::profile::update_profile_config(&name, |p| {
                p.rolling_token = false;
                Ok(())
            })
            .is_ok();
            drop(guard);
            let result = worker.join().expect("the clear thread survives");
            let detail = match &result {
                Ok(()) => "the clear returned success".to_string(),
                Err(e) => format!("{e:#}"),
            };
            // The arm returns before the clear writes or relinks anything, so
            // the live slot is still the fixture's regular file; the
            // fall-through's relink would have made it a symlink to the store.
            let untouched = std::fs::read(&live)
                .is_ok_and(|bytes| bytes.as_slice() == b"fixture live bytes")
                && std::fs::symlink_metadata(&live)
                    .is_ok_and(|meta| !meta.file_type().is_symlink());
            // Only a worker that passed the guard runs `land_stage_for_install`,
            // so a landed stage is an effect the pre-prompt arm can never have:
            // a slow worker that read the disarm at the pre-prompt snapshot
            // returns with the stage and the store as the fixture wrote them.
            let landed = crate::profile::read_json_file::<crate::profile::ClaudeCredentials>(
                &dir.join("credentials.json"),
            )
            .is_ok_and(|creds| creds.access_token() == Some("at-stage"));
            (
                parked && disarmed && result.is_ok() && untouched && landed,
                detail,
            )
        };

        // The under-guard leg is what this test is FOR, so retry a lost race
        // instead of silently degrading into a second pin of the pre-prompt
        // check: five parked-thread attempts losing 250ms each is not a
        // plausible machine, it is a broken re-check.
        let mut last = String::new();
        let mut under_guard = false;
        for _ in 0..5 {
            let (won, detail) = attempt();
            last = detail;
            if won {
                under_guard = true;
                break;
            }
        }
        assert!(
            under_guard,
            "the UNDER-GUARD nothing-to-clear arm never fired across five attempts: {last}"
        );
    }

    /// The preserved mint goes LAST, after the relink: a backup-removal
    /// failure between the sidecar removal and the relink would leave an
    /// ACTIVE profile's live slot a dangling symlink under a bare "remove
    /// failed" — a broken login reported as nothing-happened. Driven by
    /// blocking the backup slot with a directory: the sidecar clears, the
    /// relink lands, and only then does the removal fail — with a context
    /// line owning the partial state.
    #[test]
    fn the_clear_relinks_before_the_backup_removal_can_fail() {
        let home = HomeSandbox::new();
        cleared_profile("cl-mid", false, true);
        crate::claude::write_session_token(
            &crate::profile::ProfileName::from("cl-mid"),
            "sk-ant-oat01-clear-mid-mint00000",
            crate::usage::now_ms() as i64 + 300 * 24 * 3_600_000,
        )
        .expect("mint");
        let dir =
            crate::profile::profile_dir(&crate::profile::ProfileName::from("cl-mid")).expect("dir");
        let state = crate::profile::AppState {
            profiles: vec!["cl-mid".into()],
            active_profile: Some("cl-mid".into()),
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("activate");
        crate::claude::force_link_profile_credentials(&crate::profile::ProfileName::from("cl-mid"))
            .expect("link");
        let live = home.home().join(".claude").join(".credentials.json");
        assert_eq!(
            std::fs::read_link(&live).expect("live is a symlink"),
            dir.join("session-token.json"),
            "fixture: the live slot starts on the sidecar"
        );
        std::fs::create_dir(dir.join("session-token.static.json")).expect("block the slot");

        let err = cmd_static_token_clear("cl-mid", true)
            .expect_err("the blocked backup slot fails the removal");
        assert!(
            format!("{err:#}").contains("the preserved mint at session-token.static.json remains"),
            "the partial state is owned in the error: {err:#}"
        );
        assert!(
            !dir.join("session-token.json").exists(),
            "the sidecar clear itself succeeded"
        );
        assert_eq!(
            std::fs::read_link(&live).expect("live survives as a symlink"),
            dir.join("credentials.json"),
            "the relink landed BEFORE the backup removal failed — no dangling live slot"
        );
    }

    /// The widened nothing-to-clear gate: a set flag with NO files is exactly
    /// the state where an early "nothing to clear" would leave the daemon to
    /// re-create what the operator was told is gone.
    #[test]
    fn a_set_flag_with_no_files_is_still_something_to_clear() {
        let _home = HomeSandbox::new();
        cleared_profile("cl-flag", true, true);
        cmd_static_token_clear("cl-flag", true).expect("the disarm succeeds");
        let p = crate::profile::load_profile(&crate::profile::ProfileName::from("cl-flag"))
            .expect("reload");
        assert!(!p.rolling_token, "the clear turned re-stamping off");
    }

    /// The other-login guard covers the backup slot: a preserved mint is
    /// restorable by the bare verb, so destroying it when it is the profile's
    /// only credential strips the profile the same way removing the sidecar
    /// would.
    #[test]
    fn the_backup_slot_counts_as_the_last_credential() {
        let _home = HomeSandbox::new();
        cleared_profile("cl-last", false, false);
        let dir = crate::profile::profile_dir(&crate::profile::ProfileName::from("cl-last"))
            .expect("dir");
        std::fs::create_dir_all(&dir).expect("mkdir");
        // A live mint in the backup slot and nothing else: the one credential.
        crate::claude::write_session_token(
            &crate::profile::ProfileName::from("cl-last"),
            "sk-ant-oat01-last-credential-mint",
            crate::usage::now_ms() as i64,
        )
        .expect("mint");
        std::fs::rename(
            dir.join("session-token.json"),
            dir.join("session-token.static.json"),
        )
        .expect("move into the backup slot");

        let err = cmd_static_token_clear("cl-last", true)
            .expect_err("clearing the only credential is refused");
        assert!(
            format!("{err:#}").contains("stores no other login"),
            "{err:#}"
        );
        assert!(
            dir.join("session-token.static.json").exists(),
            "a refused clear removes nothing"
        );
    }

    /// With all three pieces absent the clear is a quiet no-op success, not an
    /// error — the requested end state already holds. The early return is
    /// pinned by a side-effect the fall-through path cannot avoid: the full
    /// path acquires the rotation guard, which materializes this profile's
    /// lock file, so its absence is what proves the no-op branch ran rather
    /// than a false "cleared" printing through the whole body. The path is
    /// asked for rather than spelled — the lock lives outside the profile
    /// directory, and a hand-built profile-dir path would assert the absence
    /// of something that is never there whichever branch ran.
    #[test]
    fn nothing_to_clear_is_a_noop_success() {
        let _home = HomeSandbox::new();
        cleared_profile("cl-none", false, true);
        cmd_static_token_clear("cl-none", true).expect("nothing to clear is success");
        assert!(
            !crate::runtime::rotation_lock_path(&crate::profile::ProfileName::from("cl-none"))
                .expect("rotation lock path")
                .exists(),
            "the no-op branch returns before the rotation guard — a lock file \
             here means the full clear body ran against nothing"
        );
    }

    /// A mis-filled sidecar is EVIDENCE — the anomaly the split exists to
    /// detect, and one the operator did not name (the prompt says "the
    /// long-lived token"; a rotating pair is precisely not that). The clear
    /// quarantines it before removal, like every other path that disposes of
    /// one.
    #[test]
    fn clear_quarantines_a_misfilled_sidecar_instead_of_plain_deleting_it() {
        let _home = HomeSandbox::new();
        cleared_profile("cl-mf", false, true);
        let dir =
            crate::profile::profile_dir(&crate::profile::ProfileName::from("cl-mf")).expect("dir");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            dir.join("session-token.json"),
            serde_json::to_vec(&crate::profile::ClaudeCredentials {
                claude_ai_oauth: Some(crate::profile::OAuthToken {
                    access_token: "at-misfill".to_string(),
                    refresh_token: Some("rt-misfill".to_string()),
                    expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
                    scopes: None,
                    subscription_type: None,
                    ..crate::profile::OAuthToken::default_extra()
                }),
            })
            .expect("ser"),
        )
        .expect("write misfill");

        cmd_static_token_clear("cl-mf", true).expect("the clear succeeds");

        assert!(!dir.join("session-token.json").exists(), "sidecar removed");
        let quarantined: Vec<_> = std::fs::read_dir(dir.join("quarantine"))
            .expect("quarantine dir exists")
            .collect();
        assert_eq!(
            quarantined.len(),
            1,
            "the rotating pair is moved aside as evidence, never plain-deleted"
        );
    }
}

/// The CLI delete refuses while a rotation holds the profile's lock, driven
/// through the real grammar so the guard is taken for the name `cmd_delete`
/// RESOLVED rather than the raw argument.
///
/// Pinned at this surface because nothing else can: `cmd_delete` holds no
/// ranked lock, so no `debug_assert` watches its ordering, and a guard taken
/// for the wrong profile leaves every other test in the tree green.
#[test]
fn cli_delete_refuses_while_a_rotation_holds_the_lock() {
    let _home = crate::testutil::HomeSandbox::new();

    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    crate::actions::create_blank_profile(
        &mut config,
        "cli-held".to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");

    // Another process mid-rotation: a locked handle on a separate fd.
    let _holder = crate::testutil::hold_rotation_lock("cli-held");

    // Spelled in a case `canonical_name` has to fold, so the argument and the
    // resolved name DIFFER: guarding the raw argument locks a path nothing
    // holds, and this is the only fixture shape that can tell the two apart.
    // `--yes` only skips the confirm prompt; it is not a rotation override.
    let outcome = dispatch(
        Cli::try_parse_from(["clauth", "delete", "CLI-HELD", "--yes"]).expect("delete must parse"),
    );

    // Untouched state first: a guard taken for the wrong profile deletes the
    // account, and asserting the error first would abort before these run.
    assert!(
        crate::profile::profile_dir(&crate::profile::ProfileName::from("cli-held"))
            .expect("profile dir")
            .exists(),
        "a refused delete leaves the profile directory on disk"
    );
    assert!(
        load_config()
            .expect("reload state")
            .find(&crate::profile::ProfileName::from("cli-held"))
            .is_some(),
        "a refused delete leaves the profile record in the persisted state"
    );
    assert_eq!(
        outcome
            .expect_err("an in-flight rotation must block the CLI delete")
            .to_string(),
        "'cli-held' has a token rotation in progress, retry in a moment"
    );
}

/// The not-found listing names BOTH rosters — `switch` and `delete` accept
/// codex names, so a list hiding them turns a typo'd codex name into "no such
/// thing" — with the codex half labeled so nothing reads as a claude profile.
#[test]
fn the_not_found_listing_names_both_rosters() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx1"]);
    let config = crate::profile::AppConfig {
        state: crate::profile::AppState {
            profiles: vec!["cl1".into()],
            ..Default::default()
        },
        profiles: vec![crate::testutil::blank_profile(
            &crate::profile::ProfileName::from("cl1"),
        )],
    };

    let msg = unknown_profile_error(&config, "ghost").to_string();
    assert!(msg.contains("profile 'ghost' not found"), "{msg}");
    assert!(msg.contains("cl1"), "claude roster listed: {msg}");
    assert!(
        msg.contains("codex: cx1"),
        "codex roster listed, labeled: {msg}"
    );

    // An empty claude roster leaves no dangling separator.
    let empty = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: vec![],
    };
    let msg = unknown_profile_error(&empty, "ghost").to_string();
    assert!(msg.contains("available: codex: cx1"), "{msg}");
}

/// `--with-fallback` refuses ON a codex profile by name, before any spawn:
/// codex reads `auth.json` once at start, so a chain lands at the NEXT start
/// rather than mid-session, and silently not doing what the flag promises is
/// the worse answer. (`--rescue`/`--no-rescue` were the other half until
/// upstream retired them; an isolated session keeps its transcripts now.)
#[test]
fn codex_start_refuses_with_fallback_by_name() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);

    let err = cmd_start(
        &crate::cli::StartTarget::Named("cx".to_owned()),
        &[],
        Isolation::Shared,
        true,
        false,
    )
    .expect_err("--with-fallback refuses on codex");
    assert!(err.to_string().contains("--with-fallback"), "{err}");
    assert!(err.to_string().contains("NEXT start"), "{err}");
}

/// `cmd_delete_codex` takes the rotation guard exactly where `cmd_delete`
/// does — after the confirm gate, before the delete — so a codex name typed at
/// the CLI under an in-flight rotation refuses with the same words and touches
/// nothing. Spelled in a case `canonical_name` folds, like the claude twin.
#[test]
fn cli_codex_delete_refuses_while_a_rotation_holds_the_lock() {
    let _home = crate::testutil::HomeSandbox::new();
    let clauth = crate::profile::clauth_dir().expect("clauth dir");
    crate::profile::mkdir_700(&clauth).expect("mkdir .clauth");
    std::fs::write(
        clauth.join("codex-profiles.toml"),
        "active_profile = \"cx-held\"\nprofiles = [\"cx-held\"]\n",
    )
    .expect("write codex state");
    crate::testutil::write_codex_store("cx-held", "{}");

    let _holder = crate::testutil::hold_rotation_lock("cx-held");

    let outcome = dispatch(
        Cli::try_parse_from(["clauth", "delete", "CX-HELD", "--yes"]).expect("delete must parse"),
    );

    assert!(
        crate::profile::profile_dir(&crate::profile::ProfileName::from("cx-held"))
            .expect("profile dir")
            .join("auth.json")
            .exists(),
        "a refused delete leaves the store on disk"
    );
    let state = crate::codex_profiles::CodexState::load().expect("reload codex state");
    assert!(
        state.holds("cx-held"),
        "a refused delete leaves the roster entry"
    );
    assert_eq!(state.active_profile().map(|n| n.as_str()), Some("cx-held"));
    assert_eq!(
        outcome
            .expect_err("an in-flight rotation must block the CLI codex delete")
            .to_string(),
        "'cx-held' has a token rotation in progress, retry in a moment"
    );
}

/// The CLI codex delete under a live session appends its `--force` tail only to
/// the typed live-session refusal, pinned by equality (N9).
#[test]
fn cli_codex_delete_live_session_names_only_the_force_tail() {
    let home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    crate::testutil::write_codex_store("cx", "{}");
    let _live = crate::testutil::arm_live_session(home.home(), "cx");

    let outcome = dispatch(
        Cli::try_parse_from(["clauth", "delete", "cx", "--yes"]).expect("delete must parse"),
    );
    assert_eq!(
        outcome
            .expect_err("a live session refuses the codex delete")
            .to_string(),
        "'cx' has a live session, pass --force to remove it anyway"
    );
}

/// What `exit_code` prints on the refusal (`Error: {e:?}`) is the one tail
/// sentence: the tail-bearing message and its cause never both print (M5).
#[test]
fn cli_codex_delete_live_session_prints_one_line_under_debug() {
    let home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    crate::testutil::write_codex_store("cx", "{}");
    let _live = crate::testutil::arm_live_session(home.home(), "cx");

    let err = dispatch(
        Cli::try_parse_from(["clauth", "delete", "cx", "--yes"]).expect("delete must parse"),
    )
    .expect_err("refused");
    assert_eq!(
        format!("{err:?}"),
        "'cx' has a live session, pass --force to remove it anyway",
        "the printed error repeats the refusal under Caused by"
    );
}

/// The `--force` tail rides the TYPED live-session refusal alone: a delete that
/// fails for another reason (a state-flock timeout) under a live session gets
/// no tail naming a flag that cannot fix it (N9).
#[test]
fn cli_codex_delete_lock_failure_under_a_live_session_gets_no_force_tail() {
    let home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    crate::testutil::write_codex_store("cx", "{}");
    let _live = crate::testutil::arm_live_session(home.home(), "cx");
    let dir = crate::profile::clauth_dir().expect("clauth dir");
    let holder = crate::profile::open_state_file(&dir.join(crate::lock::LOCK_FILENAME))
        .expect("open holder handle");
    holder.lock().expect("hold the flock");
    crate::lock::set_state_lock_timeout_override(Some(std::time::Duration::from_millis(100)));

    let outcome = dispatch(
        Cli::try_parse_from(["clauth", "delete", "cx", "--yes"]).expect("delete must parse"),
    );
    crate::lock::set_state_lock_timeout_override(None);
    let err = outcome
        .expect_err("the state-flock timeout fails the delete")
        .to_string();
    assert!(
        err.contains("state lock"),
        "the lock error reached the CLI: {err}"
    );
    assert!(
        !err.contains("pass --force"),
        "a lock error got the --force tail: {err}"
    );
}

/// A quarantined codex profile refuses `clauth start` by name — `--explain`
/// included, the way the claude arm runs `admit` there — naming the fix,
/// before any spawn. The explain leg runs first: it is the one that can red by
/// assertion if the refusal moves or goes (it prints the pick and returns
/// `Ok`), where the real leg would run on into `start::run_codex` and spawn
/// the operator's `codex`, whose exit takes the whole test binary down.
#[test]
fn codex_start_refuses_a_quarantined_chain_by_name() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    crate::testutil::write_codex_store(
        "cx",
        &crate::testutil::codex_auth_body(&crate::testutil::jwt_with_exp(1_700_000_060), "rt.a"),
    );
    let expired = |_t: &str| -> Result<
        crate::codex_auth::CodexTokenResponse,
        crate::codex_auth::CodexRefreshError,
    > { Err(crate::codex_auth::CodexRefreshError::Dead("expired")) };
    assert_eq!(
        crate::codex_auth::standby_pass(
            "cx",
            1_700_000_000_000,
            "2026-08-13T00:00:00Z".into(),
            &expired,
            &crate::testutil::fresh_activity(),
            &std::sync::atomic::AtomicBool::new(false)
        ),
        crate::codex_auth::StandbyOutcome::Failed
    );

    for explain_only in [true, false] {
        let err = cmd_start(
            &crate::cli::StartTarget::Named("CX".to_owned()),
            &[],
            Isolation::Shared,
            false,
            explain_only,
        )
        .expect_err("a dead chain refuses the start");
        assert_eq!(
            err.to_string(),
            "'cx': codex chain is broken (expired since 2026-08-13T00:00:00Z), \
             run `clauth login cx --codex --browser`",
            "explain_only = {explain_only}"
        );
    }
}

// ── login paste door: the piped reader and the raw-mode key loop ─────────────

/// The piped-stdin reader behind the paste door: a driver writes one line and
/// may close stdin without a newline; an EOF or a blank line is `Ok(None)`
/// (the browser door keeps waiting), and nothing longer than the cap is held.
#[test]
fn read_manual_code_from_accepts_one_bounded_line() {
    use std::io::Cursor;
    let ok = |s: &str| super::read_manual_code_from(Cursor::new(s.as_bytes().to_vec()));
    let line = |s: &str| ok(s).expect("must read").map(|l| l.trim().to_string());
    assert_eq!(line("abc#st\n").as_deref(), Some("abc#st"));
    assert_eq!(
        line("abc#st").as_deref(),
        Some("abc#st"),
        "a line ended by EOF passes"
    );
    assert_eq!(
        line("abc#st\nsecond line\n").as_deref(),
        Some("abc#st"),
        "only the first line is the code"
    );
    assert!(ok("").expect("immediate eof").is_none(), "EOF is Ok(None)");
    assert!(
        ok("   \n").expect("blank line").is_none(),
        "a blank line is Ok(None)"
    );
    // The cap is judged on the code, not the line: exactly the cap passes
    // with a `\n`, a CRLF, or EOF behind it, and one byte more is refused
    // however the line ends.
    let exact = "a".repeat(crate::oauth_login::MANUAL_CODE_MAX);
    for tail in ["\n", "\r\n", ""] {
        let got = ok(&format!("{exact}{tail}")).unwrap_or_else(|e| panic!("{tail:?}: {e}"));
        assert_eq!(
            got.as_deref().map(|s| s.trim_end_matches(['\r', '\n'])),
            Some(exact.as_str()),
            "{tail:?}"
        );
    }
    let long = "a".repeat(crate::oauth_login::MANUAL_CODE_MAX + 1);
    for tail in ["\n", "\r\n", ""] {
        let err = ok(&format!("{long}{tail}")).expect_err("one over the cap");
        assert_eq!(
            err.to_string(),
            crate::oauth_login::ManualCodeError::TooLong.message(),
            "{tail:?}: the canned message, never the input"
        );
        assert!(!err.to_string().contains("aaaa"), "never echoes the input");
    }
}

/// The raw-mode paste loop's pure step: which keystrokes edit, submit, or
/// cancel, and that a non-`Press` event (Windows delivers release events too)
/// changes nothing.
#[test]
fn feed_paste_key_decides_append_cap_backspace_submit_and_cancel() {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

    let mut buf = String::new();
    assert!(matches!(
        super::feed_paste_key(&mut buf, crate::testutil::key(KeyCode::Char('a'))),
        super::PasteKey::Continue
    ));
    assert_eq!(buf, "a");
    super::feed_paste_key(&mut buf, crate::testutil::key(KeyCode::Char('#')));
    assert_eq!(buf, "a#");
    assert!(matches!(
        super::feed_paste_key(&mut buf, crate::testutil::key(KeyCode::Backspace)),
        super::PasteKey::Continue
    ));
    assert_eq!(buf, "a");
    assert!(matches!(
        super::feed_paste_key(&mut buf, crate::testutil::key(KeyCode::Enter)),
        super::PasteKey::Submit
    ));
    assert!(matches!(
        super::feed_paste_key(&mut buf, crate::testutil::key(KeyCode::Esc)),
        super::PasteKey::Cancel
    ));
    assert!(matches!(
        super::feed_paste_key(
            &mut buf,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)
        ),
        super::PasteKey::Cancel
    ));
    // A non-Press event is a no-op.
    let before = buf.clone();
    assert!(matches!(
        super::feed_paste_key(
            &mut buf,
            KeyEvent::new_with_kind(
                KeyCode::Char('x'),
                KeyModifiers::NONE,
                KeyEventKind::Release
            )
        ),
        super::PasteKey::Continue
    ));
    assert_eq!(buf, before, "a Release must not edit the buffer");
    // A Char at the cap is dropped, never echoed: the buffer stays at the cap.
    let mut full = "a".repeat(crate::oauth_login::MANUAL_CODE_MAX);
    assert!(matches!(
        super::feed_paste_key(&mut full, crate::testutil::key(KeyCode::Char('b'))),
        super::PasteKey::Continue
    ));
    assert_eq!(
        full.len(),
        crate::oauth_login::MANUAL_CODE_MAX,
        "cap is exact"
    );
    super::feed_paste_key(&mut full, crate::testutil::key(KeyCode::Backspace));
    assert_eq!(full.len(), crate::oauth_login::MANUAL_CODE_MAX - 1);
}

/// The paste loop's other exit, decided between keystrokes off the progress
/// channel: a landed door ends the prompt, and so does a worker that returned
/// with none (the channel disconnects), or the prompt would outlive the login
/// and its error would print as `login canceled`. A verify bump cannot arrive
/// before the door it follows, and an empty channel keeps the prompt.
#[test]
fn the_paste_prompt_ends_on_a_landed_door_or_a_finished_worker() {
    use crate::oauth_login::{LoginMethod, LoginProgress};
    use std::sync::mpsc::TryRecvError;
    for door in [LoginMethod::Browser, LoginMethod::Manual] {
        assert!(
            super::worker_done(Ok(LoginProgress::ExchangingCode(door))),
            "{door:?}: a landed door ends the prompt"
        );
    }
    assert!(
        super::worker_done(Err(TryRecvError::Disconnected)),
        "a worker that gave up ends the prompt"
    );
    assert!(
        !super::worker_done(Ok(LoginProgress::Verifying)),
        "a verify bump keeps it"
    );
    assert!(
        !super::worker_done(Err(TryRecvError::Empty)),
        "an empty channel keeps it"
    );
}

/// `--manual` is gone: an argv naming it is now an unknown-flag refusal, like
/// any other flag that never existed.
#[test]
fn login_rejects_the_removed_manual_flag() {
    assert_eq!(
        parse_exit_code(&["login", "acme", "--manual"]),
        2,
        "a removed flag must be a usage error, not silently ignored"
    );
}

// ── cmd_start's --auto / --explain wiring ──────────────────────────────────

fn cmd_start_usage() -> crate::usage::UsageInfo {
    crate::usage::UsageInfo {
        five_hour: Some(crate::usage::UsageWindow {
            utilization: 5.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        seven_day: Some(crate::usage::UsageWindow {
            utilization: 10.0,
            resets_at: Some(crate::usage::epoch_secs_to_iso(
                crate::usage::now_epoch_secs() + 3600,
            )),
        }),
        fetched_at: Some(crate::usage::now_ms() - 240_000),
        ..Default::default()
    }
}

#[test]
fn cmd_start_explain_launches_nothing() {
    let _sb = crate::testutil::HomeSandbox::new();
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec!["a".into(), "b".into()],
        fallback_chain: vec!["a".into(), "b".into()],
        ..crate::profile::AppState::default()
    })
    .unwrap();
    for name in ["a", "b"] {
        let mut p = crate::testutil::blank_profile(&crate::profile::ProfileName::from(name));
        p.credentials = Some(crate::testutil::oauth_pair(name));
        crate::profile::save_profile(&p).unwrap();
    }
    for name in ["a", "b"] {
        crate::profile_cache::write_profile_cache(
            &crate::profile::ProfileName::from(name),
            crate::profile_cache::USAGE_CACHE_FILE,
            &cmd_start_usage(),
        );
    }

    cmd_start(
        &crate::cli::StartTarget::Auto,
        &[],
        Isolation::Shared,
        false,
        true,
    )
    .unwrap();

    let a_runtime = crate::profile::profile_dir(&crate::profile::ProfileName::from("a"))
        .unwrap()
        .join("runtime");
    let b_runtime = crate::profile::profile_dir(&crate::profile::ProfileName::from("b"))
        .unwrap()
        .join("runtime");
    assert!(
        !a_runtime.exists(),
        "explain must not materialize a runtime for a"
    );
    assert!(
        !b_runtime.exists(),
        "explain must not materialize a runtime for b"
    );
}

#[test]
fn cmd_start_auto_refuses_an_empty_chain() {
    let _sb = crate::testutil::HomeSandbox::new();
    let err = cmd_start(
        &crate::cli::StartTarget::Auto,
        &[],
        Isolation::Shared,
        false,
        false,
    )
    .expect_err("an empty fallback chain must refuse --auto");
    assert_eq!(
        err.to_string(),
        "--auto picks from the fallback chain and it is empty; add accounts on the fallback tab of the `clauth` TUI, or name one"
    );
}

#[test]
fn cmd_start_explain_auto_runs_the_with_fallback_refusals() {
    let _sb = crate::testutil::HomeSandbox::new();
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec!["a".into()],
        fallback_chain: vec!["a".into()],
        ..crate::profile::AppState::default()
    })
    .unwrap();
    let mut p = crate::testutil::blank_profile(&crate::profile::ProfileName::from("a"));
    p.credentials = Some(crate::testutil::oauth_pair("a"));
    crate::profile::save_profile(&p).unwrap();
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from("a"),
        crate::profile_cache::USAGE_CACHE_FILE,
        &cmd_start_usage(),
    );

    let err = cmd_start(
        &crate::cli::StartTarget::Auto,
        &[],
        Isolation::Shared,
        true,
        true,
    )
    .expect_err("--with-fallback under --auto --explain must run the chain refusals");
    assert_eq!(
        err.to_string(),
        "'a': --with-fallback needs a second account in the fallback chain to move to; add one on the fallback tab of the `clauth` TUI, or start without it"
    );
}

fn seed_blank_profile(config: &mut crate::profile::AppConfig, name: &str) {
    crate::actions::create_blank_profile(
        config,
        name.to_string(),
        None,
        None,
        Default::default(),
        None,
    )
    .expect("create profile");
}

/// `--explain` runs the same background refusals a real launch runs: an
/// `--isolated` launch with `--bg`, and a copy host with `--bg`, both print the
/// refusal rather than the pick line.
#[test]
fn cmd_start_explain_runs_the_isolated_background_refusal() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    seed_blank_profile(&mut config, "wired");

    let err = cmd_start(
        &crate::cli::StartTarget::Named("wired".to_owned()),
        &["--bg".to_owned()],
        crate::runtime::Isolation::Isolated,
        false,
        true,
    )
    .expect_err("explain must refuse --bg on --isolated");
    assert_eq!(
        err.to_string(),
        "'wired': --bg cannot be combined with --isolated, since background \
         sessions run in the account's shared background tree"
    );
}

#[test]
fn cmd_start_explain_refuses_a_background_start_on_a_copy_host() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    seed_blank_profile(&mut config, "wired");
    let _fake_mode = crate::runtime::ForcedFakeLinkMode::new();

    let err = cmd_start(
        &crate::cli::StartTarget::Named("wired".to_owned()),
        &["--bg".to_owned()],
        crate::runtime::Isolation::Shared,
        false,
        true,
    )
    .expect_err("explain must refuse --bg on a copy host");
    assert_eq!(
        err.to_string(),
        "'wired': --bg cannot run on this host, since it copies runtime trees \
         instead of linking them and a background session would outlive the \
         credentials clauth rotates (on Windows, turn on Developer Mode)"
    );
}

// ── `--auto` judges each member for the models ITS session will run ─────────
//
// A runtime's `settings.json` takes `model` from the member's own `[models]
// default` and drops the global one when the member has none (the overlay in
// `claude::build_claude_settings_json`; measured 2026-10-18: global `"opus"`,
// cld's runtime copies `null`). The demand a start judges a member by follows
// the same overlay, and reads a process-env model only where the session
// keeps it (`runtime::scrub_profile_env` drops `CLAUDE_CODE_SUBAGENT_MODEL`).

/// One chain member: its `[models] default`, its `[env]`, and the per-model
/// week it has spent (99% against the default 98 scoped line).
struct StartMember {
    name: &'static str,
    default: Option<&'static str>,
    env: &'static [(&'static str, &'static str)],
    spent: &'static str,
}

/// The chain in order, each member's other windows clear, under a global
/// `settings.json` holding `global`.
fn seed_start_members(global: serde_json::Value, members: &[StartMember]) {
    let names: Vec<crate::profile::ProfileName> = members.iter().map(|m| m.name.into()).collect();
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: names.clone(),
        fallback_chain: names,
        ..crate::profile::AppState::default()
    })
    .unwrap();
    for m in members {
        let name = crate::profile::ProfileName::from(m.name);
        let mut profile = crate::testutil::blank_profile(&name);
        profile.credentials = Some(crate::testutil::oauth_pair(m.name));
        profile.models.default = m.default.map(str::to_owned);
        for (k, v) in m.env {
            profile.env.insert((*k).to_owned(), (*v).to_owned());
        }
        crate::profile::save_profile(&profile).unwrap();
        let mut usage = cmd_start_usage();
        usage.weekly_scoped = vec![crate::usage::ScopedWindow {
            label: m.spent.to_string(),
            window: crate::usage::UsageWindow {
                utilization: 99.0,
                resets_at: Some(crate::usage::epoch_secs_to_iso(
                    crate::usage::now_epoch_secs() + 3600,
                )),
            },
        }];
        crate::profile_cache::write_profile_cache(
            &name,
            crate::profile_cache::USAGE_CACHE_FILE,
            &usage,
        );
    }
    let claude = crate::profile::claude_dir().unwrap();
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join("settings.json"),
        serde_json::to_vec(&global).unwrap(),
    )
    .unwrap();
}

/// One chain member `a` on `[models] default`, its Fable week spent, under a
/// global `settings.json` naming `global_model`.
fn seed_fable_spent_member(member_default: Option<&'static str>, global_model: &str) {
    seed_start_members(
        serde_json::json!({ "model": global_model }),
        &[StartMember {
            name: "a",
            default: member_default,
            env: &[],
            spent: "7d fable",
        }],
    );
}

/// Have clauth's own live apply write the global `model` in
/// `~/.claude/settings.json`, as a switch onto an account with that
/// `[models] default` does: only a value clauth wrote leaves a member's
/// runtime when the member has no `default`, and a hand-set one counts.
fn clauth_wrote_the_global_model(model: &str) {
    let mut writer = crate::profile::Profile::new("writer".to_string(), None, None);
    writer.models.default = Some(model.to_owned());
    crate::claude::apply_profile_to_claude_settings(&writer, &[]).unwrap();
}

/// The developer's shell may export either model variable; every `--auto`
/// demand test pins both unset unless it sets one itself.
fn no_model_env(home: &crate::testutil::HomeSandbox) -> crate::testutil::EnvPin<'_> {
    crate::testutil::EnvPin::new(
        home,
        &[
            ("ANTHROPIC_MODEL", None),
            ("CLAUDE_CODE_SUBAGENT_MODEL", None),
        ],
    )
}

fn cmd_start_auto(isolation: Isolation) -> anyhow::Result<()> {
    cmd_start(&crate::cli::StartTarget::Auto, &[], isolation, false, true)
}

#[test]
fn cmd_start_auto_judges_a_member_by_its_own_default_model_over_the_global_one() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_fable_spent_member(Some("fable"), "opus");

    let err = cmd_start_auto(Isolation::Shared)
        .expect_err("the member's session runs fable, and its fable week is spent");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for fable\n  a  7d fable 99%, other models ok   usage 4m ago"
    );
}

#[test]
fn cmd_start_auto_takes_a_member_whose_own_default_skips_the_spent_family() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_fable_spent_member(Some("opus"), "fable");

    cmd_start_auto(Isolation::Shared).expect("the member's session runs opus, which has headroom");
}

/// A chain whose every name resolves to no profile (a hand edit) has no
/// member to judge for headroom: the refusal names the missing names, in
/// chain order, and prints no explain rows.
#[test]
fn cmd_start_auto_names_a_chain_whose_every_member_is_missing() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    let kept = crate::profile::ProfileName::from("kept");
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec![kept.clone()],
        fallback_chain: vec![
            crate::profile::ProfileName::from("alice"),
            crate::profile::ProfileName::from("bob"),
        ],
        ..crate::profile::AppState::default()
    })
    .unwrap();
    let mut profile = crate::testutil::blank_profile(&kept);
    profile.credentials = Some(crate::testutil::oauth_pair("kept"));
    crate::profile::save_profile(&profile).unwrap();

    let err = cmd_start_auto(Isolation::Shared)
        .expect_err("no chain name resolves, so nothing can start");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member that exists (alice, bob)"
    );
}

/// A chain holding a dangling name beside a real member still walks the real
/// one: the dangling name is skipped, never a reason to refuse the start.
#[test]
fn cmd_start_auto_walks_the_real_member_of_a_partly_dangling_chain() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    let kept = crate::profile::ProfileName::from("kept");
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec![kept.clone()],
        fallback_chain: vec![crate::profile::ProfileName::from("alice"), kept.clone()],
        ..crate::profile::AppState::default()
    })
    .unwrap();
    let mut profile = crate::testutil::blank_profile(&kept);
    profile.credentials = Some(crate::testutil::oauth_pair("kept"));
    crate::profile::save_profile(&profile).unwrap();

    cmd_start_auto(Isolation::Shared).expect("`kept` resolves, so the walk judges it");
}

// ── `--auto` and the usage-credit cap ───────────────────────────────────────
//
// Claude Code refuses a credit-billed model (Fable, plus every family its
// cached `tengu_calm_seal` flag lists) once the account's usage-credit cap is
// spent, whatever its windows say; every other model still runs there.

/// One chain member `a` on `[models] default`, every window clear, its
/// usage-credit spend past its limit (`billing_on` names whether the spend
/// block is enabled), its credit gate `check_credit_cap`.
fn seed_credit_spend_member(
    member_default: Option<&'static str>,
    check_credit_cap: bool,
    billing_on: bool,
) {
    let name = crate::profile::ProfileName::from("a");
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec![name.clone()],
        fallback_chain: vec![name.clone()],
        ..crate::profile::AppState::default()
    })
    .unwrap();
    let mut profile = crate::testutil::blank_profile(&name);
    profile.credentials = Some(crate::testutil::oauth_pair("a"));
    profile.models.default = member_default.map(str::to_owned);
    profile.check_credit_cap = check_credit_cap;
    crate::profile::save_profile(&profile).unwrap();
    let mut usage = cmd_start_usage();
    usage.spend = Some(crate::usage::SpendInfo {
        enabled: billing_on,
        used: Some(50.0),
        limit: Some(50.0),
        percent: Some(100.0),
        currency: Some("USD".to_owned()),
    });
    assert_eq!(
        usage.credit_capped(),
        billing_on,
        "fixture control: the cap reads capped only while billing is on"
    );
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &usage,
    );
}

#[test]
fn cmd_start_auto_refuses_a_credit_capped_member_whose_session_runs_fable() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("fable"), true, true);

    let err = cmd_start_auto(Isolation::Shared)
        .expect_err("Claude Code refuses fable on an account whose credit cap is spent");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for fable\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// The demand decides by its own families whatever the gate says: a known
/// credit-billed demand is refused with the gate off too.
#[test]
fn cmd_start_auto_refuses_a_known_credit_billed_demand_with_the_gate_off() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("fable"), false, true);

    let err = cmd_start_auto(Isolation::Shared)
        .expect_err("a fable session fails on a spent cap whatever the chain gate says");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for fable\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

#[test]
fn cmd_start_auto_takes_a_credit_capped_member_whose_session_runs_opus() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), true, true);

    cmd_start_auto(Isolation::Shared)
        .expect("opus bills the subscription, so a spent credit cap does not stop it");
}

/// An agent launch naming no model is judged on its union side, and the union
/// family Claude Code bills against credits refuses first: fable is
/// credit-billed, so the capped member's credit rung fires on the demand's own
/// family and the row names it. The agent's own model never enters the judgment
/// (clauth reads no agent def), so this row is the credit cap, not an unknown
/// model.
#[test]
fn cmd_start_auto_refuses_an_agent_launch_whose_fallback_bills_a_spent_cap() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);

    let err = cmd_start_auto_with(&["--agent", "rev", "--fallback-model", "fable"])
        .expect_err("the launch's fable fallback bills a spent credit cap");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for fable\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// A billing-off account carrying a stale full limit is never capped: the
/// credit rung keys on `credit_capped()`, never a stale percent, so a fable
/// demand still runs there.
#[test]
fn cmd_start_auto_takes_a_billing_off_account_with_a_stale_full_limit() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("fable"), true, false);

    cmd_start_auto(Isolation::Shared)
        .expect("a billing-off account is never capped, whatever its stale limit says");
}

/// A family the cached `tengu_calm_seal` flag adds is credit-billed too: the
/// set comes from Claude Code's own flag, never a hardcoded list.
#[test]
fn cmd_start_auto_refuses_a_family_the_cached_flag_bills_against_credits() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("claude-mythos-1"), true, true);
    std::fs::write(
        sb.home().join(".claude.json"),
        serde_json::to_vec(
            &serde_json::json!({"cachedGrowthBookFeatures": {"tengu_calm_seal": ["Mythos"]}}),
        )
        .unwrap(),
    )
    .unwrap();

    let err =
        cmd_start_auto(Isolation::Shared).expect_err("the flag bills mythos against usage credits");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for mythos\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// No `[models] default`: the session runs Claude Code's own default, which
/// may bill credits, so a capped member is judged credit-billed whatever its
/// credit gate says.
#[test]
fn cmd_start_auto_refuses_a_credit_capped_member_with_no_known_model_while_its_gate_is_on() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(None, true, true);

    let err = cmd_start_auto(Isolation::Shared)
        .expect_err("an unknown model is judged credit-billed while the gate is on");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// The gate steers the chain walk only: a launch whose model clauth cannot
/// know still refuses a capped member with its gate off.
#[test]
fn cmd_start_auto_refuses_a_credit_capped_member_with_no_known_model_while_its_gate_is_off() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(None, false, true);

    let err = cmd_start_auto(Isolation::Shared)
        .expect_err("an unknown model is judged credit-billed whatever the gate says");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// An `--agent` launch naming no model runs whatever its def says, which
/// clauth never reads: a capped member refuses it with its gate off, even
/// beside an opus default and an opus def file.
#[test]
fn cmd_start_auto_refuses_an_agent_launch_naming_no_model() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);
    let agents = sb.home().join(".claude").join("agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(
        agents.join("rev.md"),
        "---\nname: rev\ndescription: test agent\nmodel: opus\n---\nYou review.\n",
    )
    .unwrap();

    let err = cmd_start_auto_with(&["--agent", "rev"]).expect_err("the agent's model is unknown");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// A named model decides an agent launch alone.
#[test]
fn cmd_start_auto_takes_an_agent_launch_naming_a_subscription_model() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("fable"), true, true);

    cmd_start_auto_with(&["--agent", "rev", "--model", "opus"])
        .expect("the launch names opus, which bills the subscription");
}

/// An unplaceable `--fallback-model` beside a placeable headline refuses a
/// capped member: the demand reads as unknown, so the
/// refusal names no family.
#[test]
fn cmd_start_auto_refuses_an_unplaceable_fallback_beside_a_known_model() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);

    let err = cmd_start_auto_with(&["--fallback-model", "glm-4.6"])
        .expect_err("glm-4.6 cannot be placed");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// The unplaceable model makes only the CREDIT judgment unknown: the scoped
/// rung keeps narrowing to the families the launch is known to run, so an
/// uncapped member whose fable week is spent still refuses a fable launch by
/// that week, naming fable.
#[test]
fn cmd_start_auto_an_unplaceable_fallback_leaves_the_scoped_rung_on_its_known_families() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_fable_spent_member(Some("fable"), "opus");

    let err = cmd_start_auto_with(&["--fallback-model", "glm-4.6"])
        .expect_err("the member's session runs fable, and its fable week is spent");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for fable\n  a  7d fable 99%, other models ok   usage 4m ago"
    );
}

/// A resumed session that was started as an agent runs that agent again
/// (measured on Claude Code 2.1.309: the transcript's `agent-setting` record),
/// so a `--resume` naming no model is an agent launch.
#[test]
fn cmd_start_auto_refuses_a_resumed_agent_session_naming_no_model() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);
    let ws = sb.home().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let transcript = sb.home().join(".claude/projects/-ws/sagent.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(
        &transcript,
        [
            serde_json::json!({"sessionId": "sagent", "cwd": ws, "message": {"role": "user", "content": "hi"}}).to_string(),
            serde_json::json!({"type": "agent-setting", "agentSetting": "pa", "sessionId": "sagent"}).to_string(),
        ]
        .join("\n"),
    )
    .unwrap();

    let err = cmd_start_auto_with(&["--resume", "sagent"])
        .expect_err("the resumed session runs agent pa, whose model is unknown");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// `--continue` names no transcript clauth can pin (Claude Code picks the cwd's
/// newest conversation, which clauth never mirrors), so a launch naming no model
/// fails closed as an agent launch naming no model: a capped member refuses with
/// the unknown-demand rung.
#[test]
fn cmd_start_auto_refuses_an_unresolvable_continue_naming_no_model() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);

    let err = cmd_start_auto_with(&["--continue"])
        .expect_err("an unresolvable --continue is an unknown demand");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// A transcript `<home>/.claude/projects/-ws/<id>.jsonl` recorded in the
/// workspace `<home>/ws` (created): one user line, `pad` filler user lines of
/// ~1 KiB each, then one `agent-setting` record per name in `agents`.
fn write_start_transcript(
    sb: &crate::testutil::HomeSandbox,
    id: &str,
    pad: usize,
    agents: &[&str],
) {
    let ws = sb.home().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let transcript = sb
        .home()
        .join(".claude/projects/-ws")
        .join(format!("{id}.jsonl"));
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    let mut lines = vec![
        serde_json::json!({"sessionId": id, "cwd": ws, "message": {"role": "user", "content": "hi"}})
            .to_string(),
    ];
    let filler = "f".repeat(1024);
    for _ in 0..pad {
        lines.push(
            serde_json::json!({"sessionId": id, "cwd": ws, "message": {"role": "user", "content": filler}})
                .to_string(),
        );
    }
    for agent in agents {
        lines.push(
            serde_json::json!({"type": "agent-setting", "agentSetting": agent, "sessionId": id})
                .to_string(),
        );
    }
    std::fs::write(&transcript, lines.join("\n")).unwrap();
}

/// Every resume form whose transcript clauth cannot pin by an exact id it
/// finds is an unknown demand when no model is named:
/// `--continue`/`-c` (Claude Code picks the newest conversation in the cwd),
/// a bare `--resume` (the picker, a following flag is no value), a session
/// name (`--resume`/`-r <name>`), an id clauth finds no transcript for, and
/// `--from-pr` with or without its value. The store's only session runs no
/// agent, so a walk that resolves any of them to it admits the opus member.
#[test]
fn cmd_start_auto_refuses_every_resume_it_cannot_pin_naming_no_model() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);
    write_start_transcript(&sb, "splain", 0, &[]);

    let forms: &[&[&str]] = &[
        &["--continue"],
        &["-c"],
        &["--resume"],
        &["--resume", "--verbose"],
        &["--resume", "probename"],
        &["-r", "probename"],
        &["--resume", "0b6c3c55-0000-4000-8000-000000000000"],
        &["--from-pr"],
        &["--from-pr", "12"],
    ];
    let mut wrong = Vec::new();
    for form in forms {
        match cmd_start_auto_with(form) {
            Ok(()) => wrong.push(format!("{form:?}: admitted")),
            Err(e)
                if e.to_string()
                    != "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago" =>
            {
                wrong.push(format!("{form:?}: {e}"));
            }
            Err(_) => {}
        }
    }
    assert!(wrong.is_empty(), "forms not refused as unknown: {wrong:#?}");
}

/// `-r <id>` is the short spelling of an exact-id resume: the transcript's
/// agent record makes it an agent launch.
#[test]
fn cmd_start_auto_refuses_a_short_flag_resume_of_an_agent_session() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);
    write_start_transcript(&sb, "sagent", 0, &["pa"]);

    let err = cmd_start_auto_with(&["-r", "sagent"])
        .expect_err("the resumed session runs agent pa, whose model is unknown");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// The agent record can sit anywhere in the transcript (measured on Claude
/// Code 2.1.309: a session that took its agent at a later resume wrote its only
/// record at byte 275,031), so an exact-id resume scans the whole transcript.
#[test]
fn cmd_start_auto_refuses_a_resume_whose_agent_record_sits_deep_in_the_transcript() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);
    write_start_transcript(&sb, "sdeep", 300, &["pa"]);

    let err = cmd_start_auto_with(&["--resume", "sdeep"])
        .expect_err("the resumed session runs agent pa, whose model is unknown");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// A named model decides a resume alone, whatever the transcript or the resume
/// form: a capped member with its gate off takes each one naming opus.
#[test]
fn cmd_start_auto_a_named_model_decides_every_resume() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("fable"), false, true);
    write_start_transcript(&sb, "sagent", 0, &["pa"]);

    let forms: &[&[&str]] = &[
        &["--resume", "sagent", "--model", "opus"],
        &["-r", "sagent", "--model", "opus"],
        &["--continue", "--model", "opus"],
        &["-c", "--model", "opus"],
        &["--resume", "--model", "opus"],
        &["--resume", "probename", "--model", "opus"],
        &["--from-pr", "--model", "opus"],
    ];
    let mut wrong = Vec::new();
    for form in forms {
        if let Err(e) = cmd_start_auto_with(form) {
            wrong.push(format!("{form:?}: {e}"));
        }
    }
    assert!(wrong.is_empty(), "named-model resumes refused: {wrong:#?}");
}

/// A resume value Claude Code never opens as a transcript is unpinnable
/// (measured on 2.1.309: each opens the interactive picker): a nested
/// subagent transcript's id (`agent-<hex>`, which CC answers no-match for), and
/// `-r=<id>`, whose value CC receives as `=<id>`. Neither may resolve to a
/// transcript clauth then reads as running no agent.
#[test]
fn cmd_start_auto_refuses_a_resume_value_claude_code_never_opens() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);
    write_start_transcript(&sb, "splain", 0, &[]);
    let nested = sb
        .home()
        .join(".claude/projects/-ws/splain/subagents/agent-abc123.jsonl");
    std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
    std::fs::write(
        &nested,
        serde_json::json!({"sessionId": "splain", "cwd": sb.home().join("ws"), "message": {"role": "user", "content": "hi"}})
            .to_string(),
    )
    .unwrap();

    let mut wrong = Vec::new();
    for form in [
        &["--resume", "agent-abc123"][..],
        &["-r", "agent-abc123"][..],
        &["-r=splain"][..],
    ] {
        match cmd_start_auto_with(form) {
            Ok(()) => wrong.push(format!("{form:?}: admitted")),
            Err(e)
                if e.to_string()
                    != "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago" =>
            {
                wrong.push(format!("{form:?}: {e}"));
            }
            Err(_) => {}
        }
    }
    assert!(wrong.is_empty(), "forms not refused as unknown: {wrong:#?}");
}

/// `--teleport [session]` resumes a session (Claude Code 2.1.309 `--help`)
/// clauth cannot pin: with no model named it is an unknown demand.
#[test]
fn cmd_start_auto_refuses_a_teleport_naming_no_model() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);
    write_start_transcript(&sb, "splain", 0, &[]);

    let mut wrong = Vec::new();
    for form in [
        &["--teleport"][..],
        &["--teleport", "splain"][..],
        &["--teleport=splain"][..],
    ] {
        match cmd_start_auto_with(form) {
            Ok(()) => wrong.push(format!("{form:?}: admitted")),
            Err(e)
                if e.to_string()
                    != "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago" =>
            {
                wrong.push(format!("{form:?}: {e}"));
            }
            Err(_) => {}
        }
    }
    assert!(wrong.is_empty(), "forms not refused as unknown: {wrong:#?}");
    cmd_start_auto_with(&["--teleport", "--model", "opus"])
        .expect("a named model decides a teleport alone");
}

/// `--cloud [description|session_id|url]` can attach to a cloud session clauth
/// cannot pin, so with no model named it is an unknown demand whatever its
/// value. `attach` and `respawn` reopen a background session and stay fresh
/// launches judged on the member's own model.
#[test]
fn cmd_start_auto_refuses_a_cloud_session_naming_no_model() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);

    let mut wrong = Vec::new();
    for form in [
        &["--cloud"][..],
        &["--cloud", "fix the build"][..],
        &["--cloud", "https://claude.ai/code/abc"][..],
        &["--cloud=abc"][..],
    ] {
        match cmd_start_auto_with(form) {
            Ok(()) => wrong.push(format!("{form:?}: admitted")),
            Err(e)
                if e.to_string()
                    != "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago" =>
            {
                wrong.push(format!("{form:?}: {e}"));
            }
            Err(_) => {}
        }
    }
    assert!(wrong.is_empty(), "forms not refused as unknown: {wrong:#?}");
    cmd_start_auto_with(&["--cloud", "abc", "--model", "opus"])
        .expect("a named model decides a cloud session alone");
    cmd_start_auto_with(&["attach", "3f2a"]).expect("attach is a fresh launch on opus");
    cmd_start_auto_with(&["respawn", "3f2a"]).expect("respawn is a fresh launch on opus");
}

/// A capped member whose week also reads past its soft line: the row an
/// unknown-headline launch shows does not depend on whether the launch also
/// carries a known fallback. `--agent rev` alone and `--agent rev
/// --fallback-model sonnet` render the same row.
#[test]
fn cmd_start_auto_an_unknown_headline_row_ignores_a_known_fallback() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("opus"), false, true);
    let name = crate::profile::ProfileName::from("a");
    let mut usage = cmd_start_usage();
    if let Some(week) = usage.seven_day.as_mut() {
        week.utilization = 99.5;
    }
    usage.spend = Some(crate::usage::SpendInfo {
        enabled: true,
        used: Some(50.0),
        limit: Some(50.0),
        percent: Some(100.0),
        currency: Some("USD".to_owned()),
    });
    crate::profile_cache::write_profile_cache(
        &name,
        crate::profile_cache::USAGE_CACHE_FILE,
        &usage,
    );

    let alone = cmd_start_auto_with(&["--agent", "rev"])
        .expect_err("a capped, week-spent member refuses")
        .to_string();
    assert_eq!(
        alone,
        "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago"
    );
    let with_fallback = cmd_start_auto_with(&["--agent", "rev", "--fallback-model", "sonnet"])
        .expect_err("a capped, week-spent member refuses")
        .to_string();
    assert_eq!(with_fallback, alone);
    let continued = cmd_start_auto_with(&["--continue", "--fallback-model", "sonnet"])
        .expect_err("a capped, week-spent member refuses")
        .to_string();
    assert_eq!(continued, alone);
}

/// An agent launch naming no model keeps its known union side on the SCOPED
/// rung: with the member's scoped gate off, its
/// spent fable week still refuses the launch's `--fallback-model fable`, naming
/// fable. Only the credit rung reads the agent's headline as unknown.
#[test]
fn cmd_start_auto_an_agent_launch_keeps_its_fallback_on_the_scoped_rung() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_fable_spent_member(Some("opus"), "opus");
    let name = crate::profile::ProfileName::from("a");
    let mut profile = crate::profile::load_profile(&name).unwrap();
    profile.check_scoped = false;
    crate::profile::save_profile(&profile).unwrap();

    let err = cmd_start_auto_with(&["--agent", "rev", "--fallback-model", "fable"])
        .expect_err("the launch's fable fallback meets a spent fable week");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for fable\n  a  7d fable 99%, other models ok   usage 4m ago"
    );
}

/// With the scoped gate on, an agent launch's unknown headline still meets the
/// blanket judgment: a spent opus week refuses the launch even though its known
/// side (a fable fallback) is clear, since the agent may run opus.
#[test]
fn cmd_start_auto_an_agent_launch_under_the_scoped_gate_meets_every_scoped_window() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_start_members(
        serde_json::json!({ "model": "opus" }),
        &[StartMember {
            name: "a",
            default: Some("opus"),
            env: &[],
            spent: "7d opus",
        }],
    );

    let err = cmd_start_auto_with(&["--agent", "rev", "--fallback-model", "fable"])
        .expect_err("the agent may run opus, whose week is spent");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  7d opus 99%, other models ok   usage 4m ago"
    );
}

fn cmd_start_auto_with(args: &[&str]) -> anyhow::Result<()> {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    cmd_start(
        &crate::cli::StartTarget::Auto,
        &args,
        Isolation::Shared,
        false,
        true,
    )
}

/// A `--model` passthrough replaces the member's `[models] default` as the
/// headline: Claude Code runs the flag over the settings `model`, so a fable
/// default never runs (cloudy, 2026-10-22).
#[test]
fn cmd_start_auto_takes_a_credit_capped_fable_default_member_when_the_launch_names_opus() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("fable"), true, true);

    cmd_start_auto_with(&["--model", "opus"])
        .expect("the launch runs opus, which bills the subscription");
}

/// A `[models]` alias remap is what the alias runs: `opus` remapped onto a
/// fable id demands fable.
#[test]
fn cmd_start_auto_follows_a_models_alias_remap() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(None, true, true);
    let name = crate::profile::ProfileName::from("a");
    let mut profile = crate::profile::load_profile(&name).unwrap();
    profile.models.opus = Some("claude-fable-5".to_owned());
    crate::profile::save_profile(&profile).unwrap();

    let err =
        cmd_start_auto_with(&["--model", "opus"]).expect_err("opus is remapped onto a fable id");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for fable\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// An account serving inference from its own endpoint + token never spends
/// its OAuth usage credits, so its spent cap blocks no launch.
#[test]
fn cmd_start_auto_takes_a_credit_capped_member_on_its_own_endpoint() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(Some("fable"), true, true);
    let name = crate::profile::ProfileName::from("a");
    let mut profile = crate::profile::load_profile(&name).unwrap();
    profile.env.insert(
        "ANTHROPIC_BASE_URL".to_owned(),
        "http://127.0.0.1:9".to_owned(),
    );
    profile
        .env
        .insert("ANTHROPIC_AUTH_TOKEN".to_owned(), "test-token".to_owned());
    crate::profile::save_profile(&profile).unwrap();
    let profile = crate::profile::load_profile(&name).unwrap();
    assert!(
        crate::claude::has_own_inference_endpoint(&profile),
        "fixture control: the account serves from its own endpoint"
    );

    cmd_start_auto(Isolation::Shared).expect("its own endpoint serves fable");
}

#[test]
fn cmd_start_auto_never_judges_a_member_by_a_global_model_its_session_drops() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_fable_spent_member(None, "opus");
    clauth_wrote_the_global_model("opus");

    // No `[models] default`: the runtime drops the global `model` clauth
    // wrote, the session
    // runs Claude Code's own default, and an unresolved demand keeps the blanket
    // per-model judgment (`check_scoped`, on by default).
    let err = cmd_start_auto(Isolation::Shared)
        .expect_err("an unknown model is judged against every per-model week");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  7d fable 99%, other models ok   usage 4m ago"
    );
}

/// A `default` entry with no member `[models] default` is judged like a
/// no-model-named launch, never like an unplaceable model id beside a known
/// family: the scoped rung keeps the blanket judgment, so a spent opus week
/// refuses the launch even though its named headline (haiku) is clear.
#[test]
fn cmd_start_auto_a_default_without_member_default_keeps_the_blanket_scoped_judgment() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_start_members(
        serde_json::json!({ "model": "opus" }),
        &[StartMember {
            name: "a",
            default: None,
            env: &[],
            spent: "7d opus",
        }],
    );

    let err = cmd_start_auto_with(&["--model", "haiku", "--fallback-model", "default"])
        .expect_err("the unknown default is judged against every per-model week");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  7d opus 99%, other models ok   usage 4m ago"
    );
}

/// A launch naming no model keeps its unknown-default demand when the fallback
/// list is non-empty: the scoped rung stays blanket, so a spent opus week
/// refuses the launch even though its fallback (haiku) is clear.
#[test]
fn cmd_start_auto_a_no_model_launch_with_a_fallback_keeps_the_blanket_scoped_judgment() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_start_members(
        serde_json::json!({ "model": "opus" }),
        &[StartMember {
            name: "a",
            default: None,
            env: &[],
            spent: "7d opus",
        }],
    );
    clauth_wrote_the_global_model("opus");

    let err = cmd_start_auto_with(&["--fallback-model", "haiku"])
        .expect_err("the unknown headline is judged against every per-model week");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  7d opus 99%, other models ok   usage 4m ago"
    );
}

/// A capped member refuses a no-model launch with a non-empty fallback list the
/// same way it refuses one with an empty list: the unknown headline may bill
/// credits whatever the fallback names.
#[test]
fn cmd_start_auto_a_no_model_launch_with_a_fallback_refuses_a_capped_member() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_credit_spend_member(None, true, true);

    let err = cmd_start_auto_with(&["--fallback-model", "haiku"])
        .expect_err("an unknown headline may bill usage credits");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  credit cap spent, other models ok   usage 4m ago"
    );
}

/// A demand clauth cannot resolve keeps the narrowed judgment of its known
/// families: with the member's scoped gate off, a spent week on the named
/// headline still refuses the launch, naming it; with the gate on, the blanket
/// judgment beside it names it too.
#[test]
fn cmd_start_auto_an_unresolved_default_keeps_its_known_headline_on_the_scoped_rung() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    seed_start_members(
        serde_json::json!({ "model": "opus" }),
        &[StartMember {
            name: "a",
            default: None,
            env: &[],
            spent: "7d sonnet",
        }],
    );
    clauth_wrote_the_global_model("opus");
    let name = crate::profile::ProfileName::from("a");
    let mut profile = crate::profile::load_profile(&name).unwrap();
    profile.check_scoped = false;
    crate::profile::save_profile(&profile).unwrap();

    let err = cmd_start_auto_with(&["--model", "sonnet", "--fallback-model", "default"])
        .expect_err("the launch runs sonnet, whose week is spent");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for sonnet\n  a  7d sonnet 99%, other models ok   usage 4m ago"
    );
    let err = cmd_start_auto_with(&["--fallback-model", "sonnet"])
        .expect_err("the launch may fall back to sonnet, whose week is spent");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for sonnet\n  a  7d sonnet 99%, other models ok   usage 4m ago"
    );
    profile.check_scoped = true;
    crate::profile::save_profile(&profile).unwrap();
    let err = cmd_start_auto_with(&["--model", "sonnet", "--fallback-model", "default"])
        .expect_err("the blanket judgment beside it still names the spent family");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for sonnet\n  a  7d sonnet 99%, other models ok   usage 4m ago"
    );
}

#[test]
fn cmd_start_auto_never_judges_a_member_by_a_subagent_model_the_session_scrubs() {
    let sb = crate::testutil::HomeSandbox::new();
    // The launching shell exports a subagent model; `start::run` removes it
    // from the child, so the session never runs it.
    let _env = crate::testutil::EnvPin::new(
        &sb,
        &[
            ("ANTHROPIC_MODEL", None),
            (
                "CLAUDE_CODE_SUBAGENT_MODEL",
                Some(std::ffi::OsStr::new("sonnet")),
            ),
        ],
    );
    seed_fable_spent_member(None, "opus");
    clauth_wrote_the_global_model("opus");

    let err = cmd_start_auto(Isolation::Shared)
        .expect_err("a scrubbed variable is no demand, so the blanket judgment holds");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  7d fable 99%, other models ok   usage 4m ago"
    );
}

#[test]
fn cmd_start_auto_judges_a_member_by_the_model_its_own_env_sets() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    // `[env] ANTHROPIC_MODEL` lands in the runtime `settings.json` `env`, and
    // Claude Code runs it.
    seed_start_members(
        serde_json::json!({ "model": "opus" }),
        &[StartMember {
            name: "a",
            default: None,
            env: &[("ANTHROPIC_MODEL", "claude-fable-5")],
            spent: "7d fable",
        }],
    );

    let err = cmd_start_auto(Isolation::Shared)
        .expect_err("the member's session runs fable, and its fable week is spent");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for fable\n  a  7d fable 99%, other models ok   usage 4m ago"
    );
}

#[test]
fn cmd_start_auto_refusal_names_no_family_when_the_members_demands_differ() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    // a runs fable and spent its fable week; b runs opus and spent its opus
    // week. No one family is what every member was refused for.
    seed_start_members(
        serde_json::json!({}),
        &[
            StartMember {
                name: "a",
                default: Some("fable"),
                env: &[],
                spent: "7d fable",
            },
            StartMember {
                name: "b",
                default: Some("opus"),
                env: &[],
                spent: "7d opus",
            },
        ],
    );

    let err = cmd_start_auto(Isolation::Shared).expect_err("each member's own family is spent");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom\n  a  7d fable 99%, other models ok   usage 4m ago\n  b  7d opus 99%, other models ok    usage 4m ago"
    );
}

#[test]
fn cmd_start_auto_judges_a_member_by_the_model_its_passthrough_names() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    // The member runs opus by default; `--model fable` replaces that default as
    // the headline, and its fable week is spent.
    seed_start_members(
        serde_json::json!({}),
        &[StartMember {
            name: "a",
            default: Some("opus"),
            env: &[],
            spent: "7d fable",
        }],
    );

    let err = cmd_start(
        &crate::cli::StartTarget::Auto,
        &["--model".to_string(), "fable".to_string()],
        Isolation::Shared,
        false,
        true,
    )
    .expect_err("the passthrough model's week is spent");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for fable\n  a  7d fable 99%, other models ok   usage 4m ago"
    );
}

/// Makes `x` the active account, outside the chain, carrying `env`: the
/// outgoing activation whose `[env]` keys `start::run` scrubs from the child.
fn activate_outside_chain(env: &[(&str, &str)]) {
    let x = crate::profile::ProfileName::from("x");
    let mut profile = crate::testutil::blank_profile(&x);
    for (k, v) in env {
        profile.env.insert((*k).to_owned(), (*v).to_owned());
    }
    crate::profile::save_profile(&profile).unwrap();
    let mut state = crate::profile::load_app_state().unwrap();
    state.profiles.push(x.clone());
    state.active_profile = Some(x);
    crate::profile::save_app_state(&state).unwrap();
}

#[test]
fn cmd_start_auto_never_judges_a_member_by_an_inherited_model_its_runtime_env_overrides() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &sb,
        &[
            ("ANTHROPIC_MODEL", Some(std::ffi::OsStr::new("opus"))),
            ("CLAUDE_CODE_SUBAGENT_MODEL", None),
        ],
    );
    // The shell's `opus` survives the scrub (the active `x` sets no such key),
    // but the member's runtime `settings.json` `env` sets its own, which
    // Claude Code applies over the inherited one: the session runs fable.
    seed_start_members(
        serde_json::json!({}),
        &[StartMember {
            name: "a",
            default: None,
            env: &[("ANTHROPIC_MODEL", "claude-fable-5")],
            spent: "7d opus",
        }],
    );
    activate_outside_chain(&[]);

    cmd_start_auto(Isolation::Shared).expect("the session runs fable, whose week is clear");
}

#[test]
fn cmd_start_auto_never_judges_a_member_by_an_inherited_model_the_outgoing_profile_owned() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &sb,
        &[
            (
                "ANTHROPIC_MODEL",
                Some(std::ffi::OsStr::new("claude-fable-5")),
            ),
            ("CLAUDE_CODE_SUBAGENT_MODEL", None),
        ],
    );
    // The shell's model is one the active `x` owns in its `[env]`: `start::run`
    // scrubs it from the child, so the session runs Claude Code's default.
    seed_start_members(
        serde_json::json!({}),
        &[StartMember {
            name: "a",
            default: None,
            env: &[],
            spent: "7d fable",
        }],
    );
    activate_outside_chain(&[("ANTHROPIC_MODEL", "claude-opus-4-8")]);
    // With the per-model gate off, an unresolved demand judges no week, so
    // only a demand wrongly naming fable could refuse `a`.
    let a = crate::profile::ProfileName::from("a");
    let mut profile = crate::profile::load_profile(&a).unwrap();
    profile.check_scoped = false;
    crate::profile::save_profile(&profile).unwrap();

    cmd_start_auto(Isolation::Shared).expect("a scrubbed variable is no demand");
}

/// The positive side of the two pins above: a shell `ANTHROPIC_MODEL` the
/// child keeps (no profile owns it, no runtime `env` overrides it) is the
/// session's headline, so it is demand.
#[test]
fn cmd_start_auto_judges_a_member_by_an_inherited_model_the_child_keeps() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = crate::testutil::EnvPin::new(
        &sb,
        &[
            (
                "ANTHROPIC_MODEL",
                Some(std::ffi::OsStr::new("claude-fable-5")),
            ),
            ("CLAUDE_CODE_SUBAGENT_MODEL", None),
        ],
    );
    seed_start_members(
        serde_json::json!({}),
        &[StartMember {
            name: "a",
            default: None,
            env: &[],
            spent: "7d fable",
        }],
    );
    activate_outside_chain(&[]);

    let err = cmd_start_auto(Isolation::Shared).expect_err("the session runs the shell's fable");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for fable\n  a  7d fable 99%, other models ok   usage 4m ago"
    );
}

#[test]
fn cmd_start_auto_reads_the_global_fallback_model_only_where_the_runtime_keeps_it() {
    let sb = crate::testutil::HomeSandbox::new();
    let _env = no_model_env(&sb);
    // A shared runtime builds on the global `settings.json` and keeps its
    // `fallbackModel`; an isolated one builds on nothing.
    seed_start_members(
        serde_json::json!({ "model": "opus", "fallbackModel": ["fable"] }),
        &[StartMember {
            name: "a",
            default: Some("opus"),
            env: &[],
            spent: "7d fable",
        }],
    );

    let err = cmd_start_auto(Isolation::Shared)
        .expect_err("the shared session may fall back to fable, whose week is spent");
    assert_eq!(
        err.to_string(),
        "--auto found no chain member with headroom for opus + fable\n  a  7d fable 99%, other models ok   usage 4m ago"
    );
    cmd_start_auto(Isolation::Isolated).expect("the isolated session runs opus alone");
}

// ── the claude-only verbs and a codex name ────────────────────────────────────

/// `disable`/`enable`/`rolling-token`/`static-token` take claude names alone.
/// A codex name is refused as what it is, a real account on the other harness,
/// in one fixed shape naming the verb, as a usage error (exit 2); a name on
/// neither roster lists the claude roster alone, the only one these verbs
/// take. `switch`/`delete`/`start` keep the two-roster listing.
#[test]
fn the_claude_only_verbs_refuse_a_codex_name_and_list_the_claude_roster_alone() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);
    let config = AppConfig {
        state: crate::profile::AppState {
            profiles: vec!["cl1".into()],
            ..Default::default()
        },
        profiles: vec![crate::testutil::blank_profile(&ProfileName::from("cl1"))],
    };

    let err = resolve_or_bail(&config, "cx", "disable").expect_err("a codex name is refused");
    assert!(
        err.downcast_ref::<UsageError>().is_some(),
        "a usage error, so the process exits 2: {err:?}"
    );
    assert_eq!(
        err.to_string(),
        "'cx' is a codex profile; disable is claude-only"
    );
    // The caller's casing resolves to the roster's spelling, as `switch` does.
    let err = resolve_or_bail(&config, "CX", "enable").expect_err("a codex name is refused");
    assert_eq!(
        err.to_string(),
        "'cx' is a codex profile; enable is claude-only"
    );

    let err = resolve_or_bail(&config, "zz", "disable").expect_err("unknown on both rosters");
    assert!(err.downcast_ref::<UsageError>().is_some(), "{err:?}");
    assert_eq!(err.to_string(), "profile 'zz' not found\navailable: cl1");

    assert_eq!(
        unknown_profile_error(&config, "zz").to_string(),
        "profile 'zz' not found\navailable: cl1, codex: cx",
        "control: the two-roster listing `switch`/`delete`/`start` use is unchanged"
    );

    let claude = resolve_or_bail(&config, "CL1", "disable").expect("a claude name resolves");
    assert_eq!(claude.as_str(), "cl1");
}

/// Every handler passes its own verb, so `clauth <verb> cx` names the verb the
/// user typed; the `--clear` form of `static-token` is the same verb. Through
/// `dispatch` the refusal maps to exit 2.
#[test]
fn each_claude_only_verb_names_itself_in_the_codex_refusal() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::write_codex_roster(&["cx"]);

    let cases = [
        ("disable", cmd_disable("cx", true)),
        ("enable", cmd_enable("cx")),
        ("rename", cmd_rename("cx", "work", false)),
        ("rolling-token", cmd_rolling_token("cx")),
        ("static-token", cmd_static_token("cx")),
        ("static-token", cmd_static_token_clear("cx", true)),
    ];
    for (verb, outcome) in cases {
        let err = outcome.expect_err("a codex name is refused before any state moves");
        assert!(
            err.downcast_ref::<UsageError>().is_some(),
            "{verb}: {err:?}"
        );
        assert_eq!(
            err.to_string(),
            format!("'cx' is a codex profile; {verb} is claude-only")
        );
    }

    let cli = parse(&["disable", "cx", "--yes"]).expect("argv parses");
    assert_eq!(crate::exit_code(crate::dispatch(cli)), 2);
}

/// `cmd_rename` moves an inactive account's record and directory under the
/// canonical old name, and a rename onto the canonical name itself writes
/// nothing.
#[test]
fn cmd_rename_moves_the_record_and_a_same_name_rename_writes_nothing() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::persist_profiles(&[
        crate::testutil::blank_profile(&crate::profile::ProfileName::from("main")),
        crate::testutil::blank_profile(&crate::profile::ProfileName::from("spare")),
    ]);
    let mut state = crate::profile::load_app_state().expect("load state");
    state.active_profile = Some("main".into());
    crate::profile::save_app_state(&state).expect("save state");
    let state_path = crate::profile::clauth_dir()
        .expect("dir")
        .join("profiles.toml");
    let epoch = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(5_000);
    crate::testutil::set_mtime(&state_path, epoch);

    cmd_rename("SPARE", "spare", false).expect("a same-name rename is a no-op");
    assert_eq!(
        crate::profile::load_app_state()
            .expect("reload")
            .profiles
            .iter()
            .map(|n| n.as_str().to_string())
            .collect::<Vec<_>>(),
        vec!["main".to_string(), "spare".to_string()]
    );
    assert_eq!(
        std::fs::metadata(&state_path)
            .expect("metadata")
            .modified()
            .expect("mtime"),
        epoch,
        "a same-name rename wrote the roster it promised to leave alone"
    );

    cmd_rename("SPARE", " work ", false).expect("rename spare to work");
    let after = crate::profile::load_app_state().expect("reload");
    assert_eq!(
        after
            .profiles
            .iter()
            .map(|n| n.as_str().to_string())
            .collect::<Vec<_>>(),
        vec!["main".to_string(), "work".to_string()]
    );
    assert_eq!(
        after.active_profile.as_ref().map(|n| n.as_str()),
        Some("main")
    );
    let profiles = crate::profile::clauth_dir().expect("dir").join("profiles");
    assert!(profiles.join("work").is_dir(), "the directory moved");
    assert!(
        !profiles.join("spare").exists(),
        "nothing left at the old name"
    );
}

/// A roster that fails to load is a runtime failure (exit 1) like `switch`'s,
/// `delete`'s and `start`'s, never a not-found: without the roster the verdict
/// on `cx` is unknowable, and `profile 'cx' not found` would send the user to
/// fix the wrong file. A claude name never loads the roster, so it resolves
/// over the same corrupt file.
#[test]
fn a_corrupt_codex_roster_fails_the_claude_only_verbs_as_a_runtime_error() {
    let _home = crate::testutil::HomeSandbox::new();
    let clauth = crate::profile::clauth_dir().expect("clauth dir");
    crate::profile::mkdir_700(&clauth).expect("mkdir .clauth");
    let roster = clauth.join("codex-profiles.toml");
    std::fs::write(&roster, "profiles = [not toml").expect("corrupt codex state");
    let config = AppConfig {
        state: crate::profile::AppState {
            profiles: vec!["cl1".into()],
            ..Default::default()
        },
        profiles: vec![crate::testutil::blank_profile(&ProfileName::from("cl1"))],
    };

    let err = resolve_or_bail(&config, "cx", "disable").expect_err("the roster does not load");
    assert_eq!(
        err.to_string(),
        format!("failed to parse {} at line 1, column 21", roster.display())
    );
    assert_eq!(
        format!("{err:#}"),
        err.to_string(),
        "no source chain carries the parser's message or the file bytes"
    );
    assert!(
        err.source().is_none(),
        "the parse error must not ride as a source carrying the file bytes: {err:?}"
    );
    assert!(
        err.downcast_ref::<UsageError>().is_none(),
        "a runtime failure, not a usage error: {err:?}"
    );
    assert_eq!(crate::exit_code(Err(err)), 1);

    let claude =
        resolve_or_bail(&config, "CL1", "disable").expect("a claude name never loads the roster");
    assert_eq!(claude.as_str(), "cl1");
}

// ── limit-reset ─────────────────────────────────────────────────────────────────

/// A name alone lists, a name and an id spends that reset, `--list` lists and
/// takes no id, and `--yes` confirms a spend, so it needs an id to confirm.
#[test]
fn limit_reset_takes_a_name_an_optional_id_and_list_or_yes() {
    let Command::LimitReset {
        profile,
        id,
        list,
        yes,
    } = command(&["limit-reset", "cx"])
    else {
        panic!("must parse");
    };
    assert_eq!(
        (profile.as_str(), id, list, yes),
        ("cx", None, false, false)
    );
    let Command::LimitReset { id, list, yes, .. } = command(&["limit-reset", "-y", "cx", "c-1"])
    else {
        panic!("must parse");
    };
    assert_eq!((id.as_deref(), list, yes), (Some("c-1"), false, true));
    let Command::LimitReset { id, list, yes, .. } = command(&["limit-reset", "cx", "--list"])
    else {
        panic!("must parse");
    };
    assert_eq!((id, list, yes), (None, true, false));

    assert_eq!(
        parse_exit_code(&["limit-reset", "cx", "--list", "--yes"]),
        2,
        "--list spends nothing, so there is nothing for --yes to confirm"
    );
    assert_eq!(
        parse_exit_code(&["limit-reset", "cx", "--yes"]),
        2,
        "with no id nothing is spent, so there is nothing for --yes to confirm"
    );
    assert_eq!(
        parse_exit_code(&["limit-reset", "cx", "c-1", "--list"]),
        2,
        "--list spends nothing, so it takes no id"
    );
    assert_eq!(parse_exit_code(&["limit-reset"]), 2);
    assert_eq!(parse_exit_code(&["limit-reset", "cx", "c-1", "other"]), 2);
}

/// A claude profile `cl1`, a codex profile `cx` with a stored login, and a
/// codex profile `cy` with none.
fn seed_limit_reset_rosters() {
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
    crate::testutil::write_codex_store("cx", &crate::testutil::codex_auth_body("at.cx", "rt.cx"));
}

/// The reset endpoints on [`crate::testutil::deaf_listener`].
fn untouched_reset_urls() -> (std::net::TcpListener, usage::codex_reset::ResetUrls) {
    let (listener, base) = crate::testutil::deaf_listener();
    (listener, usage::codex_reset::ResetUrls::under(&base))
}

use crate::testutil::assert_nothing_sent;

fn no_prompt(prompt: &str) -> Result<bool> {
    panic!("this path must not prompt, asked: {prompt}")
}

/// `limit-reset` takes codex names alone: a claude name is refused as one (the
/// codex-side twin of the claude-only verbs' refusal), an unknown name lists
/// both rosters, and a codex name with no stored login or a dead chain is
/// refused by name — all before any request.
#[test]
fn limit_reset_refuses_a_claude_name_an_unknown_one_and_a_dead_chain_before_any_request() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let (listener, urls) = untouched_reset_urls();

    let err =
        limit_reset_with("CL1", Some("g"), true, false, &urls, no_prompt).expect_err("claude");
    assert_eq!(
        err.to_string(),
        "'cl1' has no stored claude login to use a reset with; run `clauth login cl1`"
    );

    let err =
        limit_reset_with("zz", Some("g"), true, false, &urls, no_prompt).expect_err("unknown");
    assert!(err.downcast_ref::<UsageError>().is_some(), "{err:?}");
    assert_eq!(
        err.to_string(),
        "profile 'zz' not found\navailable: cl1, codex: cx, cy"
    );

    let err =
        limit_reset_with("cy", Some("g"), true, false, &urls, no_prompt).expect_err("no login");
    assert_eq!(
        err.to_string(),
        "'cy' has no stored codex login to use a reset with; run `clauth login cy --codex --browser`"
    );

    crate::codex_auth::quarantine_for_test("cx", "reused", "rt.cx");
    let err = limit_reset_with("CX", None, false, false, &urls, no_prompt).expect_err("dead chain");
    assert!(
        err.to_string()
            .starts_with("'cx': codex chain is broken (reused since "),
        "{err}"
    );
    crate::codex_auth::clear_quarantine("cx");

    assert_nothing_sent(&listener);
}

/// Off a terminal the spend needs `--yes`, and the refusal lands before any
/// request leaves: the delete/disable confirm policy, for a spend that cannot
/// be given back. Exit 1, like theirs.
#[test]
fn limit_reset_off_a_terminal_without_yes_refuses_before_any_request() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let (listener, urls) = untouched_reset_urls();

    let err =
        limit_reset_with("cx", Some("soon"), false, false, &urls, no_prompt).expect_err("refused");
    assert_eq!(
        err.to_string(),
        "refusing to use a reset on 'cx' without confirmation; pass --yes"
    );
    assert_nothing_sent(&listener);
    assert_eq!(crate::exit_code(Err(err)), 1);
}

/// End to end against a stub: a name alone only lists (and needs no
/// terminal), a declined prompt sends nothing, a confirmed one consumes the
/// credit its id named under a fresh v4 key and reads the list again, and an
/// account with nothing available fails without a consume. The request order
/// is the proof: exactly one POST, right after the confirmed GET, and the
/// re-read after it.
#[test]
fn limit_reset_spends_the_credit_it_named_and_only_after_a_yes() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let two = r#"{"credits": [
        {"id": "later", "reset_type": "codex_rate_limits", "status": "available", "granted_at": "2026-01-01T00:00:00Z", "expires_at": "2027-06-01T00:00:00Z"},
        {"id": "soon", "reset_type": "codex_rate_limits", "status": "available", "granted_at": "2026-01-02T00:00:00Z", "expires_at": "2027-01-01T00:00:00Z", "title": "Full reset"}
    ], "available_count": 2}"#;
    let none = r#"{"credits": [{"id": "soon", "reset_type": "codex_rate_limits", "status": "redeemed", "granted_at": "2026-01-02T00:00:00Z"}], "available_count": 0}"#;
    let (addr, handle) = crate::testutil::serve_endpoints_raw(6, move |_path, i| match i {
        3 => (200, r#"{"code": "reset", "windows_reset": 2}"#.to_string()),
        4 | 5 => (200, none.to_string()),
        _ => (200, two.to_string()),
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    limit_reset_with("cx", None, false, false, &urls, no_prompt).expect("--list lists");

    let mut asked = String::new();
    limit_reset_with("cx", Some("soon"), false, true, &urls, |prompt| {
        asked = prompt.to_string();
        Ok(false)
    })
    .expect("a declined prompt is a clean abort");
    assert!(
        asked.contains("'cx'? Full reset, expires ") && asked.contains("1 of 2 available"),
        "the prompt names the credit it will spend: {asked}"
    );

    limit_reset_with("cx", Some("soon"), false, true, &urls, |_| Ok(true))
        .expect("confirmed spend");

    let err =
        limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt).expect_err("none left");
    assert_eq!(
        err.to_string(),
        "the usage-limit reset \"soon\" on 'cx' cannot be used now (redeemed), so no reset was \
         used"
    );

    let seen = handle.join().expect("join stub");
    let lines: Vec<&str> = seen
        .iter()
        .map(|r| r.lines().next().unwrap_or(""))
        .collect();
    let list = "GET /backend-api/wham/rate-limit-reset-credits HTTP/1.1";
    let consume = "POST /backend-api/wham/rate-limit-reset-credits/consume HTTP/1.1";
    assert_eq!(lines, [list, list, list, consume, list, list]);
    let body: serde_json::Value =
        serde_json::from_str(&crate::testutil::request_body(&seen[3])).expect("json body");
    assert_eq!(body["credit_id"], "soon", "the credit the id named");
    let key = body["redeem_request_id"].as_str().expect("a key");
    assert_eq!(
        (key.len(), key.chars().nth(14)),
        (36, Some('4')),
        "a v4 UUID: {key}"
    );
    assert_eq!(
        crate::testutil::request_header(&seen[3], "chatgpt-account-id").as_deref(),
        Some("acc"),
        "the store's account id rides along"
    );
}

// ── limit-reset, claude ─────────────────────────────────────────────────────────

const CEDAR_EMBER_NO_GRANT: &str = include_str!("../fixtures/cedar-ember-no-grant.json");
const CEDAR_EMBER_THREE_GRANTS: &str = include_str!("../fixtures/cedar-ember-three-grants.json");
/// A real read's body, verbatim: two launch grants, each clearing a window
/// with no short label, each with an end stamp and a label past the 40-cell cap.
const CEDAR_EMBER_TWO_LAUNCH_GRANTS: &str =
    include_str!("../fixtures/cedar-ember-two-launch-grants.json");
const RESET_PROFILE_BODY: &str = r#"{"account": {"uuid": "acc-1"}, "organization": {"uuid": "org-1", "organization_type": "claude_max"}}"#;
const RESET_READ: &str = "GET /api/oauth/usage?cedar_ember=1&skip_spend=1 HTTP/1.1";
const RESET_PROFILE: &str = "GET /api/oauth/profile HTTP/1.1";
const RESET_SPEND: &str = "POST /api/organizations/org-1/reset_rate_limits HTTP/1.1";

/// Claude profiles `cl1` (no login) and `cl2` (an OAuth login whose access
/// token is `at.cl2`), and no codex roster.
fn seed_claude_reset_profiles() {
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec!["cl1".into(), "cl2".into()],
        ..crate::profile::AppState::default()
    })
    .expect("claude state");
    let mut profile = crate::profile::Profile::new("cl2".to_string(), None, None);
    profile.credentials = Some(crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at.cl2".into(),
            refresh_token: Some("rt.cl2".into()),
            expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });
    crate::profile::save_profile(&profile).expect("save cl2");
}

/// The first line of each recorded request.
fn request_lines(seen: &[String]) -> Vec<&str> {
    seen.iter()
        .map(|r| r.lines().next().unwrap_or(""))
        .collect()
}

/// Every stdout line `run` printed on this thread.
fn stdout_of(run: impl FnOnce()) -> Vec<String> {
    let out = crate::out::OutCapture::new();
    {
        let _guard = out.capture_here();
        run();
    }
    String::from_utf8(out.snapshot())
        .expect("utf-8 stdout")
        .lines()
        .map(str::to_string)
        .collect()
}

/// A claude profile with no login, and a spend off a terminal without
/// `--yes`, are refused before any request leaves.
#[test]
fn limit_reset_refuses_a_claude_profile_with_no_login_or_no_yes_before_any_request() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (listener, urls) = untouched_reset_urls();

    let err = limit_reset_with("cl1", None, false, false, &urls, no_prompt).expect_err("no login");
    assert_eq!(
        err.to_string(),
        "'cl1' has no stored claude login to use a reset with; run `clauth login cl1`"
    );
    let err = limit_reset_with("cl2", Some("g-week"), false, false, &urls, no_prompt)
        .expect_err("no yes");
    assert_eq!(
        err.to_string(),
        "refusing to use a reset on 'cl2' without confirmation; pass --yes"
    );
    assert_nothing_sent(&listener);
}

/// `--list` reads Claude Code's own reset read — its query, its usage-poll
/// headers, the stored access token as it stands — and prints the grants,
/// spending nothing.
#[test]
fn limit_reset_lists_a_claude_accounts_grants_with_claude_codes_read() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (addr, handle) = crate::testutil::serve_endpoints_raw(3, |path, i| match (path, i) {
        (_, 0) => (200, CEDAR_EMBER_THREE_GRANTS.to_string()),
        (_, 1) => (200, CEDAR_EMBER_TWO_LAUNCH_GRANTS.to_string()),
        _ => (200, CEDAR_EMBER_NO_GRANT.to_string()),
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    let listed = stdout_of(|| {
        limit_reset_with("CL2", None, false, false, &urls, no_prompt).expect("--list lists");
    });
    assert_eq!(
        listed,
        [
            "clauth: 'cl2' has 2/3 limit resets available.",
            "",
            "  ID      LEFT  STATE     RESETS              EXPIRES  LABEL",
            "  g-old   1/1   ready     5h                  -        Old reset",
            "  g-week  1/2   ready     5h, 7d              -        Weekly reset",
            "  g-cool  1/1   cooldown  5h, seven_day_blue  -        limit reset",
        ]
    );
    // 2027-03-09T07:59:00Z, the fixture's `ends_at` on both grants.
    let ends = crate::format::local_minute_stamp(1_804_579_140).expect("stamp");
    let real = stdout_of(|| {
        limit_reset_with("cl2", None, false, false, &urls, no_prompt).expect("a name alone lists");
    });
    let pad = " ".repeat(ends.chars().count() - "EXPIRES".len());
    assert_eq!(
        real,
        [
            "clauth: 'cl2' has 2 limit resets available.".to_string(),
            String::new(),
            format!("  ID                     LEFT  STATE  RESETS    EXPIRES{pad}  LABEL"),
            format!(
                "  launch-2610-fable      1/1   ready  7d fable  {ends}  New model launch: one \
                 Fable reset for Max..."
            ),
            format!(
                "  launch-2610-fable-6mo  1/1   ready  7d fable  {ends}  New model launch: one \
                 more Fable reset at..."
            ),
        ]
    );
    let none = stdout_of(|| {
        limit_reset_with("cl2", None, false, false, &urls, no_prompt).expect("--list lists");
    });
    assert_eq!(
        none,
        ["clauth: no limit resets available on 'cl2' (no_grant)."]
    );

    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_READ, RESET_READ],
        "--list spends nothing"
    );
    let header = |name| crate::testutil::request_header(&seen[0], name);
    assert_eq!(header("authorization").as_deref(), Some("Bearer at.cl2"));
    assert_eq!(
        header("anthropic-beta").as_deref(),
        Some("oauth-2025-04-20")
    );
    assert_eq!(
        header("user-agent").as_deref(),
        Some(crate::usage::cli_user_agent())
    );
}

/// A declined prompt spends nothing; a confirmed one POSTs the grant the
/// server named next, once, to the organization `/api/oauth/profile` names,
/// under a fresh key in the pattern the server validates.
#[test]
fn limit_reset_spends_a_claude_grant_once_and_only_after_a_yes() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let spent = r#"{"result":"reset","reason":null,"resets_left":0,"cleared":["five_hour","seven_day"],"weekly_resets_at":null,"cooldown_until":null}"#;
    let (addr, handle) = crate::testutil::serve_endpoints_raw(7, move |path, _i| {
        if path.starts_with("/api/oauth/usage") {
            (200, CEDAR_EMBER_THREE_GRANTS.to_string())
        } else if path == "/api/oauth/profile" {
            (200, RESET_PROFILE_BODY.to_string())
        } else {
            (200, spent.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    let mut asked = String::new();
    let declined = stdout_of(|| {
        limit_reset_with("cl2", Some("g-week"), false, true, &urls, |prompt| {
            asked = prompt.to_string();
            Ok(false)
        })
        .expect("a declined prompt is a clean abort");
    });
    assert_eq!(
        asked,
        "clauth: use the limit reset \"Weekly reset\" on 'cl2'? It resets 5h and 7d now and \
         cannot be undone; 1 available on it."
    );
    assert_eq!(declined, ["clauth: aborted. no reset was used on 'cl2'."]);

    let used = stdout_of(|| {
        limit_reset_with("cl2", Some("g-week"), false, true, &urls, |_| Ok(true))
            .expect("confirmed spend");
    });
    assert_eq!(
        used,
        [
            "clauth: used a limit reset on 'cl2': reset 5h and 7d, 0 left.",
            "clauth: the daemon shows the new usage at its next poll.",
        ]
    );

    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [
            RESET_READ,
            RESET_PROFILE,
            RESET_READ,
            RESET_PROFILE,
            RESET_SPEND,
            RESET_READ
        ],
        "the prompt comes after both reads, the spend after the yes, sent once"
    );
    let post = &seen[4];
    assert_eq!(
        crate::testutil::request_header(post, "authorization").as_deref(),
        Some("Bearer at.cl2")
    );
    assert_eq!(
        crate::testutil::request_header(post, "content-type").as_deref(),
        Some("application/json")
    );
    assert_eq!(
        crate::testutil::request_header(post, "anthropic-beta").as_deref(),
        Some("oauth-2025-04-20"),
        "Claude Code's transport adds the OAuth beta to the spend as to the read"
    );
    assert_eq!(
        crate::testutil::request_header(post, "user-agent").as_deref(),
        Some(crate::usage::cli_user_agent())
    );
    let profile = &seen[1];
    assert_eq!(
        crate::testutil::request_header(profile, "authorization").as_deref(),
        Some("Bearer at.cl2")
    );
    assert_eq!(
        crate::testutil::request_header(profile, "user-agent").as_deref(),
        Some(crate::oauth::TOKEN_USER_AGENT),
        "the org read is the tier fetch's own /profile GET"
    );
    let body: serde_json::Value =
        serde_json::from_str(&crate::testutil::request_body(post)).expect("json body");
    let key = body["request_id"]
        .as_str()
        .expect("a request id")
        .to_string();
    assert!(
        (1..=64).contains(&key.len())
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
        "{key}"
    );
    assert_eq!(
        body,
        serde_json::json!({"program": "cedar_ember", "grant_id": "g-week", "request_id": key}),
        "exactly the three keys Claude Code sends"
    );
}

/// A spend that fails is never retried: the stub answers one more request
/// than the happy path, and only one POST arrives.
#[test]
fn limit_reset_sends_a_failed_claude_spend_once() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (addr, handle) = crate::testutil::serve_endpoints_raw(4, |path, _i| {
        if path.starts_with("/api/oauth/usage") {
            (200, CEDAR_EMBER_THREE_GRANTS.to_string())
        } else if path == "/api/oauth/profile" {
            (200, RESET_PROFILE_BODY.to_string())
        } else {
            (500, "busy".to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    let err =
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect_err("a 500");
    let record: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(pending_path("cl2", CLAUDE_PENDING)).expect("the record"),
    )
    .expect("record json");
    let sent_at_ms = record["sent_at_ms"].as_u64().expect("a stamp");
    let deadline =
        crate::format::local_stamp(((sent_at_ms + 600_000) / 1000) as i64).expect("stamp");
    assert_eq!(
        err.to_string(),
        format!(
            "Anthropic answered the reset request for 'cl2' with HTTP 500; a re-run before \
             {deadline} re-sends the same request"
        )
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND]
    );
}

/// A stub answering every reset read with `read`, every `/api/oauth/profile`
/// with `profile`, and anything else (a spend) with a 500; `max` one above the
/// requests the test expects, so a stray request is recorded.
fn reset_stub(
    max: usize,
    read: (u16, String),
    profile: (u16, String),
) -> (
    usage::codex_reset::ResetUrls,
    std::thread::JoinHandle<Vec<String>>,
) {
    let (addr, handle) = crate::testutil::serve_endpoints_raw(max, move |path, _i| {
        if path.starts_with("/api/oauth/usage") {
            read.clone()
        } else if path == "/api/oauth/profile" {
            profile.clone()
        } else {
            (500, "not this".to_string())
        }
    });
    (usage::codex_reset::ResetUrls::under(&addr), handle)
}

/// A quarantined claude login refuses the way every other claude surface
/// does, before any request.
#[test]
fn limit_reset_refuses_a_quarantined_claude_login_before_any_request() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let mut state = crate::profile::load_app_state().expect("state");
    state.auth_broken.push("cl2".into());
    crate::profile::save_app_state(&state).expect("save state");
    let (listener, urls) = untouched_reset_urls();

    let err = limit_reset_with("cl2", None, false, false, &urls, no_prompt).expect_err("dead");
    assert_eq!(
        err.to_string(),
        "'cl2' usage chain is dead. Run `clauth login cl2` first, then re-run"
    );
    assert_nothing_sent(&listener);
}

/// A name both rosters hold resolves to the claude account, as `delete` and
/// `switch` do, and says so first.
#[test]
fn limit_reset_takes_the_claude_account_when_both_rosters_hold_the_name() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let clauth = crate::profile::clauth_dir().expect("clauth dir");
    std::fs::write(clauth.join("codex-profiles.toml"), "profiles = [\"cl2\"]\n")
        .expect("codex state");
    let (urls, handle) = reset_stub(
        2,
        (200, CEDAR_EMBER_NO_GRANT.to_string()),
        (500, String::new()),
    );

    let lines = stdout_of(|| {
        limit_reset_with("cl2", None, false, false, &urls, no_prompt).expect("--list lists");
    });
    assert_eq!(
        lines,
        [
            "clauth: note: 'cl2' also names a codex profile. This spends a reset on the CLAUDE one",
            "clauth: no limit resets available on 'cl2' (no_grant).",
        ]
    );
    assert_eq!(
        request_lines(&handle.join().expect("join stub")),
        [RESET_READ]
    );
}

/// A codex roster file clauth cannot read never stops a claude `limit-reset`:
/// the collision check skips it, as `delete` and `switch` do.
#[test]
fn limit_reset_takes_a_claude_name_past_an_unreadable_codex_roster() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let clauth = crate::profile::clauth_dir().expect("clauth dir");
    std::fs::write(
        clauth.join("codex-profiles.toml"),
        "profiles = [unterminated\n",
    )
    .expect("codex state");
    let (urls, handle) = reset_stub(
        2,
        (200, CEDAR_EMBER_NO_GRANT.to_string()),
        (500, String::new()),
    );

    let lines = stdout_of(|| {
        limit_reset_with("cl2", None, false, false, &urls, no_prompt).expect("--list lists");
    });
    assert_eq!(
        lines,
        ["clauth: no limit resets available on 'cl2' (no_grant)."]
    );
    assert_eq!(
        request_lines(&handle.join().expect("join stub")),
        [RESET_READ]
    );
}

/// A rejected token, a failed org read and an org uuid that is no uuid each
/// stop before the prompt, and each says no reset was used.
#[test]
fn limit_reset_stops_a_claude_spend_before_the_prompt_on_a_failed_read() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let grants = CEDAR_EMBER_THREE_GRANTS.to_string();
    // (the read's reply, the org read's reply, the refusal, the requests sent)
    type Case<'a> = ((u16, String), (u16, String), &'a str, &'a [&'a str]);
    let cases: [Case; 4] = [
        (
            (401, "{}".to_string()),
            (200, RESET_PROFILE_BODY.to_string()),
            "Anthropic rejected the stored access token for 'cl2'; clauth refreshes it at its \
             next poll. No reset was used",
            &[RESET_READ],
        ),
        (
            (200, grants.clone()),
            (500, "busy".to_string()),
            "Anthropic answered the account read for 'cl2' with HTTP 500; no reset was used",
            &[RESET_READ, RESET_PROFILE],
        ),
        (
            (200, grants.clone()),
            (
                200,
                r#"{"organization": {"uuid": "../../v1/messages"}}"#.to_string(),
            ),
            "Anthropic answered the account read for 'cl2' in a shape clauth does not read; \
             no reset was used",
            &[RESET_READ, RESET_PROFILE],
        ),
        (
            (200, grants.clone()),
            (200, r#"{"organization": {"uuid": "org-1#x"}}"#.to_string()),
            "Anthropic answered the account read for 'cl2' in a shape clauth does not read; \
             no reset was used",
            &[RESET_READ, RESET_PROFILE],
        ),
    ];
    for (read, profile, want, sent) in cases {
        let (urls, handle) = reset_stub(sent.len() + 1, read, profile);
        let err = limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
            .expect_err("refused before the spend");
        assert_eq!(err.to_string(), want);
        assert_eq!(
            request_lines(&handle.join().expect("join stub")),
            sent,
            "{want}"
        );
    }
}

/// A named grant is spent only when the read lists it, the server marks it
/// usable now and its id fits the pattern Claude Code checks before it sends
/// one; otherwise nothing beyond the read leaves. The spend decides on the one
/// rule the count reads (`ResetStatus::try_spend_grant_id`), so this test
/// asserts the spend alone: a loosened rule reds it here, where a count assert
/// placed first would catch the change before the spend ran (the count's own
/// pins are in `tests/inline/claude_reset.rs`).
#[test]
fn limit_reset_refuses_a_grant_it_cannot_spend() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let malformed = CEDAR_EMBER_THREE_GRANTS.replacen(r#""id": "g-week""#, r#""id": "G WEEK""#, 1);
    let cases = [
        (
            CEDAR_EMBER_THREE_GRANTS.to_string(),
            "g-cool",
            "the limit reset \"g-cool\" on 'cl2' cannot be used now (cooldown), so no reset was \
             used"
                .to_string(),
        ),
        (
            malformed,
            "G WEEK",
            "Anthropic named a limit reset on 'cl2' with an id clauth does not send, so no reset \
             was used"
                .to_string(),
        ),
        (
            CEDAR_EMBER_THREE_GRANTS.to_string(),
            "g-\u{1b}[2Jgone",
            "'cl2' has no limit reset with the id \"g-\\u{1b}[2Jgone\", so no reset was used; run \
             `clauth limit-reset cl2` to list its resets"
                .to_string(),
        ),
    ];
    for (body, id, want) in cases {
        let (urls, handle) = reset_stub(2, (200, body), (200, RESET_PROFILE_BODY.to_string()));
        let err = limit_reset_with("cl2", Some(id), true, false, &urls, no_prompt)
            .expect_err("refused before the spend");
        assert_eq!(err.to_string(), want);
        assert_eq!(
            request_lines(&handle.join().expect("join stub")),
            [RESET_READ]
        );
    }
}

/// With no grant to spend, the refusal names the server's reason with its
/// control characters dropped, as `--list` does.
#[test]
fn limit_reset_names_no_grant_without_control_characters() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let body = CEDAR_EMBER_NO_GRANT.replacen(
        r#""ineligible_reason":"no_grant""#,
        r#""ineligible_reason":"no\u001b]52;c;AAAA\u0007_grant""#,
        1,
    );
    assert_ne!(body, CEDAR_EMBER_NO_GRANT, "the fixture edit applied");
    let (urls, handle) = reset_stub(2, (200, body), (200, RESET_PROFILE_BODY.to_string()));
    let err =
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect_err("none");
    assert_eq!(
        err.to_string(),
        "no limit resets available on 'cl2' (no]52;c;AAAA_grant)"
    );
    assert_eq!(
        request_lines(&handle.join().expect("join stub")),
        [RESET_READ]
    );
}

/// The static-token verbs put the store in front of Claude Code, so each lands
/// a live stage a failed persist left before it acts: the store holds the
/// staged pair (`rt-mid`) after the verb, and the stage is gone. The stage's
/// base is fp("rt-old"), hand-computed: the first 8 bytes of its SHA-256, hex.
mod static_token_landers {
    use super::*;
    use crate::testutil::HomeSandbox;

    fn staged_profile(name: &str, rolling_flag: bool) -> std::path::PathBuf {
        let mut profile = crate::profile::Profile::new(name.to_string(), None, None);
        profile.rolling_token = rolling_flag;
        profile.credentials = Some(crate::profile::ClaudeCredentials {
            claude_ai_oauth: Some(crate::profile::OAuthToken {
                access_token: "at-old".to_string(),
                refresh_token: Some("rt-old".to_string()),
                expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
                scopes: None,
                subscription_type: None,
                ..crate::profile::OAuthToken::default_extra()
            }),
        });
        crate::profile::save_profile(&profile).expect("save profile");
        let state = crate::profile::AppState {
            profiles: vec![profile.name.clone()],
            ..Default::default()
        };
        crate::profile::save_app_state(&state).expect("save state");
        let dir = crate::profile::profile_dir(&profile.name).expect("dir");
        std::fs::write(
            dir.join("credentials.json.staged"),
            r#"{"base":"068bfce5d78d07ac","base_access":"at-old",
                "creds":{"claudeAiOauth":{"accessToken":"at-mid","refreshToken":"rt-mid"}}}"#,
        )
        .expect("write the stage");
        std::fs::write(dir.join("auth.spent.json"), r#"["068bfce5d78d07ac"]"#).expect("record P1");
        dir
    }

    fn store_refresh(dir: &std::path::Path) -> Option<String> {
        let store: crate::profile::ClaudeCredentials =
            crate::profile::read_json_file(&dir.join("credentials.json")).expect("read store");
        store.refresh_token().map(str::to_string)
    }

    #[test]
    fn the_clear_lands_a_live_stage_before_it_relinks() {
        let _home = HomeSandbox::new();
        let dir = staged_profile("land-clear", true);

        cmd_static_token_clear("land-clear", true).expect("the clear succeeds");

        assert_eq!(store_refresh(&dir).as_deref(), Some("rt-mid"));
        assert!(!dir.join("credentials.json.staged").exists());
    }

    #[test]
    fn the_restore_lands_a_live_stage_before_it_relinks() {
        let _home = HomeSandbox::new();
        let dir = staged_profile("land-restore", false);
        crate::claude::write_session_token(
            &crate::profile::ProfileName::from("land-restore"),
            "sk-ant-oat01-chain-land-restore-mint",
            crate::usage::now_ms() as i64,
        )
        .expect("mint");

        cmd_static_token("land-restore").expect("already on the mint is a no-op");

        assert_eq!(store_refresh(&dir).as_deref(), Some("rt-mid"));
        assert!(!dir.join("credentials.json.staged").exists());
    }

    /// The bytes of each file [`verb_files`] reads, `None` for an absent one.
    type VerbFiles = Vec<Option<Vec<u8>>>;

    /// Every file of the profile a static-token verb could move.
    fn verb_files(dir: &std::path::Path) -> VerbFiles {
        [
            "credentials.json.staged",
            "credentials.json",
            "config.toml",
            "session-token.json",
            "session-token.static.json",
        ]
        .map(|file| std::fs::read(dir.join(file)).ok())
        .to_vec()
    }

    /// Arm the edit the next token-mode verb runs right before its rotation
    /// guard: write `name`'s `[proxy]` record there, then snapshot the
    /// profile's files into the returned cell.
    fn record_lands_before_the_guard(
        name: &str,
        dir: &std::path::Path,
    ) -> std::rc::Rc<std::cell::RefCell<Option<VerbFiles>>> {
        record_lands(crate::set_before_token_mode_guard, name, dir)
    }

    /// [`record_lands_before_the_guard`] for the edit the next token-mode verb
    /// runs under its guard, after its read there and right before its stage
    /// landing.
    fn record_lands_before_the_landing(
        name: &str,
        dir: &std::path::Path,
    ) -> std::rc::Rc<std::cell::RefCell<Option<VerbFiles>>> {
        record_lands(crate::set_before_token_mode_landing, name, dir)
    }

    fn record_lands(
        arm: fn(Box<dyn FnOnce()>),
        name: &str,
        dir: &std::path::Path,
    ) -> std::rc::Rc<std::cell::RefCell<Option<VerbFiles>>> {
        let snapshot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let (cell, name, dir) = (snapshot.clone(), name.to_string(), dir.to_path_buf());
        arm(Box::new(move || {
            crate::profile::write_proxy_record(
                &crate::profile::ProfileName::from(name.as_str()),
                &crate::profile::ProxyAccount {
                    service: crate::proxy::Service::parse("stub").expect("service"),
                    account: "acct-1".to_string(),
                },
            )
            .expect("write the record");
            *cell.borrow_mut() = Some(verb_files(&dir));
        }));
        snapshot
    }

    fn outcome(result: anyhow::Result<()>) -> Result<(), (String, i32)> {
        result.map_err(|e| {
            (
                format!("{e:#}"),
                crate::exit_code_to(Err(e), &mut Vec::new()),
            )
        })
    }

    /// `clauth static-token --clear` re-reads the account under its rotation
    /// guard: a `[proxy]` record that landed after the snapshot its first
    /// refusal read (past the prompt `--yes` skips) refuses at exit 2 with the
    /// token-mode sentence, and the stage, the store, the flag, the sidecar and
    /// the preserved mint stay byte for byte.
    #[test]
    fn the_clear_refuses_a_proxy_record_landing_before_its_guard_and_moves_nothing() {
        let _home = HomeSandbox::new();
        let dir = staged_profile("land-clear-px", true);
        crate::claude::write_session_token_with_backup(
            &crate::profile::ProfileName::from("land-clear-px"),
            "sk-ant-oat01-chain-land-clear-px-mint",
            crate::usage::now_ms() as i64,
        )
        .expect("mint and its backup");
        let landed = record_lands_before_the_guard("land-clear-px", &dir);

        let result = outcome(cmd_static_token_clear("land-clear-px", true));

        let before = landed.borrow_mut().take();
        assert_eq!(
            (
                result,
                before
                    .as_ref()
                    .is_some_and(|files| files.iter().all(Option::is_some)),
                before == Some(verb_files(&dir)),
            ),
            (
                Err((
                    "'land-clear-px' is an account on proxy \"stub\": it signs in through its \
                     proxy and has no Claude Code login to roll or restore"
                        .to_string(),
                    2
                )),
                true,
                true,
            ),
            "(the clear as (text, exit), every file was there when the record landed, each \
             kept byte for byte)"
        );
    }

    /// `clauth static-token` re-reads the account under its rotation guard: a
    /// `[proxy]` record that landed while it waited for the guard refuses at
    /// exit 2 with the token-mode sentence, and the stage, the store, the flag,
    /// the sidecar and the preserved mint stay byte for byte.
    #[test]
    fn the_restore_refuses_a_proxy_record_landing_before_its_guard_and_moves_nothing() {
        let _home = HomeSandbox::new();
        let dir = staged_profile("land-restore-px", true);
        crate::claude::write_session_token_with_backup(
            &crate::profile::ProfileName::from("land-restore-px"),
            "sk-ant-oat01-chain-land-restore-px-mint",
            crate::usage::now_ms() as i64,
        )
        .expect("mint and its backup");
        let landed = record_lands_before_the_guard("land-restore-px", &dir);

        let result = outcome(cmd_static_token("land-restore-px"));

        let before = landed.borrow_mut().take();
        assert_eq!(
            (
                result,
                before
                    .as_ref()
                    .is_some_and(|files| files.iter().all(Option::is_some)),
                before == Some(verb_files(&dir)),
            ),
            (
                Err((
                    "'land-restore-px' is an account on proxy \"stub\": it signs in through its \
                     proxy and has no Claude Code login to roll or restore"
                        .to_string(),
                    2
                )),
                true,
                true,
            ),
            "(the restore as (text, exit), every file was there when the record landed, each \
             kept byte for byte)"
        );
    }

    /// `clauth static-token` re-reads the account after its stage landing: a
    /// `[proxy]` record landing past its read under the guard, while the
    /// landing waits for the state flock, keeps the stage, and the restore
    /// then refuses at exit 2 with the token-mode sentence before its flag
    /// flip, its mint restore and its relink.
    #[test]
    fn the_restore_refuses_a_proxy_record_landing_before_its_landing_and_moves_nothing() {
        let _home = HomeSandbox::new();
        let dir = staged_profile("land-restore-lp", true);
        crate::claude::write_session_token_with_backup(
            &crate::profile::ProfileName::from("land-restore-lp"),
            "sk-ant-oat01-chain-land-restore-lp-mint",
            crate::usage::now_ms() as i64,
        )
        .expect("mint and its backup");
        let landed = record_lands_before_the_landing("land-restore-lp", &dir);

        let result = outcome(cmd_static_token("land-restore-lp"));

        let before = landed.borrow_mut().take();
        assert_eq!(
            (
                result,
                before
                    .as_ref()
                    .is_some_and(|files| files.iter().all(Option::is_some)),
                before == Some(verb_files(&dir)),
            ),
            (
                Err((
                    "'land-restore-lp' is an account on proxy \"stub\": it signs in through its \
                     proxy and has no Claude Code login to roll or restore"
                        .to_string(),
                    2
                )),
                true,
                true,
            ),
            "(the restore as (text, exit), every file was there when the record landed, each \
             kept byte for byte)"
        );
    }

    /// A staged account `clauth rolling-token` would arm off its stored chain
    /// with no refresh: the stage's pair is comfortably live and plan-stamped,
    /// beside a preserved mint the arm would supersede.
    fn rolling_profile(name: &str) -> std::path::PathBuf {
        let dir = staged_profile(name, false);
        std::fs::write(
            dir.join("credentials.json.staged"),
            r#"{"base":"068bfce5d78d07ac","base_access":"at-old",
                "creds":{"claudeAiOauth":{"accessToken":"at-mid","refreshToken":"rt-mid",
                         "expiresAt":4102444800000,"subscriptionType":"max"}}}"#,
        )
        .expect("write the stage");
        crate::claude::write_session_token_with_backup(
            &crate::profile::ProfileName::from(name),
            &format!("sk-ant-oat01-chain-{name}-mint"),
            crate::usage::now_ms() as i64,
        )
        .expect("mint and its backup");
        dir
    }

    /// `clauth rolling-token` re-reads the account under its rotation guard: a
    /// `[proxy]` record that landed after its snapshot refuses at exit 2 with
    /// the token-mode sentence, and the stage, the store, the flag, the sidecar
    /// and the preserved mint stay byte for byte.
    #[test]
    fn the_rolling_arm_refuses_a_proxy_record_landing_before_its_guard_and_moves_nothing() {
        let _home = HomeSandbox::new();
        let dir = rolling_profile("roll-guard-px");
        let landed = record_lands_before_the_guard("roll-guard-px", &dir);

        let result = outcome(cmd_rolling_token("roll-guard-px"));

        let before = landed.borrow_mut().take();
        assert_eq!(
            (
                result,
                before
                    .as_ref()
                    .is_some_and(|files| files.iter().all(Option::is_some)),
                before == Some(verb_files(&dir)),
            ),
            (
                Err((
                    "'roll-guard-px' is an account on proxy \"stub\": it signs in through its \
                     proxy and has no Claude Code login to roll or restore"
                        .to_string(),
                    2
                )),
                true,
                true,
            ),
            "(the arm as (text, exit), every file was there when the record landed, each kept \
             byte for byte)"
        );
    }

    /// `clauth rolling-token` re-reads the account after its stage landing: a
    /// `[proxy]` record landing past its read under the guard keeps the stage,
    /// and the arm then refuses at exit 2 with the token-mode sentence before
    /// its flag write and the arm itself, each file as the record found it.
    #[test]
    fn the_rolling_arm_refuses_a_proxy_record_landing_before_its_landing_and_moves_nothing() {
        let _home = HomeSandbox::new();
        let dir = rolling_profile("roll-land-px");
        let landed = record_lands_before_the_landing("roll-land-px", &dir);

        let result = outcome(cmd_rolling_token("roll-land-px"));

        let before = landed.borrow_mut().take();
        assert_eq!(
            (
                result,
                before
                    .as_ref()
                    .is_some_and(|files| files.iter().all(Option::is_some)),
                before == Some(verb_files(&dir)),
            ),
            (
                Err((
                    "'roll-land-px' is an account on proxy \"stub\": it signs in through its \
                     proxy and has no Claude Code login to roll or restore"
                        .to_string(),
                    2
                )),
                true,
                true,
            ),
            "(the arm as (text, exit), every file was there when the record landed, each kept \
             byte for byte)"
        );
    }

    /// The rolling fixture's plain twin: with no record anywhere the same arm
    /// lands the stage and stamps a rolling bearer over the mint, so the
    /// refusals above are what kept those files.
    #[test]
    fn the_rolling_arm_lands_the_stage_and_stamps_a_plain_account() {
        let _home = HomeSandbox::new();
        let dir = rolling_profile("roll-plain");
        let sidecar = std::fs::read(dir.join("session-token.json")).expect("the mint");

        cmd_rolling_token("roll-plain").expect("the arm succeeds");

        assert_eq!(
            (
                store_refresh(&dir).as_deref(),
                dir.join("credentials.json.staged").exists(),
                std::fs::read(dir.join("session-token.json")).ok() == Some(sidecar),
                crate::profile::load_profile(&crate::profile::ProfileName::from("roll-plain"))
                    .expect("reload")
                    .rolling_token,
            ),
            (Some("rt-mid"), false, false, true),
            "(the store's refresh token, the stage still there, the sidecar unchanged, the flag)"
        );
    }
}

// ── limit-reset, a spend whose reply was lost ───────────────────────────────────
//
// A spend whose outcome clauth cannot read (no answer, a 5xx, a body it cannot
// parse) leaves a record in the profile's directory; a re-run within 600 s
// re-sends the same ids so the server answers the first request's outcome
// instead of spending a second reset. A settled reply (any reply clauth reads,
// a 401, a 4xx) clears the record.

const CLAUDE_PENDING: &str = "limit_reset_pending_claude.json";
const CODEX_PENDING: &str = "limit_reset_pending_codex.json";

fn pending_path(name: &str, file: &str) -> std::path::PathBuf {
    crate::profile::profile_subpath(&crate::profile::ProfileName::from(name), file)
        .expect("pending path")
}

fn write_pending(name: &str, file: &str, record: &serde_json::Value) {
    std::fs::write(pending_path(name, file), record.to_string()).expect("seed pending record");
}

/// The JSON bodies of every recorded request whose first line is `line`.
fn bodies_of(seen: &[String], line: &str) -> Vec<serde_json::Value> {
    seen.iter()
        .filter(|r| r.lines().next() == Some(line))
        .map(|r| serde_json::from_str(&crate::testutil::request_body(r)).expect("json body"))
        .collect()
}

const CLAUDE_SPENT: &str = r#"{"result":"reset","reason":null,"resets_left":0,"cleared":["five_hour","seven_day"],"weekly_resets_at":null,"cooldown_until":null}"#;

/// A claude stub: reads answer `read_at(i)`, the org read the profile body,
/// spends `spend_at(i)`; `max` one above the requests the test expects.
fn claude_spend_stub(
    max: usize,
    read_at: impl Fn(usize) -> String + Send + 'static,
    spend_at: impl Fn(usize) -> (u16, String) + Send + 'static,
) -> (
    usage::codex_reset::ResetUrls,
    std::thread::JoinHandle<Vec<String>>,
) {
    let (addr, handle) = crate::testutil::serve_endpoints_raw(max, move |path, i| {
        if path.starts_with("/api/oauth/usage") {
            (200, read_at(i))
        } else if path == "/api/oauth/profile" {
            (200, RESET_PROFILE_BODY.to_string())
        } else {
            spend_at(i)
        }
    });
    (usage::codex_reset::ResetUrls::under(&addr), handle)
}

/// A claude spend answered 503 has an unknown outcome: the re-run re-sends
/// the same grant and request id, even though the read now shows no grant
/// left (the first spend landed and its reply was lost), and the settled
/// reply clears the record.
#[test]
fn limit_reset_resends_a_claude_spend_whose_reply_was_lost() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (urls, handle) = claude_spend_stub(
        8,
        |i| {
            if i < 3 {
                CEDAR_EMBER_THREE_GRANTS.to_string()
            } else {
                CEDAR_EMBER_NO_GRANT.to_string()
            }
        },
        |i| {
            if i == 2 {
                (503, "busy".to_string())
            } else {
                (200, CLAUDE_SPENT.to_string())
            }
        },
    );

    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect_err("a 503");
    let pending = pending_path("cl2", CLAUDE_PENDING);
    assert!(pending.is_file(), "an unknown outcome leaves its record");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&pending)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the record is the user's alone");
    }

    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
        .expect("the re-send settles");
    assert!(!pending.exists(), "a settled reply clears the record");

    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [
            RESET_READ,
            RESET_PROFILE,
            RESET_SPEND,
            RESET_READ,
            RESET_PROFILE,
            RESET_SPEND,
            RESET_READ
        ]
    );
    let spends = bodies_of(&seen, RESET_SPEND);
    assert_eq!(spends[0]["grant_id"], "g-week");
    assert_eq!(
        spends[0], spends[1],
        "the re-run re-sends the first request byte for byte"
    );
}

/// `cl2`'s stored banked-reset reading off disk.
fn stored_limit_resets() -> Option<usage::LimitResets> {
    crate::profile_cache::load_profile_cache::<usage::LimitResets>(
        &crate::profile::ProfileName::from("cl2"),
        crate::profile_cache::LIMIT_RESETS_FILE,
    )
}

/// A spent count must not wait for the hourly read: after the spend the CLI
/// reads the status again and lands what the server says, never its own
/// subtraction. The reading on disk says 9 and the first read 2 usable; the
/// re-read answers a body whose two `resets_total: 1` / `resets_left: 1`
/// grants rise to 3 (the unusable one still adds nothing), so the usable
/// count is g-old's 3 plus g-week's 1 = 4, and only the re-read's figure
/// passes; the reading keeps every grant the re-read listed.
#[test]
fn limit_reset_lands_the_count_the_server_reads_after_a_claude_spend() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    crate::testutil::write_claude_limit_resets(
        "cl2",
        9,
        &["seven_day_blue"],
        Some("2099-01-01"),
        1,
    );
    let (urls, handle) = claude_spend_stub(
        5,
        |i| {
            if i == 0 {
                CEDAR_EMBER_THREE_GRANTS.to_string()
            } else {
                CEDAR_EMBER_THREE_GRANTS.replace(
                    r#""resets_total": 1, "resets_left": 1,"#,
                    r#""resets_total": 3, "resets_left": 3,"#,
                )
            }
        },
        |_| (200, CLAUDE_SPENT.to_string()),
    );

    let before = crate::usage::now_ms();
    let used = stdout_of(|| {
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
            .expect("a settled spend");
    });
    let after = crate::usage::now_ms();

    assert_eq!(
        used,
        [
            "clauth: used a limit reset on 'cl2': reset 5h and 7d, 0 left.",
            "clauth: the daemon shows the new usage at its next poll.",
        ]
    );
    let reading = stored_limit_resets().expect("a reading on disk");
    assert_eq!(
        reading.usable, 4,
        "the re-read's count (3 + 1), never the first read's 2"
    );
    let left: Vec<(&str, String)> = reading
        .grants
        .iter()
        .map(|g| (g.id.as_str(), g.left_of_total()))
        .collect();
    assert_eq!(
        left,
        [
            ("g-old", "3/3".to_string()),
            ("g-week", "1/2".to_string()),
            ("g-cool", "3/3".to_string())
        ],
        "every grant the re-read listed, as it listed it"
    );
    let stamp = reading.fetched_at.expect("the read's own stamp");
    assert!(
        (before..=after).contains(&stamp),
        "{before} <= {stamp} <= {after}"
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND, RESET_READ],
        "one read after the spend, and only after it"
    );
}

/// A spend the server took with a re-read that fails leaves no surface
/// showing the spent count: the reading goes and the spend still succeeds.
#[test]
fn limit_reset_drops_the_reading_when_the_read_after_a_claude_spend_fails() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    crate::testutil::write_claude_limit_resets("cl2", 2, &["five_hour"], None, 1);
    let (addr, handle) = crate::testutil::serve_endpoints_raw(5, |path, i| {
        if path.starts_with("/api/oauth/usage") {
            if i == 0 {
                (200, CEDAR_EMBER_THREE_GRANTS.to_string())
            } else {
                (503, "busy".to_string())
            }
        } else if path == "/api/oauth/profile" {
            (200, RESET_PROFILE_BODY.to_string())
        } else {
            (200, CLAUDE_SPENT.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
        .expect("the spend succeeded, whatever the re-read did");

    assert!(
        !pending_path("cl2", "limit_resets.json").exists(),
        "no surface keeps showing the spent count"
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND, RESET_READ],
        "the re-read is not retried"
    );
}

/// The record is gone once a spend settles, so a run killed during the re-read
/// must already have said what it spent: a re-run with no such line and no
/// record spends the next grant. The stub copies stdout at the re-read itself.
#[test]
fn limit_reset_prints_a_claude_spends_outcome_before_the_read_after_it() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let out = crate::out::OutCapture::new();
    let at_reread = std::sync::Arc::new(std::sync::Mutex::new(None::<Vec<u8>>));
    let (urls, handle) = {
        let out = out.clone();
        let at_reread = std::sync::Arc::clone(&at_reread);
        claude_spend_stub(
            5,
            move |i| {
                if i > 0 {
                    *at_reread.lock().expect("the stub's slot") = Some(out.snapshot());
                }
                CEDAR_EMBER_THREE_GRANTS.to_string()
            },
            |_| (200, CLAUDE_SPENT.to_string()),
        )
    };

    {
        let _guard = out.capture_here();
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
            .expect("a settled spend");
    }

    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND, RESET_READ],
    );
    let printed = at_reread
        .lock()
        .expect("the stub's slot")
        .take()
        .expect("the stub saw the re-read");
    assert_eq!(
        String::from_utf8(printed)
            .expect("utf-8 stdout")
            .lines()
            .collect::<Vec<_>>(),
        [
            "clauth: used a limit reset on 'cl2': reset 5h and 7d, 0 left.",
            "clauth: the daemon shows the new usage at its next poll.",
        ],
        "stdout as it stood when the re-read reached the server"
    );
}

/// A stdout reader that left (`clauth limit-reset cl2 --yes | head -1`) must
/// not take the re-read with it: the spend settled, so the run goes on, lands
/// the count and exits as it would have. Only the re-read's figure passes.
#[test]
fn limit_reset_lands_the_count_when_stdouts_reader_left_after_a_claude_spend() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    crate::testutil::write_claude_limit_resets("cl2", 9, &[], None, 1);
    let (urls, handle) = claude_spend_stub(
        5,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );

    let out = crate::out::OutCapture::reader_gone();
    {
        let _guard = out.capture_here();
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
            .expect("a settled spend");
    }

    assert!(out.snapshot().is_empty(), "nobody read those lines");
    assert_eq!(stored_limit_resets().expect("a reading").usable, 2);
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND, RESET_READ],
    );
}

/// An `already_used` answer leaves no record either, so it is said before the
/// re-read like a success: a run killed there has already told the user. It
/// is said once, and the run still exits 1. The stub copies stderr at the
/// re-read itself.
#[test]
fn limit_reset_prints_an_already_used_answer_before_the_read_after_it() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let stderr = crate::out::ErrCapture::new();
    let at_reread = std::sync::Arc::new(std::sync::Mutex::new(None::<Vec<u8>>));
    let (urls, handle) = {
        let stderr = stderr.clone();
        let at_reread = std::sync::Arc::clone(&at_reread);
        claude_spend_stub(
            5,
            move |i| {
                if i > 0 {
                    *at_reread.lock().expect("the stub's slot") = Some(stderr.snapshot());
                }
                CEDAR_EMBER_THREE_GRANTS.to_string()
            },
            |_| {
                (
                    200,
                    r#"{"result":"already_used","reason":"already_used","resets_left":0,"cleared":[]}"#
                        .to_string(),
                )
            },
        )
    };

    let out = crate::out::OutCapture::new();
    let result = {
        let _out = out.capture_here();
        let _err = stderr.capture_here();
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
    };

    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND, RESET_READ],
    );
    let err = result.expect_err("already used");
    assert!(
        err.downcast_ref::<FailureReported>().is_some(),
        "main prints no second line: {err:?}"
    );
    let want = "Error: that limit reset on 'cl2' was already used; run `clauth limit-reset cl2 \
                --list` to see what is left\n";
    let printed = at_reread
        .lock()
        .expect("the stub's slot")
        .take()
        .expect("the stub saw the re-read");
    assert_eq!(String::from_utf8(printed).expect("utf-8 stderr"), want);
    assert_eq!(
        String::from_utf8(stderr.snapshot()).expect("utf-8 stderr"),
        want,
        "said once"
    );
    assert!(out.snapshot().is_empty(), "nothing on stdout");
}

/// A refusal that moved no count (here: not at a limit) runs no re-read, so
/// it prints nothing early: the run returns it and `main` says it, once.
#[test]
fn limit_reset_returns_a_refusal_that_moved_no_count_and_prints_nothing_itself() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (urls, handle) = claude_spend_stub(
        4,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| {
            (
                200,
                r#"{"result":"not_limited","reason":"not_limited","resets_left":1,"cleared":[]}"#
                    .to_string(),
            )
        },
    );

    let out = crate::out::OutCapture::new();
    let stderr = crate::out::ErrCapture::new();
    let result = {
        let _out = out.capture_here();
        let _err = stderr.capture_here();
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
    };

    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND],
        "no re-read after a refusal"
    );
    let err = result.expect_err("not at a limit");
    assert!(
        err.downcast_ref::<FailureReported>().is_none(),
        "main must print it: {err:?}"
    );
    assert_eq!(
        err.to_string(),
        "'cl2' is not at a limit that reset covers, so no reset was used"
    );
    assert!(
        stderr.snapshot().is_empty(),
        "nothing on stderr before main"
    );
    assert!(out.snapshot().is_empty(), "nothing on stdout");
}

/// A failed re-read deletes only a reading older than the spend: one stamped
/// after it came from a side read that already saw the spend, and is the best
/// count clauth holds.
#[test]
fn limit_reset_keeps_a_reading_newer_than_the_spend_when_the_read_after_it_fails() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let newer = crate::usage::now_ms() + 3_600_000;
    crate::testutil::write_claude_limit_resets("cl2", 7, &["five_hour"], None, newer);
    let (addr, handle) = crate::testutil::serve_endpoints_raw(5, |path, i| {
        if path.starts_with("/api/oauth/usage") {
            if i == 0 {
                (200, CEDAR_EMBER_THREE_GRANTS.to_string())
            } else {
                (503, "busy".to_string())
            }
        } else if path == "/api/oauth/profile" {
            (200, RESET_PROFILE_BODY.to_string())
        } else {
            (200, CLAUDE_SPENT.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
        .expect("the spend succeeded, whatever the re-read did");

    let reading = stored_limit_resets().expect("the newer reading stays");
    assert_eq!((reading.usable, reading.fetched_at), (7, Some(newer)));
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND, RESET_READ],
    );
}

/// On a re-send the spend is this run's send: a reading taken after a first
/// send that never landed predates it, so a failed re-read deletes that reading
/// rather than keeping a count one too high.
#[test]
fn limit_reset_drops_a_reading_older_than_the_resend_when_the_read_after_it_fails() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (addr, handle) = crate::testutil::serve_endpoints_raw(8, |path, i| {
        if path.starts_with("/api/oauth/usage") {
            if i == 6 {
                (503, "busy".to_string())
            } else {
                (200, CEDAR_EMBER_THREE_GRANTS.to_string())
            }
        } else if path == "/api/oauth/profile" {
            (200, RESET_PROFILE_BODY.to_string())
        } else if i == 2 {
            (503, "busy".to_string())
        } else {
            (200, CLAUDE_SPENT.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect_err("a 503");
    crate::testutil::write_claude_limit_resets(
        "cl2",
        2,
        &["five_hour"],
        None,
        crate::usage::now_ms(),
    );

    let stderr = crate::out::ErrCapture::new();
    {
        let _err = stderr.capture_here();
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
            .expect("the re-send spent");
    }

    assert!(
        stored_limit_resets().is_none(),
        "a reading older than this run's send is gone"
    );
    assert_eq!(
        String::from_utf8(stderr.snapshot()).expect("utf-8"),
        "clauth: 'cl2': the limit reset read after the spend failed \
         (Anthropic answered with HTTP 503); the stored count was dropped\n",
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [
            RESET_READ,
            RESET_PROFILE,
            RESET_SPEND,
            RESET_READ,
            RESET_PROFILE,
            RESET_SPEND,
            RESET_READ,
        ],
    );
}

/// A re-send answered `already_used` means the first send landed, so the
/// count moved although this run exits with an error.
#[test]
fn limit_reset_lands_the_count_after_a_resend_the_first_send_already_spent() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    crate::testutil::write_claude_limit_resets("cl2", 9, &[], None, 1);
    let (urls, handle) = claude_spend_stub(
        8,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |i| {
            if i == 2 {
                (503, "busy".to_string())
            } else {
                (
                    200,
                    r#"{"result":"already_used","reason":"already_used","resets_left":0,"cleared":[]}"#
                        .to_string(),
                )
            }
        },
    );

    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect_err("a 503");
    assert_eq!(
        stored_limit_resets().expect("untouched").usable,
        9,
        "a lost spend changes nothing"
    );
    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
        .expect_err("already used");

    assert_eq!(stored_limit_resets().expect("a reading").usable, 2);
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [
            RESET_READ,
            RESET_PROFILE,
            RESET_SPEND,
            RESET_READ,
            RESET_PROFILE,
            RESET_SPEND,
            RESET_READ
        ]
    );
}

/// A spend that took nothing, or whose outcome is open, reads nothing more
/// and leaves the reading's bytes alone.
#[test]
fn limit_reset_leaves_the_reading_alone_when_a_claude_spend_took_nothing() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    crate::testutil::write_claude_limit_resets("cl2", 2, &["five_hour"], None, 1);
    let file = pending_path("cl2", "limit_resets.json");
    let bytes = std::fs::read(&file).expect("the seeded reading");

    for (status, body) in [
        (
            200,
            r#"{"result":"not_limited","reason":"not_limited","resets_left":1,"cleared":[]}"#,
        ),
        (
            200,
            r#"{"result":"reset","reason":"reset_unconfirmed","resets_left":null,"cleared":[]}"#,
        ),
        (503, "busy"),
    ] {
        let (urls, handle) = claude_spend_stub(
            4,
            |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
            move |_| (status, body.to_string()),
        );
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect_err(body);

        assert_eq!(std::fs::read(&file).expect("the reading"), bytes, "{body}");
        let seen = handle.join().expect("join stub");
        assert_eq!(
            request_lines(&seen),
            [RESET_READ, RESET_PROFILE, RESET_SPEND],
            "{body}"
        );
        // An open outcome leaves its record, which the next case must not re-send.
        let record = pending_path("cl2", CLAUDE_PENDING);
        if record.exists() {
            std::fs::remove_file(&record).expect("drop the record");
        }
    }
}

/// A login that moved while the spend ran owns the file now: the old login's
/// figure never lands on it, and a failed read never deletes it. The stub
/// swaps the stored login as the re-read arrives.
#[test]
fn limit_reset_keeps_the_reading_of_a_login_that_moved_during_a_claude_spend() {
    for (status, body) in [(200, CEDAR_EMBER_THREE_GRANTS), (503, "busy")] {
        let _home = crate::testutil::HomeSandbox::new();
        seed_claude_reset_profiles();
        crate::testutil::write_claude_limit_resets("cl2", 7, &["five_hour"], None, 1);
        let file = pending_path("cl2", "limit_resets.json");
        let bytes = std::fs::read(&file).expect("the seeded reading");
        let (addr, handle) = crate::testutil::serve_endpoints_raw(5, move |path, i| {
            if path.starts_with("/api/oauth/usage") {
                if i == 0 {
                    return (200, CEDAR_EMBER_THREE_GRANTS.to_string());
                }
                let name = crate::profile::ProfileName::from("cl2");
                let mut profile = crate::profile::load_profile(&name).expect("load cl2");
                profile.credentials = Some(crate::profile::ClaudeCredentials {
                    claude_ai_oauth: Some(crate::profile::OAuthToken {
                        access_token: "at.other".into(),
                        refresh_token: Some("rt.other".into()),
                        expires_at: Some(crate::usage::now_ms() as i64 + 8 * 3_600_000),
                        scopes: None,
                        subscription_type: None,
                        ..crate::profile::OAuthToken::default_extra()
                    }),
                });
                crate::profile::save_profile(&profile).expect("save cl2");
                (status, body.to_string())
            } else if path == "/api/oauth/profile" {
                (200, RESET_PROFILE_BODY.to_string())
            } else {
                (200, CLAUDE_SPENT.to_string())
            }
        });
        let urls = usage::codex_reset::ResetUrls::under(&addr);

        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
            .expect("a settled spend");

        assert_eq!(
            std::fs::read(&file).expect("the reading"),
            bytes,
            "{status}"
        );
        handle.join().expect("join stub");
    }
}

/// A record younger than 600 s pins its grant: naming that grant re-sends
/// the recorded request, naming another is refused before any request with
/// the line naming the command that re-sends it, and the record stays.
#[test]
fn limit_reset_sends_a_fresh_claude_record_only_for_its_own_grant() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let sent_at_ms = crate::usage::now_ms() - 10_000;
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g-old",
            "request_id": "seeded-id",
            "sent_at_ms": sent_at_ms,
        }),
    );
    let (listener, untouched) = untouched_reset_urls();
    let err = limit_reset_with("cl2", Some("g-week"), true, false, &untouched, no_prompt)
        .expect_err("another grant is refused");
    assert_eq!(
        err.to_string(),
        crate::usage::claude_reset::pinned_record_line("cl2", "g-old", sent_at_ms)
    );
    assert_eq!(crate::exit_code(Err(err)), 1);
    assert_nothing_sent(&listener);
    assert!(
        pending_path("cl2", CLAUDE_PENDING).exists(),
        "the record stays"
    );

    let (urls, handle) = claude_spend_stub(
        5,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );

    limit_reset_with("cl2", Some("g-old"), true, false, &urls, no_prompt)
        .expect("the re-send settles");

    let seen = handle.join().expect("join stub");
    assert_eq!(
        bodies_of(&seen, RESET_SPEND),
        [
            serde_json::json!({"program": "cedar_ember", "grant_id": "g-old", "request_id": "seeded-id"})
        ]
    );
    assert!(!pending_path("cl2", CLAUDE_PENDING).exists());
}

/// A record 600 s old or older is past the server's window: the spend picks
/// the next grant under a new id, and the stale record is gone.
#[test]
fn limit_reset_drops_a_stale_claude_record() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g-old",
            "request_id": "stale-id",
            "sent_at_ms": crate::usage::now_ms() - 600_000,
        }),
    );
    let (urls, handle) = claude_spend_stub(
        5,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );

    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect("a fresh spend");

    let seen = handle.join().expect("join stub");
    let spends = bodies_of(&seen, RESET_SPEND);
    assert_eq!(spends.len(), 1);
    assert_eq!(spends[0]["grant_id"], "g-week");
    assert_ne!(spends[0]["request_id"], "stale-id");
    assert!(!pending_path("cl2", CLAUDE_PENDING).exists());
}

/// A refused spend (a 4xx) spent nothing: no record survives it, and the next
/// run sends a new request id.
#[test]
fn limit_reset_keeps_no_claude_record_past_a_refusal() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (urls, handle) = claude_spend_stub(
        8,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |i| {
            if i == 2 {
                (409, r#"{"error":"conflict"}"#.to_string())
            } else {
                (200, CLAUDE_SPENT.to_string())
            }
        },
    );

    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect_err("a 409");
    assert!(!pending_path("cl2", CLAUDE_PENDING).exists());
    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect("a fresh spend");

    let seen = handle.join().expect("join stub");
    let spends = bodies_of(&seen, RESET_SPEND);
    assert_eq!(spends.len(), 2);
    assert_ne!(spends[0]["request_id"], spends[1]["request_id"]);
}

/// The record lands before the spend leaves: it is on disk, holding the ids
/// the POST carries, at the moment the stub receives the POST.
#[test]
fn limit_reset_records_a_claude_spend_before_sending_it() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let at_send = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let seen_at_send = std::sync::Arc::clone(&at_send);
    let (urls, handle) = claude_spend_stub(
        5,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        move |_| {
            *seen_at_send.lock().expect("lock") =
                std::fs::read_to_string(pending_path("cl2", CLAUDE_PENDING)).ok();
            (200, CLAUDE_SPENT.to_string())
        },
    );

    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect("a spend");

    let seen = handle.join().expect("join stub");
    let spends = bodies_of(&seen, RESET_SPEND);
    let record: serde_json::Value = serde_json::from_str(
        at_send
            .lock()
            .expect("lock")
            .as_deref()
            .expect("the record exists when the spend arrives"),
    )
    .expect("record json");
    assert_eq!(record["grant_id"], spends[0]["grant_id"]);
    assert_eq!(record["request_id"], spends[0]["request_id"]);
}

/// A record path clauth cannot read or replace (a directory sits there) stops
/// the spend with nothing sent: the record is checked first, since a record
/// pins which reset may be sent.
#[test]
fn limit_reset_sends_no_claude_spend_it_cannot_record() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    std::fs::create_dir_all(pending_path("cl2", CLAUDE_PENDING)).expect("a dir in the way");
    let (listener, urls) = untouched_reset_urls();

    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
        .expect_err("no record, no spend");

    assert_nothing_sent(&listener);
}

const CODEX_LIST: &str = "GET /backend-api/wham/rate-limit-reset-credits HTTP/1.1";
const CODEX_CONSUME: &str = "POST /backend-api/wham/rate-limit-reset-credits/consume HTTP/1.1";
const CODEX_TWO_AVAILABLE: &str = r#"{"credits": [
    {"id": "later", "reset_type": "codex_rate_limits", "status": "available", "granted_at": "2026-01-01T00:00:00Z", "expires_at": "2027-06-01T00:00:00Z"},
    {"id": "soon", "reset_type": "codex_rate_limits", "status": "available", "granted_at": "2026-01-02T00:00:00Z", "expires_at": "2027-01-01T00:00:00Z", "title": "Full reset"}
], "available_count": 2}"#;
const CODEX_SOON_REDEEMED: &str = r#"{"credits": [
    {"id": "later", "reset_type": "codex_rate_limits", "status": "available", "granted_at": "2026-01-01T00:00:00Z", "expires_at": "2027-06-01T00:00:00Z"},
    {"id": "soon", "reset_type": "codex_rate_limits", "status": "redeemed", "granted_at": "2026-01-02T00:00:00Z", "expires_at": "2027-01-01T00:00:00Z", "title": "Full reset"}
], "available_count": 1}"#;
const CODEX_CONSUMED: &str = r#"{"code": "reset", "windows_reset": 2}"#;

/// A consume answered in a shape clauth cannot read has an unknown outcome:
/// the re-run re-sends the same credit and redeem id, and the settled reply
/// clears the record and reads the list again.
#[test]
fn limit_reset_resends_a_codex_consume_whose_reply_was_lost() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let (addr, handle) = crate::testutil::serve_endpoints_raw(5, |path, i| match (path, i) {
        (_, 1) => (200, "<html>gateway</html>".to_string()),
        (_, 2) => (200, CODEX_SOON_REDEEMED.to_string()),
        (p, _) if p.ends_with("/consume") => (200, CODEX_CONSUMED.to_string()),
        _ => (200, CODEX_TWO_AVAILABLE.to_string()),
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt)
        .expect_err("an unread reply");
    let pending = pending_path("cx", CODEX_PENDING);
    assert!(pending.is_file(), "an unknown outcome leaves its record");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&pending)
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "the record is the user's alone");
    }

    limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt)
        .expect("the re-send settles");
    assert!(!pending.exists(), "a settled reply clears the record");

    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [
            CODEX_LIST,
            CODEX_CONSUME,
            CODEX_LIST,
            CODEX_CONSUME,
            CODEX_LIST
        ]
    );
    let consumes = bodies_of(&seen, CODEX_CONSUME);
    assert_eq!(consumes[0]["credit_id"], "soon");
    assert_eq!(
        consumes[0], consumes[1],
        "the re-run re-sends the first request byte for byte"
    );
}

/// A codex record younger than 600 s pins its credit: naming another is
/// refused before any request, naming it re-sends the recorded consume.
#[test]
fn limit_reset_sends_a_fresh_codex_record_only_for_its_own_credit() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let sent_at_ms = crate::usage::now_ms() - 10_000;
    write_pending(
        "cx",
        CODEX_PENDING,
        &serde_json::json!({
            "credit_id": "later",
            "redeem_request_id": "seeded-key",
            "sent_at_ms": sent_at_ms,
        }),
    );
    let (listener, untouched) = untouched_reset_urls();
    let err = limit_reset_with("cx", Some("soon"), true, false, &untouched, no_prompt)
        .expect_err("another credit is refused");
    assert_eq!(
        err.to_string(),
        crate::usage::codex_reset::pinned_record_line("cx", "later", sent_at_ms)
    );
    assert_nothing_sent(&listener);

    let (addr, handle) = crate::testutil::serve_endpoints_raw(4, |path, _i| {
        if path.ends_with("/consume") {
            (200, CODEX_CONSUMED.to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    limit_reset_with("cx", Some("later"), true, false, &urls, no_prompt)
        .expect("the re-send settles");

    let seen = handle.join().expect("join stub");
    assert_eq!(
        bodies_of(&seen, CODEX_CONSUME),
        [serde_json::json!({"redeem_request_id": "seeded-key", "credit_id": "later"})]
    );
    assert!(!pending_path("cx", CODEX_PENDING).exists());
}

/// A refused consume (a 4xx) spent nothing: no codex record survives it.
#[test]
fn limit_reset_keeps_no_codex_record_past_a_refusal() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let (addr, handle) = crate::testutil::serve_endpoints_raw(3, |path, _i| {
        if path.ends_with("/consume") {
            (409, r#"{"error":"conflict"}"#.to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt).expect_err("a 409");

    assert!(!pending_path("cx", CODEX_PENDING).exists());
    handle.join().expect("join stub");
}

/// A codex list read lands under the login it was read for only: a re-login
/// while the read is in flight leaves no `limit_resets.json`, the same read
/// under its own login lands one, and a codex forget drops it.
#[test]
fn limit_reset_a_codex_list_lands_under_its_own_login_and_forget_drops_it() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let path = pending_path("cx", crate::profile_cache::LIMIT_RESETS_FILE);

    let (addr, handle) = crate::testutil::serve_endpoints_raw(1, |_, _i| {
        crate::testutil::write_codex_store(
            "cx",
            r#"{ "tokens": {"id_token": "id.other", "access_token": "at.other", "refresh_token": "rt.other", "account_id": "other"} }"#,
        );
        (200, CODEX_TWO_AVAILABLE.to_string())
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    crate::limit_reset::list_codex("cx", &urls).expect("the read lists");
    handle.join().expect("join stub");
    assert!(
        !path.is_file(),
        "a list read for another account than the stored login lands nothing"
    );

    crate::testutil::write_codex_store("cx", &crate::testutil::codex_auth_body("at.cx", "rt.cx"));
    let (addr, handle) =
        crate::testutil::serve_endpoints_raw(1, |_, _i| (200, CODEX_TWO_AVAILABLE.to_string()));
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    crate::limit_reset::list_codex("cx", &urls).expect("the read lists");
    handle.join().expect("join stub");
    assert!(
        path.is_file(),
        "a list read under its own login lands the credits"
    );

    crate::usage::forget_disk(
        &crate::profile::ProfileName::from("cx"),
        crate::usage::Half::Codex,
    );
    assert!(
        !path.is_file(),
        "a codex re-login's forget drops the landed list"
    );
}

/// A codex login that moved while the spend ran owns the stored list now: a
/// failed re-read never deletes it, and the note says nothing was touched. The
/// stub swaps the stored login as the re-read arrives.
#[test]
fn limit_reset_keeps_a_codex_list_of_a_login_that_moved_during_the_spend() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    crate::testutil::write_claude_limit_resets("cx", 2, &[], None, 1);
    let path = pending_path("cx", crate::profile_cache::LIMIT_RESETS_FILE);
    let bytes = std::fs::read(&path).expect("the seeded list");
    let (addr, handle) = crate::testutil::serve_endpoints_raw(4, |path, i| {
        if path.ends_with("/consume") {
            (200, CODEX_CONSUMED.to_string())
        } else if i == 2 {
            crate::testutil::write_codex_store(
                "cx",
                r#"{ "tokens": {"id_token": "id.other", "access_token": "at.other", "refresh_token": "rt.other", "account_id": "other"} }"#,
            );
            (503, "busy".to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    let stderr = crate::out::ErrCapture::new();
    {
        let _err = stderr.capture_here();
        limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt)
            .expect("the spend settled");
    }

    assert_eq!(
        std::fs::read(&path).expect("the list stays"),
        bytes,
        "the new login's list is not the old login's to drop"
    );
    assert_eq!(
        String::from_utf8(stderr.snapshot()).expect("utf-8"),
        "clauth: 'cx': the reset list read after the spend failed (codex answered with HTTP \
         503); the stored login changed or could not be read, so nothing was touched\n",
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [CODEX_LIST, CODEX_CONSUME, CODEX_LIST]
    );
}

/// A side read that landed after this run's send is the best list clauth
/// holds: a failed re-read keeps it and says so, rather than drop a list the
/// daemon already saw the spend in.
#[test]
fn limit_reset_keeps_a_codex_list_stamped_after_the_spend_when_the_read_after_it_fails() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let newer = crate::usage::now_ms() + 3_600_000;
    crate::testutil::write_claude_limit_resets("cx", 2, &[], None, newer);
    let path = pending_path("cx", crate::profile_cache::LIMIT_RESETS_FILE);
    let bytes = std::fs::read(&path).expect("the seeded list");
    let (addr, handle) = crate::testutil::serve_endpoints_raw(4, |path, i| {
        if path.ends_with("/consume") {
            (200, CODEX_CONSUMED.to_string())
        } else if i == 0 {
            (200, CODEX_TWO_AVAILABLE.to_string())
        } else {
            (503, "busy".to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    let stderr = crate::out::ErrCapture::new();
    {
        let _err = stderr.capture_here();
        limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt)
            .expect("the spend settled");
    }

    assert_eq!(
        std::fs::read(&path).expect("the newer list stays"),
        bytes,
        "a list the daemon read after this run's send is not the spend's to drop"
    );
    assert_eq!(
        String::from_utf8(stderr.snapshot()).expect("utf-8"),
        "clauth: 'cx': the reset list read after the spend failed (codex answered with HTTP \
         503); the stored list is newer than the spend, so it stays\n",
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [CODEX_LIST, CODEX_CONSUME, CODEX_LIST]
    );
}

/// The control: a stored list older than this run's send is dropped after a
/// failed re-read, and the note says so.
#[test]
fn limit_reset_drops_a_codex_list_older_than_the_spend_when_the_read_after_it_fails() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    crate::testutil::write_claude_limit_resets("cx", 2, &[], None, 1);
    let path = pending_path("cx", crate::profile_cache::LIMIT_RESETS_FILE);
    let (addr, handle) = crate::testutil::serve_endpoints_raw(4, |path, i| {
        if path.ends_with("/consume") {
            (200, CODEX_CONSUMED.to_string())
        } else if i == 0 {
            (200, CODEX_TWO_AVAILABLE.to_string())
        } else {
            (503, "busy".to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    let stderr = crate::out::ErrCapture::new();
    {
        let _err = stderr.capture_here();
        limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt)
            .expect("the spend settled");
    }

    assert!(!path.exists(), "a list older than this run's send is gone");
    assert_eq!(
        String::from_utf8(stderr.snapshot()).expect("utf-8"),
        "clauth: 'cx': the reset list read after the spend failed (codex answered with HTTP \
         503); the stored list was dropped\n",
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [CODEX_LIST, CODEX_CONSUME, CODEX_LIST]
    );
}

// ── limit-reset re-send fixes (round 2) ──────────────────────────────────────

/// A claude 200 whose reason says the outcome is unconfirmed is not settled:
/// the record stays for the re-run.
#[test]
fn limit_reset_keeps_a_claude_record_past_an_unconfirmed_reply() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let unconfirmed =
        r#"{"result":"reset","reason":"reset_unconfirmed","resets_left":null,"cleared":[]}"#;
    let (urls, handle) = claude_spend_stub(
        3,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        move |_| (200, unconfirmed.to_string()),
    );
    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
        .expect_err("unconfirmed");
    assert!(
        pending_path("cl2", CLAUDE_PENDING).is_file(),
        "an unconfirmed reply keeps its record"
    );
    handle.join().expect("join stub");
}

/// A claude 200 whose result the outcome line does not map is not settled: the
/// record stays.
#[test]
fn limit_reset_keeps_a_claude_record_past_an_unrecognized_result() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (urls, handle) = claude_spend_stub(
        3,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| {
            (
                200,
                r#"{"result":"boom","reason":null,"resets_left":null,"cleared":[]}"#.to_string(),
            )
        },
    );
    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
        .expect_err("unrecognized result");
    assert!(
        pending_path("cl2", CLAUDE_PENDING).is_file(),
        "an unrecognized result keeps its record"
    );
    handle.join().expect("join stub");
}

/// A claude 200 that names a definite refusal clears the record: the spend
/// provably spent nothing.
#[test]
fn limit_reset_clears_a_claude_record_on_a_definite_refusal() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (urls, handle) = claude_spend_stub(
        3,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| {
            (
                200,
                r#"{"result":"ineligible","reason":"tier","resets_left":null,"cleared":[]}"#
                    .to_string(),
            )
        },
    );
    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
        .expect_err("a definite refusal");
    assert!(
        !pending_path("cl2", CLAUDE_PENDING).exists(),
        "a definite refusal clears the record"
    );
    handle.join().expect("join stub");
}

/// A codex 200 whose code is unknown is not settled: the record stays.
#[test]
fn limit_reset_keeps_a_codex_record_past_an_unrecognized_code() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let (addr, handle) = crate::testutil::serve_endpoints_raw(2, |path, _i| {
        if path.ends_with("/consume") {
            (
                200,
                r#"{"code":"partially_reset","windows_reset":0}"#.to_string(),
            )
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt)
        .expect_err("unrecognized code");
    assert!(
        pending_path("cx", CODEX_PENDING).is_file(),
        "an unrecognized code keeps its record"
    );
    handle.join().expect("join stub");
}

/// A codex 200 that names a definite refusal clears the record.
#[test]
fn limit_reset_clears_a_codex_record_on_a_definite_refusal() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let (addr, handle) = crate::testutil::serve_endpoints_raw(2, |path, _i| {
        if path.ends_with("/consume") {
            (
                200,
                r#"{"code":"nothing_to_reset","windows_reset":0}"#.to_string(),
            )
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt)
        .expect_err("a definite refusal");
    assert!(
        !pending_path("cx", CODEX_PENDING).exists(),
        "a definite refusal clears the record"
    );
    handle.join().expect("join stub");
}

/// Declining a claude re-send keeps the record and prints a line that does not
/// claim nothing was spent; the prompt is the re-send prompt, and nothing is
/// POSTed.
#[test]
fn limit_reset_declining_a_claude_resend_keeps_the_record_and_says_its_open() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g-old",
            "request_id": "seeded-id",
            "sent_at_ms": crate::usage::now_ms() - 10_000,
        }),
    );
    let (urls, handle) = claude_spend_stub(
        3,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    let mut prompted = None;
    let out = stdout_of(|| {
        limit_reset_with("cl2", Some("g-old"), false, true, &urls, |p| {
            prompted = Some(p.to_string());
            Ok(false)
        })
        .expect("a declined re-send is not an error");
    });
    assert_eq!(
        prompted.as_deref(),
        Some(usage::claude_reset::re_send_prompt("cl2").as_str())
    );
    assert_eq!(out, [usage::claude_reset::declined_re_send_line("cl2")]);
    assert!(
        pending_path("cl2", CLAUDE_PENDING).is_file(),
        "a declined re-send keeps the record"
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(request_lines(&seen), [RESET_READ, RESET_PROFILE]);
}

/// Declining a codex re-send keeps the record and prints the open-outcome
/// line; the prompt is the re-send prompt, and nothing is POSTed.
#[test]
fn limit_reset_declining_a_codex_resend_keeps_the_record_and_says_its_open() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    write_pending(
        "cx",
        CODEX_PENDING,
        &serde_json::json!({
            "credit_id": "later",
            "redeem_request_id": "seeded-key",
            "sent_at_ms": crate::usage::now_ms() - 10_000,
        }),
    );
    let (addr, handle) = crate::testutil::serve_endpoints_raw(2, |path, _i| {
        if path.ends_with("/consume") {
            (200, CODEX_CONSUMED.to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    let mut prompted = None;
    let out = stdout_of(|| {
        limit_reset_with("cx", Some("later"), false, true, &urls, |p| {
            prompted = Some(p.to_string());
            Ok(false)
        })
        .expect("a declined re-send is not an error");
    });
    assert_eq!(
        prompted.as_deref(),
        Some(usage::codex_reset::re_send_prompt("cx").as_str())
    );
    assert_eq!(out, [usage::codex_reset::declined_re_send_line("cx")]);
    assert!(
        pending_path("cx", CODEX_PENDING).is_file(),
        "a declined re-send keeps the record"
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(request_lines(&seen), [CODEX_LIST]);
}

/// `--list` with a fresh claude record prints the pending note naming the
/// window's end and leaves the record on disk.
#[test]
fn limit_reset_lists_the_claude_pending_note_with_the_deadline() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let sent_at_ms = crate::usage::now_ms() - 10_000;
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g-old",
            "request_id": "seeded-id",
            "sent_at_ms": sent_at_ms,
        }),
    );
    let (urls, handle) = claude_spend_stub(
        2,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    let out = stdout_of(|| {
        limit_reset_with("cl2", None, false, false, &urls, no_prompt).expect("a list");
    });
    let at = crate::format::local_stamp((sent_at_ms / 1000) as i64).expect("stamp");
    let deadline =
        crate::format::local_stamp(((sent_at_ms + 600_000) / 1000) as i64).expect("stamp");
    let note = format!(
        "clauth: a limit reset sent at {at} got no answer; run `clauth limit-reset cl2 g-old` \
         before {deadline} to re-send it."
    );
    assert_eq!(out.last().map(String::as_str), Some(note.as_str()));
    assert!(
        pending_path("cl2", CLAUDE_PENDING).is_file(),
        "--list leaves the record"
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(request_lines(&seen), [RESET_READ]);
}

/// `--list` with a fresh codex record prints the pending note naming the
/// window's end and leaves the record on disk.
#[test]
fn limit_reset_lists_the_codex_pending_note_with_the_deadline() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let sent_at_ms = crate::usage::now_ms() - 10_000;
    write_pending(
        "cx",
        CODEX_PENDING,
        &serde_json::json!({
            "credit_id": "later",
            "redeem_request_id": "seeded-key",
            "sent_at_ms": sent_at_ms,
        }),
    );
    let (addr, handle) = crate::testutil::serve_endpoints_raw(2, |path, _i| {
        if path.ends_with("/consume") {
            (200, CODEX_CONSUMED.to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    let out = stdout_of(|| {
        limit_reset_with("cx", None, false, false, &urls, no_prompt).expect("a list");
    });
    let at = crate::format::local_stamp((sent_at_ms / 1000) as i64).expect("stamp");
    let deadline =
        crate::format::local_stamp(((sent_at_ms + 600_000) / 1000) as i64).expect("stamp");
    let note = format!(
        "clauth: a usage-limit reset sent at {at} got no answer; run `clauth limit-reset cx \
         later` before {deadline} to re-send it."
    );
    assert_eq!(out.last().map(String::as_str), Some(note.as_str()));
    assert!(
        pending_path("cx", CODEX_PENDING).is_file(),
        "--list leaves the record"
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(request_lines(&seen), [CODEX_LIST]);
}

/// `--list` prints no pending note for a fresh record whose ids the run would
/// refuse: the note and the re-send read one validity check.
#[test]
fn limit_reset_lists_no_pending_note_for_an_unsendable_record() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g-old",
            "request_id": "not a key!",
            "sent_at_ms": crate::usage::now_ms() - 10_000,
        }),
    );
    let (urls, handle) = claude_spend_stub(
        2,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    let out = stdout_of(|| {
        limit_reset_with("cl2", None, false, false, &urls, no_prompt).expect("a list");
    });
    assert_eq!(
        out,
        usage::claude_reset::describe_grants(
            "cl2",
            &usage::claude_reset::read_status(CEDAR_EMBER_THREE_GRANTS)
                .expect("a cedar_ember block"),
        )
    );
    assert!(
        pending_path("cl2", CLAUDE_PENDING).is_file(),
        "--list removes nothing"
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(request_lines(&seen), [RESET_READ]);
}

/// The codex record lands before the consume leaves: it holds the ids the POST
/// carries at the moment the stub receives the POST.
#[test]
fn limit_reset_records_a_codex_consume_before_sending_it() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let at_send = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let seen_at_send = std::sync::Arc::clone(&at_send);
    let (addr, handle) = crate::testutil::serve_endpoints_raw(2, move |path, _i| {
        if path.ends_with("/consume") {
            *seen_at_send.lock().expect("lock") =
                std::fs::read_to_string(pending_path("cx", CODEX_PENDING)).ok();
            (200, CODEX_CONSUMED.to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt).expect("a consume");
    let seen = handle.join().expect("join stub");
    let consumes = bodies_of(&seen, CODEX_CONSUME);
    let record: serde_json::Value = serde_json::from_str(
        at_send
            .lock()
            .expect("lock")
            .as_deref()
            .expect("the record exists when the consume arrives"),
    )
    .expect("record json");
    assert_eq!(record["credit_id"], consumes[0]["credit_id"]);
    assert_eq!(
        record["redeem_request_id"],
        consumes[0]["redeem_request_id"]
    );
}

/// A profile dir made unwritable after the reads refuses the record write and
/// sends nothing, claude.
#[test]
fn limit_reset_refuses_a_claude_spend_it_cannot_record() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let guard = std::sync::Arc::new(std::sync::Mutex::new(
        None::<crate::testutil::UnwritableDir>,
    ));
    let guard_seen = std::sync::Arc::clone(&guard);
    let (urls, handle) = claude_spend_stub(
        3,
        move |_| {
            *guard_seen.lock().expect("lock") = Some(crate::testutil::UnwritableDir::new(
                pending_path("cl2", CLAUDE_PENDING)
                    .parent()
                    .expect("profile dir"),
            ));
            CEDAR_EMBER_THREE_GRANTS.to_string()
        },
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    let err = limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
        .expect_err("no record");
    assert!(
        err.to_string()
            .contains("could not record the pending reset in"),
        "{err}"
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(request_lines(&seen), [RESET_READ, RESET_PROFILE]);
    drop(guard);
}

/// A profile dir made unwritable after the list refuses the record write and
/// sends nothing, codex.
#[test]
fn limit_reset_refuses_a_codex_consume_it_cannot_record() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let guard = std::sync::Arc::new(std::sync::Mutex::new(
        None::<crate::testutil::UnwritableDir>,
    ));
    let guard_seen = std::sync::Arc::clone(&guard);
    let (addr, handle) = crate::testutil::serve_endpoints_raw(2, move |path, _i| {
        if path.ends_with("/consume") {
            (200, CODEX_CONSUMED.to_string())
        } else {
            *guard_seen.lock().expect("lock") = Some(crate::testutil::UnwritableDir::new(
                pending_path("cx", CODEX_PENDING)
                    .parent()
                    .expect("profile dir"),
            ));
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    let err =
        limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt).expect_err("no record");
    assert!(
        err.to_string()
            .contains("could not record the pending reset in"),
        "{err}"
    );
    let seen = handle.join().expect("join stub");
    assert_eq!(request_lines(&seen), [CODEX_LIST]);
    drop(guard);
}

/// A 401 on the spend proves nothing was spent: the record clears.
#[test]
fn limit_reset_keeps_no_claude_record_past_a_401() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (urls, handle) = claude_spend_stub(
        3,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (401, r#"{"error":"stale"}"#.to_string()),
    );
    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect_err("a 401");
    assert!(
        !pending_path("cl2", CLAUDE_PENDING).exists(),
        "a 401 clears the record"
    );
    handle.join().expect("join stub");
}

/// A 401 on the consume proves nothing was spent: the codex record clears.
#[test]
fn limit_reset_keeps_no_codex_record_past_a_401() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let (addr, handle) = crate::testutil::serve_endpoints_raw(2, |path, _i| {
        if path.ends_with("/consume") {
            (401, r#"{"error":"stale"}"#.to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt).expect_err("a 401");
    assert!(
        !pending_path("cx", CODEX_PENDING).exists(),
        "a 401 clears the record"
    );
    handle.join().expect("join stub");
}

/// A failed clear after a settled claude reply prints one stderr line naming
/// the file and keeps the success output and exit.
#[cfg(unix)]
#[test]
fn limit_reset_reports_a_failed_clear_after_a_settled_claude_reply() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let guard = std::sync::Arc::new(std::sync::Mutex::new(
        None::<crate::testutil::UnwritableDir>,
    ));
    let guard_seen = std::sync::Arc::clone(&guard);
    let (urls, handle) = claude_spend_stub(
        4,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        move |_| {
            *guard_seen.lock().expect("lock") = Some(crate::testutil::UnwritableDir::new(
                pending_path("cl2", CLAUDE_PENDING)
                    .parent()
                    .expect("profile dir"),
            ));
            (200, CLAUDE_SPENT.to_string())
        },
    );
    let err_cap = crate::out::ErrCapture::new();
    let err_guard = err_cap.capture_here();
    let out = stdout_of(|| {
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
            .expect("a settled spend");
    });
    drop(err_guard);
    handle.join().expect("join stub");
    let stderr = String::from_utf8(err_cap.snapshot()).expect("utf-8 stderr");
    let path = pending_path("cl2", CLAUDE_PENDING);
    assert!(stderr.contains("clauth: could not remove "), "{stderr}");
    assert!(stderr.contains(&path.display().to_string()), "{stderr}");
    assert!(stderr.contains("after the reset settled"), "{stderr}");
    assert_eq!(out.len(), 2, "the success output is unchanged: {out:?}");
    assert!(
        pending_path("cl2", CLAUDE_PENDING).is_file(),
        "the failed clear leaves the record"
    );
    drop(guard);
}

/// A refresh write that does not land prints one stderr line naming what was
/// not stored, and the spend's success output and exit stay.
#[cfg(unix)]
#[test]
fn limit_reset_reports_the_count_it_could_not_store_after_a_claude_spend() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let guard = std::sync::Arc::new(std::sync::Mutex::new(
        None::<crate::testutil::UnwritableDir>,
    ));
    let guard_seen = std::sync::Arc::clone(&guard);
    let (urls, handle) = claude_spend_stub(
        5,
        move |i| {
            if i == 3 {
                // The re-read lands; the store under the state flock is what
                // the fault hits, after the pending record has cleared.
                *guard_seen.lock().expect("lock") = Some(crate::testutil::UnwritableDir::new(
                    pending_path("cl2", CLAUDE_PENDING)
                        .parent()
                        .expect("profile dir"),
                ));
            }
            CEDAR_EMBER_THREE_GRANTS.to_string()
        },
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    let err_cap = crate::out::ErrCapture::new();
    let err_guard = err_cap.capture_here();
    let out = stdout_of(|| {
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
            .expect("a settled spend");
    });
    drop(err_guard);
    handle.join().expect("join stub");
    let stderr = String::from_utf8(err_cap.snapshot()).expect("utf-8 stderr");
    assert_eq!(
        stderr, "clauth: 'cl2': the limit reset count read after the spend was not stored\n",
        "the run prints exactly the failed landing, never a line claiming a store"
    );
    assert_eq!(out.len(), 2, "the success output is unchanged: {out:?}");
    assert!(stored_limit_resets().is_none(), "the reading did not land");
    drop(guard);
}

/// A record stamped more than 600 s in the future reads stale: it is removed
/// and the normal fresh spend runs.
#[test]
fn limit_reset_drops_a_future_stamped_claude_record() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g-old",
            "request_id": "future-id",
            "sent_at_ms": crate::usage::now_ms() + 700_000,
        }),
    );
    let (urls, handle) = claude_spend_stub(
        4,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect("a fresh spend");
    let seen = handle.join().expect("join stub");
    let spends = bodies_of(&seen, RESET_SPEND);
    assert_eq!(spends.len(), 1);
    assert_eq!(spends[0]["grant_id"], "g-week");
    assert_ne!(spends[0]["request_id"], "future-id");
    assert!(
        !pending_path("cl2", CLAUDE_PENDING).exists(),
        "a future-stamped record is removed"
    );
}

/// Holds `name`'s limit-reset spend lock from a second handle, standing in
/// for another `clauth limit-reset` run mid-spend on the same account.
fn hold_limit_reset_lock(name: &str) -> std::fs::File {
    let path = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("limit-reset-locks")
        .join(format!("{name}.lock"));
    crate::profile::mkdir_700(path.parent().expect("lock parent")).expect("locks dir");
    let holder = crate::profile::open_state_file(&path).expect("open holder handle");
    holder.lock().expect("hold the limit-reset lock");
    holder
}

/// How long a test holds the lock before letting the waiting run go: long
/// enough that an unserialized run's first request lands inside it.
const LIMIT_RESET_HOLD: std::time::Duration = std::time::Duration::from_millis(1500);

/// Two spends on one claude account serialize: a run that finds another run
/// holding the account's limit-reset lock sends nothing, the status read
/// included, until that run lets go, then spends once.
#[test]
fn limit_reset_waits_for_another_claude_run_on_the_same_account() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let released = Arc::new(AtomicBool::new(false));
    let early = Arc::new(AtomicBool::new(false));
    let (urls, handle) = claude_spend_stub(
        5,
        {
            let released = Arc::clone(&released);
            let early = Arc::clone(&early);
            move |_| {
                if !released.load(Ordering::SeqCst) {
                    early.store(true, Ordering::SeqCst);
                }
                CEDAR_EMBER_THREE_GRANTS.to_string()
            }
        },
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    let holder = hold_limit_reset_lock("cl2");
    let run = std::thread::spawn(move || {
        limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
            .map_err(|e| e.to_string())
    });
    std::thread::sleep(LIMIT_RESET_HOLD);
    released.store(true, Ordering::SeqCst);
    drop(holder);
    let outcome = run.join().expect("join run");
    let seen = handle.join().expect("join stub");
    assert!(
        !early.load(Ordering::SeqCst),
        "the run read the account while another run held its lock"
    );
    outcome.expect("the waiting run spends once the lock is free");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND, RESET_READ]
    );
}

/// The codex arm serializes the same way: no listing and no consume while
/// another run holds the account's lock.
#[test]
fn limit_reset_waits_for_another_codex_run_on_the_same_account() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let released = Arc::new(AtomicBool::new(false));
    let early = Arc::new(AtomicBool::new(false));
    let (addr, handle) = crate::testutil::serve_endpoints_raw(4, {
        let released = Arc::clone(&released);
        let early = Arc::clone(&early);
        move |path, _| {
            if !released.load(Ordering::SeqCst) {
                early.store(true, Ordering::SeqCst);
            }
            if path.ends_with("/consume") {
                (200, CODEX_CONSUMED.to_string())
            } else {
                (200, CODEX_TWO_AVAILABLE.to_string())
            }
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    let holder = hold_limit_reset_lock("cx");
    let run = std::thread::spawn(move || {
        limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt)
            .map_err(|e| e.to_string())
    });
    std::thread::sleep(LIMIT_RESET_HOLD);
    released.store(true, Ordering::SeqCst);
    drop(holder);
    let outcome = run.join().expect("join run");
    let seen = handle.join().expect("join stub");
    assert!(
        !early.load(Ordering::SeqCst),
        "the run listed the account while another run held its lock"
    );
    outcome.expect("the waiting run consumes once the lock is free");
    assert_eq!(
        request_lines(&seen),
        [CODEX_LIST, CODEX_CONSUME, CODEX_LIST]
    );
}

/// `--list` spends nothing, so it never waits on a running spend.
#[test]
fn limit_reset_lists_while_another_run_holds_the_account() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (urls, handle) = claude_spend_stub(
        2,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    let _holder = hold_limit_reset_lock("cl2");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(
            tx.send(
                limit_reset_with("cl2", None, false, false, &urls, no_prompt)
                    .map_err(|e| e.to_string()),
            ),
        );
    });
    rx.recv_timeout(std::time::Duration::from_secs(30))
        .expect("--list returned while the lock was held")
        .expect("--list lists");
    let seen = handle.join().expect("join stub");
    assert_eq!(request_lines(&seen), [RESET_READ]);
}

/// A claude record whose grant id is off the sendable pattern reads
/// unreadable: it is removed and the fresh spend runs.
#[test]
fn limit_reset_drops_a_claude_record_with_an_unsendable_grant_id() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g.id",
            "request_id": "seeded-id",
            "sent_at_ms": crate::usage::now_ms() - 10_000,
        }),
    );
    let (urls, handle) = claude_spend_stub(
        4,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect("a fresh spend");
    let seen = handle.join().expect("join stub");
    let spends = bodies_of(&seen, RESET_SPEND);
    assert_eq!(spends[0]["grant_id"], "g-week");
    assert!(!pending_path("cl2", CLAUDE_PENDING).exists());
}

/// A claude record whose request id is off the idempotency-key pattern reads
/// unreadable: it is removed and the fresh spend runs.
#[test]
fn limit_reset_drops_a_claude_record_with_an_unsendable_request_id() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g-week",
            "request_id": "not a key!",
            "sent_at_ms": crate::usage::now_ms() - 10_000,
        }),
    );
    let (urls, handle) = claude_spend_stub(
        4,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt).expect("a fresh spend");
    let seen = handle.join().expect("join stub");
    let spends = bodies_of(&seen, RESET_SPEND);
    assert_ne!(spends[0]["request_id"], "not a key!");
    assert!(!pending_path("cl2", CLAUDE_PENDING).exists());
}

/// A codex record whose redeem id is off the idempotency-key pattern reads
/// unreadable: it is removed and the fresh consume runs.
#[test]
fn limit_reset_drops_a_codex_record_with_an_unsendable_redeem_id() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    write_pending(
        "cx",
        CODEX_PENDING,
        &serde_json::json!({
            "credit_id": "later",
            "redeem_request_id": "not a key!",
            "sent_at_ms": crate::usage::now_ms() - 10_000,
        }),
    );
    let (addr, handle) = crate::testutil::serve_endpoints_raw(2, |path, _i| {
        if path.ends_with("/consume") {
            (200, CODEX_CONSUMED.to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    limit_reset_with("cx", Some("soon"), true, false, &urls, no_prompt).expect("a fresh consume");
    let seen = handle.join().expect("join stub");
    let consumes = bodies_of(&seen, CODEX_CONSUME);
    assert_eq!(consumes[0]["credit_id"], "soon");
    assert!(!pending_path("cx", CODEX_PENDING).exists());
}

// ── limit-reset re-send fixes (round 4) ─────────────────────────────────────

/// The re-send window's end as the copy prints it: the record's instant plus
/// the 600 s the server holds the request.
fn resend_deadline(sent_at_ms: u64) -> String {
    crate::format::local_stamp(((sent_at_ms + 600_000) / 1000) as i64).expect("stamp")
}

/// A 401 answering a claude re-send refuses only the re-send: the earlier
/// request may have landed, so the record keeps its ids and the line says the
/// earlier outcome is still unknown.
#[test]
fn limit_reset_keeps_a_claude_record_past_a_resend_401() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let sent_at_ms = crate::usage::now_ms() - 10_000;
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g-old",
            "request_id": "seeded-id",
            "sent_at_ms": sent_at_ms,
        }),
    );
    let (urls, handle) = claude_spend_stub(
        4,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (401, r#"{"error":"stale"}"#.to_string()),
    );

    let err =
        limit_reset_with("cl2", Some("g-old"), true, false, &urls, no_prompt).expect_err("a 401");

    let deadline = resend_deadline(sent_at_ms);
    assert_eq!(
        err.to_string(),
        format!(
            "Anthropic rejected the stored access token for 'cl2'; clauth refreshes it at its \
             next poll, and the earlier request's outcome is still unknown; a re-run before \
             {deadline} re-sends the same request"
        )
    );
    let record: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(pending_path("cl2", CLAUDE_PENDING)).expect("the record stays"),
    )
    .expect("record json");
    assert_eq!(record["grant_id"], "g-old");
    assert_eq!(record["request_id"], "seeded-id");
    assert_eq!(record["sent_at_ms"], sent_at_ms);
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND]
    );
}

/// The codex twin: a 401 on a re-send keeps the credit and redeem id.
#[test]
fn limit_reset_keeps_a_codex_record_past_a_resend_401() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let sent_at_ms = crate::usage::now_ms() - 10_000;
    write_pending(
        "cx",
        CODEX_PENDING,
        &serde_json::json!({
            "credit_id": "later",
            "redeem_request_id": "seeded-key",
            "sent_at_ms": sent_at_ms,
        }),
    );
    let (addr, handle) = crate::testutil::serve_endpoints_raw(3, |path, _i| {
        if path.ends_with("/consume") {
            (401, r#"{"error":"stale"}"#.to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    let err =
        limit_reset_with("cx", Some("later"), true, false, &urls, no_prompt).expect_err("a 401");

    let deadline = resend_deadline(sent_at_ms);
    assert_eq!(
        err.to_string(),
        format!(
            "codex rejected the stored access token for 'cx'. The daemon refreshes it for a \
             parked account and codex does for the one in use. Try again after that, and the \
             earlier request's outcome is still unknown; a re-run before {deadline} re-sends \
             the same request"
        )
    );
    let record: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(pending_path("cx", CODEX_PENDING)).expect("the record stays"),
    )
    .expect("record json");
    assert_eq!(record["credit_id"], "later");
    assert_eq!(record["redeem_request_id"], "seeded-key");
    assert_eq!(record["sent_at_ms"], sent_at_ms);
    let seen = handle.join().expect("join stub");
    assert_eq!(request_lines(&seen), [CODEX_LIST, CODEX_CONSUME]);
}

/// A 409 answering a claude re-send is no proof the earlier request spent
/// nothing: the record stays.
#[test]
fn limit_reset_keeps_a_claude_record_past_a_resend_409() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let sent_at_ms = crate::usage::now_ms() - 10_000;
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g-old",
            "request_id": "seeded-id",
            "sent_at_ms": sent_at_ms,
        }),
    );
    let (urls, handle) = claude_spend_stub(
        4,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (409, r#"{"error":"conflict"}"#.to_string()),
    );

    let err =
        limit_reset_with("cl2", Some("g-old"), true, false, &urls, no_prompt).expect_err("a 409");

    let deadline = resend_deadline(sent_at_ms);
    assert_eq!(
        err.to_string(),
        format!(
            "Anthropic answered the re-sent reset request for 'cl2' with HTTP 409; the earlier \
             request's outcome is still unknown; a re-run before {deadline} re-sends the same \
             request"
        )
    );
    let record: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(pending_path("cl2", CLAUDE_PENDING)).expect("the record stays"),
    )
    .expect("record json");
    assert_eq!(record["grant_id"], "g-old");
    assert_eq!(record["request_id"], "seeded-id");
    assert_eq!(record["sent_at_ms"], sent_at_ms);
    let seen = handle.join().expect("join stub");
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND]
    );
}

/// The codex twin for a 409 answering a re-send.
#[test]
fn limit_reset_keeps_a_codex_record_past_a_resend_409() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let sent_at_ms = crate::usage::now_ms() - 10_000;
    write_pending(
        "cx",
        CODEX_PENDING,
        &serde_json::json!({
            "credit_id": "later",
            "redeem_request_id": "seeded-key",
            "sent_at_ms": sent_at_ms,
        }),
    );
    let (addr, handle) = crate::testutil::serve_endpoints_raw(3, |path, _i| {
        if path.ends_with("/consume") {
            (409, r#"{"error":"conflict"}"#.to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);

    let err =
        limit_reset_with("cx", Some("later"), true, false, &urls, no_prompt).expect_err("a 409");

    let deadline = resend_deadline(sent_at_ms);
    assert_eq!(
        err.to_string(),
        format!(
            "codex answered the re-sent reset request for 'cx' with HTTP 409; the earlier \
             request's outcome is still unknown; a re-run before {deadline} re-sends the same \
             request"
        )
    );
    let record: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(pending_path("cx", CODEX_PENDING)).expect("the record stays"),
    )
    .expect("record json");
    assert_eq!(record["credit_id"], "later");
    assert_eq!(record["redeem_request_id"], "seeded-key");
    assert_eq!(record["sent_at_ms"], sent_at_ms);
    let seen = handle.join().expect("join stub");
    assert_eq!(request_lines(&seen), [CODEX_LIST, CODEX_CONSUME]);
}

// ── `clauth presets rebind` ──────────────────────────────────────────────────

#[test]
fn presets_rebind_parses_with_accounts_and_yes() {
    match command(&["presets", "rebind", "D1", "DS1", "--yes"]) {
        Command::Presets { cmd } => match cmd {
            crate::cli::PresetsCommand::Rebind(args) => {
                assert_eq!(args.accounts, ["D1", "DS1"]);
                assert!(args.yes);
            }
        },
        other => panic!("expected presets, got {other:?}"),
    }
}

#[test]
fn presets_rebind_parses_bare() {
    match command(&["presets", "rebind"]) {
        Command::Presets { cmd } => match cmd {
            crate::cli::PresetsCommand::Rebind(args) => {
                assert!(args.accounts.is_empty());
                assert!(!args.yes);
            }
        },
        other => panic!("expected presets, got {other:?}"),
    }
}

/// Seed two DeepSeek accounts — `D0` empty, `DS1` holding its former id on
/// `default` — plus the state, so `run_presets_rebind` can be driven against
/// real profile files.
fn seed_rebind_profiles(home: &crate::testutil::HomeSandbox) {
    use crate::profile::{AppState, Profile};
    let _ = home;
    let mut ds1 = Profile::new(
        "DS1".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    ds1.models.default = Some("deepseek-chat".to_string());
    let d0 = Profile::new(
        "D0".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    for p in [&d0, &ds1] {
        crate::profile::save_profile(p).expect("save profile");
    }
    crate::profile::save_app_state(&AppState {
        profiles: vec![d0.name.clone(), ds1.name.clone()],
        ..AppState::default()
    })
    .expect("state");
}

/// Seed three DeepSeek accounts — `D0` and `D2` empty, `DS1` holding its
/// former id on `default` — plus the state, so a mid-list failure still leaves
/// a later account to move.
fn seed_rebind_profiles_three(home: &crate::testutil::HomeSandbox) {
    use crate::profile::{AppState, Profile};
    let _ = home;
    let mut ds1 = Profile::new(
        "DS1".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    ds1.models.default = Some("deepseek-chat".to_string());
    let d0 = Profile::new(
        "D0".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    let d2 = Profile::new(
        "D2".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    for p in [&d0, &ds1, &d2] {
        crate::profile::save_profile(p).expect("save profile");
    }
    crate::profile::save_app_state(&AppState {
        profiles: vec![d0.name.clone(), ds1.name.clone(), d2.name.clone()],
        ..AppState::default()
    })
    .expect("state");
}

/// The bare list drives `run_presets_rebind` (what `cmd_presets` calls) and
/// pins its whole stdout: the aligned body and the approved name-less hint.
#[test]
fn the_bare_rebind_list_pins_its_stdout_and_writes_nothing() {
    use crate::profile::load_config;
    use crate::testutil::HomeSandbox;
    let _home = HomeSandbox::new();
    seed_rebind_profiles(&_home);

    let mut config = load_config().expect("config");
    let out = run_presets_rebind(&mut config, &[], false).expect("run");
    assert_eq!(
        out,
        "D0   default  (unset)        → opus\n\
         D0   opus     (unset)        → deepseek-v4-pro[1m]\n\
         D0   sonnet   (unset)        → deepseek-flash[1m]\n\
         D0   haiku    (unset)        → deepseek-flash[1m]\n\
         D0   fable    (unset)        → deepseek-v4-pro[1m]\n\
         DS1  default  deepseek-chat  → opus\n\
         DS1  opus     (unset)        → deepseek-v4-pro[1m]\n\
         DS1  sonnet   (unset)        → deepseek-flash[1m]\n\
         DS1  haiku    (unset)        → deepseek-flash[1m]\n\
         DS1  fable    (unset)        → deepseek-v4-pro[1m]\n\
         10 rows on 2 accounts. run `clauth presets rebind --yes` to apply.\n",
    );

    // A bare list must not write: the config files are untouched.
    let after = load_config().expect("after");
    let d0 = after
        .find(&crate::profile::ProfileName::from("D0"))
        .expect("D0");
    assert!(d0.models.default.is_none(), "bare list wrote nothing");
    let ds1 = after
        .find(&crate::profile::ProfileName::from("DS1"))
        .expect("DS1");
    assert_eq!(
        ds1.models.default.as_deref(),
        Some("deepseek-chat"),
        "bare list left the former id",
    );
}

/// A named-subset list repeats the names in the hint.
#[test]
fn a_named_rebind_list_repeats_only_the_names() {
    use crate::profile::load_config;
    use crate::testutil::HomeSandbox;
    let _home = HomeSandbox::new();
    seed_rebind_profiles(&_home);

    let mut config = load_config().expect("config");
    let out = run_presets_rebind(&mut config, &["D0".to_string()], false).expect("run");
    assert_eq!(
        out,
        "D0  default  (unset)  → opus\n\
         D0  opus     (unset)  → deepseek-v4-pro[1m]\n\
         D0  sonnet   (unset)  → deepseek-flash[1m]\n\
         D0  haiku    (unset)  → deepseek-flash[1m]\n\
         D0  fable    (unset)  → deepseek-v4-pro[1m]\n\
         5 rows on 1 account. run `clauth presets rebind D0 --yes` to apply.\n",
    );
}

/// A CJK account name sizes and pads the account column by the eight terminal
/// cells it draws, not the twelve bytes it holds, so the row column opens on
/// the same screen column in every row.
#[test]
fn a_cjk_account_name_keeps_the_rebind_columns_aligned() {
    let selected = vec![
        crate::presets::AccountOffers {
            account: "漢字漢字".to_string(),
            rows: vec![crate::presets::RowMove {
                row: "default",
                old: None,
                new: Some("opus".to_string()),
            }],
        },
        crate::presets::AccountOffers {
            account: "ascii-prof".to_string(),
            rows: vec![crate::presets::RowMove {
                row: "opus",
                old: Some("deepseek-chat".to_string()),
                new: Some("opus".to_string()),
            }],
        },
    ];
    assert_eq!(
        rebind_list_body(&selected),
        "漢字漢字    default  (unset)        → opus\n\
         ascii-prof  opus     deepseek-chat  → opus\n",
        "the account column sizes and pads by terminal cells",
    );
}

/// `--yes` writes the offered rows and pins the exact success line.
#[test]
fn the_yes_rebind_writes_and_pins_its_stdout() {
    use crate::profile::load_config;
    use crate::testutil::HomeSandbox;
    let _home = HomeSandbox::new();
    seed_rebind_profiles(&_home);

    let mut config = load_config().expect("config");
    let out = run_presets_rebind(&mut config, &[], true).expect("run");
    assert_eq!(
        out,
        "moved 10 rows on 2 accounts onto the built-in preset models.\n",
    );

    let after = load_config().expect("after");
    let d0 = after
        .find(&crate::profile::ProfileName::from("D0"))
        .expect("D0");
    assert_eq!(d0.models.default.as_deref(), Some("opus"));
    assert_eq!(d0.models.opus.as_deref(), Some("deepseek-v4-pro[1m]"));
    let ds1 = after
        .find(&crate::profile::ProfileName::from("DS1"))
        .expect("DS1");
    assert_eq!(ds1.models.default.as_deref(), Some("opus"));
}

/// The hint and apply lines, singular-aware, pinned by equality.
#[test]
fn the_rebind_summary_and_applied_lines_are_pinned() {
    assert_eq!(
        rebind_summary_line(61, 13, &[]),
        "61 rows on 13 accounts. run `clauth presets rebind --yes` to apply."
    );
    assert_eq!(
        rebind_summary_line(3, 2, &["D1".to_string(), "DS1".to_string()]),
        "3 rows on 2 accounts. run `clauth presets rebind D1 DS1 --yes` to apply."
    );
    assert_eq!(
        rebind_applied_line(1, 1),
        "moved 1 row on 1 account onto the built-in preset models."
    );
    assert_eq!(
        rebind_applied_line(61, 13),
        "moved 61 rows on 13 accounts onto the built-in preset models."
    );
    assert_eq!(
        REBIND_NOTHING,
        "every account already uses the built-in preset models."
    );
}

/// Unknown names, codex names, and names with nothing to move each bail by
/// name, and every name is validated before any write.
#[test]
fn select_offers_errors_by_name() {
    use crate::profile::{AppConfig, AppState, Profile};
    use crate::testutil::HomeSandbox;
    // The codex check reads the codex roster, so the home must be sandboxed.
    let _home = HomeSandbox::new();
    let config = AppConfig {
        state: AppState {
            profiles: vec!["a".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("a".to_string(), None, None)],
    };
    let offers = crate::presets::rebind_offers(&config);
    assert!(offers.is_empty(), "a has no endpoint, so nothing to move");

    let err = select_offers(&config, offers.clone(), &["nope".to_string()]).expect_err("unknown");
    assert_eq!(err.to_string(), "no account named 'nope'");

    let err = select_offers(&config, offers, &["a".to_string()]).expect_err("nothing to move");
    assert_eq!(err.to_string(), "'a' has no model rows to move");
}

/// A codex name is refused as what it is, not as missing, with exit 1.
#[test]
fn select_offers_refuses_a_codex_name() {
    use crate::profile::{AppConfig, AppState, Profile};
    use crate::testutil::write_codex_roster;
    let _home = crate::testutil::HomeSandbox::new();
    write_codex_roster(&["gpt1"]);

    let config = AppConfig {
        state: AppState {
            profiles: vec!["a".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("a".to_string(), None, None)],
    };
    let offers = crate::presets::rebind_offers(&config);
    let err = select_offers(&config, offers, &["gpt1".to_string()]).expect_err("codex");
    assert_eq!(
        err.to_string(),
        "'gpt1' is a codex profile; presets rebind is claude-only"
    );
}

/// Nothing to do: the whole command prints the quiet line and exits 0.
#[test]
fn the_rebind_nothing_to_do_line_is_driven() {
    use crate::profile::{AppState, Profile, load_config};
    use crate::testutil::HomeSandbox;
    let _home = HomeSandbox::new();
    crate::profile::save_profile(&Profile::new("a".to_string(), None, None)).expect("save");
    crate::profile::save_app_state(&AppState {
        profiles: vec![crate::profile::ProfileName::from("a")],
        ..AppState::default()
    })
    .expect("state");

    let mut config = load_config().expect("config");
    let out = run_presets_rebind(&mut config, &[], false).expect("run");
    assert_eq!(
        out,
        "every account already uses the built-in preset models.\n"
    );
}

/// `--yes` writes only the offered rows through the per-account model write
/// path, leaving base_url, api key and env byte-identical.
#[test]
fn yes_writes_only_the_offered_rows_and_nothing_else() {
    use crate::profile::{
        AppState, ModelSettings, Profile, load_config, save_app_state, save_profile,
    };
    use crate::testutil::HomeSandbox;

    let _home = HomeSandbox::new();
    let mut d0 = Profile::new(
        "D0".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        Some("sk-key".to_string()),
    );
    d0.models = ModelSettings::default();
    d0.env.insert("KEEP".to_string(), "v".to_string());
    save_profile(&d0).expect("save D0");
    save_app_state(&AppState {
        profiles: vec![d0.name.clone()],
        ..AppState::default()
    })
    .expect("state");

    let mut config = load_config().expect("before");
    let offers = crate::presets::rebind_offers(&config);
    assert_eq!(offers.len(), 1);
    for offer in &offers {
        let name = crate::profile::ProfileName::from(offer.account.clone());
        crate::actions::apply_rebind_account(&mut config, &name, &offer.rows).expect("apply");
    }

    let after = load_config().expect("after");
    let p = after
        .find(&crate::profile::ProfileName::from("D0"))
        .expect("D0");
    assert_eq!(
        p.base_url.as_deref(),
        Some("https://api.deepseek.com/anthropic")
    );
    assert_eq!(p.api_key.as_deref(), Some("sk-key"));
    assert_eq!(p.env.get("KEEP").map(String::as_str), Some("v"));
    assert_eq!(p.models.default.as_deref(), Some("opus"));
    assert_eq!(p.models.opus.as_deref(), Some("deepseek-v4-pro[1m]"));
    assert_eq!(p.models.sonnet.as_deref(), Some("deepseek-flash[1m]"));
    assert_eq!(p.models.haiku.as_deref(), Some("deepseek-flash[1m]"));
    assert_eq!(p.models.fable.as_deref(), Some("deepseek-v4-pro[1m]"));
    assert_eq!(p.models.subagent, None);
}

/// A `--yes` failure partway keeps going: the moved line counts every account
/// that wrote (before and after the failure), then one failure line names the
/// account. The fault drops `DS1` from the roster between the list and the
/// apply, so `D0` (first) and `D2` (later) move and `DS1` fails on the fresh
/// state read — no sleep, no seam.
#[test]
fn a_yes_failure_partway_reports_the_moved_rows_then_the_account() {
    use crate::profile::{AppState, ProfileName, load_config, save_app_state};
    use crate::testutil::HomeSandbox;
    let _home = HomeSandbox::new();
    seed_rebind_profiles_three(&_home);

    let mut config = load_config().expect("config");
    // Drop DS1 from the on-disk roster after the offer list was computed from
    // the in-memory config; apply re-reads the state, so D0 and D2 move while
    // DS1 fails.
    save_app_state(&AppState {
        profiles: vec![ProfileName::from("D0"), ProfileName::from("D2")],
        ..AppState::default()
    })
    .expect("drop DS1");

    let err = run_presets_rebind(&mut config, &[], true).expect_err("DS1 dropped mid-run");
    let partial = err.downcast::<RebindPartial>().expect("partial");
    assert_eq!(
        partial.failures,
        ["re-bind failed for 'DS1': profile not found"],
        "the failure names the account",
    );
    assert_eq!(
        partial.moved, "moved 10 rows on 2 accounts onto the built-in preset models.\n",
        "the rows D0 and D2 moved are reported",
    );
    let after = load_config().expect("after");
    assert_eq!(
        after
            .find(&ProfileName::from("D2"))
            .expect("D2")
            .models
            .default
            .as_deref(),
        Some("opus"),
        "D2 moved after the failure",
    );
}

/// A `--yes` run where every account fails prints no moved line, and one
/// failure line per failed account in roster order.
#[test]
fn a_yes_failure_on_the_first_account_prints_no_moved_line() {
    use crate::profile::{AppState, save_app_state};
    use crate::testutil::HomeSandbox;
    let _home = HomeSandbox::new();
    seed_rebind_profiles(&_home);

    let mut config = load_config().expect("config");
    save_app_state(&AppState::default()).expect("empty roster");

    let err = run_presets_rebind(&mut config, &[], true).expect_err("all accounts dropped");
    let partial = err.downcast::<RebindPartial>().expect("partial");
    assert_eq!(
        partial.failures,
        [
            "re-bind failed for 'D0': profile not found",
            "re-bind failed for 'DS1': profile not found",
        ],
        "one failure line per failed account, in roster order",
    );
    assert_eq!(partial.moved, "", "no rows moved, so no moved line");
}

/// The CLI failure keeps the whole cause chain: a profile whose `config.toml`
/// is a directory fails with the OS reason, not just the outer context. The
/// later account still moves (keep-going).
#[test]
fn the_cli_failure_keeps_the_cause_chain() {
    use crate::profile::{ProfileName, load_config};
    use crate::testutil::HomeSandbox;
    let _home = HomeSandbox::new();
    seed_rebind_profiles(&_home);

    let mut config = load_config().expect("config");
    // Replace D0's config.toml with a directory: the fresh read in the apply
    // fails with the platform's own reason for reading a directory.
    let cfg_path = crate::profile::profile_dir(&ProfileName::from("D0"))
        .expect("profile dir")
        .join("config.toml");
    std::fs::remove_file(&cfg_path).expect("remove config.toml");
    std::fs::create_dir(&cfg_path).expect("directory at config.toml");
    let os_cause = crate::testutil::directory_read_error(&cfg_path);

    let err = run_presets_rebind(&mut config, &[], true).expect_err("D0 unreadable");
    let partial = err.downcast::<RebindPartial>().expect("partial");
    assert_eq!(
        partial.failures,
        [format!(
            "re-bind failed for 'D0': failed to read D0/config.toml: {os_cause}"
        )],
        "the failure keeps the OS cause",
    );
    assert_eq!(
        partial.moved, "moved 5 rows on 1 account onto the built-in preset models.\n",
        "DS1 still moved after D0 failed",
    );
}

/// Rows saved to disk before a live-settings re-apply failure still count as
/// moved: the active account's rows appear in the moved line AND the account
/// appears in the failure line.
#[test]
fn rows_saved_before_a_settings_failure_still_count_as_moved() {
    use crate::profile::{AppState, ProfileName, load_config, save_app_state};
    use crate::testutil::HomeSandbox;
    let _home = HomeSandbox::new();
    seed_rebind_profiles(&_home);
    // Make D0 the active account, then a directory at the live settings.json
    // fails its re-apply AFTER the config save.
    save_app_state(&AppState {
        active_profile: Some(ProfileName::from("D0")),
        profiles: vec![ProfileName::from("D0"), ProfileName::from("DS1")],
        ..AppState::default()
    })
    .expect("state");
    let settings = _home.home().join(".claude").join("settings.json");
    std::fs::create_dir_all(settings.parent().expect("parent")).expect("mkdir .claude");
    std::fs::create_dir(&settings).expect("directory at settings.json");
    let os_cause = crate::testutil::directory_read_error(&settings);

    let mut config = load_config().expect("config");
    let err = run_presets_rebind(&mut config, &[], true).expect_err("settings re-apply fails");
    let partial = err.downcast::<RebindPartial>().expect("partial");
    assert_eq!(
        partial.moved, "moved 10 rows on 2 accounts onto the built-in preset models.\n",
        "D0's saved rows and DS1's rows both count as moved",
    );
    assert_eq!(
        partial.failures,
        [format!(
            "re-bind failed for 'D0': failed to read {}: {os_cause}",
            settings.display()
        )],
        "the failure names D0 with the settings cause",
    );
}

/// `--yes` when every offered row was already changed between the offer and the
/// apply prints the quiet line and exits 0 (nothing moved).
#[test]
fn the_yes_rebind_that_moved_nothing_prints_the_quiet_line() {
    use crate::profile::{Profile, save_profile};
    use crate::testutil::HomeSandbox;
    let _home = HomeSandbox::new();
    seed_rebind_profiles(&_home);

    let mut config = load_config().expect("config");
    let filled = crate::profile::ModelSettings {
        default: Some("opus".to_string()),
        opus: Some("deepseek-v4-pro[1m]".to_string()),
        sonnet: Some("deepseek-flash[1m]".to_string()),
        haiku: Some("deepseek-flash[1m]".to_string()),
        fable: Some("deepseek-v4-pro[1m]".to_string()),
        subagent: None,
        advisor: None,
    };
    // A concurrent writer fills every offered row before the apply re-reads the
    // fresh profile, so every move is skipped.
    for name in ["D0", "DS1"] {
        let mut p = Profile::new(
            name.to_string(),
            Some("https://api.deepseek.com/anthropic".to_string()),
            None,
        );
        p.models = filled.clone();
        save_profile(&p).expect("concurrent write");
    }

    let out = run_presets_rebind(&mut config, &[], true).expect("run");
    assert_eq!(
        out, "every account already uses the built-in preset models.\n",
        "nothing moved, so the quiet line exits 0",
    );
}

/// The CLI login carrier forwards the probe's plan into the snapshot, so a login
/// whose `/profile` verification ran seeds that body's plan at commit time — the
/// same seed the TUI's `apply_login` carries, on the one constructor both doors
/// share. A `plan: None` plant in the carrier reds this.
#[test]
fn the_cli_login_carrier_forwards_the_probe_plan() {
    use crate::actions::{AnchorAction, capture_snapshot_from_outcome};
    use crate::oauth_login::LoginOutcome;
    use crate::profile::{AccountId, ClaudeCredentials, OAuthToken};
    use crate::usage::{PlanInfo, PlanTier};

    let plan = PlanInfo {
        tier: PlanTier::Max(Some(5)),
        email: Some(crate::usage::AccountEmail {
            address: "cloudy@example.com".to_string(),
            account: AccountId::from("uuid-new"),
        }),
        ..PlanInfo::default()
    };
    let outcome = LoginOutcome {
        credentials: ClaudeCredentials {
            claude_ai_oauth: Some(OAuthToken {
                access_token: "at-new".to_string(),
                refresh_token: Some("rt-new".to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..OAuthToken::default_extra()
            }),
        },
        account: Ok(AccountId::from("uuid-new")),
        plan: Some(plan),
    };

    let snapshot = capture_snapshot_from_outcome(outcome);

    let carried = snapshot
        .plan
        .expect("the probe's plan rides the CLI snapshot");
    assert_eq!(
        carried.tier,
        PlanTier::Max(Some(5)),
        "the probe body's exact tier rides to the commit that seeds it"
    );
    assert_eq!(
        carried.email.as_ref().map(|e| e.account.as_str()),
        Some("uuid-new"),
        "and the account it was read for"
    );
    assert_eq!(
        snapshot.anchor,
        AnchorAction::Proven(AccountId::from("uuid-new")),
        "and the probed uuid rides it as a proven anchor"
    );
}

/// `clauth login` lands what its round trip produced on the account the login
/// started for, read after the trip: an account deleted and recreated under the
/// name, or a name another account took, receives nothing.
mod a_cli_login_lands_on_its_own_account {
    use super::*;
    use crate::profile::{ClaudeCredentials, ConsoleCredential, ConsoleSite, OAuthToken};
    use crate::testutil::HomeSandbox;

    const INTL: &str = "https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic";

    fn create(name: &str, base_url: Option<&str>) {
        crate::actions::create_blank_profile(
            &mut load_config().expect("config"),
            name.to_string(),
            base_url.map(str::to_string),
            Some("sk-cli".to_string()),
            profile::ModelSettings::default(),
            None,
        )
        .expect("create");
    }

    fn delete(name: &str) {
        let name = ProfileName::from(name);
        let guard = crate::actions::rotation_guard_for_mutation(&name).expect("guard");
        crate::actions::delete_profile(
            &mut load_config().expect("config"),
            &name,
            false,
            &guard,
            crate::actions::UnsavedLoginAnswer::Unasked,
        )
        .expect("delete");
    }

    fn stored(name: &str) -> Option<Profile> {
        load_config()
            .expect("config")
            .find(&ProfileName::from(name))
            .cloned()
    }

    fn minted() -> crate::actions::CaptureSnapshot {
        crate::actions::capture_snapshot_from_outcome(crate::oauth_login::LoginOutcome {
            credentials: ClaudeCredentials {
                claude_ai_oauth: Some(OAuthToken {
                    access_token: "at-minted".to_string(),
                    refresh_token: Some("rt-minted".to_string()),
                    expires_at: None,
                    scopes: None,
                    subscription_type: None,
                    ..OAuthToken::default_extra()
                }),
            },
            account: Err(crate::usage::AccountLookupFailed::untyped()),
            plan: None,
        })
    }

    #[test]
    fn a_reauth_lands_nothing_on_an_account_recreated_during_the_trip() {
        let _home = HomeSandbox::new();
        create("work", None);
        let err = reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| Ok(true),
            |_| {
                delete("work");
                create("work", None);
                Ok(minted())
            },
        )
        .err()
        .expect("the recreated account refuses the login");
        assert_eq!(err.to_string(), "profile 'work' no longer exists");
        assert!(
            stored("work").is_some_and(|p| p.credentials.is_none()),
            "the recreated account holds no login"
        );
    }

    #[test]
    fn a_new_login_refuses_a_name_another_account_took_during_the_trip() {
        let _home = HomeSandbox::new();
        let err = capture_new_profile(
            &ProfileName::from("work"),
            profile::ModelSettings::default(),
            || {
                create("work", None);
                Ok(minted())
            },
        )
        .err()
        .expect("the taken name refuses the login");
        assert_eq!(err.to_string(), "a profile named 'work' already exists");
        assert!(
            stored("work").is_some_and(|p| p.credentials.is_none()),
            "the account that took the name holds no login"
        );
    }

    #[test]
    fn a_new_login_over_a_leftover_login_refuses_before_the_browser_trip() {
        let _home = HomeSandbox::new();
        let name = ProfileName::from("left");
        let dir = profile::profile_dir(&name).expect("dir");
        std::fs::create_dir_all(&dir).expect("leftover dir");
        std::fs::write(dir.join("credentials.json"), b"{\"leftover\":true}").expect("leftover");
        let err = capture_new_profile(&name, profile::ModelSettings::default(), || {
            panic!("no browser trip runs")
        })
        .err()
        .expect("the leftover login refuses the login");
        assert_eq!(
            err.to_string(),
            format!(
                "profile 'left' not created: {} holds a credentials.json no account owns, move \
                 or delete that directory first",
                dir.display()
            )
        );
        assert_eq!(
            std::fs::read(dir.join("credentials.json")).expect("read"),
            b"{\"leftover\":true}",
            "the leftover keeps its bytes"
        );
    }

    #[test]
    fn a_console_login_lands_nothing_on_an_account_recreated_on_the_same_front() {
        let _home = HomeSandbox::new();
        create("qwen", Some(INTL));
        let err = console_login_into(&ProfileName::from("qwen"), None, |_, _| {
            delete("qwen");
            create("qwen", Some(INTL));
            Ok(alibaba_login::ConsoleLoginOutcome {
                console: ConsoleCredential {
                    token: "intl-token".to_string(),
                    site: ConsoleSite::International,
                    region: "ap-southeast-1".to_string(),
                },
            })
        })
        .expect_err("the recreated account refuses the session");
        assert_eq!(err.to_string(), "profile 'qwen' no longer exists");
        assert!(
            stored("qwen").is_some_and(|p| p.console.is_none()),
            "the recreated account holds no console session"
        );
    }

    const SETUP_TOKEN: &str = "sk-ant-oat01-n24-setup";

    fn holds_setup_token(name: &str) -> bool {
        claude::session_token_status(&ProfileName::from(name)).is_some()
    }

    #[test]
    fn a_setup_token_lands_nothing_on_an_account_recreated_during_the_paste() {
        let _home = HomeSandbox::new();
        create("work", None);
        let err = setup_token_into(
            &ProfileName::from("work"),
            true,
            None,
            || Ok(true),
            || {
                delete("work");
                create("work", None);
                Ok(SETUP_TOKEN.to_string())
            },
        )
        .expect_err("the recreated account refuses the token");
        assert_eq!(err.to_string(), "profile 'work' no longer exists");
        assert!(
            !holds_setup_token("work"),
            "the recreated account holds no long-lived token"
        );
    }

    #[test]
    fn a_setup_token_for_a_new_name_refuses_a_name_another_account_took_during_the_paste() {
        let _home = HomeSandbox::new();
        let err = setup_token_into(
            &ProfileName::from("work"),
            false,
            None,
            || Ok(true),
            || {
                create("work", None);
                Ok(SETUP_TOKEN.to_string())
            },
        )
        .expect_err("the taken name refuses the token");
        assert_eq!(err.to_string(), "a profile named 'work' already exists");
        assert!(
            !holds_setup_token("work"),
            "the account that took the name holds no long-lived token"
        );
    }

    // ── nothing moved during the trip: each seam lands ──────────────────────

    #[test]
    fn a_reauth_lands_on_the_account_it_started_for() {
        let _home = HomeSandbox::new();
        create("work", None);
        reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| Ok(true),
            |_| Ok(minted()),
        )
        .expect("the re-login lands");
        assert_eq!(
            stored("work").and_then(|p| p.refresh_token().map(str::to_string)),
            Some("rt-minted".to_string())
        );
    }

    #[test]
    fn a_new_login_creates_the_account() {
        let _home = HomeSandbox::new();
        capture_new_profile(
            &ProfileName::from("work"),
            profile::ModelSettings::default(),
            || Ok(minted()),
        )
        .expect("the create lands");
        assert_eq!(
            stored("work").and_then(|p| p.refresh_token().map(str::to_string)),
            Some("rt-minted".to_string())
        );
    }

    #[test]
    fn a_first_browser_login_reports_the_account_it_activated() {
        let _home = HomeSandbox::new();
        let mut config = profile::load_config().expect("config");

        let report = land_new_profile(&mut config, &ProfileName::from("work"), &[], None, || {
            Ok(minted())
        })
        .expect("the create lands");

        assert_eq!(
            report,
            "clauth: captured into profile 'work'. It is the active account."
        );
    }

    #[test]
    fn a_later_browser_login_reports_the_switch() {
        let _home = HomeSandbox::new();
        create("keyed", None);
        let mut state = profile::load_app_state().expect("state");
        state.active_profile = Some(ProfileName::from("keyed"));
        profile::save_app_state(&state).expect("a peer activates its account");
        let mut config = profile::load_config().expect("config");

        let report = land_new_profile(&mut config, &ProfileName::from("work"), &[], None, || {
            Ok(minted())
        })
        .expect("the create lands");

        assert_eq!(
            report,
            "clauth: captured into profile 'work'. Switch to it with:  clauth switch work"
        );
    }

    /// The login the macOS prompt saves, created by the seam the prompt
    /// creates through.
    fn prompt_saves(config: &mut AppConfig, typed: &str) -> ProfileName {
        let login = minted().credentials.expect("a login");
        crate::actions::save_bare_item_as_profile_fresh(config, typed, login, None)
            .expect("the prompt's save lands")
    }

    #[test]
    fn a_new_login_whose_prompt_saved_the_name_ends_on_that_account() {
        let home = HomeSandbox::new();
        // The prompt's save runs the pre-hold `/profile` lookup on the login
        // it saves.
        let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
            (200, r#"{"account":{"uuid":"uuid-minted"}}"#.to_string())
        });
        let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
        let mut config = profile::load_config().expect("config");
        let target = ProfileName::from("work");
        let created = prompt_saves(&mut config, "work\n");

        let report = land_new_profile(&mut config, &target, &[created], Some("opus"), || {
            panic!("no browser trip runs")
        })
        .expect("the login ends on the account the prompt saved");

        assert_eq!(
            report,
            "clauth: captured into profile 'work'. It is the active account."
        );
        let model = |p: &Profile| p.models.default.clone();
        assert_eq!(
            stored("work").as_ref().and_then(model),
            Some("opus".to_string()),
            "--model lands on disk"
        );
        assert_eq!(
            config.find(&target).and_then(model),
            Some("opus".to_string()),
            "and in the config the login note reads"
        );
    }

    #[test]
    fn a_new_login_saved_beside_an_active_account_reports_the_switch() {
        let home = HomeSandbox::new();
        // The prompt's save runs the pre-hold `/profile` lookup on the login
        // it saves.
        let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
            (200, r#"{"account":{"uuid":"uuid-minted"}}"#.to_string())
        });
        let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
        create("keyed", None);
        let mut state = profile::load_app_state().expect("state");
        state.active_profile = Some(ProfileName::from("keyed"));
        profile::save_app_state(&state).expect("a peer activates its account");
        let mut config = profile::load_config().expect("config");
        let created = prompt_saves(&mut config, "WORK\n");

        let report = land_new_profile(
            &mut config,
            &ProfileName::from("work"),
            &[created],
            None,
            || panic!("no browser trip runs"),
        )
        .expect("a case variant of the name is the account the name resolves to");

        assert_eq!(
            report,
            "clauth: captured into profile 'WORK'. Switch to it with:  clauth switch WORK"
        );
    }

    #[test]
    fn a_new_login_leaves_a_peers_account_under_the_name_to_the_capture() {
        let home = HomeSandbox::new();
        // The prompt's save runs the pre-hold `/profile` lookup on the login
        // it saves.
        let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
            (200, r#"{"account":{"uuid":"uuid-minted"}}"#.to_string())
        });
        let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
        create("work", None);
        let mut config = profile::load_config().expect("config");
        let created = prompt_saves(&mut config, "other\n");
        assert!(
            config.find(&ProfileName::from("work")).is_some(),
            "the save's fresh config shows the peer's account"
        );

        let err = land_new_profile(
            &mut config,
            &ProfileName::from("work"),
            &[created],
            None,
            || Ok(minted()),
        )
        .expect_err("the capture refuses the peer's name");

        assert_eq!(err.to_string(), "a profile named 'work' already exists");
        assert!(
            stored("work").is_some_and(|p| p.credentials.is_none()),
            "the peer's account holds no login"
        );
    }

    #[test]
    fn a_console_login_lands_on_the_account_it_started_for() {
        let _home = HomeSandbox::new();
        create("qwen", Some(INTL));
        console_login_into(&ProfileName::from("qwen"), None, |site, region| {
            Ok(alibaba_login::ConsoleLoginOutcome {
                console: ConsoleCredential {
                    token: "intl-token".to_string(),
                    site,
                    region: region.to_string(),
                },
            })
        })
        .expect("the session lands");
        assert_eq!(
            stored("qwen").and_then(|p| p.console.map(|c| c.token)),
            Some("intl-token".to_string())
        );
    }

    #[test]
    fn a_setup_token_lands_on_the_account_it_started_for_and_on_a_new_name() {
        let _home = HomeSandbox::new();
        create("work", None);
        setup_token_into(
            &ProfileName::from("work"),
            true,
            None,
            || Ok(true),
            || Ok(SETUP_TOKEN.to_string()),
        )
        .expect("the token lands on the existing account");
        assert!(holds_setup_token("work"));

        setup_token_into(
            &ProfileName::from("fresh"),
            false,
            None,
            || Ok(true),
            || Ok(SETUP_TOKEN.to_string()),
        )
        .expect("the token creates the new account");
        assert!(holds_setup_token("fresh"));
    }

    // ── a declined login lands nothing ──────────────────────────────────────
    // A login claims its account as it starts, minting an id into an account
    // that has none. Declined at the confirm, it never runs the trip, lands no
    // credential, and changes nothing in `config.toml` but that id.

    /// Drops `name`'s id: the state an account an older clauth created is in
    /// until a login claims one. Returns its `config.toml` path.
    fn strip_id(name: &str) -> std::path::PathBuf {
        let path = profile::profile_dir(&ProfileName::from(name))
            .expect("dir")
            .join("config.toml");
        let raw = std::fs::read_to_string(&path).expect("read");
        std::fs::write(&path, without_id(&raw)).expect("strip");
        path
    }

    fn without_id(raw: &str) -> String {
        let id_line = raw
            .lines()
            .find(|l| l.starts_with("id = "))
            .expect("an id")
            .to_string();
        raw.replacen(&format!("{id_line}\n"), "", 1)
    }

    #[test]
    fn a_declined_reauth_lands_nothing_and_changes_only_the_id() {
        let _home = HomeSandbox::new();
        create("work", None);
        let path = strip_id("work");
        let before = std::fs::read_to_string(&path).expect("read");
        let landed = reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| Ok(false),
            |_| panic!("a declined login never opens the browser"),
        )
        .expect("a decline is no error");
        assert!(landed.is_none());
        assert!(stored("work").is_some_and(|p| p.credentials.is_none()));
        assert_eq!(
            without_id(&std::fs::read_to_string(&path).expect("read")),
            before
        );
    }

    #[test]
    fn a_declined_setup_token_lands_nothing_and_changes_only_the_id() {
        let _home = HomeSandbox::new();
        create("work", None);
        let path = strip_id("work");
        let before = std::fs::read_to_string(&path).expect("read");
        let landed = setup_token_into(
            &ProfileName::from("work"),
            true,
            None,
            || Ok(false),
            || panic!("a declined capture never reads a token"),
        )
        .expect("a decline is no error");
        assert!(landed.is_none());
        assert!(!holds_setup_token("work"));
        assert_eq!(
            without_id(&std::fs::read_to_string(&path).expect("read")),
            before
        );
    }

    // ── the y/N prompt is a wait too ────────────────────────────────────────
    // The login names its account when the prompt opens, so an account
    // recreated or renamed in while the operator reads it receives nothing.

    #[test]
    fn a_reauth_lands_nothing_on_an_account_recreated_during_the_prompt() {
        let _home = HomeSandbox::new();
        create("work", None);
        let res = reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| {
                delete("work");
                create("work", None);
                Ok(true)
            },
            |_| Ok(minted()),
        );
        assert!(
            !stored("work").is_some_and(|p| p.refresh_token() == Some("rt-minted")),
            "the login started for the old work must not land on the recreated one"
        );
        assert_eq!(
            res.err().map(|e| e.to_string()).as_deref(),
            Some("profile 'work' no longer exists")
        );
    }

    #[test]
    fn a_setup_token_lands_nothing_on_an_account_recreated_during_the_prompt() {
        let _home = HomeSandbox::new();
        create("work", None);
        let res = setup_token_into(
            &ProfileName::from("work"),
            true,
            None,
            || {
                delete("work");
                create("work", None);
                Ok(true)
            },
            || Ok(SETUP_TOKEN.to_string()),
        );
        assert!(
            !holds_setup_token("work"),
            "the setup token must not land on the recreated work"
        );
        assert_eq!(
            res.err().map(|e| e.to_string()).as_deref(),
            Some("profile 'work' no longer exists")
        );
    }

    #[test]
    fn a_reauth_lands_nothing_on_an_account_renamed_in_during_the_prompt() {
        let _home = HomeSandbox::new();
        create("work", None);
        create("other", None);
        let res = reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| {
                delete("work");
                let other = ProfileName::from("other");
                let guard = crate::actions::rotation_guard_for_mutation(&other).expect("guard");
                crate::actions::rename_profile(
                    &mut load_config().expect("config"),
                    &other,
                    &ProfileName::from("work"),
                    &guard,
                )
                .expect("rename");
                Ok(true)
            },
            |_| Ok(minted()),
        );
        assert!(
            !stored("work").is_some_and(|p| p.refresh_token() == Some("rt-minted")),
            "a renamed-in account must not receive the login"
        );
        assert_eq!(
            res.err().map(|e| e.to_string()).as_deref(),
            Some("profile 'work' no longer exists")
        );
    }

    /// An account an older clauth created has no id until the login starts
    /// and mints one. The account recreated during the prompt carries another,
    /// so the write refuses and nothing lands.
    #[test]
    fn a_reauth_of_an_id_less_account_refuses_one_recreated_during_the_prompt() {
        let _home = HomeSandbox::new();
        create("work", None);
        strip_id("work");
        let res = reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| {
                delete("work");
                create("work", None);
                Ok(true)
            },
            |_| Ok(minted()),
        );
        assert!(
            !stored("work").is_some_and(|p| p.refresh_token() == Some("rt-minted")),
            "the recreated account must not receive the login"
        );
        assert_eq!(
            res.err().map(|e| e.to_string()).as_deref(),
            Some("profile 'work' no longer exists")
        );
    }

    /// The same id-less account with nothing moved: the login mints its id as
    /// it starts and lands.
    #[test]
    fn a_reauth_of_an_id_less_account_mints_its_id_and_lands() {
        let _home = HomeSandbox::new();
        create("work", None);
        let path = strip_id("work");
        reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| Ok(true),
            |_| Ok(minted()),
        )
        .expect("the re-login lands");
        assert_eq!(
            stored("work").and_then(|p| p.refresh_token().map(str::to_string)),
            Some("rt-minted".to_string())
        );
        assert!(
            std::fs::read_to_string(&path)
                .expect("read")
                .lines()
                .any(|l| l.starts_with("id = ")),
            "the id the login minted stays"
        );
    }

    // ── an account with no id yet is claimed before the prompt too ──────────
    // An account an older clauth created has no id until a login claims one.
    // The claim mints it when the login starts, so a rename-in during the
    // prompt meets an account holding another id, or none, and lands nothing.

    fn rename_other_into_work() {
        delete("work");
        let other = ProfileName::from("other");
        let guard = crate::actions::rotation_guard_for_mutation(&other).expect("guard");
        crate::actions::rename_profile(
            &mut load_config().expect("config"),
            &other,
            &ProfileName::from("work"),
            &guard,
        )
        .expect("rename");
    }

    #[test]
    fn a_reauth_lands_nothing_on_an_id_less_account_renamed_in_during_the_prompt() {
        let _home = HomeSandbox::new();
        create("work", None);
        create("other", None);
        strip_id("work");
        strip_id("other");
        let res = reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| {
                rename_other_into_work();
                Ok(true)
            },
            |_| Ok(minted()),
        );
        assert!(
            !stored("work").is_some_and(|p| p.refresh_token() == Some("rt-minted")),
            "a renamed-in id-less account must not receive the login"
        );
        assert_eq!(
            res.err().map(|e| e.to_string()).as_deref(),
            Some("profile 'work' no longer exists")
        );
    }

    #[test]
    fn a_setup_token_lands_nothing_on_an_id_less_account_renamed_in_during_the_prompt() {
        let _home = HomeSandbox::new();
        create("work", None);
        create("other", None);
        strip_id("work");
        strip_id("other");
        let res = setup_token_into(
            &ProfileName::from("work"),
            true,
            None,
            || {
                rename_other_into_work();
                Ok(true)
            },
            || Ok(SETUP_TOKEN.to_string()),
        );
        assert!(
            !holds_setup_token("work"),
            "a renamed-in id-less account must not receive the setup token"
        );
        assert_eq!(
            res.err().map(|e| e.to_string()).as_deref(),
            Some("profile 'work' no longer exists")
        );
    }

    /// Another login starting on the same account during the prompt claims
    /// the id this one already holds: the same account, so this one lands.
    #[test]
    fn a_sibling_claim_during_the_prompt_leaves_the_login_landing() {
        let _home = HomeSandbox::new();
        create("work", None);
        strip_id("work");
        reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| {
                profile::claim_profile_id(&ProfileName::from("work")).expect("sibling claim");
                Ok(true)
            },
            |_| Ok(minted()),
        )
        .expect("the same account lands");
        assert_eq!(
            stored("work").and_then(|p| p.refresh_token().map(str::to_string)),
            Some("rt-minted".to_string())
        );
    }

    /// An account dropped from the roster during the prompt while its
    /// directory stays is no account: the token lands nowhere, so a later
    /// create under the name inherits nothing.
    #[test]
    fn a_setup_token_never_lands_in_a_directory_dropped_from_the_roster() {
        let _home = HomeSandbox::new();
        create("work", None);
        create("keep", None);
        let res = setup_token_into(
            &ProfileName::from("work"),
            true,
            None,
            || {
                let mut state = crate::profile::load_app_state().expect("state");
                state.profiles.retain(|n| n.as_str() != "work");
                crate::profile::save_app_state(&state).expect("save");
                Ok(true)
            },
            || Ok(SETUP_TOKEN.to_string()),
        );
        assert_eq!(
            res.err().map(|e| e.to_string()).as_deref(),
            Some("profile 'work' no longer exists")
        );
        assert!(!holds_setup_token("work"), "nothing landed in the orphan");
        create("work", None);
        assert!(
            !holds_setup_token("work"),
            "the account created later inherits no token"
        );
    }

    // ── an api re-key keeps the chain the account holds when it lands ───────
    // The re-key installs no login: the OAuth pair stays the account's own,
    // read when the write lands, never one read before the login's waits.

    fn pair(refresh: &str) -> ClaudeCredentials {
        ClaudeCredentials {
            claude_ai_oauth: Some(OAuthToken {
                access_token: format!("at-{refresh}"),
                refresh_token: Some(refresh.to_string()),
                expires_at: None,
                scopes: None,
                subscription_type: None,
                ..OAuthToken::default_extra()
            }),
        }
    }

    fn give_pair(name: &str, refresh: &str) {
        let mut p = profile::load_profile(&ProfileName::from(name)).expect("load");
        p.credentials = Some(pair(refresh));
        profile::save_profile(&p).expect("save");
    }

    fn api_rekey(claimed: &Profile) -> Result<actions::CaptureSnapshot> {
        collect_api_reauth_snapshot(
            Some("https://api.deepseek.com/anthropic"),
            Some("sk-rekey"),
            Some(claimed),
            false,
        )
    }

    /// The account renamed in after the command read its config keeps its own
    /// chain: the previous account's pair never rides the re-key onto it.
    #[test]
    fn an_api_rekey_never_carries_another_accounts_chain_onto_a_renamed_in_account() {
        let _home = HomeSandbox::new();
        create("work", None);
        create("other", None);
        give_pair("work", "rt-A");
        give_pair("other", "rt-O");
        rename_other_into_work();
        reauth_profile(&ProfileName::from("work"), None, |_| Ok(true), api_rekey)
            .expect("the re-key lands on the account it claimed");
        assert_eq!(
            stored("work").and_then(|p| p.refresh_token().map(str::to_string)),
            Some("rt-O".to_string()),
            "the renamed-in account keeps its own chain"
        );
        assert_eq!(
            stored("work").and_then(|p| p.access_token().map(str::to_string)),
            Some("at-rt-O".to_string()),
            "its whole pair"
        );
    }

    /// A rotation landing while the prompt is open leaves the fresh pair in
    /// place: the re-key never writes back the pair the rotation spent.
    #[test]
    fn an_api_rekey_keeps_a_pair_rotated_during_the_prompt() {
        let _home = HomeSandbox::new();
        create("work", None);
        give_pair("work", "rt-A");
        reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| {
                give_pair("work", "rt-B");
                Ok(true)
            },
            api_rekey,
        )
        .expect("the re-key lands");
        assert_eq!(
            stored("work").and_then(|p| p.refresh_token().map(str::to_string)),
            Some("rt-B".to_string()),
            "the rotated pair survives the re-key"
        );
        assert_eq!(
            stored("work").and_then(|p| p.access_token().map(str::to_string)),
            Some("at-rt-B".to_string()),
            "its whole pair"
        );
        assert_eq!(
            stored("work").and_then(|p| p.api_key),
            Some("sk-rekey".to_string()),
            "and the re-key itself landed"
        );
    }

    // ── after the claim, everything reads the claimed account ───────────────

    /// `--model` lands with the login, on the account the login claimed.
    #[test]
    fn a_reauth_lands_its_model_on_the_claimed_account() {
        let _home = HomeSandbox::new();
        create("work", Some("https://a.example/anthropic"));
        reauth_profile(
            &ProfileName::from("work"),
            Some("opus"),
            |_| Ok(true),
            api_rekey,
        )
        .expect("the re-key lands");
        assert_eq!(
            stored("work").and_then(|p| p.models.default),
            Some("opus".to_string())
        );
    }

    /// The console and setup-token arms land `--model` on the claimed account
    /// the same way.
    #[test]
    fn the_console_and_setup_token_arms_land_their_model_on_the_claimed_account() {
        let _home = HomeSandbox::new();
        create("qwen", Some(INTL));
        console_login_into(&ProfileName::from("qwen"), Some("opus"), |site, region| {
            Ok(alibaba_login::ConsoleLoginOutcome {
                console: ConsoleCredential {
                    token: "intl-token".to_string(),
                    site,
                    region: region.to_string(),
                },
            })
        })
        .expect("the session lands");
        assert_eq!(
            stored("qwen").and_then(|p| p.models.default),
            Some("opus".to_string())
        );

        create("work", None);
        setup_token_into(
            &ProfileName::from("work"),
            true,
            Some("sonnet"),
            || Ok(true),
            || Ok(SETUP_TOKEN.to_string()),
        )
        .expect("the token lands");
        assert_eq!(
            stored("work").and_then(|p| p.models.default),
            Some("sonnet".to_string())
        );
    }

    /// The model write after a landing is its own id-checked write: an account
    /// renamed in between keeps its own endpoint, key and model.
    #[test]
    fn a_model_never_lands_on_an_account_renamed_in_after_the_login_landed() {
        let _home = HomeSandbox::new();
        create("work", Some("https://a.example/anthropic"));
        create("other", Some("https://b.example/anthropic"));
        let account = crate::testutil::profile_id("work");
        let mut landed = reauth_profile(&ProfileName::from("work"), None, |_| Ok(true), api_rekey)
            .expect("lands")
            .expect("confirmed");
        rename_other_into_work();
        let err = crate::actions::set_profile_default_model(
            &mut landed,
            &ProfileName::from("work"),
            &account,
            "opus",
        )
        .expect_err("the renamed-in account refuses the model");
        assert_eq!(err.to_string(), "profile 'work' no longer exists");
        assert_eq!(
            stored("work").map(|p| (p.base_url, p.api_key, p.models.default)),
            Some((
                Some("https://b.example/anthropic".to_string()),
                Some("sk-cli".to_string()),
                None
            )),
            "the renamed-in account keeps its own endpoint, key and model"
        );
    }

    /// A headless re-key reuses the stored endpoint of the account the login
    /// claimed, read after the claim: one renamed in before it keeps its own.
    #[test]
    fn a_headless_rekey_reuses_the_claimed_accounts_endpoint() {
        let _home = HomeSandbox::new();
        create("work", Some("https://a.example/anthropic"));
        create("other", Some("https://b.example/anthropic"));
        rename_other_into_work();
        reauth_profile(
            &ProfileName::from("work"),
            None,
            |_| Ok(true),
            |claimed| collect_api_reauth_snapshot(None, Some("sk-rekey"), Some(claimed), false),
        )
        .expect("lands")
        .expect("confirmed");
        assert_eq!(
            stored("work").and_then(|p| p.base_url),
            Some("https://b.example/anthropic".to_string()),
            "the re-key keeps the claimed account's own endpoint"
        );
    }

    /// A re-auth whose credentials.json write landed and whose config.toml
    /// write then refused still notes the failed lookup its snapshot carried
    /// and logs it.
    #[test]
    fn a_config_refused_reauth_still_notes_the_failed_lookup_it_landed() {
        let home = HomeSandbox::new();
        let mut config = crate::profile::AppConfig {
            state: crate::profile::AppState::default(),
            profiles: Vec::new(),
        };
        seed_blank_profile(&mut config, "work");
        config.state.active_profile = Some(ProfileName::from("work"));
        crate::profile::save_app_state(&config.state).expect("persist state");
        let snapshot = crate::actions::CaptureSnapshot {
            credentials: Some(pair("rt-minted")),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::LookupFailed(
                crate::usage::AccountLookupFailed::untyped(),
            ),
            plan: None,
        };
        let _answer = crate::LoginBrowserAnswer::set(&home, snapshot);
        let cfg_path = crate::profile::profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .join("config.toml");
        crate::actions::set_seed_order_hook(
            "work",
            std::sync::Arc::new(move |_| {
                std::fs::write(&cfg_path, "this is = = not toml").expect("break config.toml");
            }),
        );
        let err_cap = crate::out::ErrCapture::new();
        let log = crate::logline::LogLines::new();
        let result = {
            let _err = err_cap.capture_here();
            let _log = log.capture_here();
            crate::cmd_login(crate::cli::LoginArgs {
                profile: "work".to_string(),
                base_url: None,
                api_key: None,
                setup_token: false,
                codex: false,
                browser: false,
                yes: false,
                model: None,
                proxy: None,
            })
        };
        let Err(failure) = result else {
            panic!("the config write must fail");
        };
        assert!(
            failure.to_string().contains("config.toml"),
            "the failure is the config.toml write: {failure:#}"
        );
        assert_eq!(
            crate::profile::stored_access_token(&ProfileName::from("work")).as_deref(),
            Some("at-rt-minted"),
            "precondition: the store write landed before config.toml failed"
        );
        assert_eq!(
            String::from_utf8(err_cap.snapshot()).expect("utf-8 stderr"),
            "note: could not look up work's account; clauth tries again at its next usage check\n",
            "the landed re-auth still says its failed lookup on stderr"
        );
        assert_eq!(
            log.snapshot(),
            vec!["clauth: work: could not look up its account (the lookup failed)"],
            "and logs it for the account the overwrite installed into"
        );
    }

    /// A re-auth whose probe proved its account and whose credentials.json
    /// write landed before config.toml refused still anchors the proven
    /// account: the anchor lands with the store write, so a later failure
    /// keeps it.
    #[test]
    fn a_config_refused_reauth_still_anchors_its_proven_account() {
        let home = HomeSandbox::new();
        let mut config = crate::profile::AppConfig {
            state: crate::profile::AppState::default(),
            profiles: Vec::new(),
        };
        seed_blank_profile(&mut config, "work");
        config.state.active_profile = Some(ProfileName::from("work"));
        crate::profile::save_app_state(&config.state).expect("persist state");
        let snapshot = crate::actions::CaptureSnapshot {
            credentials: Some(pair("rt-minted")),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Proven(crate::profile::AccountId::from(
                "uuid-proven",
            )),
            plan: None,
        };
        let _answer = crate::LoginBrowserAnswer::set(&home, snapshot);
        let cfg_path = crate::profile::profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .join("config.toml");
        crate::actions::set_seed_order_hook(
            "work",
            std::sync::Arc::new(move |_| {
                std::fs::write(&cfg_path, "this is = = not toml").expect("break config.toml");
            }),
        );
        let result = crate::cmd_login(crate::cli::LoginArgs {
            profile: "work".to_string(),
            base_url: None,
            api_key: None,
            setup_token: false,
            codex: false,
            browser: false,
            yes: false,
            model: None,
            proxy: None,
        });
        let Err(failure) = result else {
            panic!("the config write must fail");
        };
        assert!(
            failure.to_string().contains("config.toml"),
            "the failure is the config.toml write: {failure:#}"
        );
        assert_eq!(
            crate::profile::stored_access_token(&ProfileName::from("work")).as_deref(),
            Some("at-rt-minted"),
            "precondition: the store write landed before config.toml failed"
        );
        assert_eq!(
            crate::profile_cache::load_profile_cache::<String>(
                &ProfileName::from("work"),
                crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
            )
            .as_deref(),
            Some("uuid-proven"),
            "the proven anchor lands with the store write and survives the config failure"
        );
    }

    /// An api re-key whose config.toml write fails installs no login: the
    /// error carries no landed install for a lookup note to name.
    #[test]
    fn a_config_refused_api_rekey_reports_no_landed_install() {
        let _home = HomeSandbox::new();
        create("work", None);
        give_pair("work", "rt-keep");
        let cfg_path = crate::profile::profile_dir(&ProfileName::from("work"))
            .expect("dir")
            .join("config.toml");
        crate::actions::set_seed_order_hook(
            "work",
            std::sync::Arc::new(move |_| {
                std::fs::write(&cfg_path, "this is = = not toml").expect("break config.toml");
            }),
        );
        let err = reauth_profile(&ProfileName::from("work"), None, |_| Ok(true), api_rekey)
            .err()
            .expect("the config write fails");
        assert!(
            err.to_string().contains("config.toml"),
            "the failure is the config.toml write: {err:#}"
        );
        assert_eq!(
            err.install,
            actions::InstallStatus::default(),
            "an api re-key installs no login and reports no landed install"
        );
        assert_eq!(
            crate::profile::stored_access_token(&ProfileName::from("work")).as_deref(),
            Some("at-rt-keep"),
            "the store keeps the chain the re-key kept"
        );
    }

    /// A first-account browser login whose probe proved its account keeps that
    /// account anchored when its live settings build refuses.
    #[test]
    fn a_refused_first_login_keeps_its_proven_account_anchored() {
        let home = HomeSandbox::new();
        let settings = crate::claude::claude_settings_path().expect("settings path");
        std::fs::create_dir_all(settings.parent().expect("parent")).expect("mkdir .claude");
        std::fs::write(&settings, "{ torn").expect("settings.json");
        let snapshot = crate::actions::CaptureSnapshot {
            credentials: Some(ClaudeCredentials {
                claude_ai_oauth: Some(OAuthToken {
                    access_token: "at-first".to_string(),
                    refresh_token: Some("rt-first".to_string()),
                    expires_at: None,
                    scopes: None,
                    subscription_type: None,
                    ..OAuthToken::default_extra()
                }),
            }),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Proven(crate::profile::AccountId::from(
                "uuid-first",
            )),
            plan: None,
        };
        let _answer = crate::LoginBrowserAnswer::set(&home, snapshot);
        let err = crate::cmd_login(crate::cli::LoginArgs {
            profile: "work".to_string(),
            base_url: None,
            api_key: None,
            setup_token: false,
            codex: false,
            browser: false,
            yes: false,
            model: None,
            proxy: None,
        })
        .expect_err("the torn settings refuse the first-account activation");
        assert!(
            err.to_string().contains("failed to parse"),
            "control: {err:#}"
        );
        let work = ProfileName::from("work");
        assert!(
            crate::profile::is_configured(&work).expect("roster"),
            "the refused login stays registered"
        );
        assert_eq!(
            crate::profile::stored_access_token(&work).as_deref(),
            Some("at-first"),
            "the refused login keeps its stored login"
        );
        assert_eq!(
            crate::profile_cache::load_profile_cache::<String>(
                &work,
                crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
            )
            .as_deref(),
            Some("uuid-first"),
            "the refused login anchors its proven account"
        );
    }
}

/// While another run holds the account's limit-reset lock, a waiting run
/// prints exactly one stderr line saying it is waiting, then spends once the
/// lock is free.
#[test]
fn limit_reset_prints_one_waiting_line_while_the_lock_is_held() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let released = Arc::new(AtomicBool::new(false));
    let early = Arc::new(AtomicBool::new(false));
    let (urls, handle) = claude_spend_stub(
        4,
        {
            let released = Arc::clone(&released);
            let early = Arc::clone(&early);
            move |_| {
                if !released.load(Ordering::SeqCst) {
                    early.store(true, Ordering::SeqCst);
                }
                CEDAR_EMBER_THREE_GRANTS.to_string()
            }
        },
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    let holder = hold_limit_reset_lock("cl2");
    let err_cap = crate::out::ErrCapture::new();
    let run = std::thread::spawn({
        let err_cap = err_cap.clone();
        move || {
            let _guard = err_cap.capture_here();
            limit_reset_with("cl2", Some("g-week"), true, false, &urls, no_prompt)
                .map_err(|e| e.to_string())
        }
    });
    await_waiting_line(&err_cap);
    released.store(true, Ordering::SeqCst);
    drop(holder);
    let outcome = run.join().expect("join run");
    let seen = handle.join().expect("join stub");
    assert!(
        !early.load(Ordering::SeqCst),
        "the run read the account while another run held its lock"
    );
    outcome.expect("the waiting run spends once the lock is free");
    let stderr = String::from_utf8(err_cap.snapshot()).expect("utf-8 stderr");
    assert_eq!(
        stderr, "clauth: another limit-reset on 'cl2' is running; waiting for it.\n",
        "the run printed exactly the one waiting line"
    );
    assert_eq!(
        request_lines(&seen),
        [RESET_READ, RESET_PROFILE, RESET_SPEND, RESET_READ]
    );
}

/// Waits (bounded) until the run capturing into `err_cap` has printed its
/// waiting line, i.e. it found the lock held and is blocked on it.
fn await_waiting_line(err_cap: &crate::out::ErrCapture) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !String::from_utf8_lossy(&err_cap.snapshot()).contains("is running; waiting for it.") {
        assert!(
            std::time::Instant::now() < deadline,
            "the run never waited on the held lock"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// A claude run that waited on another run's lock re-sends the record that
/// run left behind, never a fresh grant: the record is read under the lock.
#[test]
fn limit_reset_resends_the_claude_record_another_run_left_while_it_waited() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    let (urls, handle) = claude_spend_stub(
        5,
        |_| CEDAR_EMBER_THREE_GRANTS.to_string(),
        |_| (200, CLAUDE_SPENT.to_string()),
    );
    let holder = hold_limit_reset_lock("cl2");
    let err_cap = crate::out::ErrCapture::new();
    let run = std::thread::spawn({
        let err_cap = err_cap.clone();
        move || {
            let _guard = err_cap.capture_here();
            limit_reset_with("cl2", Some("g-old"), true, false, &urls, no_prompt)
                .map_err(|e| e.to_string())
        }
    });
    await_waiting_line(&err_cap);
    write_pending(
        "cl2",
        CLAUDE_PENDING,
        &serde_json::json!({
            "grant_id": "g-old",
            "request_id": "seeded-id",
            "sent_at_ms": crate::usage::now_ms() - 10_000,
        }),
    );
    drop(holder);
    run.join().expect("join run").expect("the re-send settles");
    let seen = handle.join().expect("join stub");
    assert_eq!(
        bodies_of(&seen, RESET_SPEND),
        [
            serde_json::json!({"program": "cedar_ember", "grant_id": "g-old", "request_id": "seeded-id"})
        ]
    );
    assert!(!pending_path("cl2", CLAUDE_PENDING).exists());
}

/// The codex arm reads its record under the lock too: a waiter re-sends the
/// credit and redeem id the other run left, never the next credit.
#[test]
fn limit_reset_resends_the_codex_record_another_run_left_while_it_waited() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    let (addr, handle) = crate::testutil::serve_endpoints_raw(3, |path, _i| {
        if path.ends_with("/consume") {
            (200, CODEX_CONSUMED.to_string())
        } else {
            (200, CODEX_TWO_AVAILABLE.to_string())
        }
    });
    let urls = usage::codex_reset::ResetUrls::under(&addr);
    let holder = hold_limit_reset_lock("cx");
    let err_cap = crate::out::ErrCapture::new();
    let run = std::thread::spawn({
        let err_cap = err_cap.clone();
        move || {
            let _guard = err_cap.capture_here();
            limit_reset_with("cx", Some("later"), true, false, &urls, no_prompt)
                .map_err(|e| e.to_string())
        }
    });
    await_waiting_line(&err_cap);
    write_pending(
        "cx",
        CODEX_PENDING,
        &serde_json::json!({
            "credit_id": "later",
            "redeem_request_id": "seeded-key",
            "sent_at_ms": crate::usage::now_ms() - 10_000,
        }),
    );
    drop(holder);
    run.join().expect("join run").expect("the re-send settles");
    let seen = handle.join().expect("join stub");
    assert_eq!(
        bodies_of(&seen, CODEX_CONSUME),
        [serde_json::json!({"redeem_request_id": "seeded-key", "credit_id": "later"})]
    );
    assert!(!pending_path("cx", CODEX_PENDING).exists());
}

/// Runs `name`'s spend with no `--yes` on a non-TTY stdin while another run
/// holds its lock, and returns the refusal, failing if it waited on the lock.
fn refusal_while_locked(name: &'static str) -> String {
    let _holder = hold_limit_reset_lock(name);
    let (_listener, urls) = untouched_reset_urls();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(
            tx.send(
                limit_reset_with(name, Some("g"), false, false, &urls, no_prompt)
                    .map_err(|e| e.to_string()),
            ),
        );
    });
    rx.recv_timeout(std::time::Duration::from_secs(30))
        .expect("the refusal returned while the lock was held")
        .expect_err("refused")
}

/// A claude refusal never waits on another run's spend: it lands before the
/// lock.
#[test]
fn limit_reset_refuses_a_claude_run_without_yes_while_another_run_holds_the_account() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_claude_reset_profiles();
    assert_eq!(
        refusal_while_locked("cl2"),
        "refusing to use a reset on 'cl2' without confirmation; pass --yes"
    );
}

/// The codex arm's refusal lands before the lock too.
#[test]
fn limit_reset_refuses_a_codex_run_without_yes_while_another_run_holds_the_account() {
    let _home = crate::testutil::HomeSandbox::new();
    seed_limit_reset_rosters();
    assert_eq!(
        refusal_while_locked("cx"),
        "refusing to use a reset on 'cx' without confirmation; pass --yes"
    );
}

/// Each `--yes` help line names the streams its command's prompt gate reads: a
/// gate on stdin AND stdout (`delete`, `disable`, `limit-reset`, `herdr install`,
/// `herdr uninstall`) never prompts on a redirected stdout, so its help says so;
/// `static-token --clear` gates on stdin alone and keeps saying stdin. `herdr
/// install`'s key prompt runs on that same terminal gate and `--yes` skips it,
/// so `--key`'s help names the default a skipped prompt takes.
#[test]
fn each_yes_help_names_the_streams_its_prompt_gate_reads() {
    let mut cli = Cli::command();
    let cases: [(&[&str], &str, &str); 7] = [
        (
            &["delete"],
            "yes",
            "Skip the confirm prompt. Required on a non-TTY stdin or stdout, which gets no implicit yes for an irreversible delete",
        ),
        (
            &["disable"],
            "yes",
            "Skip the confirm prompt. Required on a non-TTY stdin or stdout",
        ),
        (
            &["limit-reset"],
            "yes",
            "Skip the confirm prompt. Required on a non-TTY stdin or stdout",
        ),
        (
            &["herdr", "install"],
            "yes",
            "Skip every prompt: the key prompt and both confirms, herdr's install preview included. Required on a non-TTY stdin or stdout, which gets no prompt",
        ),
        (
            &["herdr", "install"],
            "key",
            "Key that opens the dashboard, in herdr's own binding syntax (`prefix+a`, `ctrl+alt+c`). When omitted, prompted for on a terminal; `--yes` or a non-TTY stdin or stdout takes `prefix+a` instead",
        ),
        (
            &["herdr", "uninstall"],
            "yes",
            "Skip the confirm prompt. Required on a non-TTY stdin or stdout, which gets no prompt",
        ),
        (
            &["static-token"],
            "yes",
            "Skip `--clear`'s confirm prompt. Required on a non-TTY stdin",
        ),
    ];
    for (path, id, expected) in cases {
        let mut command = &mut cli;
        for name in path {
            command = command
                .find_subcommand_mut(name)
                .unwrap_or_else(|| panic!("subcommand {name}"));
        }
        let arg = command
            .get_arguments()
            .find(|a| a.get_id() == id)
            .unwrap_or_else(|| panic!("{path:?} has --{id}"));
        let help = arg
            .get_long_help()
            .or_else(|| arg.get_help())
            .map(ToString::to_string)
            .unwrap_or_default();
        assert_eq!(help, expected, "{path:?} --{id} help");
    }
}

// ── a dash-led stored name and the printed switch command ───────────────────

/// An account stored under a dash-led name before new names refused one keeps
/// working: the roster loads it, `clauth list` lists it, and `clauth switch --
/// -x` (the `--` is the shell's escape) makes it the active account.
#[test]
fn an_existing_dash_led_account_still_loads_lists_and_switches() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = ProfileName::from("-x");
    crate::profile::save_profile(&crate::testutil::blank_profile(&name)).expect("save -x");
    crate::profile::save_app_state(&crate::profile::AppState {
        profiles: vec![name.clone()],
        ..crate::profile::AppState::default()
    })
    .expect("save state");

    let config = load_config().expect("a roster holding -x loads");
    assert!(config.find(&name).is_some(), "-x is in the loaded roster");

    let out = crate::out::OutCapture::new();
    {
        let _guard = out.capture_here();
        crate::dispatch(parse(&["list"]).expect("list parses")).expect("list runs");
    }
    let listed = String::from_utf8(out.snapshot()).expect("utf-8 stdout");
    assert!(
        listed
            .lines()
            .any(|l| l.split_whitespace().any(|w| w == "-x")),
        "-x is listed:\n{listed}"
    );

    crate::dispatch(parse(&["switch", "--", "-x"]).expect("the escaped name parses"))
        .expect("the switch to -x runs");
    assert_eq!(
        load_config()
            .expect("reload")
            .state
            .active_profile
            .as_deref(),
        Some("-x")
    );
}

/// A capture beside an active account names the verb-first switch, which
/// reaches the account whatever it is called.
#[test]
fn a_capture_beside_an_active_account_prints_the_switch_command() {
    let home = crate::testutil::HomeSandbox::new();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| {
        (200, r#"{"account":{"uuid":"uuid-work"}}"#.to_string())
    });
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    seed_blank_profile(&mut config, "first");
    config.state.active_profile = Some(ProfileName::from("first"));
    crate::profile::save_app_state(&config.state).expect("persist state");
    crate::testutil::write_live_creds(&crate::testutil::oauth_pair("uncaptured"));

    let out = crate::out::OutCapture::new();
    {
        let _guard = out.capture_here();
        cmd_capture("work", false).expect("capture");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf-8 stdout"),
        "clauth: captured into profile 'work'. Switch to it with:  clauth switch work\n"
    );
}

// ── cmd_delete keeps a live login no account stores ─────────────────────────

mod unsaved_login_delete {
    use super::*;
    use crate::profile::{AccountId, ProfileName};
    use crate::testutil::{EndpointSandbox, HomeSandbox};

    /// `a` active with a stored login and its cached `/profile` address
    /// `a@example.com` (read for the account its anchor names), the live file
    /// holding a fresh `/login` no store holds. Returns the live file's path
    /// and bytes.
    fn seed_unsaved_live_login() -> (std::path::PathBuf, Vec<u8>) {
        let mut config = crate::profile::AppConfig {
            state: crate::profile::AppState::default(),
            profiles: Vec::new(),
        };
        seed_blank_profile(&mut config, "a");
        let name = ProfileName::from("a");
        let mut a = crate::profile::load_profile(&name).expect("load a");
        a.credentials = Some(crate::testutil::oauth_pair("at-stored"));
        crate::profile::save_profile(&a).expect("store a's login");
        let mut state = load_config().expect("reload").state;
        state.active_profile = Some(name.clone());
        crate::profile::save_app_state(&state).expect("activate a");
        crate::profile_cache::write_profile_cache(
            &name,
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
            &AccountId::from("u-a"),
        );
        crate::profile_cache::write_profile_cache(
            &name,
            crate::profile_cache::PROFILE_FETCHED_CACHE_FILE,
            &1_u64,
        );
        crate::profile_cache::write_profile_cache(
            &name,
            crate::profile_cache::USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                plan: Some(crate::usage::PlanInfo {
                    email: Some(crate::usage::AccountEmail {
                        address: "a@example.com".to_string(),
                        account: AccountId::from("u-a"),
                    }),
                    ..crate::usage::PlanInfo::default()
                }),
                ..crate::usage::UsageInfo::default()
            },
        );
        crate::testutil::write_live_creds(&crate::testutil::oauth_pair("at-fresh"));
        assert!(
            crate::claude::live_diverged_and_unsaved(&name).expect("classify the live login"),
            "fixture control: the live login is one no store holds"
        );
        let live = crate::profile::claude_dir()
            .expect("claude dir")
            .join(".credentials.json");
        let bytes = std::fs::read(&live).expect("read the live file");
        (live, bytes)
    }

    /// `clauth delete a --yes` while the live file holds a login no account
    /// stores refuses instead of removing that login's only copy, naming both
    /// accounts by email: the live login's from its own `/profile` answer, `a`'s
    /// from its cached `/profile` read.
    #[test]
    fn a_yes_delete_over_an_unsaved_live_login_refuses_naming_both_accounts() {
        let home = HomeSandbox::new();
        let (base, _served) = crate::testutil::serve_endpoints(4, |path, _| {
            if path.starts_with("/api/oauth/profile") {
                (
                    200,
                    r#"{"account":{"uuid":"u-live","email":"b@example.com"}}"#.to_string(),
                )
            } else {
                (404, String::new())
            }
        });
        let _endpoints = EndpointSandbox::new(&home, &base);
        let (live, before) = seed_unsaved_live_login();

        let outcome = cmd_delete("a", true, false);

        // Untouched state first: on a delete that went through, the error
        // assert would abort before these could name what was lost.
        assert_eq!(
            std::fs::read(&live).ok(),
            Some(before),
            "the live file keeps the unsaved login"
        );
        assert!(
            load_config()
                .expect("reload")
                .find(&ProfileName::from("a"))
                .is_some(),
            "the refused delete keeps the account"
        );
        let err = outcome.expect_err("a --yes delete over an unsaved login refuses");
        assert_eq!(
            err.to_string(),
            "~/.claude holds a login no clauth account has saved (live login: b@example.com; \
             'a': a@example.com); not deleting 'a', so that login is not lost; save it first \
             with:  clauth capture <name>, or run the delete in a terminal without --yes to choose"
        );
    }

    /// The `--yes` refusal prints its sentence with the `clauth: ` prefix on
    /// stderr and exits 1 with no `Error:` line.
    #[test]
    fn a_yes_refusal_prints_its_clauth_line_on_stderr() {
        let home = HomeSandbox::new();
        let (base, _served) = crate::testutil::serve_endpoints(4, |path, _| {
            if path.starts_with("/api/oauth/profile") {
                (
                    200,
                    r#"{"account":{"uuid":"u-live","email":"b@example.com"}}"#.to_string(),
                )
            } else {
                (404, String::new())
            }
        });
        let _endpoints = EndpointSandbox::new(&home, &base);
        seed_unsaved_live_login();

        let err =
            cmd_delete("a", true, false).expect_err("a --yes delete over an unsaved login refuses");
        let stderr = crate::out::ErrCapture::new();
        let code = {
            let _capture = stderr.capture_here();
            crate::exit_code(crate::report_delete_refusal(Err(err)))
        };

        assert_eq!(code, 1, "the refusal exits 1 like a reported failure");
        assert_eq!(
            String::from_utf8(stderr.snapshot()).expect("utf8 stderr"),
            "clauth: ~/.claude holds a login no clauth account has saved (live login: \
             b@example.com; 'a': a@example.com); not deleting 'a', so that login is not lost; \
             save it first with:  clauth capture <name>, or run the delete in a terminal \
             without --yes to choose\n"
        );
    }

    /// An active account storing no login is a first login for a switch, but
    /// the delete captures nothing: `--yes` refuses all the same.
    #[test]
    fn a_yes_delete_over_a_first_login_refuses() {
        let home = HomeSandbox::new();
        let (base, _served) = crate::testutil::serve_endpoints(4, |path, _| {
            if path.starts_with("/api/oauth/profile") {
                (
                    200,
                    r#"{"account":{"uuid":"u-live","email":"b@example.com"}}"#.to_string(),
                )
            } else {
                (404, String::new())
            }
        });
        let _endpoints = EndpointSandbox::new(&home, &base);
        let mut config = crate::profile::AppConfig {
            state: crate::profile::AppState::default(),
            profiles: Vec::new(),
        };
        seed_blank_profile(&mut config, "a");
        let mut state = load_config().expect("reload").state;
        state.active_profile = Some(ProfileName::from("a"));
        crate::profile::save_app_state(&state).expect("activate a");
        crate::testutil::write_live_creds(&crate::testutil::oauth_pair("at-fresh"));
        let live = crate::profile::claude_dir()
            .expect("claude dir")
            .join(".credentials.json");
        let before = std::fs::read(&live).expect("read the live file");
        assert!(
            crate::claude::is_first_login(&ProfileName::from("a"))
                .expect("classify the live login"),
            "fixture control: the live file holds a first login"
        );

        let err = cmd_delete("a", true, false).expect_err("a --yes delete refuses");

        assert_eq!(
            std::fs::read(&live).ok(),
            Some(before),
            "the live file keeps the first login"
        );
        assert!(
            load_config()
                .expect("reload")
                .find(&ProfileName::from("a"))
                .is_some(),
            "the refused delete keeps the account"
        );
        assert_eq!(
            err.to_string(),
            "~/.claude holds a login no clauth account has saved (live login: b@example.com; \
             'a': unknown); not deleting 'a', so that login is not lost; save it first with:  \
             clauth capture <name>, or run the delete in a terminal without --yes to choose"
        );
    }

    /// The dispatch arm composes and prints the refusal: the wrapper is what
    /// keeps `exit_code` from printing `Error:` over the sentence.
    #[test]
    fn a_yes_refusal_through_dispatch_prints_its_clauth_line() {
        let home = HomeSandbox::new();
        let (base, _served) = crate::testutil::serve_endpoints(4, |path, _| {
            if path.starts_with("/api/oauth/profile") {
                (
                    200,
                    r#"{"account":{"uuid":"u-live","email":"b@example.com"}}"#.to_string(),
                )
            } else {
                (404, String::new())
            }
        });
        let _endpoints = EndpointSandbox::new(&home, &base);
        seed_unsaved_live_login();
        let stderr = crate::out::ErrCapture::new();

        let code = {
            let _capture = stderr.capture_here();
            crate::exit_code(crate::dispatch(
                parse(&["delete", "a", "--yes"]).expect("the delete parses"),
            ))
        };

        assert_eq!(code, 1, "the refusal exits 1 like a reported failure");
        assert_eq!(
            String::from_utf8(stderr.snapshot()).expect("utf8 stderr"),
            "clauth: ~/.claude holds a login no clauth account has saved (live login: \
             b@example.com; 'a': a@example.com); not deleting 'a', so that login is not lost; \
             save it first with:  clauth capture <name>, or run the delete in a terminal \
             without --yes to choose\n"
        );
    }
}

// ── cmd_delete's question about a live login no account stores ─────────────

mod unsaved_login_delete_question {
    use super::*;
    use crate::profile::{AccountId, ClaudeCredentials, ProfileName};
    use crate::testutil::{EndpointSandbox, HomeSandbox};

    /// Every `/profile` call answers `status` with `body`.
    fn profile_stub<'a>(
        home: &'a HomeSandbox,
        status: u16,
        body: &'static str,
    ) -> EndpointSandbox<'a> {
        let (base, _served) = crate::testutil::serve_endpoints(4, move |path, _| {
            if path.starts_with("/api/oauth/profile") {
                (status, body.to_string())
            } else {
                (404, String::new())
            }
        });
        EndpointSandbox::new(home, &base)
    }

    /// `/profile` naming `b@example.com` for any token.
    fn live_is_b(home: &HomeSandbox) -> EndpointSandbox<'_> {
        profile_stub(
            home,
            200,
            r#"{"account":{"uuid":"u-live","email":"b@example.com"}}"#,
        )
    }

    /// A blank account `name` storing a login, with `email` as its cached
    /// `/profile` address read for the account its anchor names.
    fn seed_account(name: &str, login: &ClaudeCredentials, email: Option<&str>) {
        let mut config = load_config().expect("load");
        seed_blank_profile(&mut config, name);
        let name = ProfileName::from(name);
        let mut profile = crate::profile::load_profile(&name).expect("load the account");
        profile.credentials = Some(login.clone());
        crate::profile::save_profile(&profile).expect("store the login");
        let Some(address) = email else {
            return;
        };
        let account = AccountId::from(format!("u-{name}"));
        crate::profile_cache::write_profile_cache(
            &name,
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
            &account,
        );
        crate::profile_cache::write_profile_cache(
            &name,
            crate::profile_cache::PROFILE_FETCHED_CACHE_FILE,
            &1_u64,
        );
        crate::profile_cache::write_profile_cache(
            &name,
            crate::profile_cache::USAGE_CACHE_FILE,
            &crate::usage::UsageInfo {
                plan: Some(crate::usage::PlanInfo {
                    email: Some(crate::usage::AccountEmail {
                        address: address.to_string(),
                        account,
                    }),
                    ..crate::usage::PlanInfo::default()
                }),
                ..crate::usage::UsageInfo::default()
            },
        );
    }

    fn activate(name: &str) {
        let mut state = load_config().expect("reload").state;
        state.active_profile = Some(ProfileName::from(name));
        crate::profile::save_app_state(&state).expect("activate");
    }

    fn live_path() -> std::path::PathBuf {
        crate::profile::claude_dir()
            .expect("claude dir")
            .join(".credentials.json")
    }

    /// `name` active, storing `at-stored`, its cached address `email`, the live
    /// file holding a fresh `/login` no store holds. Returns the live file's
    /// bytes.
    fn seed_unsaved(name: &str, email: Option<&str>) -> Vec<u8> {
        seed_account(name, &crate::testutil::oauth_pair("at-stored"), email);
        activate(name);
        crate::testutil::write_live_creds(&crate::testutil::oauth_pair("at-fresh"));
        assert!(
            crate::claude::live_diverged_and_unsaved(&ProfileName::from(name))
                .expect("classify the live login"),
            "fixture control: the live login is one no store holds"
        );
        std::fs::read(live_path()).expect("read the live file")
    }

    /// Run the delete of `name` at a terminal answering `input`, returning its
    /// outcome and stdout.
    fn delete_at_prompt(name: &str, input: &str) -> (Result<()>, String) {
        let out = crate::out::OutCapture::new();
        let outcome = {
            let _capture = out.capture_here();
            crate::delete_confirmed(
                name,
                false,
                crate::DeleteConfirm::Prompt(std::io::Cursor::new(input.to_string())),
            )
        };
        (
            outcome,
            String::from_utf8(out.snapshot()).expect("utf8 stdout"),
        )
    }

    fn account_kept(name: &str) -> bool {
        load_config()
            .expect("reload")
            .find(&ProfileName::from(name))
            .is_some()
    }

    const QUESTION_A: &str = concat!(
        "clauth: ~/.claude holds a login no clauth account has saved, and deleting 'a' removes it\n",
        "  live login  b@example.com\n",
        "  'a'         a@example.com\n",
        "  d  delete   delete 'a' anyway; the unsaved login is lost for good\n",
        "  c  cancel   leave everything as it is\n",
        "  tip: save it first with:  clauth capture <name>\n",
        "choose [d/c]: ",
    );

    /// `c`, an unknown answer and a closed stdin each abort the delete the
    /// question asked about, keeping the live login and the account.
    #[test]
    fn anything_but_d_keeps_the_unsaved_login_and_the_account() {
        for input in ["c\n", "x\n", ""] {
            let home = HomeSandbox::new();
            let _endpoints = live_is_b(&home);
            let before = seed_unsaved("a", Some("a@example.com"));

            let (outcome, stdout) = delete_at_prompt("a", input);

            outcome.expect("an abort is no failure");
            assert_eq!(
                stdout,
                format!("{QUESTION_A}clauth: aborted. 'a' left in place.\n"),
                "answer {input:?}"
            );
            assert_eq!(
                std::fs::read(live_path()).ok(),
                Some(before),
                "answer {input:?}: the live file keeps the unsaved login"
            );
            assert!(account_kept("a"), "answer {input:?}: the account stays");
        }
    }

    /// `d` deletes the account and the unsaved login with it.
    #[test]
    fn d_deletes_the_account_and_the_unsaved_login() {
        let home = HomeSandbox::new();
        let _endpoints = live_is_b(&home);
        seed_unsaved("a", Some("a@example.com"));

        let (outcome, stdout) = delete_at_prompt("a", "d\n");

        outcome.expect("the answered delete runs");
        assert_eq!(
            stdout,
            format!(
                "{QUESTION_A}clauth: deleted profile 'a' (was active; live credentials cleared).\n"
            )
        );
        assert!(
            live_path().symlink_metadata().is_err(),
            "the live file is gone"
        );
        assert!(!account_kept("a"), "the account is gone");
    }

    /// A name wider than `live login` widens both labels to itself plus two
    /// spaces.
    #[test]
    fn a_name_wider_than_live_login_widens_both_labels() {
        let home = HomeSandbox::new();
        let _endpoints = live_is_b(&home);
        seed_unsaved("longer-name", Some("a@example.com"));

        let (_, stdout) = delete_at_prompt("longer-name", "c\n");

        let rows: Vec<&str> = stdout.lines().skip(1).take(2).collect();
        assert_eq!(
            rows,
            [
                "  live login     b@example.com",
                "  'longer-name'  a@example.com"
            ]
        );
    }

    /// A live login whose own `/profile` answers 401 names no address.
    #[test]
    fn a_yes_refusal_renders_a_refused_live_login_as_unknown() {
        let home = HomeSandbox::new();
        let _endpoints = profile_stub(&home, 401, r#"{"error":"unauthorized"}"#);
        seed_unsaved("a", Some("a@example.com"));

        let err = cmd_delete("a", true, false).expect_err("a --yes delete refuses");

        assert_eq!(
            err.to_string(),
            "~/.claude holds a login no clauth account has saved (live login: unknown; \
             'a': a@example.com); not deleting 'a', so that login is not lost; save it first \
             with:  clauth capture <name>, or run the delete in a terminal without --yes to choose"
        );
    }

    /// An account with no cached address renders as `unknown`.
    #[test]
    fn a_yes_refusal_renders_an_account_with_no_email_as_unknown() {
        let home = HomeSandbox::new();
        let _endpoints = live_is_b(&home);
        seed_unsaved("a", None);

        let err = cmd_delete("a", true, false).expect_err("a --yes delete refuses");

        assert_eq!(
            err.to_string(),
            "~/.claude holds a login no clauth account has saved (live login: b@example.com; \
             'a': unknown); not deleting 'a', so that login is not lost; save it first \
             with:  clauth capture <name>, or run the delete in a terminal without --yes to choose"
        );
    }

    const PLAIN_CONFIRM_A: &str = "clauth: delete profile 'a' and all its credentials? [y/N] \
                                   clauth: deleted profile 'a' (was active; live credentials \
                                   cleared).\n";

    /// The near misses the question must let through to the plain `[y/N]`:
    /// the live link intact, a live login another account stores, and a
    /// logged-out shell lose no login.
    #[test]
    fn a_live_login_nothing_would_lose_gets_the_plain_confirm() {
        type Pose = fn();
        let poses: [(&str, Pose); 3] = [
            ("the live link intact", || {
                crate::claude::link_profile_credentials(&ProfileName::from("a")).expect("link a");
            }),
            ("a login b stores", || {
                let held = crate::testutil::oauth_pair("at-b");
                seed_account("b", &held, None);
                crate::testutil::write_live_creds(&held);
            }),
            ("a logged-out shell", || {
                crate::testutil::write_live_creds(&ClaudeCredentials {
                    claude_ai_oauth: Some(crate::profile::OAuthToken {
                        access_token: String::new(),
                        refresh_token: Some(String::new()),
                        expires_at: None,
                        scopes: None,
                        subscription_type: None,
                        ..crate::profile::OAuthToken::default_extra()
                    }),
                });
            }),
        ];
        for (pose_name, pose) in poses {
            let home = HomeSandbox::new();
            let _endpoints = live_is_b(&home);
            seed_account(
                "a",
                &crate::testutil::oauth_pair("at-stored"),
                Some("a@example.com"),
            );
            activate("a");
            pose();
            assert!(
                !crate::claude::live_diverged_and_unsaved(&ProfileName::from("a"))
                    .expect("classify the live login"),
                "{pose_name}: fixture control, nothing unsaved"
            );

            let (outcome, stdout) = delete_at_prompt("a", "y\n");

            outcome.unwrap_or_else(|e| panic!("{pose_name}: the delete runs: {e:#}"));
            assert_eq!(stdout, PLAIN_CONFIRM_A, "{pose_name}");
        }
    }

    /// Deleting an account that is not active removes no live login, so it
    /// asks the plain `[y/N]` and leaves the live file alone.
    #[test]
    fn deleting_an_inactive_account_gets_the_plain_confirm() {
        let home = HomeSandbox::new();
        let _endpoints = live_is_b(&home);
        let before = seed_unsaved("a", Some("a@example.com"));
        seed_account("b", &crate::testutil::oauth_pair("at-b"), None);

        let (outcome, stdout) = delete_at_prompt("b", "y\n");

        outcome.expect("the delete runs");
        assert_eq!(
            stdout,
            "clauth: delete profile 'b' and all its credentials? [y/N] clauth: deleted profile \
             'b'.\n"
        );
        assert_eq!(
            std::fs::read(live_path()).ok(),
            Some(before),
            "the live file keeps the unsaved login"
        );
    }

    /// A terminal whose first line, once read, runs `on_first_line`: a peer's
    /// `/login` landing between the answer and the hold. [`Self::with_second_line`]
    /// adds a callback on the second line, which the re-ask reads.
    struct LandingReader {
        input: Vec<u8>,
        pos: usize,
        lines_seen: usize,
        on_first_line: Option<Box<dyn FnOnce()>>,
        on_second_line: Option<Box<dyn FnOnce()>>,
    }

    impl LandingReader {
        fn new(input: &str, on_first_line: impl FnOnce() + 'static) -> Self {
            Self {
                input: input.as_bytes().to_vec(),
                pos: 0,
                lines_seen: 0,
                on_first_line: Some(Box::new(on_first_line)),
                on_second_line: None,
            }
        }

        fn with_second_line(mut self, on_second_line: impl FnOnce() + 'static) -> Self {
            self.on_second_line = Some(Box::new(on_second_line));
            self
        }
    }

    impl std::io::Read for LandingReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = (self.input.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.input[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    impl std::io::BufRead for LandingReader {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            Ok(&self.input[self.pos..])
        }

        fn consume(&mut self, amount: usize) {
            let start = self.pos;
            self.pos = (self.pos + amount).min(self.input.len());
            if self.input[start..self.pos].contains(&b'\n') {
                self.lines_seen += 1;
                let callback = match self.lines_seen {
                    1 => self.on_first_line.take(),
                    2 => self.on_second_line.take(),
                    _ => None,
                };
                if let Some(callback) = callback {
                    callback();
                }
            }
        }
    }

    /// A `/login` landing between `d` and the hold is asked about again, with a
    /// fresh probe naming the new login; a closed stdin on the re-ask aborts
    /// and keeps everything.
    #[test]
    fn a_login_landing_after_d_is_asked_about_again() {
        for second in ["c\n", ""] {
            let home = HomeSandbox::new();
            let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let (base, _served) = crate::testutil::serve_endpoints(8, {
                let calls = std::sync::Arc::clone(&calls);
                move |path, _| {
                    if path.starts_with("/api/oauth/profile") {
                        let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let email = if n == 0 {
                            "b@example.com"
                        } else {
                            "c@example.com"
                        };
                        (
                            200,
                            format!(r#"{{"account":{{"uuid":"u-live","email":"{email}"}}}}"#),
                        )
                    } else {
                        (404, String::new())
                    }
                }
            });
            let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
            seed_unsaved("a", Some("a@example.com"));

            let reader = LandingReader::new(&format!("d\n{second}"), || {
                crate::testutil::write_live_creds(&crate::testutil::oauth_pair("at-second"));
            });
            let out = crate::out::OutCapture::new();
            let outcome = {
                let _capture = out.capture_here();
                crate::delete_confirmed("a", false, crate::DeleteConfirm::Prompt(reader))
            };
            let stdout = String::from_utf8(out.snapshot()).expect("utf8 stdout");

            outcome.expect("the abort is no failure");
            let second_question = QUESTION_A.replace("b@example.com", "c@example.com");
            assert_eq!(
                stdout,
                format!("{QUESTION_A}{second_question}clauth: aborted. 'a' left in place.\n"),
                "second answer {second:?}"
            );
            let live: crate::profile::ClaudeCredentials =
                serde_json::from_slice(&std::fs::read(live_path()).expect("the live file stays"))
                    .expect("the live login parses");
            assert_eq!(
                live.refresh_token(),
                Some("at-second-refresh"),
                "second answer {second:?}: the live file keeps the login landed since"
            );
            assert!(account_kept("a"), "second answer {second:?}");
        }
    }

    /// A re-ask holds no rotation guard: while the second question waits for
    /// its answer, another holder takes the account's guard.
    #[test]
    fn a_re_ask_holds_no_rotation_guard() {
        let home = HomeSandbox::new();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (base, _served) = crate::testutil::serve_endpoints(8, {
            let calls = std::sync::Arc::clone(&calls);
            move |path, _| {
                if path.starts_with("/api/oauth/profile") {
                    let n = calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let email = if n == 0 {
                        "b@example.com"
                    } else {
                        "c@example.com"
                    };
                    (
                        200,
                        format!(r#"{{"account":{{"uuid":"u-live","email":"{email}"}}}}"#),
                    )
                } else {
                    (404, String::new())
                }
            }
        });
        let _endpoints = EndpointSandbox::new(&home, &base);
        seed_unsaved("a", Some("a@example.com"));
        let acquired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let recorded = std::sync::Arc::clone(&acquired);

        let reader = LandingReader::new("d\nc\n", || {
            crate::testutil::write_live_creds(&crate::testutil::oauth_pair("at-second"));
        })
        .with_second_line(move || {
            recorded.store(
                crate::actions::rotation_guard_for_mutation(&ProfileName::from("a")).is_ok(),
                std::sync::atomic::Ordering::SeqCst,
            );
        });
        let out = crate::out::OutCapture::new();
        let outcome = {
            let _capture = out.capture_here();
            crate::delete_confirmed("a", false, crate::DeleteConfirm::Prompt(reader))
        };

        outcome.expect("the abort is no failure");
        assert!(
            acquired.load(std::sync::atomic::Ordering::SeqCst),
            "a peer takes the account's rotation guard while the re-ask waits"
        );
    }

    /// With no terminal and no `--yes`, a piped delete over an unsaved login
    /// refuses with the `--yes` sentence, never a dead-end `pass --yes`.
    #[test]
    fn a_piped_delete_over_an_unsaved_login_refuses_with_the_yes_line() {
        let home = HomeSandbox::new();
        let _endpoints = live_is_b(&home);
        let before = seed_unsaved("a", Some("a@example.com"));
        let confirm: crate::DeleteConfirm<std::io::Cursor<Vec<u8>>> =
            crate::DeleteConfirm::Unattended;

        let err = crate::delete_confirmed("a", false, confirm)
            .expect_err("a piped delete over an unsaved login refuses");

        assert_eq!(
            err.to_string(),
            "~/.claude holds a login no clauth account has saved (live login: b@example.com; \
             'a': a@example.com); not deleting 'a', so that login is not lost; save it first \
             with:  clauth capture <name>, or run the delete in a terminal without --yes to choose"
        );
        assert_eq!(
            std::fs::read(live_path()).ok(),
            Some(before),
            "the live file keeps the unsaved login"
        );
        assert!(account_kept("a"), "the account stays");
    }

    /// A saved live login costs nothing, so a piped delete keeps the plain
    /// `pass --yes` refusal.
    #[test]
    fn a_piped_delete_over_a_saved_live_login_keeps_the_plain_refusal() {
        let home = HomeSandbox::new();
        let _endpoints = live_is_b(&home);
        seed_account(
            "a",
            &crate::testutil::oauth_pair("at-stored"),
            Some("a@example.com"),
        );
        activate("a");
        crate::claude::link_profile_credentials(&ProfileName::from("a")).expect("link a");
        let before = std::fs::read(live_path()).expect("read the live file");
        let confirm: crate::DeleteConfirm<std::io::Cursor<Vec<u8>>> =
            crate::DeleteConfirm::Unattended;

        let err = crate::delete_confirmed("a", false, confirm)
            .expect_err("a piped delete without --yes refuses");

        assert_eq!(
            err.to_string(),
            "refusing to delete 'a' without confirmation; pass --yes for a non-interactive delete"
        );
        assert_eq!(
            std::fs::read(live_path()).ok(),
            Some(before),
            "the live file is untouched"
        );
        assert!(account_kept("a"), "the account stays");
    }
}

/// A capture whose account lookup fails still saves the login, leaves the
/// profile unanchored, and says so: the stderr note after the success line,
/// and one log line naming the lookup's own cause.
#[test]
fn a_capture_whose_account_lookup_fails_says_so() {
    let home = crate::testutil::HomeSandbox::new();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| (401, "{}".to_string()));
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    seed_blank_profile(&mut config, "first");
    config.state.active_profile = Some(ProfileName::from("first"));
    crate::profile::save_app_state(&config.state).expect("persist state");
    crate::testutil::write_live_creds(&crate::testutil::oauth_pair("uncaptured"));

    let out = crate::out::OutCapture::new();
    let err = crate::out::ErrCapture::new();
    let log = crate::logline::LogLines::new();
    {
        let _out = out.capture_here();
        let _err = err.capture_here();
        let _log = log.capture_here();
        cmd_capture("work", false).expect("capture");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf-8 stdout"),
        "clauth: captured into profile 'work'. Switch to it with:  clauth switch work\n"
    );
    assert_eq!(
        String::from_utf8(err.snapshot()).expect("utf-8 stderr"),
        "note: could not look up work's account; clauth tries again at its next usage check\n"
    );
    assert_eq!(
        log.snapshot(),
        vec!["clauth: work: could not look up its account (profile endpoint returned HTTP 401)"]
    );
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &ProfileName::from("work"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        ),
        None,
        "a failed lookup leaves the profile unanchored"
    );
}

/// A capture of a live login whose access token is past its own `expiresAt`
/// says so: the log's cause names the expiry (never a generic failure), the
/// lookup-failure note rides stderr, and no request goes out — `/profile`
/// would answer 401 for that token for good.
#[test]
fn a_capture_of_an_expired_login_logs_the_typed_cause() {
    let home = crate::testutil::HomeSandbox::new();
    let (listener, base) = crate::testutil::deaf_listener();
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    seed_blank_profile(&mut config, "first");
    config.state.active_profile = Some(ProfileName::from("first"));
    crate::profile::save_app_state(&config.state).expect("persist state");
    crate::testutil::write_live_creds(&crate::profile::ClaudeCredentials {
        claude_ai_oauth: Some(crate::profile::OAuthToken {
            access_token: "at-expired".to_string(),
            refresh_token: Some("rt-expired".to_string()),
            expires_at: Some(crate::usage::now_ms() as i64 - 60_000),
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    });

    let out = crate::out::OutCapture::new();
    let err = crate::out::ErrCapture::new();
    let log = crate::logline::LogLines::new();
    {
        let _out = out.capture_here();
        let _err = err.capture_here();
        let _log = log.capture_here();
        cmd_capture("work", false).expect("capture");
    }

    assert_eq!(
        String::from_utf8(err.snapshot()).expect("utf-8 stderr"),
        "note: could not look up work's account; clauth tries again at its next usage check\n"
    );
    assert_eq!(
        log.snapshot(),
        vec!["clauth: work: could not look up its account (its access token had expired)"],
        "the log's cause names the expiry, not a generic failure"
    );
    assert_eq!(
        crate::profile_cache::load_profile_cache::<String>(
            &ProfileName::from("work"),
            crate::profile_cache::ACCOUNT_ID_CACHE_FILE,
        ),
        None,
        "a refused lookup leaves the profile unanchored"
    );
    crate::testutil::assert_nothing_sent(&listener);
}

/// The CLI login's post-login note: a browser login whose account lookup
/// failed says so after the login's own success line — the log line naming
/// the lookup's cause, then the stderr note. The browser door is answered by
/// the [`crate::LoginBrowserAnswer`] seam, so the note wiring is reachable
/// without the OAuth flow.
#[test]
fn the_cli_login_notes_a_failed_account_lookup() {
    let home = crate::testutil::HomeSandbox::new();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| (401, "{}".to_string()));
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    seed_blank_profile(&mut config, "first");
    config.state.active_profile = Some(ProfileName::from("first"));
    crate::profile::save_app_state(&config.state).expect("persist state");
    let snapshot = crate::actions::CaptureSnapshot {
        credentials: Some(crate::testutil::oauth_pair("minted")),
        base_url: None,
        api_key: None,
        anchor: crate::actions::AnchorAction::LookupFailed(crate::usage::AccountLookupFailed::of(
            &anyhow::anyhow!("profile endpoint returned HTTP 401"),
        )),
        plan: None,
    };
    let _answer = crate::LoginBrowserAnswer::set(&home, snapshot);

    let out = crate::out::OutCapture::new();
    let err = crate::out::ErrCapture::new();
    let log = crate::logline::LogLines::new();
    {
        let _out = out.capture_here();
        let _err = err.capture_here();
        let _log = log.capture_here();
        crate::cmd_login(crate::cli::LoginArgs {
            profile: "work".to_string(),
            base_url: None,
            api_key: None,
            setup_token: false,
            codex: false,
            browser: false,
            yes: false,
            model: None,
            proxy: None,
        })
        .expect("login");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf-8 stdout"),
        "clauth: captured into profile 'work'. Switch to it with:  clauth switch work\n"
    );
    assert_eq!(
        String::from_utf8(err.snapshot()).expect("utf-8 stderr"),
        "note: could not look up work's account; clauth tries again at its next usage check\n"
    );
    assert_eq!(
        log.snapshot(),
        vec!["clauth: work: could not look up its account (profile endpoint returned HTTP 401)"]
    );
}

/// A disabled account's failed-lookup note names the enable instead of the
/// next usage check: nothing polls a disabled name, so the ordinary second
/// clause would promise a retry that waits until `clauth enable`. A login
/// into a disabled account is the documented revoked-token recovery, so the
/// lookup failure is reachable there.
#[test]
fn the_cli_login_notes_a_disabled_accounts_failed_lookup() {
    let home = crate::testutil::HomeSandbox::new();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| (401, "{}".to_string()));
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    seed_blank_profile(&mut config, "work");
    config.state.active_profile = Some(ProfileName::from("work"));
    crate::profile::save_app_state(&config.state).expect("persist state");
    let mut work = crate::profile::read_profile(&ProfileName::from("work")).expect("read work");
    work.disabled = true;
    crate::profile::save_profile(&work).expect("save the disabled profile");
    let snapshot = crate::actions::CaptureSnapshot {
        credentials: Some(crate::testutil::oauth_pair("minted")),
        base_url: None,
        api_key: None,
        anchor: crate::actions::AnchorAction::LookupFailed(crate::usage::AccountLookupFailed::of(
            &anyhow::anyhow!("profile endpoint returned HTTP 401"),
        )),
        plan: None,
    };
    let _answer = crate::LoginBrowserAnswer::set(&home, snapshot);

    let err = crate::out::ErrCapture::new();
    {
        let _err = err.capture_here();
        crate::cmd_login(crate::cli::LoginArgs {
            profile: "work".to_string(),
            base_url: None,
            api_key: None,
            setup_token: false,
            codex: false,
            browser: false,
            yes: false,
            model: None,
            proxy: None,
        })
        .expect("login");
    }
    assert_eq!(
        String::from_utf8(err.snapshot()).expect("utf-8 stderr"),
        "note: could not look up work's account; clauth tries again once you enable it\n"
    );
}

/// The reauth arm's wiring: a browser re-auth whose account lookup failed
/// says so after the re-auth's own success line, through the same seam.
#[test]
fn the_cli_reauth_notes_a_failed_account_lookup() {
    let home = crate::testutil::HomeSandbox::new();
    let (base, _server) = crate::testutil::serve_endpoints(2, |_, _| (401, "{}".to_string()));
    let _endpoints = crate::testutil::EndpointSandbox::new(&home, &base);
    let mut config = crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    };
    seed_blank_profile(&mut config, "work");
    config.state.active_profile = Some(ProfileName::from("work"));
    crate::profile::save_app_state(&config.state).expect("persist state");
    let snapshot = crate::actions::CaptureSnapshot {
        credentials: Some(crate::testutil::oauth_pair("minted")),
        base_url: None,
        api_key: None,
        anchor: crate::actions::AnchorAction::LookupFailed(crate::usage::AccountLookupFailed::of(
            &anyhow::anyhow!("profile endpoint returned HTTP 401"),
        )),
        plan: None,
    };
    let _answer = crate::LoginBrowserAnswer::set(&home, snapshot);

    let out = crate::out::OutCapture::new();
    let err = crate::out::ErrCapture::new();
    let log = crate::logline::LogLines::new();
    {
        let _out = out.capture_here();
        let _err = err.capture_here();
        let _log = log.capture_here();
        crate::cmd_login(crate::cli::LoginArgs {
            profile: "work".to_string(),
            base_url: None,
            api_key: None,
            setup_token: false,
            codex: false,
            browser: false,
            yes: false,
            model: None,
            proxy: None,
        })
        .expect("login");
    }
    assert_eq!(
        String::from_utf8(out.snapshot()).expect("utf-8 stdout"),
        "clauth: re-authenticated 'work'. Fresh tokens are in place.\n"
    );
    assert_eq!(
        String::from_utf8(err.snapshot()).expect("utf-8 stderr"),
        "note: could not look up work's account; clauth tries again at its next usage check\n"
    );
    assert_eq!(
        log.snapshot(),
        vec!["clauth: work: could not look up its account (profile endpoint returned HTTP 401)"]
    );
}
