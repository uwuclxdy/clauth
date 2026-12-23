mod actions;
mod alibaba_login;
mod bell;
mod canonical;
mod cc_exempt;
mod claude;
mod claude_jobs;
mod claude_json;
mod cli;
mod codex_auth;
mod codex_daemon;
mod codex_login;
mod codex_profiles;
mod completions;
mod daemon;
mod fallback;
mod format;
mod gateway;
mod gateway_admin;
mod gateway_edit;
mod gateway_tokens;
mod harness;
mod herdr;
// No Windows bridge holds a question for the phone, so the toggle and every
// write it makes exist off Windows only.
#[cfg(not(windows))]
mod herdr_detect;
mod hook_context;
mod hook_jobs;
mod hook_note;
mod hook_resume;
mod jobs_cli;
mod jsonsync;
// macOS-only: Claude Code reads its login from the Keychain, not the credentials
// file, so a switch must also write there. Gated so non-macOS builds stay clean.
#[cfg(target_os = "macos")]
mod keychain;
mod limit_reset;
mod list;
mod live_sessions;
mod lock;
mod lockorder;
mod login_page;
mod logline;
mod mcp;
mod mcp_sync;
mod model_effort;
mod oauth;
mod oauth_login;
mod out;
mod platform;
mod plugin_host;
mod plugin_probe;
mod poll;
mod presets;
mod pricing;
mod profile;
mod profile_cache;
mod profile_json;
mod profile_notes;
mod providers;
mod proxy;
mod proxy_account;
mod proxy_check;
mod proxy_list;
mod proxy_tokens;
mod push;
mod retention;
mod rex;
mod runtime;
mod session_record;
mod sessions;
mod sessions_cli;
mod settings_sync;
mod spinner;
mod start;
mod status;
mod statusline;
mod throughput;
mod tls_roots;
mod token_ledger;
mod tokens;
mod tps;
mod tui;
mod update;
mod usage;
mod watchdog;
mod which;

#[cfg(test)]
mod testutil;

use anyhow::{Context, Result};
use clap::Parser as _;

use crate::cli::{Cli, Command, LoginArgs, ThemeArg};
use crate::format::{grapheme_cells, pad_cells};
use crate::out::{errln, errln_or_drop, out, outln, outln_or_drop};
use crate::profile::{AppConfig, Profile, ProfileName, ThemeName, load_config};
use crate::runtime::Isolation;

/// The not-found refusal for the commands that try the codex roster before
/// giving up (`switch`, `delete`, `start`), listing both rosters; the
/// claude-only verbs refuse through [`resolve_or_bail`] instead. A bare
/// unrecognized word lands here as a profile name (clap's `external`
/// subcommand), so a typo'd subcommand and a typo'd profile name are
/// indistinguishable at this position. Either way the caller named something
/// that isn't there: a usage error (exit 2), not a runtime failure (exit 1).
fn unknown_profile_error(config: &AppConfig, name: &str) -> anyhow::Error {
    let mut parts = claude_roster_part(config);
    // The codex roster too — `switch` and `delete` take those names, and a
    // list that hides them turns a typo'd codex name into "no such thing".
    if let Ok(codex) = codex_profiles::CodexState::load()
        && !codex.profiles().is_empty()
    {
        let names: Vec<&str> = codex.profiles().iter().map(|n| n.as_str()).collect();
        parts.push(format!("codex: {}", names.join(", ")));
    }
    profile_not_found_error(name, &parts)
}

/// The claude roster as one `available:` part, or none when it is empty so the
/// listing never opens on a dangling separator.
fn claude_roster_part(config: &AppConfig) -> Vec<String> {
    let claude = config.names().join(", ");
    if claude.is_empty() {
        Vec::new()
    } else {
        vec![claude]
    }
}

fn profile_not_found_error(name: &str, parts: &[String]) -> anyhow::Error {
    usage_error(format!(
        "{}\navailable: {}",
        actions::profile_not_found_head(name),
        parts.join(", ")
    ))
}

/// Resolve `name` to its canonical spelling against the CLAUDE roster, or bail
/// with a [`UsageError`]. Shared by every claude-only profile-naming command:
/// `disable`/`enable`/`rename`/`rolling-token`/`static-token`, which pass their own
/// `verb` so a codex name is refused as what it is (a real account on the
/// harness this verb does not reach) and a name on neither roster lists the
/// claude roster alone, the only one these verbs take. A roster that fails to
/// load is a runtime failure (exit 1) like the sibling arms', never a
/// not-found: the verdict needs the roster. `switch`, `delete`, and `start`
/// resolve by hand instead — a claude miss falls through to the codex roster
/// there.
fn resolve_or_bail(config: &AppConfig, name: &str, verb: &str) -> Result<ProfileName> {
    if let Some(canonical) = config.canonical_name(name) {
        return Ok(ProfileName::from(canonical));
    }
    if let Some(codex) = codex_profiles::CodexState::load()?.canonical_name(name) {
        return Err(usage_error(format!(
            "'{codex}' is a codex profile; {verb} is claude-only"
        )));
    }
    Err(profile_not_found_error(name, &claude_roster_part(config)))
}

fn main() {
    crate::plugin_host::record_self_exe_at_start();
    // `Error::exit` prints help/version to stdout and exits 0, and any real
    // parse error to stderr and exits 2 — which is already the usage-error half
    // of the exit contract [`exit_code`] owns for the rest.
    let cli = Cli::try_parse_from(std::env::args_os()).unwrap_or_else(|e| e.exit());
    // A dry run writes no file: with stderr a terminal, an unstamped `logline!`
    // would create or rotate `~/.clauth/clauth.log`. The router's existing
    // stderr switch is the daemon's timestamp flag, flipped before any command
    // work (host_token included) can log.
    if matches!(&cli.command, Some(Command::Rename { dry_run: true, .. })) {
        crate::logline::enable_timestamps();
    }
    // Warm the once-per-process host-token cache before any command runs: a
    // command may read it inside a state-flock hold (`clauth delete`, a
    // runtime rename, the macOS orphan check), and the macOS first read is a
    // bounded wait on `gethostuuid` that must not land in one.
    drop(runtime::host_token());
    std::process::exit(exit_code(dispatch(cli)));
}

/// A usage error (bad flag/args) for the sessions-surface commands. Distinct
/// from a runtime failure so [`exit_code`] can map it to process exit 2, while a
/// genuine error (including "no sessions found") stays exit 1.
#[derive(Debug)]
pub(crate) struct UsageError(pub(crate) String);

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

/// The bare-invocation help was already printed to stderr (clap's
/// missing-subcommand convention); [`exit_code`] maps it to the usage code
/// with no extra `Error:` line, since the help IS the message.
#[derive(Debug)]
struct HelpRendered;

impl std::fmt::Display for HelpRendered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("help printed on stderr (bare clauth with piped stdout)")
    }
}

impl std::error::Error for HelpRendered {}

/// A run a signal ended once its command had cleaned up after itself (`clauth
/// devices pair` withdrawing its code). [`exit_code`] answers the shell's
/// `128 + signal` with no `Error:` line, since the command already said what
/// it did.
#[derive(Debug)]
pub(crate) struct Interrupted(pub(crate) i32);

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "interrupted by signal {}", self.0)
    }
}

impl std::error::Error for Interrupted {}

/// A run that failed, then a signal read during its cleanup ended it (a proxy
/// login's failure, during the cancel of its flow or the delete of the
/// account it had just created; the signal may have arrived before the
/// cleanup, pending from the failed step, and been read during it).
/// [`exit_code`] still prints the failure, the reason the run stopped, and
/// answers `128 + signal`. It reads as the failure: its text, and the
/// failure's causes beneath it.
#[derive(Debug)]
pub(crate) struct InterruptedAfter {
    pub(crate) error: anyhow::Error,
    pub(crate) signal: i32,
}

impl std::fmt::Display for InterruptedAfter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for InterruptedAfter {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.error.source()
    }
}

/// A run that ended because its stdout reader left, after cleaning up what it
/// had open (a proxy login cancelling its flow). [`exit_code`] answers 0 with
/// no line, `out`'s rule for a reader that left.
#[derive(Debug)]
pub(crate) struct ReaderLeft;

impl std::fmt::Display for ReaderLeft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stdout's reader left")
    }
}

impl std::error::Error for ReaderLeft {}

/// Build a [`UsageError`] as an `anyhow::Error` for a dispatch arm to return.
fn usage_error(msg: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(UsageError(msg.into()))
}

/// Map a dispatch outcome to a process exit code: 0 on success, 2 for a
/// [`UsageError`] (bad flag/args) or an already-printed [`HelpRendered`],
/// `128 + signal` for an [`Interrupted`] or [`InterruptedAfter`] run, 0 for a
/// [`ReaderLeft`] one, 1 for any other failure. Prints the error exactly as
/// anyhow's `Result` `Termination` did (`Error: {:?}`) — an
/// [`InterruptedAfter`] its failure — except the [`HelpRendered`],
/// [`Interrupted`], [`FailureReported`] and [`ReaderLeft`] arms, whose
/// commands already said what happened or have no reader left — so
/// the message surface is unchanged now that `main` maps the code itself.
pub(crate) fn exit_code(result: Result<()>) -> i32 {
    // Through `errln!`, so a test's stderr capture takes the line too.
    let mut line = Vec::new();
    let code = exit_code_to(result, &mut line);
    if let Some(line) = line.strip_suffix(b"\n") {
        errln!("{}", String::from_utf8_lossy(line));
    }
    code
}

/// [`exit_code`] printing its line to `stderr`, so a test reads the line.
pub(crate) fn exit_code_to(result: Result<()>, stderr: &mut impl std::io::Write) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            if e.downcast_ref::<HelpRendered>().is_some() {
                return 2;
            }
            if let Some(Interrupted(signal)) = e.downcast_ref::<Interrupted>() {
                return 128 + signal;
            }
            if e.downcast_ref::<ReaderLeft>().is_some() {
                return 0;
            }
            if e.downcast_ref::<FailureReported>().is_some() {
                return 1;
            }
            let (e, signal) = match e.downcast::<InterruptedAfter>() {
                Ok(cut) => (cut.error, Some(cut.signal)),
                Err(e) => (e, None),
            };
            // `errln!`'s own writer, so a reader that walked away from
            // `2>&1 | head` still gets this code rather than the 101
            // `eprintln!` panicked with.
            out::write_chunk(stderr, format_args!("Error: {e:?}"), true, "stderr");
            if let Some(signal) = signal {
                128 + signal
            } else if e.downcast_ref::<UsageError>().is_some() {
                2
            } else {
                1
            }
        }
    }
}

/// Whether the load notices (a torn store, an unaddressable account name) may
/// print for this command: the user-facing commands only. The bare TUI/help
/// path returns before this is reached; the daemon's stderr is `daemon.log`,
/// `clauth mcp`'s is Claude Code's, a hook's is its caller's, `__complete`'s
/// is the shell's prompt, and the hidden `__*`/helper commands below are
/// machine channels — none of them should print a notice onto the stderr
/// their caller already owns. `__restore` is not one: it becomes the pane's
/// own `claude`, whose stderr is the user's terminal.
fn load_notices_apply(command: &Command) -> bool {
    !matches!(
        command,
        Command::Daemon { .. }
            | Command::Mcp
            | Command::McpAwaitJob
            | Command::HookProfileChangedNote
            | Command::HookReadExempt
            | Command::Statusline { .. }
            | Command::HookForegroundSpawn
            | Command::SelfHeal
            | Command::Complete { .. }
            | Command::ApiKey { .. }
            | Command::OauthToken { .. }
            | Command::Run { .. }
            | Command::Herdr {
                cmd: cli::HerdrCommand::Config { .. }
            }
    )
}

fn dispatch(cli: Cli) -> Result<()> {
    // `--theme` is a root-level global, so it parses ahead of any subcommand
    // and is accepted (and ignored) on the non-TUI paths.
    let theme_override = cli.theme.map(|t| match t {
        ThemeArg::Full => tui::theme::Tier::Full,
        ThemeArg::Compatible => tui::theme::Tier::Compatible,
    });

    let Some(command) = cli.command else {
        use std::io::IsTerminal as _;
        if std::io::stdout().is_terminal() {
            return cmd_tui(theme_override);
        }
        return cmd_bare_help();
    };

    if load_notices_apply(&command) {
        crate::profile::enable_load_notices();
    }

    match command {
        Command::Start(a) => cmd_start(
            &a.target(),
            &a.passthrough(),
            a.isolation(),
            a.with_fallback,
            a.explain,
        ),
        Command::Login(a) => cmd_login(a),
        Command::Capture { profile, new } => cmd_capture(&profile, new),
        Command::Delete {
            profile,
            yes,
            force,
        } => report_delete_refusal(cmd_delete(&profile, yes, force)),
        Command::Rename {
            profile,
            new_name,
            dry_run,
        } => cmd_rename(&profile, &new_name, dry_run),
        Command::Disable { profile, yes } => cmd_disable(&profile, yes),
        Command::StaticToken {
            profile,
            clear,
            yes,
        } => {
            if clear {
                cmd_static_token_clear(&profile, yes)
            } else {
                cmd_static_token(&profile)
            }
        }
        Command::Enable { profile } => cmd_enable(&profile),
        // `--list` conflicts with an id, so a listing reaches here with none.
        Command::LimitReset {
            profile, id, yes, ..
        } => cmd_limit_reset(&profile, id.as_deref(), yes),
        Command::RollingToken { profile } => cmd_rolling_token(&profile),
        Command::Which { json, pid } => match pid {
            Some(pid) => which::run_pid(pid, json),
            None => which::run(json),
        },
        Command::List { all, disabled } => list::run(all || disabled),
        Command::Jobs { json } => jobs_cli::run(json),
        Command::Sessions { json, tokens, live } => sessions_cli::run_sessions(json, tokens, live),
        // One positional is the bare-word act under its own verb: the exact
        // function `Command::External`'s single-word arm calls, so the exits
        // and copy are identical.
        Command::Switch {
            name,
            profile,
            list,
            json,
        } => {
            if list {
                sessions_cli::run_switch_list(json)
            } else {
                match (name, profile) {
                    (Some(name), None) => cmd_switch(&name),
                    (Some(name), Some(profile)) => sessions_cli::run_switch(&name, &profile),
                    (None, _) => unreachable!("clap requires a name when --list is absent"),
                }
            }
        }
        Command::Resume {
            target,
            profile,
            with_fallback,
        } => {
            sessions_cli::run_resume_with(&target, profile.as_deref(), with_fallback).map(|code| {
                if code != 0 {
                    std::process::exit(code);
                }
            })
        }
        Command::Info { target } => sessions_cli::run_info(&target),
        Command::Daemon {
            standby,
            replace,
            status,
            listen,
            cert,
            key,
            // The default's explicit spelling: nothing to branch on.
            no_standby: _,
            dump_openapi,
            exec_handover,
        } => cmd_daemon(
            standby,
            replace,
            status,
            listen,
            daemon::api::tls::CertSource::from_flags(cert, key),
            dump_openapi,
            exec_handover,
        ),
        Command::Devices { json, cmd } => cmd_devices(json, cmd),
        Command::Status {
            json: _,
            all,
            disabled,
        } => daemon::status_oneshot(all || disabled),
        Command::Mcp => mcp::serve(),
        Command::McpAwaitJob => mcp::await_job(),
        Command::HookProfileChangedNote => hook_note::run(),
        Command::Statusline { command } => statusline::run(&command),
        Command::HookReadExempt => {
            cc_exempt::run_read_hook();
            Ok(())
        }
        Command::HookForegroundSpawn => {
            cc_exempt::run_foreground_spawn_hook();
            Ok(())
        }
        // The dispatch itself is one line and deliberately unpinned: a test
        // that ran it would run the real lifecycle leg. The name is pinned by
        // the parse pin in `tests/inline/cli.rs`, and the leg it points at is
        // pinned hermetically by the fake-`claude` tests.
        Command::SelfHeal => plugin_host::self_heal(),
        Command::Complete {
            codex,
            live_sessions,
            resumable,
        } => cmd_complete(codex, live_sessions, resumable),
        Command::ApiKey { profile } => cmd_api_key(&profile),
        Command::OauthToken { profile } => cmd_oauth_token(&profile),
        Command::Restore { session_id } => hook_resume::run_restore(&session_id),
        Command::Completions { target, shell } => cmd_completions(&target, shell.as_deref()),
        Command::Herdr { cmd } => cmd_herdr(cmd),
        Command::Rex { cmd } => match cmd {
            cli::RexCommand::Install { yes } => rex::install(yes),
            cli::RexCommand::Uninstall { yes } => rex::uninstall(yes),
        },
        Command::Proxy { cmd } => cmd_proxy(cmd),
        Command::Presets { cmd } => cmd_presets(cmd),
        Command::Run { .. } => cmd_run(),
        Command::External(words) => cmd_external(&words),
    }
}

#[expect(
    clippy::fn_params_excessive_bools,
    reason = "the daemon verbs arrive as the CLI's own flags; folding them into an enum is a CLI plumbing change"
)]
fn cmd_daemon(
    standby: bool,
    replace: bool,
    status: bool,
    listen: Option<std::net::SocketAddr>,
    certs: daemon::api::tls::CertSource,
    dump_openapi: bool,
    exec_handover: bool,
) -> Result<()> {
    // The capability answer first: it must arrive before any singleton claim —
    // the probe judges the binary, and the answer is all it needs. A
    // replacement that will serve the API reads its certificate as part of
    // the answer (the exact listener decision `serve` runs), so the probe can
    // never judge a different start than the exec runs. That read touches the
    // home (`~/.clauth/tls.json`) but writes nothing there: the first-use
    // default is the start's write, not the answer's.
    if exec_handover {
        let mut stdout = std::io::stdout().lock();
        return write_exec_handover_answer(&mut stdout, listen, &certs);
    }
    // The dump arm is first: it must return before any listener, certificate
    // read, singleton claim or home access, so CI can pin the spec without a
    // daemon.
    if dump_openapi {
        let mut stdout = std::io::stdout().lock();
        return write_openapi_document(&mut stdout);
    }
    if status {
        daemon::status_probe()
    } else if replace {
        daemon::serve(daemon::StartMode::Replace, listen, &certs)
    } else if standby {
        daemon::serve(daemon::StartMode::Standby, listen, &certs)
    } else {
        daemon::serve(daemon::StartMode::ExitIfRunning, listen, &certs)
    }
}

/// Write the restart-handover probe's answer: a replacement that will serve
/// the API (`--listen` given and the REST kill switch off) runs the exact
/// listener decision [`daemon::serve`] runs — the certificate read, nothing
/// bound — before it answers, so a certificate it cannot load never reads as
/// capable. Ok: the bare token, exit 0. Err: the cert-refused marker line
/// then the error as one line, and [`FailureReported`] (exit 1, no `Error:`
/// line on stderr). No `--listen`, or the kill switch on, loads no
/// certificate and answers the bare token. Split out from [`cmd_daemon`] so
/// both arms' bytes are unit-testable without capturing stdout; the marker,
/// the reason and a failing exit are also pinned end to end by
/// `tests/daemon_handover_probe.rs`.
fn write_exec_handover_answer<W: std::io::Write>(
    writer: &mut W,
    listen: Option<std::net::SocketAddr>,
    certs: &daemon::api::tls::CertSource,
) -> Result<()> {
    let Err(error) = daemon::listener_setup(listen, certs) else {
        return write_exec_handover_token(writer);
    };
    crate::out::write_chunk(
        writer,
        format_args!("{}\n{error:#}", daemon::EXEC_HANDOVER_CERT_REFUSED),
        false,
        "stdout",
    );
    Err(anyhow::Error::new(FailureReported))
}

/// Write the restart-handover capability token verbatim — the exact bytes
/// the daemon's re-exec probe compares against the spawn's stdout, with no
/// trailing newline or framing. Split out from [`write_exec_handover_answer`]
/// so the byte-for-byte contract is unit-testable without capturing stdout.
#[expect(
    clippy::unnecessary_wraps,
    reason = "the Result keeps this arm uniform with the cert-refused answer beside it, whose tests assert both through one shape"
)]
fn write_exec_handover_token<W: std::io::Write>(writer: &mut W) -> Result<()> {
    match crate::out::write_chunk(
        writer,
        format_args!("{}", daemon::EXEC_HANDOVER_TOKEN),
        false,
        "stdout",
    ) {
        crate::out::Wrote::Yes | crate::out::Wrote::ReaderGone => Ok(()),
    }
}

/// Write the OpenAPI document verbatim to `writer` — the exact bytes
/// `GET /api/v1/openapi.json` serves, with no trailing newline or framing.
/// Split out from [`cmd_daemon`] so the byte-for-byte contract is unit-testable
/// without capturing stdout.
fn write_openapi_document<W: std::io::Write>(writer: &mut W) -> Result<()> {
    let document = daemon::api::routes::openapi_document_bytes().map_err(anyhow::Error::msg)?;
    // The serializer always emits UTF-8; the check keeps the byte contract exact
    // instead of a lossy conversion that could drop a byte.
    let text = String::from_utf8(document).map_err(anyhow::Error::msg)?;
    match crate::out::write_chunk(writer, format_args!("{text}"), false, "stdout") {
        crate::out::Wrote::Yes => Ok(()),
        // A reader that left ends the dump at Ok, exit 0 at the real entry: the
        // pipeline reported what the reader returned, not this run failing.
        crate::out::Wrote::ReaderGone => Ok(()),
    }
}

/// `clauth devices`: bare lists; `pair`, `add` and `revoke` change the list.
fn cmd_devices(json: bool, cmd: Option<cli::DevicesCommand>) -> Result<()> {
    // `--json` is global on `devices` so `pair` takes it on either side of its
    // verb; the verbs it does not serve refuse it instead of silently ignoring
    // it, which a script asking for JSON would read as the bare token.
    let json_verb = match &cmd {
        Some(cli::DevicesCommand::Add { .. }) => Some("add"),
        Some(cli::DevicesCommand::Revoke { .. }) => Some("revoke"),
        Some(cli::DevicesCommand::AllowSessions { .. }) => Some("allow-sessions"),
        _ => None,
    };
    if json && let Some(verb) = json_verb {
        return Err(usage_error(format!(
            "`--json` applies to the listing and to `pair`, not to `devices {verb}`"
        )));
    }
    match cmd {
        None => daemon::api::devices::run_list(json),
        Some(cli::DevicesCommand::Pair {
            name,
            control,
            sessions,
            no_qr,
        }) => daemon::api::pairing::run_pair(
            &name,
            daemon::api::pairing::PairFlags {
                control,
                sessions,
                json,
                no_qr,
            },
        ),
        Some(cli::DevicesCommand::Add {
            name,
            control,
            sessions,
        }) => daemon::api::devices::run_add(&name, control, sessions),
        Some(cli::DevicesCommand::Revoke { name }) => daemon::api::devices::run_revoke(&name),
        Some(cli::DevicesCommand::AllowSessions { name }) => {
            daemon::api::devices::run_allow_sessions(&name)
        }
    }
}

fn cmd_complete(codex: bool, live_sessions: bool, resumable: bool) -> Result<()> {
    if codex {
        completions::print_codex_profile_names();
    } else if live_sessions {
        completions::print_switchable_session_ids();
    } else if resumable {
        completions::print_resume_targets();
    } else {
        completions::print_profile_names();
    }
    Ok(())
}

fn cmd_herdr(cmd: cli::HerdrCommand) -> Result<()> {
    match cmd {
        cli::HerdrCommand::Install {
            key,
            no_config,
            yes,
        } => {
            // The knob lives in profiles.toml (`AppState.herdr`), so the
            // row the plugin writes matches the TUI's setting. A missing
            // or unreadable file answers the default, never an error.
            let delegate_row_text = crate::profile::load_config()
                .map(|config| config.state.herdr.delegate_row_text)
                .unwrap_or_else(|_| crate::profile::HerdrSettings::default().delegate_row_text);
            herdr::install(key.as_deref(), no_config, yes, delegate_row_text)
        }
        cli::HerdrCommand::Uninstall { no_config, yes } => herdr::uninstall(no_config, yes),
        cli::HerdrCommand::Config { cmd } => match cmd {
            cli::HerdrConfigCommand::Get { key } => herdr::config_get(&key),
        },
    }
}

fn cmd_proxy(cmd: cli::ProxyCommand) -> Result<()> {
    match cmd {
        cli::ProxyCommand::List { json } => proxy_list::run(json),
        cli::ProxyCommand::Enable { service, port } => {
            let bind = proxy::enable(&service, port, std::env::var_os("PATH").as_deref())?;
            outln!("clauth: enabled proxy '{service}' on {bind}");
            Ok(())
        }
        cli::ProxyCommand::Disable { service } => {
            proxy::disable(&service)?;
            outln!("clauth: disabled proxy '{service}'; its port, admin token and state are kept");
            Ok(())
        }
        cli::ProxyCommand::Check {
            target,
            admin_token_file,
            key_file,
            destructive,
        } => proxy_check::run(
            &target,
            admin_token_file.as_deref(),
            key_file.as_deref(),
            destructive,
        ),
    }
}

fn cmd_run() -> Result<()> {
    anyhow::bail!(
        "`clauth run` isn't a command; for a headless delegate use \
         `clauth start <profile> -p \"<prompt>\"` (or the MCP `delegate` tool)"
    )
}

// ── `clauth presets rebind` ───────────────────────────────────────────────────

/// The "nothing to move" line; exits 0.
const REBIND_NOTHING: &str = "every account already uses the built-in preset models.";

/// The aligned account-row-old→new body, one line per row, no summary. Column
/// widths and cell padding are terminal cells, so a CJK account name keeps its
/// column.
fn rebind_list_body(selected: &[crate::presets::AccountOffers]) -> String {
    let acc_w = selected
        .iter()
        .map(|o| grapheme_cells(&o.account))
        .max()
        .unwrap_or(0);
    let row_w = selected
        .iter()
        .flat_map(|o| &o.rows)
        .map(|m| grapheme_cells(m.row))
        .max()
        .unwrap_or(0);
    let old_w = selected
        .iter()
        .flat_map(|o| &o.rows)
        .map(|m| grapheme_cells(m.old_display()))
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    for offer in selected {
        for m in &offer.rows {
            out.push_str(&format!(
                "{}  {}  {}  → {}\n",
                pad_cells(&offer.account, acc_w, false),
                pad_cells(m.row, row_w, false),
                pad_cells(m.old_display(), old_w, false),
                m.new_display(),
            ));
        }
    }
    out
}

/// The list mode's trailing hint; with names, it repeats them in the command.
fn rebind_summary_line(rows: usize, accounts: usize, names: &[String]) -> String {
    let suffix = if names.is_empty() {
        String::new()
    } else {
        format!(" {}", names.join(" "))
    };
    format!(
        "{}. run `clauth presets rebind{suffix} --yes` to apply.",
        crate::presets::rows_on_accounts(rows, accounts)
    )
}

/// The `--yes` success line.
fn rebind_applied_line(rows: usize, accounts: usize) -> String {
    format!(
        "moved {} onto the built-in preset models.",
        crate::presets::rows_on_accounts(rows, accounts)
    )
}

/// Resolve the named accounts against the roster and the offer list, in the
/// order given, de-duplicated. Every name is validated before any write: an
/// unknown name, a codex name, or one with nothing to move, bails by name.
fn select_offers(
    config: &AppConfig,
    offers: Vec<crate::presets::AccountOffers>,
    names: &[String],
) -> Result<Vec<crate::presets::AccountOffers>> {
    if names.is_empty() {
        return Ok(offers);
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in names {
        let canonical = match config.canonical_name(raw) {
            Some(canonical) => canonical,
            None => {
                if let Some(codex) = codex_profiles::CodexState::load()?.canonical_name(raw) {
                    anyhow::bail!("'{codex}' is a codex profile; presets rebind is claude-only");
                }
                anyhow::bail!("no account named '{raw}'");
            }
        };
        if !seen.insert(canonical.clone()) {
            continue;
        }
        let offer = offers
            .iter()
            .find(|o| o.account == canonical)
            .ok_or_else(|| anyhow::anyhow!("'{canonical}' has no model rows to move"))?
            .clone();
        out.push(offer);
    }
    Ok(out)
}

/// A `--yes` run with at least one failed account: the ruled moved line for the
/// rows that wrote (empty when none), plus one failure per failed account in
/// listed order (roster order on a bare run, argument order with names).
/// [`cmd_presets`] prints the moved line to stdout, each failure
/// to stderr, then exits 1.
#[derive(Debug)]
struct RebindPartial {
    moved: String,
    failures: Vec<String>,
}

impl std::fmt::Display for RebindPartial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.failures.join("\n"))
    }
}

impl std::error::Error for RebindPartial {}

/// The command already printed its failure (on stderr, or on stdout where
/// stdout is the answer, as the restart-handover probe's is);
/// [`exit_code`] maps this to exit 1 with no `Error:` line, the way
/// [`HelpRendered`] maps to 2 after help already printed.
#[derive(Debug)]
pub(crate) struct FailureReported;

impl std::fmt::Display for FailureReported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("failure already reported")
    }
}

impl std::error::Error for FailureReported {}

/// The whole output of one `presets rebind` run, after any `--yes` writes have
/// landed: the exact stdout bytes as a `String`. Split out so a test drives the
/// real command under a `HomeSandbox` and pins the bytes without capturing the
/// process. Name validation happens before any write, so an error leaves the
/// configs untouched. A `--yes` failure returns the ruled moved line plus one
/// failure line per failed account inside a [`RebindPartial`]: the loop keeps
/// going past a failed account, and rows saved before a live-settings failure
/// still count as moved. A run that moved nothing prints the quiet line.
fn run_presets_rebind(config: &mut AppConfig, accounts: &[String], yes: bool) -> Result<String> {
    let offers = crate::presets::rebind_offers(config);
    let selected = select_offers(config, offers, accounts)?;
    if selected.is_empty() {
        return Ok(format!("{REBIND_NOTHING}\n"));
    }
    if yes {
        let mut rows = 0usize;
        let mut moved_accounts = 0usize;
        let mut failures: Vec<String> = Vec::new();
        for offer in &selected {
            let name = ProfileName::from(offer.account.clone());
            match crate::actions::apply_rebind_account(config, &name, &offer.rows) {
                Ok(applied) => {
                    rows += applied;
                    if applied > 0 {
                        moved_accounts += 1;
                    }
                }
                Err(error) => {
                    let (applied, error) =
                        match error.downcast::<crate::actions::RebindSavedBeforeFailure>() {
                            Ok(saved) => (saved.applied, saved.error),
                            Err(error) => (0, error),
                        };
                    rows += applied;
                    if applied > 0 {
                        moved_accounts += 1;
                    }
                    failures.push(format!("re-bind failed for '{}': {error:#}", offer.account));
                }
            }
        }
        if !failures.is_empty() {
            let moved = if rows > 0 {
                format!("{}\n", rebind_applied_line(rows, moved_accounts))
            } else {
                String::new()
            };
            return Err(anyhow::Error::new(RebindPartial { moved, failures }));
        }
        if rows == 0 {
            return Ok(format!("{REBIND_NOTHING}\n"));
        }
        Ok(format!("{}\n", rebind_applied_line(rows, moved_accounts)))
    } else {
        let rows = selected.iter().map(|o| o.rows.len()).sum::<usize>();
        // Names appear in the hint only when the user named accounts;
        // the bare invocation names none.
        let hint_names: Vec<String> = if accounts.is_empty() {
            Vec::new()
        } else {
            selected.iter().map(|o| o.account.clone()).collect()
        };
        Ok(format!(
            "{}{}\n",
            rebind_list_body(&selected),
            rebind_summary_line(rows, selected.len(), &hint_names)
        ))
    }
}

fn cmd_presets(cmd: cli::PresetsCommand) -> Result<()> {
    match cmd {
        cli::PresetsCommand::Rebind(args) => {
            let mut config = load_config()?;
            match run_presets_rebind(&mut config, &args.accounts, args.yes) {
                Ok(stdout) => {
                    out!("{stdout}");
                    Ok(())
                }
                Err(e) => match e.downcast::<RebindPartial>() {
                    Ok(partial) => {
                        if !partial.moved.is_empty() {
                            out!("{}", partial.moved);
                        }
                        for line in &partial.failures {
                            errln!("{line}");
                        }
                        Err(anyhow::Error::new(FailureReported))
                    }
                    Err(e) => Err(e),
                },
            }
        }
    }
}

// A bare word is a profile name. More than one word is nothing clauth
// knows: a usage error rather than the old help-and-exit-0, so a typo
// is distinguishable from success to a calling script.
fn cmd_external(words: &[String]) -> Result<()> {
    match words {
        [name] => cmd_switch(name),
        _ => Err(usage_error(format!(
            "unrecognized command '{}'; run `clauth --help` for the command list",
            words.join(" ")
        ))),
    }
}

/// `clauth completions <bash|zsh|fish>` prints a script; `clauth completions
/// install [shell]` writes it and wires it into the user's shell rc. Both live
/// under one subcommand with two positionals, so the second value is only
/// meaningful after `install`.
fn cmd_completions(target: &str, shell: Option<&str>) -> Result<()> {
    if target == "install" {
        return completions::install(shell);
    }
    if let Some(extra) = shell {
        return Err(usage_error(format!(
            "unexpected argument '{extra}'; `clauth completions {target}` takes no second value"
        )));
    }
    completions::print_script(target)
}

fn cmd_start(
    target: &cli::StartTarget,
    rest: &[String],
    isolation: Isolation,
    follows_chain: bool,
    explain_only: bool,
) -> Result<()> {
    platform::init();
    runtime::gc_stale_runtimes();
    let config = load_config()?;

    let (name, rows, pick, demand) = match target {
        cli::StartTarget::Named(raw) => {
            let Some(canonical) = config.canonical_name(raw) else {
                // Not a claude name — a codex profile starts an interactive `codex`
                // in its own clauth-built home. The claude-only flags refuse by name
                // rather than silently not doing what they promise.
                if let Some(canonical) = codex_profiles::CodexState::load()?.canonical_name(raw) {
                    if follows_chain {
                        return Err(crate::start::StartRefusal::CodexWithFallback.into());
                    }
                    // Before `--explain` too, for the reason the claude arm runs
                    // `admit` there: an explained start names what a real one
                    // would do, never a target it would then refuse.
                    codex_auth::refuse_if_quarantined(&canonical)?;
                    if explain_only {
                        outln!("{}", format::start_pick_line(&canonical, &[]));
                        return Ok(());
                    }
                    return start::run_codex(&config, &canonical, rest, isolation);
                }
                return Err(unknown_profile_error(&config, raw));
            };
            (ProfileName::from(canonical), Vec::new(), None, Vec::new())
        }
        cli::StartTarget::Auto => fallback::start_pick(
            &config,
            isolation,
            rest,
            start::process_model_env(),
            follows_chain,
            std::env::current_dir().ok().as_deref(),
        )?,
    };

    if explain_only {
        // Run the same refusals a real launch runs, so `--explain` answers what
        // a start would do rather than naming a target it would then reject.
        start::admit(&config, &name, isolation, follows_chain, rest)?;
        outln!("{}", format::start_pick_line(name.as_str(), &demand));
        if !rows.is_empty() {
            outln!("{}", format::render_start_walk(&rows, pick));
        }
        return Ok(());
    }

    let announce = match target {
        cli::StartTarget::Auto => Some(format::start_launch_line(name.as_str(), &demand)),
        cli::StartTarget::Named(_) => None,
    };

    start::run(
        &config,
        &name,
        rest,
        isolation,
        None,
        follows_chain,
        announce.as_deref(),
    )
}

/// Where `clauth login <name>` lands. An EXISTING profile (matched
/// case-insensitively, carrying its stored canonical spelling) is
/// re-authenticated in place through the issue-#7 overwrite path; any other
/// name creates a fresh profile. Pure, so the routing is unit-testable without
/// `cmd_login`, which opens a real browser.
#[derive(Debug, PartialEq)]
enum LoginRoute {
    /// No profile has this name — mint tokens into a brand-new profile.
    New(String),
    /// A profile already exists under this (canonical) name — mint fresh
    /// tokens and overwrite its credential set in place, keeping its chain
    /// slot, env, and model settings.
    Reauth(String),
}

fn login_route(config: &AppConfig, raw: &str) -> LoginRoute {
    match config.canonical_name(raw.trim()) {
        // Route to the stored canonical spelling, not the typed case variant,
        // so `clauth login ACME` for stored `acme` refreshes the same profile
        // instead of bailing on the case-insensitive collision check.
        Some(existing) => LoginRoute::Reauth(existing),
        // Store the TRIMMED name. Every later lookup (`canonical_name`,
        // `resolve_or_bail`, `switch`) matches without trimming, so a padded
        // `"  new  "` would be unreachable afterwards and a later `login "new"`
        // wouldn't detect the collision, silently making a near-duplicate.
        None => LoginRoute::New(raw.trim().to_string()),
    }
}

/// Parse a reauth-overwrite confirmation with a default-NO policy — the op
/// replaces a profile's stored credentials, so silence must not proceed. Only
/// `y`/`yes` (case-insensitive) confirms.
fn reauth_confirmed(input: &str) -> bool {
    let a = input.trim();
    a.eq_ignore_ascii_case("y") || a.eq_ignore_ascii_case("yes")
}

/// Prompt `[y/N]` before a reauth overwrites a profile's stored credentials.
/// Non-TTY stdin proceeds (a piped script can't be prompted), matching the
/// OAuth reauth contract.
fn confirm_reauth(prompt: &str) -> Result<bool> {
    use std::io::IsTerminal as _;
    // A test run from a shell has a terminal, and nobody at it.
    if cfg!(test) || !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Ok(true);
    }
    out!("{prompt}");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(reauth_confirmed(&answer))
}

/// The whole `[y/N]` line [`confirm_reauth`] prints. What the overwrite keeps or
/// strikes is read through the predicate the overwrite itself calls
/// ([`claude::has_own_inference_endpoint`]), and "has a login" through
/// `usage_poll_pair`, so the clause and the poller agree on it. The sidecar
/// fact is a disk read, so this fn makes it itself; every
/// managed fact comes off `profile`. `is_api` tailors the copy (endpoint + key
/// vs tokens).
///
/// The setup-token-only shape (#110) is the one the Fallback card sends people
/// here with, and it stores no OAuth pair at all, so "replaces its stored
/// credentials" would name nothing that exists and contradict the wiki, which
/// calls this login an add beside the long-lived token. "Long-lived" and not
/// "setup" in the copy: [`claude::has_session_token`] is true for a rolling
/// sidecar too, which is no `claude setup-token` mint, and the NOTE after the
/// login already uses that umbrella.
///
/// Storing no login is not enough for "adds", because the login can still
/// STRIKE something. `actions::overwrite_captured_profile` keeps a profile's
/// endpoint and key only as a pair and only behind
/// [`claude::has_own_inference_endpoint`], which refuses an endpoint with
/// nothing to authenticate it — so on an endpoint SHELL (a `base_url` with
/// neither key nor pair, what logging an api account out leaves behind) an
/// OAuth reauth writes `base_url = None`. Such a profile stores no login, so
/// "adds" would announce an add while the login deletes the account's routing.
/// `drops_endpoint_fields` is that fact, and it is read from the MANAGED fields
/// alone: the overwrite writes those two and never touches the profile's
/// `[env]`, so an endpoint carried by `ANTHROPIC_BASE_URL` survives and is
/// correctly not named here.
///
/// The survivor clause names only what the preserve arm keeps: it is the
/// prompt's one affirmative promise, so a profile with nothing to preserve is
/// not told something survives. An api-mode login writes the endpoint and the
/// key outright, so it always replaces them.
///
/// The session-token sentence splits on `rolling_token`, and the two answers
/// are opposites. A plain `claude setup-token` mint is untouched: the relink
/// keeps resolving [`claude::install_source_path`] to `session-token.json`
/// while [`claude::has_session_token`] holds, so the fresh pair reaches usage
/// polling and nothing else. CLA-ROLL: with `rolling_token` armed, every
/// rotation re-stamps that sidecar FROM the stored pair (`oauth`'s
/// `stamp_sidecar`, which reads the flag off disk and skips only a mis-fill),
/// so the halves swap roles — the login being confirmed here is what the
/// sessions end up on at the next rotation, and it is another account's
/// whenever that is what was logged in as. Nothing on the profile ties the mint
/// to an account, so clauth cannot check that for the operator; the sentence
/// says it instead. [`login_note`] splits on the same facts, so the prompt
/// before the login and the NOTE after it cannot say different things.
fn reauth_prompt(target: &ProfileName, profile: Option<&Profile>, is_api: bool) -> String {
    let keeps_session_token = !is_api && claude::has_session_token(target);
    let rolling = profile.is_some_and(|p| p.rolling_token);
    let action = if is_api {
        "replaces its endpoint + API key".to_string()
    } else {
        let keeps_endpoint = profile.is_some_and(claude::has_own_inference_endpoint);
        let stores_a_login = profile.is_some_and(|p| crate::usage::usage_poll_pair(p).is_some());
        let drops_endpoint_fields =
            !keeps_endpoint && profile.is_some_and(|p| p.base_url.is_some() || p.api_key.is_some());
        if !stores_a_login && !drops_endpoint_fields {
            match (keeps_session_token, keeps_endpoint) {
                (true, true) => {
                    "adds an OAuth login beside its long-lived token, keeping its endpoint and \
                     api key"
                }
                (true, false) => "adds an OAuth login beside its long-lived token",
                (false, true) => "adds an OAuth login, keeping its endpoint and api key",
                (false, false) => "adds an OAuth login",
            }
            .to_string()
        } else if keeps_endpoint {
            "replaces its stored subscription login, keeping its endpoint and api key".to_string()
        } else {
            "replaces its stored credentials".to_string()
        }
    };
    let note = match (keeps_session_token, rolling) {
        (false, _) => "",
        (true, false) => {
            " Sessions keep running on its long-lived token. This login only feeds usage polling."
        }
        (true, true) => {
            " Its rolling token re-stamps from the stored login, so its sessions move onto this \
             login at the next rotation, even if it is another account."
        }
    };
    format!(
        "clauth: profile '{target}' already exists. Re-authenticating {action}.{note} Continue? [y/N] "
    )
}

/// The NOTE `cmd_login` prints after a login onto a profile that keeps a
/// long-lived sidecar: the same split [`reauth_prompt`] makes, said once more
/// where the operator can act on it. Silence here reads as "the re-login took",
/// which is what sends an operator round the loop of re-authenticating an
/// account that keeps running on its year-old mint.
///
/// `None` when the login is an api one (it touches no sidecar) or the profile
/// holds no sidecar. On a rolling profile the re-login is not inert: it is what
/// the sessions move onto at the next rotation, so "only feeds usage polling"
/// would be the wrong half of the truth at the moment the rotation proves it.
/// Pass the profile as it stands after the overwrite: `rolling_token` is left
/// untouched there, so the NOTE describes the same login the prompt did.
fn login_note(target: &ProfileName, profile: Option<&Profile>, is_api: bool) -> Option<String> {
    if is_api || !claude::has_session_token(target) {
        return None;
    }
    let rolling = profile.is_some_and(|p| p.rolling_token);
    Some(if rolling {
        format!(
            "clauth: NOTE '{target}' holds a rolling token, and that is what switches install. \
             It re-stamps from the stored login, so its sessions move onto this login at the \
             next rotation, even if it is another account. Drop it with:  clauth static-token \
             {target} --clear"
        )
    } else {
        format!(
            "clauth: NOTE '{target}' still holds a long-lived token, and that is what switches \
             install. This login only feeds usage polling. Drop it with:  clauth static-token \
             {target} --clear"
        )
    })
}

/// Collect the base_url + api_key pair for API-key mode. Each value comes from
/// its `--flag` when given; otherwise a prompt: base_url on a normal echo'ing
/// line, api_key echo-off (it's a secret). `interactive` is the caller's
/// decision (its stdin is a terminal), never re-read here: the arms key on the
/// parameter alone, so the routing is pin-able under any runner. A
/// non-interactive call that still owes a value bails — a script must pass
/// both flags explicitly.
fn collect_api_endpoint(
    base_url: Option<&str>,
    api_key: Option<&str>,
    interactive: bool,
) -> Result<(Option<String>, Option<String>)> {
    let base_url = match base_url {
        // A flag value gets the same trim + empty-reject as the prompt, so
        // `--base-url ""` or a space-padded value can't slip through unvalidated.
        Some(u) => {
            let u = u.trim();
            if u.is_empty() {
                anyhow::bail!("base url is required for an API account");
            }
            Some(u.to_string())
        }
        None => {
            if !interactive {
                anyhow::bail!("non-interactive stdin: pass --base-url (and --api-key) explicitly");
            }
            out!("Base URL: ");
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            let trimmed = line.trim().to_string();
            if trimmed.is_empty() {
                anyhow::bail!("base url is required for an API account");
            }
            Some(trimmed)
        }
    };

    let api_key = match api_key {
        Some(k) => {
            let k = k.trim();
            if k.is_empty() {
                anyhow::bail!("api key is required for an API account");
            }
            claude::validate_api_key(k)?;
            errln!(
                "clauth: warning: --api-key is visible in shell history and process listings; prefer the prompt"
            );
            Some(k.to_string())
        }
        None => {
            if !interactive {
                anyhow::bail!("non-interactive stdin: pass --api-key explicitly");
            }
            let k = rpassword::prompt_password("API key: ")
                .map_err(|e| anyhow::anyhow!("failed to read API key: {e}"))?;
            let k = k.trim().to_string();
            if k.is_empty() {
                anyhow::bail!("api key is required for an API account");
            }
            claude::validate_api_key(&k)?;
            Some(k)
        }
    };

    Ok((base_url, api_key))
}

/// The base_url for an api-mode reauth, decided before any prompt so the
/// TTY-vs-headless routing is unit-pinned without touching stdin: the flag
/// wins as typed (an empty one passes through — `collect_api_endpoint` rejects
/// it), a TTY with no flag keeps the prompt (`None`), a non-TTY reuses the
/// stored endpoint (owner ruling), and a non-TTY with nothing stored bails
/// through `collect_api_endpoint`'s non-interactive refusal.
fn resolve_reauth_base_url(
    flag: Option<&str>,
    stored: Option<&crate::profile::Profile>,
    tty: bool,
) -> Option<String> {
    match (flag, tty) {
        (Some(flag), _) => Some(flag.to_string()),
        (None, true) => None,
        (None, false) => stored.and_then(|p| p.base_url.clone()),
    }
}

/// The is_api reauth arm in one call: resolve the endpoint
/// ([`resolve_reauth_base_url`]), run the same validate/trim
/// [`collect_api_endpoint`] every api capture takes (called, never re-spelled),
/// then build the snapshot: the endpoint and key alone. Its anchor action is
/// `Unchanged`, which `overwrite_captured_profile` reads as "keep the stored
/// OAuth chain" (the one `rolling-token` and usage polling roll from), read
/// from the store as the write lands, and as "leave the anchor
/// untouched": an api-key login proves no Anthropic identity of its own. The
/// composition lives here so the arm itself holds no wiring a bad edit could
/// silently miscompose. Interactivity is this helper's own `tty` param, passed
/// through to `collect_api_endpoint`, so the pins drive the `interactive =
/// false` arms under ANY runner stdin. The `interactive = true` arms (prompt,
/// read stdin) are pinned at the router level only
/// ([`resolve_reauth_base_url`]) — driving them here would hang the suite.
fn collect_api_reauth_snapshot(
    flag: Option<&str>,
    key_flag: Option<&str>,
    stored: Option<&crate::profile::Profile>,
    tty: bool,
) -> Result<actions::CaptureSnapshot> {
    let base_url = resolve_reauth_base_url(flag, stored, tty);
    let (base_url, api_key) = collect_api_endpoint(base_url.as_deref(), key_flag, tty)?;
    Ok(actions::CaptureSnapshot {
        credentials: None,
        base_url,
        api_key,
        anchor: actions::AnchorAction::Unchanged,
        plan: None,
    })
}

/// The reauth confirm, asked of the account the login claimed. An api re-key
/// over a stored login that cannot be read refuses before the `[y/N]`: asking
/// consent for a write the landing refuses anyway (`overwrite_captured_profile`
/// keeps the stored chain and cannot keep one it cannot read) is a broken
/// order.
fn confirm_claimed_reauth(target: &ProfileName, claimed: &Profile, is_api: bool) -> Result<bool> {
    if is_api && let Some(refusal) = crate::profile::unreadable_store_refusal(claimed) {
        anyhow::bail!("{refusal}");
    }
    confirm_reauth(&reauth_prompt(target, Some(claimed), is_api))
}

/// One line of pasted `code#state` from a non-TTY stdin, for a driver that
/// read the link off stdout and feeds the code back to the SAME process (the
/// code is bound to this process's PKCE verifier). Reads through a `take` so
/// at most `MANUAL_CODE_MAX + 3` bytes are ever buffered (the cap, a CRLF,
/// and one byte to tell "exactly the cap" from "over it"): a longer line with
/// no newline is refused before it is held, not after. The cap is judged on
/// the line minus its terminator, so a code of exactly the cap still passes.
/// A line ended by EOF is as good as one ended by `\n` (the driver may close
/// stdin after writing). An EOF or a blank line is `Ok(None)`: nobody is there
/// to answer, so the browser door keeps waiting.
fn read_manual_code_from(reader: impl std::io::BufRead) -> Result<Option<String>> {
    use std::io::BufRead as _;
    let cap = oauth_login::MANUAL_CODE_MAX;
    let mut line = String::new();
    reader.take(cap as u64 + 3).read_line(&mut line)?;
    if line.trim_end_matches(['\r', '\n']).len() > cap {
        anyhow::bail!("{}", oauth_login::ManualCodeError::TooLong.message());
    }
    if line.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(line))
}

/// One keystroke of the paste prompt's raw-mode loop, decided without a
/// terminal: the loop calls this, the tests drive it. A `Char` appends unless
/// the buffer is already at the cap (the overflow is dropped, never echoed);
/// `Backspace` pops; `Enter` submits; `Esc` or ctrl-`c` cancels. Only a
/// `Press` counts — Windows delivers release events too.
enum PasteKey {
    Continue,
    Submit,
    Cancel,
}

fn feed_paste_key(buffer: &mut String, key: ratatui::crossterm::event::KeyEvent) -> PasteKey {
    use ratatui::crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
    if key.kind != KeyEventKind::Press {
        return PasteKey::Continue;
    }
    match key.code {
        KeyCode::Enter => PasteKey::Submit,
        KeyCode::Esc => PasteKey::Cancel,
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => PasteKey::Cancel,
        KeyCode::Char(c) => {
            if buffer.len() < oauth_login::MANUAL_CODE_MAX {
                buffer.push(c);
            }
            PasteKey::Continue
        }
        KeyCode::Backspace => {
            buffer.pop();
            PasteKey::Continue
        }
        _ => PasteKey::Continue,
    }
}

/// Re-enters cooked mode on every exit from the paste loop, an early `?` included.
struct RawModeGuard;

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let _ = ratatui::crossterm::terminal::disable_raw_mode();
    }
}

/// Why the paste loop stopped: a submit, a cancel, or the worker no longer
/// needing a code (the other door landed first, or it gave up with none).
enum TtyExit {
    Submit,
    Cancel,
    WorkerDone,
}

/// Between keystrokes the paste loop asks the progress channel whether the
/// worker still wants a code. A landed door (`ExchangingCode`, whichever door)
/// ends the prompt; so does a worker that returned with none (`Disconnected`:
/// the login timeout, a declined or state-mismatched callback, an accept
/// error), or the prompt would outlive the login and hide its error behind
/// `login canceled`. `outcome_rx` then says which it was.
fn worker_done(
    progress: std::result::Result<oauth_login::LoginProgress, std::sync::mpsc::TryRecvError>,
) -> bool {
    use std::sync::mpsc::TryRecvError;
    match progress {
        Ok(oauth_login::LoginProgress::ExchangingCode(_)) | Err(TryRecvError::Disconnected) => true,
        Ok(oauth_login::LoginProgress::Verifying) | Err(TryRecvError::Empty) => false,
    }
}

/// Feed the paste door from a TTY: echo-off, no line buffering, and a 100 ms
/// poll so the worker can end the wait ([`worker_done`]). A bad paste prints
/// the canned refusal and re-prompts against the same login; a submit sends
/// the code; a cancel bails.
fn feed_paste_tty(
    links: &oauth_login::LoginLinks,
    paste_tx: &std::sync::mpsc::Sender<oauth_login::ManualCode>,
    progress_rx: &std::sync::mpsc::Receiver<oauth_login::LoginProgress>,
) -> Result<()> {
    use ratatui::crossterm::event::{Event, poll, read};
    use ratatui::crossterm::terminal::enable_raw_mode;
    use std::time::Duration;

    let mut buffer = String::new();
    loop {
        out!("Paste code here if prompted: ");
        let exit = {
            let _guard = RawModeGuard;
            enable_raw_mode().map_err(|e| anyhow::anyhow!("failed to read the code: {e}"))?;
            loop {
                if poll(Duration::from_millis(100))
                    .map_err(|e| anyhow::anyhow!("failed to read the code: {e}"))?
                    && let Event::Key(key) =
                        read().map_err(|e| anyhow::anyhow!("failed to read the code: {e}"))?
                {
                    match feed_paste_key(&mut buffer, key) {
                        PasteKey::Submit => break TtyExit::Submit,
                        PasteKey::Cancel => break TtyExit::Cancel,
                        PasteKey::Continue => {}
                    }
                }
                if worker_done(progress_rx.try_recv()) {
                    break TtyExit::WorkerDone;
                }
            }
        };
        // Raw mode does not translate `\n`; print nothing else while it is on.
        outln!("");
        match exit {
            TtyExit::Submit => match links.parse(&buffer) {
                Ok(code) => {
                    // A late paste is never read (`run` already picked its
                    // door), so the send's result is discarded; the outcome
                    // channel carries the result.
                    let _ = paste_tx.send(code);
                    return Ok(());
                }
                Err(e) => {
                    errln!("clauth: {}. Try again.", e.message());
                    buffer.clear();
                }
            },
            TtyExit::Cancel => anyhow::bail!("login canceled"),
            TtyExit::WorkerDone => return Ok(()),
        }
    }
}

/// Feed the paste door from a piped stdin: no prompt, no raw mode, one line.
/// The reader owns the paste sender, so EOF, a blank line, or a bad paste
/// closes only the paste door and the browser door keeps waiting.
fn feed_paste_piped(
    links: oauth_login::LoginLinks,
    paste_tx: std::sync::mpsc::Sender<oauth_login::ManualCode>,
) {
    let _ = std::thread::spawn(
        move || match read_manual_code_from(std::io::stdin().lock()) {
            Ok(Some(line)) => match links.parse(&line) {
                Ok(code) => {
                    let _ = paste_tx.send(code);
                }
                Err(e) => errln!("clauth: {}", e.message()),
            },
            Ok(None) => {}
            Err(e) => errln!("clauth: {e}"),
        },
    );
}

/// The one "browser didn't open" line every CLI login prints under its
/// preamble, so the OAuth login and the Alibaba console capture cannot drift
/// into two spellings of it again.
fn print_browser_fallback(url: &str) {
    outln!("{}", browser_fallback(url));
}

/// [`print_browser_fallback`]'s lines, for a login that prints them itself.
fn browser_fallback(url: &str) -> String {
    format!("\nBrowser didn't open? Use the url below to sign in\n{url}\n")
}

/// Run an OAuth login (preamble, the links, minted tokens, login summary,
/// identity-anchor seed) and wrap it in a capture snapshot. One flow, two
/// doors: the browser opens as today, the hosted link is printed under the
/// fallback line, and a pasted `code#state` competes with the loopback
/// callback — whichever lands first wins. Shared by `cmd_login`'s new and
/// reauth OAuth arms so the two stay in lockstep.
fn run_oauth(reauth: bool, target: &str) -> Result<actions::CaptureSnapshot> {
    use std::io::IsTerminal as _;

    // A test past every settle stops here: no browser opens under a test.
    if cfg!(test) {
        anyhow::bail!("the browser would open for '{target}'");
    }
    // CLI stderr: name the HTTP status too. This lands on the `errln!`
    // backstop below, a terminal with no companion log open, and a fresh login
    // failing on a 400 is the case that ruling exists for.
    let cli_err = |e: oauth_login::LoginError| anyhow::anyhow!("{}", e.cli_message());
    if reauth {
        outln!("clauth: re-authenticating existing profile '{target}', opening a browser...");
    } else {
        outln!("clauth: opening a browser to log in to a new account for '{target}'...");
    }
    let pending = oauth_login::begin_login().map_err(cli_err)?;
    let links = pending.links().clone();
    print_browser_fallback(&links.hosted_url);
    let _ = crate::platform::open_url(&links.browser_url);

    let (paste_tx, paste_rx) = std::sync::mpsc::channel::<oauth_login::ManualCode>();
    let (outcome_tx, outcome_rx) =
        std::sync::mpsc::channel::<Result<oauth_login::LoginOutcome, oauth_login::LoginError>>();
    let (progress_tx, progress_rx) = std::sync::mpsc::channel::<oauth_login::LoginProgress>();

    // The listener and the exchange run off the main thread; the paste loop
    // below owns the main thread and only learns a door landed via `progress`.
    std::thread::spawn(move || {
        let progress = move |p| {
            let _ = progress_tx.send(p);
        };
        let _ = outcome_tx.send(pending.run(paste_rx, progress));
    });

    if std::io::stdin().is_terminal() {
        feed_paste_tty(&links, &paste_tx, &progress_rx)?;
    } else {
        feed_paste_piped(links, paste_tx);
    }

    let outcome = outcome_rx
        .recv()
        .map_err(|_| anyhow::anyhow!("the login worker ended without a result"))?
        .map_err(cli_err)?;
    outln!(
        "clauth: login complete.\n{}",
        oauth_login::login_summary(&outcome.credentials, outcome.plan.as_ref())
    );
    // The uuid the login's own verification probe saw rides the snapshot to
    // whichever action commits it, which is what anchors the profile — so
    // `oauth::try_adopt_live_rotation` can prove a diverged live login is the
    // SAME account even after the stored token dies. Seeding it here instead
    // would anchor an account whose commit may still fail. The probe body's
    // plan rides the same snapshot for the commit's `usage_cache.json` seed.
    Ok(actions::capture_snapshot_from_outcome(outcome))
}

/// macOS, CLI: settle the bare Keychain item for the command's write and
/// resolve the outcome through [`actions::bare_item_placement_for_cli`];
/// hold the placement until the write is done. `writer` is the write's
/// settle writer: [`claude::sign_out_settle_writer`]'s or
/// [`claude::leave_settle_writer`]'s verdict where the write's mirror arm
/// decides between installing, signing the item out and leaving it (the
/// reauth and clear routes), a fixed writer where the write always signs out
/// (`clauth delete`) or installs (`clauth static-token`, a first account's
/// browser login); `None` where the command writes no live slot, or the
/// write's mirror arm leaves the item alone: there is nothing to settle.
/// `answer` is what the caller was told about an unsaved live login (only
/// `clauth delete` has one): a discard covering a readable item holding that
/// same login lets the write go on with no item question.
#[cfg(target_os = "macos")]
fn settle_bare_item_for_cli(
    config: &mut AppConfig,
    writer: Option<claude::BareItemWriter>,
    answer: actions::UnsavedLoginAnswer,
) -> Result<Option<claude::BareItemPlacement>> {
    let Some(writer) = writer else {
        return Ok(None);
    };
    let settle =
        claude::settle_bare_keychain_item(writer).map_err(actions::report_failed_cli_settle)?;
    actions::bare_item_placement_for_cli(config, writer, settle, answer).map(Some)
}

#[cfg(test)]
thread_local! {
    /// Test seam: the snapshot [`cmd_login`]'s browser door answers with,
    /// standing in for the OAuth flow ([`run_oauth`]) a test cannot reach: the
    /// loopback listener and the browser open are network doors with no
    /// in-suite seam. Thread-local so a concurrent test's answer never reaches
    /// this thread's command; cleared by the RAII guard below.
    static LOGIN_BROWSER_ANSWER: std::cell::RefCell<Option<actions::CaptureSnapshot>> =
        const { std::cell::RefCell::new(None) };
}

/// Test-only RAII over [`LOGIN_BROWSER_ANSWER`], cleared on drop. Tied to the
/// `HomeSandbox` so it cannot outlive the test's home, and `!Send` because the
/// slot is this thread's — [`ClearConfirmAnswer`]'s shape.
#[cfg(test)]
pub(crate) struct LoginBrowserAnswer<'a>(
    std::marker::PhantomData<(&'a crate::testutil::HomeSandbox, *const ())>,
);

#[cfg(test)]
impl<'a> LoginBrowserAnswer<'a> {
    pub(crate) fn set(
        _home: &'a crate::testutil::HomeSandbox,
        snapshot: actions::CaptureSnapshot,
    ) -> Self {
        LOGIN_BROWSER_ANSWER.with(|slot| *slot.borrow_mut() = Some(snapshot));
        Self(std::marker::PhantomData)
    }
}

#[cfg(test)]
impl Drop for LoginBrowserAnswer<'_> {
    fn drop(&mut self) {
        LOGIN_BROWSER_ANSWER.with(|slot| *slot.borrow_mut() = None);
    }
}

/// The OAuth login flow's snapshot ([`run_oauth`]): in a test build the answer
/// `LoginBrowserAnswer` staged, so the note wiring a failed lookup adds is
/// reachable without the browser door.
fn browser_login_snapshot(reauth: bool, target: &str) -> Result<actions::CaptureSnapshot> {
    #[cfg(test)]
    if let Some(snapshot) = LOGIN_BROWSER_ANSWER.with(|slot| slot.borrow().clone()) {
        return Ok(snapshot);
    }
    run_oauth(reauth, target)
}

/// `clauth login <name> [--base-url <url>] [--api-key <key>] [--model <id>]` —
/// add a new account or re-authenticate an existing one in place (#7). The auth
/// method is flag-selected: bare (no `--base-url`/`--api-key`) runs the browser
/// OAuth flow (`oauth_login`) and writes the minted tokens straight into the
/// profile's `.credentials.json`, identically on every platform; passing either
/// endpoint flag switches to API-key mode and captures a base_url + api_key pair
/// instead, prompting (echo-off for the key) for whatever a flag omitted. On a
/// reauth, a non-TTY stdin cannot answer the endpoint prompt, so `--api-key`
/// without `--base-url` reuses the stored endpoint; a TTY keeps the prompt.
///
/// A NEW name captures into a fresh profile; an EXISTING name routes through
/// [`actions::overwrite_captured_profile`] — the fresh credential set (tokens OR
/// endpoint + key) replaces the old in place (chain slot, env, and model
/// settings survive; stale per-account fetch caches are dropped; when it is the
/// ACTIVE profile the live link is re-run so a running `claude` picks the new
/// login up). A reauth that crosses types (OAuth ↔ API) is allowed, with two
/// preserves: a browser reauth onto a profile with a stored endpoint and
/// working inference auth keeps the endpoint + key the snapshot omits, whether
/// or not clauth recognises the provider (see
/// [`actions::overwrite_captured_profile`]), and an api-mode reauth keeps the
/// stored OAuth chain (the credential usage polling and `rolling-token` roll
/// from): [`actions::overwrite_captured_profile`] re-reads it from the store as
/// the write lands. Neither path switches to the profile (`clauth <name>` does
/// that). `--model` is persisted onto the account the login claimed, after the
/// capture. Once the login claims its account, everything it reuses or writes
/// reads that account fresh; the config read on entry only routes. An existing
/// proxy account is refused before any arm runs, and again where each arm
/// lands, changing nothing: it re-logs in through its proxy
/// ([`actions::refuse_relogin_off_proxy`]).
/// Tokens are never printed — only a sha256 prefix.
fn cmd_login(args: LoginArgs) -> Result<()> {
    platform::init();
    if args.codex {
        return if args.browser {
            actions::codex_login_browser(&args.profile)
        } else {
            actions::codex_login_capture(&args.profile)
        };
    }
    if let Some(service) = args.proxy.as_deref() {
        return cmd_login_proxy(&args, service);
    }
    let mut config = load_config()?;
    let route = login_route(&config, &args.profile);
    let target = ProfileName::from(match &route {
        LoginRoute::Reauth(existing) => existing.clone(),
        LoginRoute::New(fresh) => {
            actions::validate_profile_name(fresh, crate::harness::Harness::Claude, None)?;
            fresh.clone()
        }
    });
    let reauth = matches!(route, LoginRoute::Reauth(_));
    if reauth {
        // Ahead of every arm below, each of which may prompt or open a
        // browser before it writes.
        actions::refuse_relogin_off_proxy(&target)?;
    }
    let is_api = args.is_api_mode();
    // A browser login whose account lookup failed, said so after the login's
    // own success line.
    let mut lookup_failed = None;
    let mut note_lookup = |snapshot: actions::CaptureSnapshot| -> actions::CaptureSnapshot {
        lookup_failed = snapshot.anchor.lookup_failure().cloned();
        snapshot
    };

    // CLA-SPLIT capture flow: `--setup-token` writes the profile's
    // session-token sidecar and touches NOTHING else — the usage OAuth pair,
    // env, chain slot, and model settings all survive, so it needs none of
    // the reauth/overwrite machinery below.
    if args.setup_token {
        return cmd_login_setup_token(&target, reauth, args.model.as_deref(), args.yes);
    }

    // An Alibaba Model Studio profile's usage credential is a console session,
    // not an OAuth pair: the api key can't read quota and an Anthropic login
    // would mint tokens that endpoint has no use for. So a bare `clauth login`
    // on one runs the console flow instead. Deliberately ahead of
    // `confirm_reauth`: the session cannot be refreshed and lapses on a clock
    // clauth does not own, so re-running this login is the routine repair
    // rather than an overwrite to guard — and it replaces the console session
    // and NOTHING else. Not the api key: the callback returns a workspace key
    // for a different product, and `actions::store_console_login` exists to
    // keep it off the profile.
    let is_alibaba = reauth
        && config.find(&target).and_then(|p| p.provider) == Some(providers::Provider::Alibaba);
    if !is_api && is_alibaba {
        return cmd_login_console(&target, args.model.as_deref());
    }

    if reauth {
        // The overwrite relinks the live slot when `target` is or becomes
        // the active profile. Settled once the overwrite is confirmed and
        // before the login it collects, so a refused or cancelled settle
        // never discards a finished browser login; the writer guard still
        // catches an item that changes during it. The placement lives until
        // the overwrite has landed.
        #[cfg(target_os = "macos")]
        let mut _placed = None;
        // Confirm BEFORE collecting anything (browser or key prompt): a
        // declined overwrite must not open a browser or read a secret. Both
        // read the account the login claimed, as it is now. On a reauth
        // `--model` is an explicit override; without it the profile's existing
        // model settings survive.
        let landed = match reauth_profile(
            &target,
            args.model.as_deref(),
            |claimed| confirm_claimed_reauth(&target, claimed, is_api),
            |claimed| {
                #[cfg(target_os = "macos")]
                {
                    // Read after the confirm: the entry's config predates it.
                    let mut fresh = load_config()?;
                    // The writer follows the write's own mirror arm: the
                    // overwrite force-links the active target (absent arm
                    // signs out) or guarded-links the first account (absent
                    // arm leaves the item). An api-key reauth keeps the
                    // stored login, so its settle-time source is the
                    // write's; a browser reauth replaces the store, so an
                    // unknown source reads as an install, which asks more,
                    // never less.
                    let source_path = if is_api {
                        claude::install_source_path(&target).ok()
                    } else {
                        None
                    };
                    let source = source_path.as_deref();
                    let writer = if fresh.is_active(&target) {
                        Some(claude::sign_out_settle_writer(
                            source,
                            claude::BareItemWriter::Switch,
                            claude::BareItemWriter::SignOutOnly,
                        ))
                    } else if fresh.state.active_profile.is_none() {
                        claude::leave_settle_writer(source, claude::BareItemWriter::Switch)
                    } else {
                        None
                    };
                    _placed = settle_bare_item_for_cli(
                        &mut fresh,
                        writer,
                        actions::UnsavedLoginAnswer::Unasked,
                    )?;
                }
                if is_api {
                    use std::io::IsTerminal as _;
                    collect_api_reauth_snapshot(
                        args.base_url.as_deref(),
                        args.api_key.as_deref(),
                        Some(claimed),
                        std::io::stdin().is_terminal(),
                    )
                } else {
                    browser_login_snapshot(true, &target).map(&mut note_lookup)
                }
            },
        ) {
            Ok(landed) => landed,
            Err(failed) => {
                // A re-authentication whose overwrite landed before a later
                // step failed still owes its login the failed-lookup note.
                actions::note_carried_install_failure_cli(&failed.install);
                return Err(failed.error);
            }
        };
        let Some(landed) = landed else {
            outln!("clauth: aborted. '{target}' left unchanged.");
            return Ok(());
        };
        config = landed;
        let what = if is_api { "endpoint + key" } else { "tokens" };
        outln!("clauth: re-authenticated '{target}'. Fresh {what} are in place.");
    } else if is_api {
        // A new API profile goes through `create_blank_profile` (the TUI's
        // path), NOT `capture_into_profile`: the latter auto-activates the
        // first profile and links credentials, but an API account carries no
        // credentials.json and its base_url/api_key reach the live
        // settings.json only via a switch — so auto-activating would mark it
        // "active" before it's wired. The user switches explicitly (the print
        // below), which writes settings.json. `create_blank_profile` also
        // takes the model inline, so no separate model write is needed here.
        // `interactive` is this site's ruling: a TTY prompts, headless bails.
        // Unpin-able in-suite — driving this arm with `interactive = true`
        // reads stdin, which hangs the runner — so the arg's value is carried
        // by review, not a test.
        use std::io::IsTerminal as _;
        let (base_url, api_key) = collect_api_endpoint(
            args.base_url.as_deref(),
            args.api_key.as_deref(),
            std::io::stdin().is_terminal(),
        )?;
        config = load_config()?;
        actions::create_blank_profile(
            &mut config,
            target.to_string(),
            base_url,
            api_key,
            profile::ModelSettings {
                default: args.model.clone(),
                ..Default::default()
            },
            None,
        )?;
        outln!(
            "clauth: captured into profile '{target}'. Switch to it with:  clauth switch {target}"
        );
    } else {
        // A first account becomes the active one, linking the live slot.
        // Settled before the browser login, as the reauth arm is.
        #[cfg(target_os = "macos")]
        let placed = {
            // The first account's link runs after the browser login lands
            // the store, so its source cannot be read yet; an unknown
            // source reads as an install, which asks more, never less.
            let writer = config
                .state
                .active_profile
                .is_none()
                .then_some(claude::BareItemWriter::Switch);
            settle_bare_item_for_cli(&mut config, writer, actions::UnsavedLoginAnswer::Unasked)?
        };
        #[cfg(target_os = "macos")]
        let prompt_created = placed
            .as_ref()
            .map_or(&[][..], claude::BareItemPlacement::created);
        #[cfg(not(target_os = "macos"))]
        let prompt_created: &[ProfileName] = &[];
        let report = match land_new_profile(
            &mut config,
            &target,
            prompt_created,
            args.model.as_deref(),
            || browser_login_snapshot(false, &target).map(&mut note_lookup),
        ) {
            Ok(report) => report,
            Err(failed) => {
                actions::note_carried_install_failure_cli(&failed.install);
                return Err(failed.error);
            }
        };
        outln!("{report}");
    }
    if let Some(failed) = &lookup_failed {
        actions::note_lookup_failed_cli(&target, failed);
    }
    // CLA-SPLIT: the sidecar outranks `credentials.json` at every switch. What
    // that costs depends on the kind, so the copy lives in one place with the
    // prompt's half ([`login_note`]). Read the post-login profile: the
    // overwrite leaves `rolling_token` untouched, so this is the same fact the
    // prompt was built from.
    if let Some(note) = login_note(&target, config.find(&target), is_api) {
        outln!("{note}");
    }
    Ok(())
}

/// `clauth login <name> --proxy <service>` — register `name` as an account of
/// an ENABLED proxy and log in through the proxy's own flow: the flow's page
/// opens (the fallback URL prints below it, whole), a TTY can paste a code
/// through the paste door while the poll waits the flow out to its
/// `expires_at` (first door wins), and SIGINT or SIGTERM cancels the flow and
/// exits `128 + signal`.
///
/// Success creates profile `<name>` with `base_url` = the proxy's bind and the
/// returned inference key as its api key, plus the `[proxy]` record the
/// delete/settings/usage arms key off; a login whose key never reached clauth
/// mints one for the account, and one whose save fails deletes the account
/// the proxy just created ([`proxy_account::refuse_unsaved_account`]). A
/// login the proxy completes onto an account another profile holds is refused,
/// minting, deleting and saving nothing ([`proxy_account::held_account`]). An
/// existing name that already holds a proxy record for the SAME service
/// re-authenticates in place — the re-bind flow,
/// keeping every other field and its stored key (minting a key only when it
/// stores none or one carrying a dead-key verdict, and setting the model when
/// `--model` names one); a re-bind
/// the proxy completes onto another account id is refused, changing nothing.
/// An existing name without a record, with one clauth cannot read, or with
/// one on another service, is refused before any request, since converting a live account's credential shape silently is the
/// overwrite the confirm gate exists for. The upstream credential never
/// crosses: the `done` body is read for the account id and the inference key
/// alone.
fn cmd_login_proxy(args: &LoginArgs, raw_service: &str) -> Result<()> {
    match login_proxy(args, raw_service) {
        Ok(captured) => {
            outln!("{captured}");
            Ok(())
        }
        Err(e) => Err(match e.downcast::<proxy_account::LoginInterrupted>() {
            // The login settled the flow before it returned; the interrupt's
            // text is the line saying how it ended on the proxy, and
            // [`exit_code`] answers the shell's `128 + signal` after it. A
            // signal on a start that opened no flow, or a second signal,
            // arrives as a bare [`Interrupted`] instead.
            Ok(interrupted) => {
                errln!("{interrupted}");
                Interrupted(interrupted.signal()).into()
            }
            Err(e) => e,
        }),
    }
}

/// [`cmd_login_proxy`] before anything is reported: the success line comes
/// back to print, and an interrupt as [`proxy_account::LoginInterrupted`],
/// its flow cancel already run.
fn login_proxy(args: &LoginArgs, raw_service: &str) -> Result<String> {
    let service = proxy::service_arg(raw_service)?;
    let row = proxy::Registry::load()?
        .get(&service)
        .cloned()
        .ok_or_else(|| proxy::not_registered(&service))?;
    anyhow::ensure!(
        row.enabled,
        "proxy {:?} is disabled; run `clauth proxy enable {service}` first",
        service.as_str()
    );

    let mut config = load_config()?;
    let route = login_route(&config, &args.profile);
    let (target, rebind) = match &route {
        LoginRoute::New(fresh) => {
            actions::validate_profile_name(fresh, crate::harness::Harness::Claude, None)?;
            let fresh = ProfileName::from(fresh.clone());
            // Before the flow opens, as `capture_new_profile` refuses: the
            // create would only refuse after the proxy made the account.
            actions::refuse_leftover_login(&fresh)?;
            (fresh, None)
        }
        LoginRoute::Reauth(existing) => {
            let name = ProfileName::from(existing.clone());
            match crate::profile::stored_proxy_claim(&name) {
                crate::profile::ProxyClaim::Account(rec) if rec.service == service => {
                    (name, Some(rec.account))
                }
                crate::profile::ProxyClaim::Account(rec) => anyhow::bail!(
                    "'{existing}' is already a proxy account on {:?}; log in to proxy \
                     {:?} under another name",
                    rec.service.as_str(),
                    service.as_str()
                ),
                // A table clauth cannot read still names an account on some
                // proxy: "not a proxy account" would send the user to a second
                // one under a new name, orphaning the first.
                // `stored_proxy_claim` never answers `Unclassifiable`; the
                // `None` below writes nothing either.
                crate::profile::ProxyClaim::Unreadable
                | crate::profile::ProxyClaim::Unclassifiable => {
                    return Err(actions::unreadable_proxy_login(&name));
                }
                crate::profile::ProxyClaim::None => anyhow::bail!(
                    "'{existing}' exists and is not a proxy account; `--proxy` registers a \
                     proxy profile under a new name"
                ),
            }
        }
    };

    let key_stored = || {
        crate::profile::stored_endpoint_identity(&target)
            .and_then(|stored| {
                crate::usage::inference_key_fingerprint(
                    stored.api_key.as_deref(),
                    crate::profile::inference_env_token(&stored.env).as_deref(),
                )
            })
            .is_some_and(|key| !crate::profile_cache::dead_key_matches(&target, key))
    };
    let holder = |account: &str| {
        actions::proxy_account_holder(
            &crate::profile::claude_roster_names().ok()?,
            &crate::profile::ProxyAccount {
                service: service.clone(),
                account: account.to_string(),
            },
        )
    };

    // Before the flow opens, so a signal from the start on finds its handler
    // and cancels the flow instead of killing clauth with it left polling.
    let mut interrupted = login_interrupt()?;
    let control = proxy_account::Control::connect(&service)?;
    let mut flow = proxy_account::start_login(&control, rebind.as_deref(), &mut *interrupted)?;
    let url = control.printable_url(&flow.start().url);
    print_while_open(
        &mut flow,
        &mut *interrupted,
        format_args!("{}", proxy_login_opening_line(&service, &target, &url)),
        true,
    )?;
    print_while_open(
        &mut flow,
        &mut *interrupted,
        format_args!("{}", browser_fallback(&url)),
        true,
    )?;
    let _ = crate::platform::open_url(&flow.start().url);
    // Every exit from here until the flow reads `done` cancels it on the
    // proxy, and every exit from here on drops `paste`, which ends a prompt
    // line it leaves open.
    let modes = flow.start().modes.clone();
    let paste = PromptDoor {
        door: open_paste_door(&modes, &mut |prompt| {
            print_while_open(&mut flow, &mut *interrupted, prompt, false)
        })?,
        closed: false,
    };
    let outcome = flow.await_done(proxy_account::AwaitLogin {
        paste: &paste.door,
        interrupted: &mut *interrupted,
        wait: &|d| std::thread::sleep(d),
        say: &login_stderr,
        profile: target.as_str(),
        key_stored: &key_stored,
        holder: &holder,
    })?;
    let record = crate::profile::ProxyAccount {
        service: service.clone(),
        account: outcome.account.clone(),
    };
    match &route {
        LoginRoute::New(_) => {
            if let Some(holder) = holder(&outcome.account) {
                return Err(proxy_account::held_account(
                    &control,
                    &target,
                    &outcome.account,
                    &holder,
                ));
            }
            let Some(key) = outcome.inference_key.as_ref() else {
                return Err(proxy_account::keyless(&service));
            };
            #[cfg(test)]
            run_before_save_door();
            if let Err(error) = actions::create_proxy_profile(
                &mut config,
                target.to_string(),
                record,
                format!("http://{}", proxy::bind(row.port)),
                key.expose().to_string(),
                args.model.clone(),
            ) {
                if let Some(held) = error.downcast_ref::<proxy_account::AccountHeld>() {
                    return Err(proxy_account::held_account(
                        &control,
                        &target,
                        &outcome.account,
                        &held.holder,
                    ));
                }
                return Err(proxy_account::refuse_unsaved_account(
                    &control,
                    &outcome.account,
                    error,
                    &mut *interrupted,
                ));
            }
        }
        LoginRoute::Reauth(_) => {
            if let Some(own) = rebind.as_deref()
                && own != outcome.account
            {
                anyhow::bail!(
                    "proxy {:?} logged '{target}' in as account {:?}, not its own account \
                     {:?}; nothing was changed. Run `clauth proxy check {service}` for details",
                    service.as_str(),
                    control.printable(&outcome.account),
                    control.printable(own)
                );
            }
            let key = outcome
                .inference_key
                .as_ref()
                .map(|key| key.expose().to_string());
            // On a reauth `--model` is an explicit override; without it the
            // profile's existing model settings survive.
            let model = args.model.as_deref();
            #[cfg(test)]
            run_before_save_door();
            if actions::update_proxy_login(&mut config, &target, &record, key, model)?
                == actions::ProxyRelogin::Keyless
            {
                // The key the flow kept on the profile's word was cleared
                // before the save: a re-bind of a keyless profile mints one.
                let key = proxy_account::mint_rebound_key(
                    &control,
                    &outcome.account,
                    target.as_str(),
                    &mut *interrupted,
                )?;
                actions::update_proxy_login(
                    &mut config,
                    &target,
                    &record,
                    Some(key.expose().to_string()),
                    model,
                )?;
            }
        }
    }
    let captured =
        proxy_login_captured_line(&service, &target, &control.printable(&outcome.account));
    Ok(paste.close_before(captured))
}

/// The proxy login's paste door and the prompt line it printed. A reader still
/// waiting on the prompt holds its sender, so the line is still open on the
/// terminal (the browser door won); a line the reader read ended it, and a
/// closed door printed no prompt. Whatever the login prints next starts on a
/// line of its own: the success line through [`Self::close_before`], every
/// other exit's line once this drops, ahead of it.
struct PromptDoor {
    door: std::sync::mpsc::Receiver<String>,
    closed: bool,
}

impl PromptDoor {
    fn is_open(&self) -> bool {
        matches!(
            self.door.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        )
    }

    /// `line`, starting on a line of its own when the prompt's is still open.
    fn close_before(mut self, line: String) -> String {
        self.closed = true;
        if self.is_open() {
            format!("\n{line}")
        } else {
            line
        }
    }
}

impl Drop for PromptDoor {
    fn drop(&mut self) {
        if !self.closed && self.is_open() {
            end_prompt_line();
        }
    }
}

/// End the paste prompt's open line, through the login's own stdout writer:
/// it runs as the login returns, ahead of its line on stderr and its exit
/// code, and `outln!` would end the run there at exit 0 once stdout's reader
/// left. A newline that cannot land changes nothing the run reports, so its
/// outcome is dropped, a write error included: a panic in this drop would
/// take the line and the code with it.
fn end_prompt_line() {
    let _ = with_login_stdout(|mut stdout| {
        crate::out::write_chunk_result(&mut stdout, format_args!(""), true)
    });
}

/// One stdout chunk of a proxy login whose flow is still open. `outln!` ends
/// the run at exit 0 once stdout's reader leaves, and that exit runs no
/// destructor, so it would leave the proxy polling upstream for a login nobody
/// finishes: a reader that left here cancels the flow first, and the run then
/// ends at 0 through [`ReaderLeft`]. Any other write error panics as `outln!`
/// does, and the unwind's drop cancels the flow.
fn print_while_open(
    flow: &mut proxy_account::LoginFlow<'_>,
    interrupted: &mut dyn FnMut() -> Option<i32>,
    chunk: std::fmt::Arguments<'_>,
    newline: bool,
) -> Result<()> {
    match login_stdout(chunk, newline) {
        crate::out::Wrote::Yes => Ok(()),
        crate::out::Wrote::ReaderGone => {
            flow.cancel(interrupted)?;
            Err(ReaderLeft.into())
        }
    }
}

/// Stdout for [`print_while_open`].
fn login_stdout(chunk: std::fmt::Arguments<'_>, newline: bool) -> crate::out::Wrote {
    with_login_stdout(|mut stdout| crate::out::write_chunk(&mut stdout, chunk, newline, "stdout"))
}

/// `write` run on the stdout a proxy login prints to.
#[cfg(not(test))]
fn with_login_stdout<T>(write: impl FnOnce(&mut dyn std::io::Write) -> T) -> T {
    write(&mut std::io::stdout().lock())
}

/// A test build hands over the calling thread's [`ProxyLoginDoors`] stdout
/// when one is held, and the real one otherwise.
#[cfg(test)]
fn with_login_stdout<T>(write: impl FnOnce(&mut dyn std::io::Write) -> T) -> T {
    PROXY_LOGIN_DOORS.with(|doors| {
        match doors.borrow_mut().as_mut().and_then(|d| d.stdout.as_mut()) {
            Some(held) => write(held.as_mut()),
            None => write(&mut std::io::stdout().lock()),
        }
    })
}

/// One stderr line of a proxy login that keeps waiting ([`errln!`]).
#[cfg(not(test))]
fn login_stderr(line: std::fmt::Arguments<'_>) {
    errln!("{line}");
}

/// A test build hands the line to the calling thread's [`ProxyLoginDoors`]
/// stderr when one is held, and to [`errln!`] otherwise.
#[cfg(test)]
fn login_stderr(line: std::fmt::Arguments<'_>) {
    PROXY_LOGIN_DOORS.with(|doors| {
        match doors.borrow_mut().as_mut().and_then(|d| d.stderr.as_mut()) {
            Some(held) => {
                let _ = std::io::Write::write_fmt(held, format_args!("{line}\n"));
            }
            None => errln!("{line}"),
        }
    });
}

/// The proxy login's progress line; `url` arrives escaped.
fn proxy_login_opening_line(service: &proxy::Service, target: &str, url: &str) -> String {
    format!(
        "clauth: logging in to proxy {:?} for '{target}', opening {url}...",
        service.as_str()
    )
}

/// The proxy login's success line; `account` arrives escaped.
fn proxy_login_captured_line(service: &proxy::Service, target: &str, account: &str) -> String {
    format!(
        "clauth: captured into profile '{target}' (proxy {:?}, account {account:?}). Switch to \
         it with:  clauth {target}",
        service.as_str()
    )
}

/// The proxy login's paste door, open only when the flow declares the mode
/// and a TTY is there to type into: the prompt prints and a reader thread
/// sends the one line it reads, so the poll keeps racing it — the browser
/// door's `done` lands while the prompt still waits. An empty answer, an EOF
/// or a closed door (no paste mode, no TTY) leaves the poll to wait alone.
/// `prompt` prints the prompt, and its error is the door's.
#[cfg(not(test))]
fn open_paste_door(
    modes: &[String],
    prompt: &mut dyn FnMut(std::fmt::Arguments<'_>) -> Result<()>,
) -> Result<std::sync::mpsc::Receiver<String>> {
    use std::io::IsTerminal as _;
    let (tx, rx) = std::sync::mpsc::channel();
    if modes.iter().any(|mode| mode == "paste") && std::io::stdin().is_terminal() {
        prompt(format_args!(
            "clauth: paste the code from the proxy's login page (empty to wait): "
        ))?;
        // Detached, like the OAuth login's piped reader: a door the browser
        // beat keeps it parked on stdin until clauth exits.
        let _ = std::thread::spawn(
            move || match read_manual_code_from(std::io::stdin().lock()) {
                Ok(Some(line)) => {
                    let _ = tx.send(line.trim().to_string());
                }
                Ok(None) => {}
                Err(e) => errln!("clauth: {e}"),
            },
        );
    }
    Ok(rx)
}

/// A test build never reads stdin: the paste door is the calling thread's
/// [`ProxyLoginDoors`] answer when one is held and the flow offers paste,
/// its prompt printed as a TTY's would be, and closed otherwise.
#[cfg(test)]
fn open_paste_door(
    modes: &[String],
    prompt: &mut dyn FnMut(std::fmt::Arguments<'_>) -> Result<()>,
) -> Result<std::sync::mpsc::Receiver<String>> {
    let held = PROXY_LOGIN_DOORS.with(|doors| {
        doors
            .borrow_mut()
            .as_mut()
            .and_then(|doors| doors.paste.take())
    });
    match held {
        Some(rx) if modes.iter().any(|mode| mode == "paste") => {
            prompt(format_args!(
                "clauth: paste the code from the proxy's login page (empty to wait): "
            ))?;
            Ok(rx)
        }
        _ => Ok(std::sync::mpsc::channel().1),
    }
}

/// The SIGINT or SIGTERM that reached clauth since the proxy login installed
/// its handlers, in the signal discipline `clauth start` keeps: while they
/// are held the signal no longer kills clauth, so the login cancels its flow
/// and exits itself. Dropping the closure does not restore the default
/// action: `signal-hook-registry` keeps its own handler installed, so both
/// signals stay ignored until clauth exits, right after the login.
#[cfg(all(unix, not(test)))]
fn login_interrupt() -> Result<Box<dyn FnMut() -> Option<i32>>> {
    use anyhow::Context as _;
    use signal_hook::consts::signal::{SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGINT, SIGTERM])
        .context("failed to install signal handlers")?;
    Ok(Box::new(move || signals.pending().next()))
}

/// Windows has no signal handling on this path, as `clauth start` has none:
/// a Ctrl-C ends clauth and the flow expires on the proxy's own clock.
#[cfg(all(not(unix), not(test)))]
fn login_interrupt() -> Result<Box<dyn FnMut() -> Option<i32>>> {
    Ok(Box::new(|| None))
}

/// A test build installs no handler (one would hold every sibling test's
/// signal): the interrupt is the calling thread's [`ProxyLoginDoors`] one.
#[cfg(test)]
fn login_interrupt() -> Result<Box<dyn FnMut() -> Option<i32>>> {
    let held = PROXY_LOGIN_DOORS.with(|doors| {
        doors
            .borrow_mut()
            .as_mut()
            .and_then(|doors| doors.interrupt.take())
    });
    Ok(match held {
        Some(rx) => Box::new(move || rx.try_recv().ok()),
        None => Box::new(|| None),
    })
}

#[cfg(test)]
struct HeldDoors {
    paste: Option<std::sync::mpsc::Receiver<String>>,
    interrupt: Option<std::sync::mpsc::Receiver<i32>>,
    stdout: Option<Box<dyn std::io::Write>>,
    stderr: Option<Box<dyn std::io::Write>>,
    before_save: Option<Box<dyn FnOnce()>>,
}

/// A test build runs the calling thread's [`ProxyLoginDoors::before_save`]
/// edit here: after a login's flow read `done`, before its save.
#[cfg(test)]
fn run_before_save_door() {
    let edit = PROXY_LOGIN_DOORS.with(|doors| {
        doors
            .borrow_mut()
            .as_mut()
            .and_then(|doors| doors.before_save.take())
    });
    if let Some(edit) = edit {
        edit();
    }
}

#[cfg(test)]
thread_local! {
    static PROXY_LOGIN_DOORS: std::cell::RefCell<Option<HeldDoors>> =
        const { std::cell::RefCell::new(None) };
    static BEFORE_TOKEN_MODE_GUARD: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static BEFORE_TOKEN_MODE_LANDING: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    static BEFORE_DELETE_CLAIM: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// A test build runs the calling thread's edit armed by
/// [`set_before_delete_claim`] here: after `clauth delete` loaded every
/// profile, right before it reads the proxy claim, where a `config.toml`
/// turning unreadable after the load lands.
#[cfg(test)]
fn run_before_delete_claim() {
    if let Some(edit) = BEFORE_DELETE_CLAIM.with(|edit| edit.borrow_mut().take()) {
        edit();
    }
}

/// Arm the edit the next `clauth delete` on this thread runs right before its
/// proxy-claim read.
#[cfg(test)]
fn set_before_delete_claim(edit: impl FnOnce() + 'static) {
    BEFORE_DELETE_CLAIM.with(|slot| *slot.borrow_mut() = Some(Box::new(edit)));
}

/// A test build runs the calling thread's edit armed by
/// [`set_before_token_mode_guard`] here: after `static-token`'s, its
/// `--clear`'s and `rolling-token`'s snapshot (the clear's prompt included),
/// right before their rotation guard.
#[cfg(test)]
fn run_before_token_mode_guard() {
    if let Some(edit) = BEFORE_TOKEN_MODE_GUARD.with(|edit| edit.borrow_mut().take()) {
        edit();
    }
}

/// Arm the edit the next `static-token`, `static-token --clear` or
/// `rolling-token` on this thread runs right before its rotation guard.
#[cfg(test)]
fn set_before_token_mode_guard(edit: impl FnOnce() + 'static) {
    BEFORE_TOKEN_MODE_GUARD.with(|slot| *slot.borrow_mut() = Some(Box::new(edit)));
}

/// A test build runs the calling thread's edit armed by
/// [`set_before_token_mode_landing`] here: after `static-token`'s and
/// `rolling-token`'s read under their rotation guard, right before their stage
/// landing, where a record the landing's state-flock wait lets in lands.
#[cfg(test)]
fn run_before_token_mode_landing() {
    if let Some(edit) = BEFORE_TOKEN_MODE_LANDING.with(|edit| edit.borrow_mut().take()) {
        edit();
    }
}

/// Arm the edit the next `static-token` or `rolling-token` on this thread runs
/// right before its stage landing.
#[cfg(test)]
fn set_before_token_mode_landing(edit: impl FnOnce() + 'static) {
    BEFORE_TOKEN_MODE_LANDING.with(|slot| *slot.borrow_mut() = Some(Box::new(edit)));
}

/// The proxy login's outside doors for logins run on the calling thread while
/// this guard lives: [`Self::paste`] answers the paste prompt, and
/// [`Self::interrupt`] stands in for SIGINT/SIGTERM. Per-thread, so a parallel
/// test's login never reads them, and `!Send` so it cannot be carried to a
/// thread it does not serve.
#[cfg(test)]
pub(crate) struct ProxyLoginDoors(std::marker::PhantomData<*const ()>);

#[cfg(test)]
impl ProxyLoginDoors {
    pub(crate) fn capture_here() -> Self {
        PROXY_LOGIN_DOORS.with(|doors| {
            *doors.borrow_mut() = Some(HeldDoors {
                paste: None,
                interrupt: None,
                stdout: None,
                stderr: None,
                before_save: None,
            });
        });
        Self(std::marker::PhantomData)
    }

    /// The sender a code typed at the paste prompt arrives on, for the next
    /// login on this thread.
    pub(crate) fn paste(&self) -> std::sync::mpsc::Sender<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        PROXY_LOGIN_DOORS.with(|doors| {
            if let Some(doors) = doors.borrow_mut().as_mut() {
                doors.paste = Some(rx);
            }
        });
        tx
    }

    /// The sender a signal's number arrives on, for the next login on this
    /// thread.
    pub(crate) fn interrupt(&self) -> std::sync::mpsc::Sender<i32> {
        let (tx, rx) = std::sync::mpsc::channel();
        PROXY_LOGIN_DOORS.with(|doors| {
            if let Some(doors) = doors.borrow_mut().as_mut() {
                doors.interrupt = Some(rx);
            }
        });
        tx
    }

    /// Where the next login on this thread writes the lines it prints while
    /// its flow is open, in place of the real stdout.
    pub(crate) fn stdout(&self, writer: impl std::io::Write + 'static) {
        PROXY_LOGIN_DOORS.with(|doors| {
            if let Some(doors) = doors.borrow_mut().as_mut() {
                doors.stdout = Some(Box::new(writer));
            }
        });
    }

    /// Where the next login on this thread writes the lines it says on
    /// stderr while it keeps waiting, in place of the real stderr.
    pub(crate) fn stderr(&self, writer: impl std::io::Write + 'static) {
        PROXY_LOGIN_DOORS.with(|doors| {
            if let Some(doors) = doors.borrow_mut().as_mut() {
                doors.stderr = Some(Box::new(writer));
            }
        });
    }

    /// An edit another writer lands while the next login on this thread sits
    /// between its flow's `done` and its save.
    pub(crate) fn before_save(&self, edit: impl FnOnce() + 'static) {
        PROXY_LOGIN_DOORS.with(|doors| {
            if let Some(doors) = doors.borrow_mut().as_mut() {
                doors.before_save = Some(Box::new(edit));
            }
        });
    }
}

#[cfg(test)]
impl Drop for ProxyLoginDoors {
    fn drop(&mut self) {
        PROXY_LOGIN_DOORS.with(|doors| *doors.borrow_mut() = None);
    }
}

/// `clauth capture <name>`: save the login Claude Code is using now as a new
/// profile, or into the existing profile `name` when the login is a newer pair
/// of its account. The refusal paths (an existing name the login does not
/// belong to, an owned login, nothing live to capture) and the capture itself
/// live in `actions::capture_current_login`, so they are testable without
/// argv; this wrapper only loads config and reports the outcome, naming an
/// existing profile as the roster spells it.
fn cmd_capture(profile: &str, as_new: bool) -> Result<()> {
    platform::init();
    let mut config = load_config()?;
    let typed = profile.trim();
    let name = config
        .canonical_name(typed)
        .unwrap_or_else(|| typed.to_string());
    let captured = match actions::capture_current_login(&mut config, &name, as_new) {
        Ok(captured) => captured,
        Err(failed) => {
            // A capture whose create landed before its later step failed still
            // owes the login its failed-lookup note.
            actions::note_carried_install_failure_cli(&failed.install);
            return Err(failed.error);
        }
    };
    outln!("{}", capture_report(&name, captured.active));
    if let Some(failed) = &captured.lookup_failed {
        actions::note_lookup_failed_cli(&name, failed);
    }
    Ok(())
}

/// The line a capture into `name` reports.
fn capture_report(name: &str, active: bool) -> String {
    if active {
        format!("clauth: captured into profile '{name}'. It is the active account.")
    } else {
        format!("clauth: captured into profile '{name}'. Switch to it with:  clauth switch {name}")
    }
}

/// The Alibaba arm of [`cmd_login`]: open the Model Studio console, catch the
/// loopback callback, and store the session on the profile. The console front
/// and region come from the profile's own `base_url`, so nothing is prompted
/// for. The profile's api key is left alone — the callback's is workspace-scoped
/// and belongs to a different product (see `actions::store_console_login`).
fn cmd_login_console(target: &ProfileName, model: Option<&str>) -> Result<()> {
    let outcome = console_login_into(target, model, |site, region| {
        outln!(
            "clauth: opening the Alibaba Model Studio console to capture a usage session for '{target}'..."
        );
        alibaba_login::login_with(site, region, print_browser_fallback)
    })?;
    outln!(
        "clauth: console session captured for '{target}'.\n{}",
        alibaba_login::login_summary(&outcome)
    );
    Ok(())
}

/// The console login's round trip and landing: `trip` opens the console front
/// and region the claimed account's endpoint names, and the session, then
/// `model`, land only on the account `target` named when the trip started.
fn console_login_into(
    target: &ProfileName,
    model: Option<&str>,
    trip: impl FnOnce(profile::ConsoleSite, &'static str) -> Result<alibaba_login::ConsoleLoginOutcome>,
) -> Result<alibaba_login::ConsoleLoginOutcome> {
    let account = actions::claim_off_proxy(target)??;
    let base_url = profile::read_claimed_profile(target, &account)?
        .base_url
        .unwrap_or_default();
    let (site, region) = providers::alibaba::site_and_region(&base_url)
        .context("this profile's endpoint is not an Alibaba Model Studio one")?;
    let outcome = trip(site, region)?;
    let mut config = load_config()?;
    actions::store_console_login(&mut config, target, &account, outcome.console.clone())?;
    if let Some(model) = model {
        actions::set_profile_default_model(&mut config, target, &account, model)?;
    }
    Ok(outcome)
}

/// The reauth arm's landing: the login claims `target`'s account as it
/// starts; `confirm` asks (`false` = declined, no credential lands), then
/// `collect` runs the browser trip or the key prompt. Each reads the claimed
/// account fresh as it runs. The snapshot, then `model`, land only on the
/// account claimed at the start, in config read after the trip.
fn reauth_profile(
    target: &ProfileName,
    model: Option<&str>,
    confirm: impl FnOnce(&Profile) -> Result<bool>,
    collect: impl FnOnce(&Profile) -> Result<actions::CaptureSnapshot>,
) -> Result<Option<AppConfig>, actions::InstallFailed> {
    let account = actions::claim_off_proxy(target)??;
    if !confirm(&profile::read_claimed_profile(target, &account)?)? {
        return Ok(None);
    }
    let snapshot = collect(&profile::read_claimed_profile(target, &account)?)?;
    let unproven = snapshot.anchor == actions::AnchorAction::Unproven;
    let failed = snapshot.anchor.lookup_failure().cloned();
    // Every step after the overwrite's store write reads the landed flag, so
    // an error keeps the account the overwrite installed into and its own
    // failed-lookup copy.
    let install = |landed: bool| actions::InstallStatus {
        unproven: landed && unproven,
        account: landed.then(|| target.clone()),
        failed: failed.clone(),
    };
    let mut config = load_config()?;
    let mut oauth_moved = None;
    match actions::overwrite_captured_profile_with(
        &mut config,
        target,
        &account,
        snapshot,
        false,
        &mut oauth_moved,
    ) {
        Ok(Ok(())) => {}
        Ok(Err(refusal)) => {
            return Err(actions::InstallFailed {
                error: refusal,
                install: install(false),
            });
        }
        Err(error) => {
            return Err(actions::InstallFailed {
                error,
                install: install(oauth_moved.is_some()),
            });
        }
    }
    if let Some(model) = model {
        actions::set_profile_default_model(&mut config, target, &account, model).map_err(
            |error| actions::InstallFailed {
                error,
                install: install(true),
            },
        )?;
    }
    Ok(Some(config))
}

/// The new-profile arm past its settle, returning the line to report. A prompt
/// that created `target` for the login it saved has left nothing to log in to:
/// `model` lands on that account and the line says whether it is the active
/// one. Any other run takes the browser trip ([`capture_new_profile`]).
/// `prompt_created` is what tells the two apart, never `config` alone: a peer
/// creating `target` during the prompt reads the same there, and that account
/// stays the capture's to refuse.
fn land_new_profile(
    config: &mut AppConfig,
    target: &ProfileName,
    prompt_created: &[ProfileName],
    model: Option<&str>,
    collect: impl FnOnce() -> Result<actions::CaptureSnapshot>,
) -> Result<String, actions::InstallFailed> {
    let holder = config.canonical_name(target);
    if let Some(created) = prompt_created
        .iter()
        .find(|created| holder.as_deref() == Some(created.as_str()))
    {
        if let Some(model) = model {
            let account = profile::claim_profile_id(created)?;
            actions::set_profile_default_model(config, created, &account, model)?;
        }
        return Ok(capture_report(created, config.is_active(created)));
    }
    // The requested default model rides the capture's own save, so the
    // profile's sessions route there from the first launch.
    *config = capture_new_profile(
        target,
        profile::ModelSettings {
            default: model.map(str::to_string),
            ..Default::default()
        },
        collect,
    )?;
    Ok(capture_report(target, config.is_active(target)))
}

/// The new-profile arm's landing: `collect` runs the browser trip, and the
/// capture creates `target` in config read after it, refusing a name another
/// account took meanwhile. A leftover login under the name refuses before the
/// trip, which the create would only refuse after it.
fn capture_new_profile(
    target: &ProfileName,
    models: profile::ModelSettings,
    collect: impl FnOnce() -> Result<actions::CaptureSnapshot>,
) -> Result<AppConfig, actions::InstallFailed> {
    actions::refuse_leftover_login(target)?;
    let snapshot = collect()?;
    let mut config = load_config()?;
    actions::capture_into_profile_reporting(
        &mut config,
        target.to_string(),
        models,
        None,
        snapshot,
    )?;
    Ok(config)
}

/// `clauth login <name> --setup-token [--yes] [--model <id>]` — capture a
/// `claude setup-token` mint into the profile's `session-token.json` sidecar
/// (CLA-SPLIT), replacing today's fill-it-by-hand step. The token is read
/// echo-off on a TTY (it's a bearer credential) or as one line from a piped
/// stdin (so a GUI/script can drive the capture); its value is never echoed
/// or logged. Additive: nothing else about the profile moves, and the sidecar
/// takes effect on the next switch — this deliberately does not touch the
/// live slot, so capturing can never sign a running session out.
///
/// It deliberately seeds no identity anchor either: the capture is an offline
/// paste (no network call), a setup token is the session bearer rather than an
/// OAuth pair, and `try_adopt_live_rotation` short-circuits for a session-token
/// profile, so there is nothing for the anchor to guard. A later
/// `clauth login <name>` that adds an OAuth pair seeds it then.
fn cmd_login_setup_token(target: &str, exists: bool, model: Option<&str>, yes: bool) -> Result<()> {
    use std::io::IsTerminal as _;
    let interactive = std::io::stdin().is_terminal();
    let target = ProfileName::from(target);

    let landed = setup_token_into(
        &target,
        exists,
        model,
        || {
            // Replacing an existing sidecar re-points every future switch at
            // the new token — confirm like the other in-place replacements. A
            // fresh capture (no sidecar yet) is additive and needs no ceremony.
            if claude::session_token_status(&target).is_none() || yes {
                return Ok(true);
            }
            if !interactive {
                anyhow::bail!(
                    "'{target}' already has a long-lived token; pass --yes to replace it non-interactively"
                );
            }
            out!("Replace the stored long-lived token for '{target}'? [y/N] ");
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            Ok(reauth_confirmed(&answer))
        },
        || {
            let raw = if interactive {
                outln!("clauth: capturing a long-lived token for '{target}'.");
                outln!("  1. in another terminal, run:  claude setup-token");
                outln!("  2. complete the browser flow it opens");
                outln!("  3. paste the minted token below (input stays hidden)");
                rpassword::prompt_password("Setup token: ")
                    .map_err(|e| anyhow::anyhow!("failed to read the token: {e}"))?
            } else {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                line
            };
            claude::validate_setup_token(&raw)
        },
    )?;
    let Some(expires_at) = landed else {
        outln!("clauth: aborted. '{target}' left unchanged.");
        return Ok(());
    };
    let days = (expires_at - crate::usage::now_ms() as i64) / 86_400_000;
    outln!(
        "clauth: long-lived token installed for '{target}'. It is assumed to expire in ~{days}d \
         (`claude setup-token` mints last about a year)."
    );
    // A setup token alone gives `/usage` nothing to read: a new profile gets the
    // fix the member card and the daemon line give, and a reader at the CLI is
    // told where the probe's switch lives, since no command turns it on.
    outln!(
        "clauth: it takes effect on the next switch:  clauth switch {target}{}",
        if exists {
            String::new()
        } else {
            format!(
                "\nclauth: {} (the probe is the Setup tab's `usage probe` row, or \
                 `usage_probe = true` in the account's config.toml)",
                crate::fallback::no_usage_fix(&[target.as_str()])
            )
        }
    );
    Ok(())
}

/// The setup-token capture's landing: an existing `target`'s account is
/// claimed as the capture starts, then `confirm` asks (`false` = declined, no
/// token lands) and `collect` reads the pasted token. The token lands only on
/// the account claimed at the start; a new name is created after the paste,
/// refused when another account took it meanwhile. Config is read after the
/// paste. Returns the stamped expiry.
fn setup_token_into(
    target: &ProfileName,
    exists: bool,
    model: Option<&str>,
    confirm: impl FnOnce() -> Result<bool>,
    collect: impl FnOnce() -> Result<String>,
) -> Result<Option<i64>> {
    let claimed = if exists {
        Some(actions::claim_off_proxy(target)??)
    } else {
        None
    };
    if !confirm()? {
        return Ok(None);
    }
    let token = collect()?;
    let mut config = load_config()?;
    if claimed.is_none() {
        // A brand-new name gets a blank profile first (no credentials — the
        // sidecar IS its login; a usage OAuth pair can be added later with a
        // normal `clauth login`).
        actions::create_blank_profile(
            &mut config,
            target.to_string(),
            None,
            None,
            profile::ModelSettings {
                default: model.map(str::to_string),
                ..Default::default()
            },
            None,
        )?;
    }
    // CLA-ROLL: on a rolling-token profile the next rotation overwrites this
    // mint with a rolling value — capture the mint into the sidecar AND the
    // degrade backup atomically (one flock section, same bytes; a two-step
    // write-then-copy can snapshot a concurrent rotation's rolling token as "the
    // mint"). The flag is read off the account as the write lands.
    let now = crate::usage::now_ms() as i64;
    let write = || -> Result<i64> {
        if profile::read_profile(target)?.rolling_token {
            claude::write_session_token_with_backup(target, &token, now)
        } else {
            claude::write_session_token(target, &token, now)
        }
    };
    let expires_at = match &claimed {
        // The writers take the flock again inside this hold, so the id check
        // and the write it guards are one section.
        Some(account) => crate::lock::with_state_lock(|held| {
            actions::refuse_relogin_off_proxy(target)?;
            profile::require_profile_id(target, account, held)?;
            write()
        })?,
        // Created just above, with no wait since.
        None => write()?,
    };
    // After the write, whose proxy refusal must leave the model untouched too.
    if let (Some(account), Some(model)) = (&claimed, model) {
        actions::set_profile_default_model(&mut config, target, account, model)?;
    }
    Ok(Some(expires_at))
}

/// `clauth static-token <name> --clear [--yes]` — the exit from the long-lived
/// token entirely: it removes every piece of that state, so the profile's
/// stored OAuth pair is what switches install again and nothing re-creates a
/// sidecar behind the operator's back. Three pieces, each cleared when present:
///
/// - `session-token.json` — flips `install_source_path` back to
///   `credentials.json`.
/// - the `rolling_token` flag — FIRST, and load-bearing: with the flag still
///   set, the daemon's next scan re-stamps a fresh rolling bearer over the
///   removal, and the clear visibly "doesn't take" — the same daemon-fights-
///   operator failure the bare restore's flag-off-first ordering exists for.
/// - `session-token.static.json` — the preserved mint IS a long-lived
///   credential; "cleared" with a year-scale token still on disk would be
///   false. On a rolling profile it is the only long-lived piece, the
///   hours-scale bearer in the sidecar being the decoy.
///
/// A verb rather than a flag on `login`, matching how `enable`/`disable` toggle
/// per-profile state: this removes a credential, so hanging it off the command
/// that ADDS one reads as a login that does not log in. The bare verb is the
/// RESTORE (the inverse of `rolling-token`), which is why `--yes` requires
/// `--clear`.
///
/// Unlike the capture it CANNOT leave the live slot alone. The slot is a symlink
/// into the profile store, so removing its target under it leaves a dangling
/// link and Claude Code reads no credentials at all. An active profile is
/// therefore relinked in the same operation, which on Linux a live session picks
/// up on the next mtime move.
///
/// Refuses when clearing would remove the profile's last stored credential (a
/// name created by `--setup-token` alone stores no OAuth pair); a flag-only
/// account has no such credential and is not refused. `--yes` skips the confirm,
/// never that guard.
///
/// A fall-back can be an API KEY, so it is not always an OAuth pair and the copy
/// branches on which it is (`claude::has_stored_oauth_login`,
/// then the profile's `api_key`), with a third arm for an account holding neither.
/// An api-key profile clears onto an absent install source, where the relink
/// removes the live slot and, on macOS, signs the Keychain out — correct, since
/// an active api-key profile must not leave an Anthropic login serving, but the
/// opposite of the relink every line here used to promise.
fn cmd_static_token_clear(name: &str, yes: bool) -> Result<()> {
    platform::init();

    let config = load_config()?;
    let canonical = resolve_or_bail(&config, name, "static-token")?;
    let target = &canonical;
    let profile = config
        .find(target)
        .ok_or_else(|| anyhow::anyhow!("no profile named '{target}'"))?;
    actions::refuse_token_mode_on_proxy(profile)?;
    let sidecar_present = claude::session_token_status(target).is_some();
    let backup_present = claude::has_static_backup(target);
    let rolling_armed = profile.rolling_token;
    // "Nothing to clear" only when ALL THREE pieces are absent. A set flag with
    // no sidecar (the daemon just hasn't stamped yet, or someone removed the
    // file by hand) is exactly the state where an early "nothing to clear"
    // would leave the daemon to re-create what the operator was told is gone.
    if !sidecar_present && !backup_present && !rolling_armed {
        outln!("{}", clear_nothing_note(target));
        return Ok(());
    }
    // The other-login guard covers the backup slot too: a preserved mint is
    // restorable by the bare verb, so destroying it when it is the profile's
    // only credential strips the profile the same way removing the sidecar
    // would.
    if (sidecar_present || backup_present)
        && profile.credentials.is_none()
        && profile.api_key.is_none()
    {
        anyhow::bail!(
            "'{target}' stores no other login, so clearing its long-lived token would leave it \
             with no credentials at all. Run `clauth login {target}` first, then clear."
        );
    }

    let active = config.is_active(target);
    if !yes {
        // A test's installed answer stands in for the TTY check as well as the
        // read, so the prompt's arm runs in-process without a terminal.
        #[cfg(test)]
        let seam_answer = CLEAR_CONFIRM_ANSWER.with(|slot| slot.borrow().clone());
        #[cfg(test)]
        let interactive = seam_answer.is_some();
        #[cfg(not(test))]
        let interactive = {
            use std::io::IsTerminal as _;
            std::io::stdin().is_terminal()
        };
        if !interactive {
            anyhow::bail!(
                "pass --yes to clear the long-lived token for '{target}' non-interactively"
            );
        }
        // What the confirm promises has to be what happens, so it reads the same
        // fact the relink below branches on. A profile with no OAuth login reaches
        // here with nothing to relink ONTO, and telling it a login comes back is
        // the one wrong thing to say before an irreversible prompt.
        if active {
            let has_login = claude::has_stored_oauth_login(target);
            outln!(
                "{}",
                clear_active_note(target, has_login, profile.api_key.is_some())
            );
        }
        if rolling_armed {
            outln!("{}", clear_disarm_note(target));
        }
        if backup_present {
            outln!("{}", clear_backup_note(target));
        }
        out!("Clear the long-lived token for '{target}'? [y/N] ");
        #[cfg(test)]
        let answer = seam_answer.unwrap_or_default();
        #[cfg(not(test))]
        let answer = {
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            answer
        };
        if !reauth_confirmed(&answer) {
            outln!("clauth: aborted. '{target}' left unchanged.");
            return Ok(());
        }
    }

    // An active target is relinked below; the settle takes no lock of ours.
    #[cfg(target_os = "macos")]
    let _placed = {
        let mut fresh = load_config()?;
        // The write's mirror arm judges the POST-clear source: the sidecar
        // is gone when the relink resolves it, so an account whose
        // `credentials.json` is absent signs the item out.
        let writer = fresh.is_active(target).then(|| {
            claude::sign_out_settle_writer(
                profile::profile_subpath(target, "credentials.json")
                    .ok()
                    .as_deref(),
                claude::BareItemWriter::Switch,
                claude::BareItemWriter::SignOutOnly,
            )
        });
        settle_bare_item_for_cli(&mut fresh, writer, actions::UnsavedLoginAnswer::Unasked)?
    };
    // Serialized on the rotation guard for the same reason the bare restore is:
    // a rotation in flight that still sees the flag set would re-stamp the
    // sidecar AFTER the removal below, resurrecting the very state this command
    // just reported cleared.
    #[cfg(test)]
    run_before_token_mode_guard();
    let guard = runtime::RotationGuard::acquire(target)
        .with_context(|| format!("could not lock '{target}' to clear its long-lived token"))?;
    // The refusal above read a snapshot from before the prompt and this wait:
    // a record that landed since is refused on a read under the guard, before
    // anything of the account moves.
    actions::refuse_token_mode_on_proxy(&profile::load_profile(target)?)?;
    // The relink below puts the store in front of Claude Code: a staged pair
    // lands first.
    oauth::land_stage_for_install(target, &guard)
        .map_err(|refused| anyhow::anyhow!("{}", refused.text_with_status()))?;
    // Everything the ACTIONS key off is re-read under the guard; the snapshot
    // above fed the prompt's copy and nothing else. The prompt is an unbounded
    // wait, and a switch, a re-login or another config edit can all land
    // during it — acting on the pre-prompt `active` relinks the wrong world
    // in both directions.
    let on_disk = profile::load_profile(target)?;
    // Asked again on this read, as the TUI clear does: the record's writer
    // takes no rotation guard, so it can land during the landing.
    actions::refuse_token_mode_on_proxy(&on_disk)?;
    let sidecar_present = claude::session_token_status(target).is_some();
    let backup_present = claude::has_static_backup(target);
    // The pre-prompt "nothing to clear" re-checks here on the same three facts:
    // a disarm landing during the prompt leaves nothing, and relinking anyway
    // would report a clear that touched nothing.
    if !sidecar_present && !backup_present && !on_disk.rolling_token {
        outln!("{}", clear_nothing_note(target));
        return Ok(());
    }
    // The other-login REFUSAL re-checks here too — it is the one decision in
    // this function that can strip a profile of its last credential, and the
    // prompt above is an unbounded wait a log-out can land inside: a profile
    // that stored an OAuth pair when the prompt was printed may store nothing
    // by the time the operator confirms.
    if (sidecar_present || backup_present)
        && on_disk.credentials.is_none()
        && on_disk.api_key.is_none()
    {
        anyhow::bail!(
            "'{target}' stores no other login anymore, so clearing its long-lived token would \
             leave it with no credentials at all. Run `clauth login {target}` first, then clear."
        );
    }
    let rolling_armed = on_disk.rolling_token;
    if rolling_armed {
        profile::update_profile_config(target, |p| {
            p.rolling_token = false;
            Ok(())
        })?;
    }
    let removed = match clear_after_persist(target, rolling_armed, &on_disk) {
        Ok(removed) => removed,
        Err(err) => {
            // The flag persist above already landed, so this is the only
            // chance to report it: a re-run finds nothing to clear and says so.
            for line in clear_postscripts(target, rolling_armed, false) {
                outln!("{line}");
            }
            return Err(err);
        }
    };
    // The backup goes LAST, after the relink: failing between the sidecar
    // removal and the relink would leave an active profile's live slot a
    // dangling symlink under a bare "remove failed" — a broken login reported
    // as nothing-happened. From here the live slot is already sound, so a
    // failed removal is exactly what its context says and no more.
    let backup_removed = claude::clear_static_backup(target).with_context(|| {
        let state = if removed {
            format!("the long-lived token for '{target}' is cleared")
        } else {
            format!("found no long-lived token in use for '{target}'")
        };
        format!(
            "{state}, but the preserved mint at session-token.static.json remains. Remove it \
             by hand, or re-run"
        )
    })?;
    for line in clear_postscripts(target, false, backup_removed) {
        outln!("{line}");
    }
    Ok(())
}

/// The clear's steps after the `rolling_token` persist, reported in the order
/// the operator must read them: the sidecar's fate, the relink, then the
/// disarm. Split from the command so a failure here can report the persist the
/// caller already made — a plain `?` would return a durable disarm unmentioned,
/// and the next run finds nothing to clear and cannot say it happened.
fn clear_after_persist(
    target: &profile::ProfileName,
    rolling_armed: bool,
    on_disk: &profile::Profile,
) -> Result<bool> {
    // A mis-filled sidecar is EVIDENCE — the anomaly the split exists to
    // detect, and one the operator did not name: the prompt says "the
    // long-lived token", and a rotating pair is precisely not that. Every
    // other removal of a mis-fill moves it aside first; this one does too,
    // and the plain-delete argument on `clear_static_backup` stays scoped to
    // the operator's own mint.
    claude::quarantine_misfilled_sidecar(target)?;
    let removed = claude::clear_session_token(target)?;
    // A clear that removed no sidecar (a flag or a preserved mint alone) opens
    // on what it found rather than claiming a removal.
    let opener = if removed {
        format!("cleared the long-lived token for '{target}'")
    } else {
        format!("found no long-lived token in use for '{target}'")
    };
    let active = load_config()?.is_active(target);
    // Re-read AFTER the clear: `install_source_path` only falls back to
    // `credentials.json` once the sidecar is gone, so this is the store the
    // relink below actually finds.
    let has_login = claude::has_stored_oauth_login(target);
    if active {
        claude::force_link_profile_credentials(target)?;
        if has_login {
            outln!(
                "clauth: {opener} and relinked the live \
                 credentials onto its stored OAuth login."
            );
        } else if on_disk.api_key.is_some() {
            outln!(
                "clauth: {opener} and signed Claude Code \
                 out: it stores no OAuth login, so '{target}' authenticates by api key."
            );
        } else {
            // Reachable only on the flag-only widening (a stored piece with no
            // other login is refused above): claiming an api key the profile
            // does not hold would be this line's own lie.
            outln!(
                "clauth: {opener} and signed Claude Code \
                 out: it stores no login at all now. Run `clauth login {target}` before \
                 switching to it."
            );
        }
    } else if has_login {
        outln!(
            "clauth: {opener}. Its stored OAuth login \
             installs on the next switch:  clauth switch {target}"
        );
    } else if on_disk.api_key.is_some() {
        outln!(
            "clauth: {opener}. It stores no OAuth login, \
             so switching to it authenticates by api key:  clauth switch {target}"
        );
    } else {
        outln!(
            "clauth: {opener}. It stores no login at all \
             now. Run `clauth login {target}` before switching to it."
        );
    }
    // The disarm already landed on disk, so its postscript prints before the
    // caller's backup removal: a failed removal must not swallow it.
    for line in clear_postscripts(target, rolling_armed, false) {
        outln!("{line}");
    }
    Ok(removed)
}

/// The post-clear report, composed as a value so its GATING is pinnable
/// in-process; what each call site prints is pinned through the spawned
/// binary (`tests/static_token_clear_cli.rs`).
fn clear_postscripts(target: &str, rolling_armed: bool, backup_removed: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if rolling_armed {
        lines.push(clear_disarmed_postscript(target));
    }
    if backup_removed {
        lines.push(clear_backup_postscript(target));
    }
    lines
}

/// The report for a clear with nothing to act on: no sidecar, no preserved mint
/// and no rolling flag, read before the prompt and again under the guard.
fn clear_nothing_note(target: &str) -> String {
    format!("clauth: '{target}' holds no long-lived token, so nothing to clear.")
}

/// The pre-prompt warning of what an active account falls back to, single-caller
/// and pinned on content for the reason [`clear_disarm_note`] gives.
fn clear_active_note(target: &str, has_login: bool, has_api_key: bool) -> String {
    if has_login {
        format!(
            "clauth: '{target}' is active. Clearing relinks the live credentials onto its \
             stored OAuth login, and running sessions follow."
        )
    } else if has_api_key {
        format!(
            "clauth: '{target}' is active and stores no OAuth login. Clearing signs Claude Code \
             out, leaving '{target}' on its api key, and running sessions follow."
        )
    } else {
        format!(
            "clauth: '{target}' is active and stores no login at all. Clearing signs Claude Code \
             out, and running sessions follow."
        )
    }
}

#[cfg(test)]
thread_local! {
    /// Test seam: the answer a test's clear command confirms with, standing in
    /// for both the TTY check and the read. Thread-local so a concurrent test's
    /// answer never reaches this thread's command.
    static CLEAR_CONFIRM_ANSWER: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Test-only RAII over [`CLEAR_CONFIRM_ANSWER`], cleared on drop. Tied to the
/// `HomeSandbox` so it cannot outlive the test's home, and `!Send` because the
/// slot is this thread's.
#[cfg(test)]
pub(crate) struct ClearConfirmAnswer<'a>(
    std::marker::PhantomData<(&'a crate::testutil::HomeSandbox, *const ())>,
);

#[cfg(test)]
impl<'a> ClearConfirmAnswer<'a> {
    pub(crate) fn set(_home: &'a crate::testutil::HomeSandbox, answer: &str) -> Self {
        CLEAR_CONFIRM_ANSWER.with(|slot| *slot.borrow_mut() = Some(answer.to_string()));
        Self(std::marker::PhantomData)
    }
}

#[cfg(test)]
impl Drop for ClearConfirmAnswer<'_> {
    fn drop(&mut self) {
        CLEAR_CONFIRM_ANSWER.with(|slot| *slot.borrow_mut() = None);
    }
}

/// The pre-prompt warning that a rolling profile's re-stamping stops with the
/// clear. Single-caller fns, like the arm-report copy and for the same reason:
/// the confirm seam reaches the print in a test, but only a content pin keeps
/// the WORDS, and a deleted print orphans the fn into a dead-code error under
/// `-D warnings`.
fn clear_disarm_note(target: &str) -> String {
    format!("clauth: '{target}' is on the rolling token. Clearing also turns its re-stamping off.")
}

/// The pre-prompt warning that the preserved mint goes with the clear — the
/// only line telling the operator a SECOND, restorable credential is about to
/// be destroyed, which makes it a posture line by the same argument as
/// [`scope_widening_disclosure`].
fn clear_backup_note(target: &str) -> String {
    format!(
        "clauth: the preserved mint at session-token.static.json goes with it. \
         `clauth static-token {target}` will have nothing to restore."
    )
}

/// The post-clear statement that nothing re-stamps a sidecar anymore — the
/// disarm half of the report, and the only confirmation the flag actually
/// moved.
fn clear_disarmed_postscript(target: &str) -> String {
    format!("clauth: rolling-token is off. Nothing re-stamps a sidecar for '{target}' now.")
}

/// The post-clear statement that the preserved mint is destroyed. UNCONDITIONAL
/// on the removal, unlike [`clear_backup_note`], which prints only on the
/// interactive path: a non-TTY stdin refuses without `--yes`, so every scripted
/// clear skips the prompt copy entirely — and a year-scale credential removed
/// with nothing saying so is exactly the silence the disarm postscript already
/// refuses for the flag.
fn clear_backup_postscript(target: &str) -> String {
    format!(
        "clauth: the preserved mint at session-token.static.json is gone. \
         `clauth static-token {target}` has nothing to restore now."
    )
}

/// The both-rosters note `cmd_delete` and `cmd_switch` print when a name
/// resolves in the claude roster and the codex roster: claude-first is the
/// pinned precedence, said out loud rather than resolved silently.
fn codex_collision_note(canonical: &ProfileName, verb: &str) -> String {
    format!("clauth: note: '{canonical}' also names a codex profile. This {verb} the CLAUDE one")
}

/// How `clauth delete` confirms: `--yes`, a prompt read off a terminal's stdin
/// (`R`), or neither, which refuses: a delete is an irreversible
/// `remove_dir_all`, so unlike a reauth a non-TTY stdin or stdout gets no
/// implicit yes.
enum DeleteConfirm<R> {
    Yes,
    Prompt(R),
    Unattended,
}

/// `clauth delete <name> [--yes] [--force]` — remove a profile and all its
/// credentials (the whole on-disk profile dir + state + caches), OAuth or
/// API-key. Prompts `[y/N]` on a TTY unless `--yes`; a non-TTY stdin or stdout
/// must pass `--yes`. A profile held by a live `clauth start` session is
/// refused unless `--force` (independent of `--yes`). If the deleted profile
/// was active, its live `~/.claude/.credentials.json` link and settings.json
/// endpoint are cleared.
fn cmd_delete(name: &str, yes: bool, force: bool) -> Result<()> {
    use std::io::IsTerminal as _;
    // A `BufReader` over `Stdin`, never `StdinLock`: the macOS settle below
    // reads stdin itself, and a lock held across it would block.
    let confirm = if yes {
        DeleteConfirm::Yes
    } else if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        DeleteConfirm::Prompt(std::io::BufReader::new(std::io::stdin()))
    } else {
        DeleteConfirm::Unattended
    };
    delete_confirmed(name, force, confirm)
}

/// [`cmd_delete`] past its terminal check. Over a live login no clauth account
/// stores, which deleting the active account would remove, the prompt asks
/// about that login instead of `[y/N]` while `--yes` and a piped run refuse,
/// all naming the two accounts by email. A `d` answer covers a readable
/// Keychain item holding that same login too, so the delete's settle never
/// asks about it again.
fn delete_confirmed(
    name: &str,
    force: bool,
    mut confirm: DeleteConfirm<impl std::io::BufRead>,
) -> Result<()> {
    platform::init();
    let mut config = load_config()?;
    let Some(canonical) = config.canonical_name(name) else {
        // Not a claude name — a codex profile deletes through its own state
        // file, same confirm gate, same flags.
        return cmd_delete_codex(&config, name, &mut confirm, force);
    };
    let canonical = ProfileName::from(canonical);
    // Same collision note as `cmd_switch`, and it matters more here: the verb
    // is destructive, and silence would read as "the only 'foo' is gone".
    if codex_profiles::CodexState::load().is_ok_and(|s| s.canonical_name(&canonical).is_some()) {
        outln!("{}", codex_collision_note(&canonical, "deletes"));
    }
    #[cfg(test)]
    run_before_delete_claim();
    // A `[proxy]` table clauth cannot read still names an upstream account,
    // and a config.toml clauth cannot classify may hold one: deleting the
    // profile alone would orphan it on the proxy, so refuse before the
    // confirm, deleting nothing.
    let proxy = match crate::profile::stored_proxy_claim_failing_closed(&canonical) {
        crate::profile::ProxyClaim::Account(record) => Some(record),
        crate::profile::ProxyClaim::None => None,
        crate::profile::ProxyClaim::Unreadable => {
            return Err(actions::unreadable_proxy_record(&canonical));
        }
        crate::profile::ProxyClaim::Unclassifiable => {
            return Err(actions::unclassifiable_proxy_config(&canonical));
        }
    };
    let was_active = config.is_active(&canonical);
    // A read error asks nothing here: the delete's hold reads again and fails
    // closed on it.
    let mut answer = if was_active && claude::live_login_would_be_lost(&canonical).unwrap_or(false)
    {
        match confirm_unsaved_login_delete(&canonical, &mut confirm)? {
            Some(answer) => answer,
            None => return Ok(()),
        }
    } else if confirm_profile_delete(&canonical, proxy.as_ref(), &mut confirm)? {
        actions::UnsavedLoginAnswer::Unasked
    } else {
        return Ok(());
    };
    // The unsaved-login question does not name a proxy account's upstream
    // delete, so its `d` still meets that confirm.
    if proxy.is_some()
        && answer != actions::UnsavedLoginAnswer::Unasked
        && !confirm_profile_delete(&canonical, proxy.as_ref(), &mut confirm)?
    {
        return Ok(());
    }
    let yes = matches!(confirm, DeleteConfirm::Yes);
    // Deleting the active profile signs the live slot out, adopting nothing.
    // Settled ahead of a proxy account's upstream delete, so a refused or
    // cancelled settle deletes nothing anywhere.
    #[cfg(target_os = "macos")]
    let _placed = settle_bare_item_for_cli(
        &mut config,
        was_active.then_some(claude::BareItemWriter::SignOutOnly),
        answer,
    )?;
    loop {
        // Taken per attempt and dropped before the re-ask below: the question's
        // `/profile` probe and the human's wait must not keep a peer's token
        // rotation out.
        let rotation = actions::rotation_guard_for_mutation(&canonical)?;
        // A proxy account deletes through its proxy: every local refusal is
        // decided first, then the proxy deletes the account (unreachable →
        // refuse naming it, deleting NOTHING), then the profile goes
        // ([`actions::delete_proxy_profile`]).
        let outcome = match &proxy {
            Some(record) => actions::delete_proxy_profile(
                &mut config,
                &canonical,
                force,
                &rotation,
                record,
                answer,
            ),
            None => actions::delete_profile(&mut config, &canonical, force, &rotation, answer),
        };
        drop(rotation);
        match outcome {
            Ok(()) => break,
            // A login landed after the question. `--yes` refuses as it would
            // have there; a terminal asks about the new login, the way the
            // switch prompt re-asks, and a closed stdin aborts.
            Err(e) => match e.downcast::<actions::UnsavedLiveLogin>() {
                Ok(refused) if yes => {
                    return Err(anyhow::Error::new(UnsavedLoginYesRefusal::read(
                        &refused.name,
                    )));
                }
                Ok(_) => match confirm_unsaved_login_delete(&canonical, &mut confirm)? {
                    Some(next) => answer = next,
                    None => return Ok(()),
                },
                Err(e) => return Err(e),
            },
        }
    }
    match (&proxy, was_active) {
        (Some(record), true) => outln!(
            "clauth: deleted profile '{canonical}' and its account on proxy {:?} (was \
             active; live credentials cleared).",
            record.service.as_str()
        ),
        (Some(record), false) => outln!(
            "clauth: deleted profile '{canonical}' and its account on proxy {:?}.",
            record.service.as_str()
        ),
        (None, true) => {
            outln!("clauth: deleted profile '{canonical}' (was active; live credentials cleared).")
        }
        (None, false) => outln!("clauth: deleted profile '{canonical}'."),
    }
    Ok(())
}

/// The `delete` confirm gate, one spelling for both harnesses: `--yes` skips,
/// a terminal prompts `[y/N]`, anything else refuses. `Ok(false)` is the clean
/// abort.
fn confirm_profile_delete(
    canonical: &str,
    proxy: Option<&crate::profile::ProxyAccount>,
    confirm: &mut DeleteConfirm<impl std::io::BufRead>,
) -> Result<bool> {
    let input = match confirm {
        DeleteConfirm::Yes => return Ok(true),
        DeleteConfirm::Unattended => return Err(unattended_delete_refusal(canonical)),
        DeleteConfirm::Prompt(input) => input,
    };
    out!("{}", delete_prompt(canonical, proxy));
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    if !reauth_confirmed(&answer) {
        outln!("clauth: aborted. '{canonical}' left in place.");
        return Ok(false);
    }
    Ok(true)
}

/// The delete's confirm question. A proxy account's names the upstream half
/// too: `--yes` there also deletes the account on the proxy, which drops its
/// provider login.
fn delete_prompt(canonical: &str, proxy: Option<&crate::profile::ProxyAccount>) -> String {
    match proxy {
        None => format!("clauth: delete profile '{canonical}' and all its credentials? [y/N] "),
        Some(record) => format!(
            "clauth: delete profile '{canonical}', its credentials, and its account on proxy \
             {:?} (this also signs that account out of its provider)? [y/N] ",
            record.service.as_str()
        ),
    }
}

/// The refusal of a delete with no terminal to prompt on and no `--yes`.
fn unattended_delete_refusal(canonical: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "refusing to delete '{canonical}' without confirmation; pass --yes for a non-interactive delete"
    )
}

/// `clauth delete`'s unsaved-login refusal prints as one `clauth: `
/// sentence and exits 1 with no `Error:` line; every other error keeps
/// [`exit_code`]'s rendering.
fn report_delete_refusal(outcome: Result<()>) -> Result<()> {
    outcome.map_err(|e| match e.downcast::<UnsavedLoginYesRefusal>() {
        Ok(refusal) => {
            errln!("clauth: {refusal}");
            anyhow::Error::new(FailureReported)
        }
        Err(e) => e,
    })
}

/// The `delete` gate over a live login no clauth account stores: `--yes` and a
/// piped run refuse naming both accounts and the terminal route, a terminal
/// asks `d`/`c` about that login, and anything else refuses as
/// [`confirm_profile_delete`] does. The emails are read before anything
/// prints. `d` answers for the login the question read; `c`, any other line or
/// a closed stdin is the clean abort (`None`).
fn confirm_unsaved_login_delete(
    canonical: &ProfileName,
    confirm: &mut DeleteConfirm<impl std::io::BufRead>,
) -> Result<Option<actions::UnsavedLoginAnswer>> {
    let input = match confirm {
        // A piped run has no terminal to ask on; the `--yes` sentence names
        // the terminal route as the way to choose.
        DeleteConfirm::Yes | DeleteConfirm::Unattended => {
            anyhow::bail!(UnsavedLoginYesRefusal::read(canonical));
        }
        DeleteConfirm::Prompt(input) => input,
    };
    let live = claude::read_live_login_file();
    let emails = {
        // The live login's `/profile` probe is a network call.
        let _spinner = spinner::Spinner::start("clauth: looking up the unsaved login's account");
        actions::UnsavedLoginEmails::read(canonical, live.creds.as_ref())
    };
    outln!(
        "clauth: ~/.claude holds a login no clauth account has saved, and deleting '{canonical}' removes it"
    );
    for row in emails.rows(canonical) {
        outln!("{row}");
    }
    outln!("  d  delete   delete '{canonical}' anyway; the unsaved login is lost for good");
    outln!("  c  cancel   leave everything as it is");
    outln!("  tip: save it first with:  clauth capture <name>");
    out!("choose [d/c]: ");
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    if answer.trim().eq_ignore_ascii_case("d") {
        return Ok(Some(actions::UnsavedLoginAnswer::Discard(live.fingerprint)));
    }
    outln!("clauth: aborted. '{canonical}' left in place.");
    Ok(None)
}

/// `clauth delete <name> --yes` refused over a live login no clauth account
/// stores: the delete would remove that login's only copy. Its `Display` is the
/// whole sentence.
#[derive(Debug)]
struct UnsavedLoginYesRefusal {
    name: ProfileName,
    emails: actions::UnsavedLoginEmails,
}

impl UnsavedLoginYesRefusal {
    /// The refusal over the live login as it reads now.
    fn read(name: &ProfileName) -> Self {
        let live = claude::read_claude_credentials().ok().flatten();
        // The live login's `/profile` probe is a network call.
        let _spinner = spinner::Spinner::start("clauth: looking up the unsaved login's account");
        Self {
            emails: actions::UnsavedLoginEmails::read(name, live.as_ref()),
            name: name.clone(),
        }
    }
}

impl std::fmt::Display for UnsavedLoginYesRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { name, emails } = self;
        write!(
            f,
            "~/.claude holds a login no clauth account has saved (live login: {}; '{name}': {}); \
             not deleting '{name}', so that login is not lost; save it first with:  clauth \
             capture <name>, or run the delete in a terminal without --yes to choose",
            emails.live_or_unknown(),
            emails.account_or_unknown(),
        )
    }
}

impl std::error::Error for UnsavedLoginYesRefusal {}

/// The CLI's `--force` tail on the codex live-session refusal: the typed
/// refusal plus the escape hatch, as one leaf sentence. The wrapped refusal
/// itself has no chain (its `Display` is the whole sentence), so this wrapper
/// carries no `source()` — a chain would print the refusal twice under
/// `{e:?}` (`Caused by:` repeating the base sentence the tail already holds).
#[derive(Debug)]
struct CodexLiveSessionTail(actions::CodexLiveSession);

impl std::fmt::Display for CodexLiveSessionTail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}, pass --force to remove it anyway", self.0)
    }
}

impl std::error::Error for CodexLiveSessionTail {}

/// The codex leg of [`cmd_delete`]: resolve against the codex roster, then the
/// same confirm gate, the same rotation guard, and the codex delete. The
/// postscript names what a codex profile installs globally — the slot(s) clauth
/// linked onto it — when the delete detached them, saying per slot what became
/// of the operator's own codex.
fn cmd_delete_codex(
    config: &AppConfig,
    name: &str,
    confirm: &mut DeleteConfirm<impl std::io::BufRead>,
    force: bool,
) -> Result<()> {
    let Some(canonical) = codex_profiles::CodexState::load()?.canonical_name(name) else {
        return Err(unknown_profile_error(config, name));
    };
    if !confirm_profile_delete(&canonical, None, confirm)? {
        return Ok(());
    }
    let rotation = actions::rotation_guard_for_mutation(&ProfileName::from(canonical.as_str()))?;
    // The shared refusal sentence names no CLI flag; this caller's escape hatch
    // is `--force`, appended only to the TYPED live-session refusal (never a
    // second `has_live_session` read, which would tag an unrelated failure with
    // a flag that cannot fix it).
    let detachment = actions::delete_codex_profile(&canonical, force, &rotation).map_err(|e| {
        match e.downcast::<actions::CodexLiveSession>() {
            // Raised only when `force` is false (`delete_codex_profile`'s
            // guard), so an `Ok` here is always the tail-bearing refusal.
            Ok(session) => anyhow::Error::new(CodexLiveSessionTail(session)),
            Err(e) => e,
        }
    })?;
    outln!("clauth: removed codex profile '{canonical}'.");
    for (_, body) in actions::codex_detach_postscript(&detachment) {
        outln!("clauth: {body}");
    }
    Ok(())
}

/// The one disabled-account sentence every refusal renders: `clauth switch`,
/// `POST /api/v1/switch`, `clauth start`, and the sessions route all answer it.
pub(crate) fn disabled_account_refusal(name: &ProfileName) -> String {
    format!("'{name}': account is disabled")
}

/// Refuse `name` as a switch/start target when it's user-disabled. Called by
/// [`cmd_switch`] and [`cmd_start`] as a friendly early check, and by
/// `start::run_for_code` — the authoritative chokepoint every session-spawn
/// path (`cmd_start`, `sessions_cli::run_resume_with`) funnels through — so
/// all three
/// callers share one message instead of drifting.
fn refuse_if_disabled(config: &AppConfig, name: &ProfileName) -> Result<()> {
    if config.find(name).is_some_and(|p| p.is_disabled()) {
        return Err(crate::start::StartRefusal::Disabled { name: name.clone() }.into());
    }
    Ok(())
}

/// `clauth rename <profile> <new> [--dry-run]` — the Setup tab's rename from
/// the shell. No confirm gate, same as the Setup tab: nothing is removed. A
/// name that `validate_new_name` now refuses can't be renamed back to, though.
/// `--dry-run` prints the plan and refuses the same way, changing nothing.
fn cmd_rename(name: &str, new_name: &str, dry_run: bool) -> Result<()> {
    platform::init();
    let mut config = if dry_run {
        crate::profile::read_config()?
    } else {
        load_config()?
    };
    let old = resolve_or_bail(&config, name, "rename")?;
    // A stored roster name is not re-validated on load, so a hand edit can
    // leave a control byte in it; the lines below spell it escaped.
    let old_shown = crate::format::escape_unless(old.as_str(), crate::actions::is_name_char);

    let new_name = new_name.trim();
    if new_name == old.as_str() {
        outln!("clauth: '{old_shown}' already has that name.");
        return Ok(());
    }
    actions::validate_profile_name(
        new_name,
        crate::harness::Harness::Claude,
        Some(old.as_str()),
    )?;
    let new = ProfileName::from(new_name);
    let new_shown = crate::format::escape_unless(new.as_str(), crate::actions::is_name_char);

    if dry_run {
        let plan = actions::plan_rename(&old, &new)?;
        print_rename_plan(&old_shown, &new_shown, &plan);
        return Ok(());
    }

    // Renaming the active profile relinks the live slot, the same settle
    // `commit_rename` runs before its relink.
    #[cfg(target_os = "macos")]
    let _placed = {
        let was_active = config.is_active(&old);
        let placed = settle_bare_item_for_cli(
            &mut config,
            was_active.then_some(claude::BareItemWriter::Rename),
            actions::UnsavedLoginAnswer::Unasked,
        )?;
        // The settle's prompt can save an unplaced login under the name typed
        // here, so the check above may no longer hold.
        actions::validate_profile_name(
            new_name,
            crate::harness::Harness::Claude,
            Some(old.as_str()),
        )?;
        placed
    };
    let rotation = actions::rotation_guard_for_mutation(&old)?;
    actions::rename_profile(&mut config, &old, &new, &rotation)?;
    outln!("clauth: renamed '{old_shown}' to '{new_shown}'.");
    Ok(())
}

/// A path as a dry run's plan line shows it: each component goes through
/// [`crate::format::escape_unless`] with the same [`crate::actions::is_name_char`]
/// keep set the plan head spells an account name with, while roots, drive
/// prefixes and separators stay path syntax.
fn plan_path(path: &std::path::Path) -> String {
    use std::path::Component;
    let mut shown = String::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                shown.push_str(&component.as_os_str().to_string_lossy());
            }
            _ => {
                if !shown.is_empty() && !shown.ends_with(std::path::MAIN_SEPARATOR) {
                    shown.push(std::path::MAIN_SEPARATOR);
                }
                shown.push_str(&crate::format::escape_unless(
                    &component.as_os_str().to_string_lossy(),
                    crate::actions::is_name_char,
                ));
            }
        }
    }
    shown
}

/// `clauth rename --dry-run`'s report: one line per step the rename would
/// take, under a head that says nothing changed.
fn print_rename_plan(old_shown: &str, new_shown: &str, plan: &actions::RenamePlan) {
    outln!("clauth: dry run, would rename '{old_shown}' to '{new_shown}' (nothing changed):");
    for tree in &plan.supervisors {
        outln!("  stop the background supervisor of {}", plan_path(tree));
    }
    if plan.gateway_token {
        outln!("  move the gateway client token to '{new_shown}'");
    }
    match &plan.dir_move {
        actions::DirMove::Move { from, to } => {
            outln!("  move {} to {}", plan_path(from), plan_path(to));
        }
        actions::DirMove::AlreadyMoved => {
            outln!("  finish an earlier rename whose directory already moved");
        }
        actions::DirMove::Nothing => {}
    }
    if plan.repoints_link {
        outln!("  repoint the live credentials link into the moved directory");
    }
    outln!("  update profiles.toml: {}", plan.references.join(", "));
    if plan.relinks {
        outln!("  relink the live credentials to '{new_shown}'");
    }
}

/// `clauth disable <name> [--yes|-y]` — mark `name` as user-disabled
/// ([`actions::disable_profile`]): invisible to the fallback chain, the usage
/// scheduler, and the daemon status feed by default, while its dir and
/// credentials stay on disk untouched. Refuses when `name` is the active
/// profile or holds a live `clauth start` session (each names its own
/// blocker). Prompts `[y/N]` on a TTY unless `--yes`; a non-TTY stdin or
/// stdout must pass `--yes`, mirroring [`cmd_delete`]'s confirm policy.
/// Already-disabled is a no-op — reported, not refused, and never prompted.
fn cmd_disable(name: &str, yes: bool) -> Result<()> {
    platform::init();
    let mut config = load_config()?;
    let canonical = resolve_or_bail(&config, name, "disable")?;

    if config.find(&canonical).is_some_and(|p| p.is_disabled()) {
        outln!("clauth: '{canonical}' is already disabled.");
        return Ok(());
    }

    if !yes {
        use std::io::IsTerminal as _;
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            anyhow::bail!(
                "refusing to disable '{canonical}' without confirmation; pass --yes for a non-interactive run"
            );
        }
        out!(
            "clauth: disable profile '{canonical}'? it drops out of auto-switch and usage \
             polling until re-enabled. [y/N] "
        );
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !reauth_confirmed(&answer) {
            outln!("clauth: aborted. '{canonical}' left unchanged.");
            return Ok(());
        }
    }

    actions::disable_profile(&mut config, &canonical)?;
    outln!("clauth: disabled '{canonical}'.");
    Ok(())
}

/// `clauth enable <name>` — clear `name`'s disabled flag
/// ([`actions::enable_profile`]), restoring it to every operational surface.
/// No other side effects. Already-enabled is a no-op — reported, not refused.
fn cmd_enable(name: &str) -> Result<()> {
    platform::init();
    let mut config = load_config()?;
    let canonical = resolve_or_bail(&config, name, "enable")?;
    if actions::enable_profile(&mut config, &canonical)? {
        outln!("clauth: enabled '{canonical}'.");
    } else {
        outln!("clauth: '{canonical}' is already enabled.");
    }
    Ok(())
}

fn cmd_switch(name: &str) -> Result<()> {
    platform::init();
    let config = load_config()?;
    let Some(canonical) = config.canonical_name(name) else {
        // Not a claude name — a codex profile switches its own harness's
        // active slot, with no live install to perform (session-boundary).
        if let Some(canonical) = codex_profiles::CodexState::load()?.canonical_name(name) {
            let repointed = actions::switch_codex_profile(&canonical)?;
            outln!("clauth: switched codex to '{canonical}'");
            if let Some(slot) = repointed {
                outln!("clauth: {} now follows '{canonical}'", slot.display());
                // Only a moved link can leave codex's daemon behind: an
                // operator's own login file is not ours to call stale.
                if let Some(note) = slot.parent().and_then(crate::codex_daemon::switch_note) {
                    outln!("{note}");
                }
            }
            return Ok(());
        }
        return Err(unknown_profile_error(&config, name));
    };
    let canonical = ProfileName::from(canonical);
    // One namespace is enforced at creation, not against hand-edited state.
    if codex_profiles::CodexState::load().is_ok_and(|s| s.canonical_name(&canonical).is_some()) {
        outln!("{}", codex_collision_note(&canonical, "switches"));
    }
    refuse_if_disabled(&config, &canonical)?;
    actions::switch_profile_cli(config, &canonical, std::io::stdin().lock())
}

/// `clauth rolling-token <profile>` — serve this profile's sessions a bearer
/// re-stamped from its own usage chain.
///
/// Flips the flag, pre-clears a mis-filled sidecar (quarantining the evidence
/// first), then arms the sidecar through the same decision table the switch-in
/// gate uses. Reinstalls live when the profile is active, so a running `claude`
/// picks the new bearer up on its next request.
fn cmd_rolling_token(name: &str) -> Result<()> {
    let config = load_config()?;
    let canonical = resolve_or_bail(&config, name, "rolling-token")?;
    // Unreachable by contract — `resolve_or_bail` just proved membership — so
    // this arm is a defensive seam, not a user-facing path (the user-facing
    // not-found already exited 2 above).
    let Some(profile) = config.find(&canonical) else {
        anyhow::bail!("profile '{canonical}' vanished between resolve and read");
    };
    actions::refuse_token_mode_on_proxy(profile)?;
    // Same gate `start` and `switch` take. A disabled profile is off every
    // operational surface, the re-stamp timer included, so arming one produces
    // a bearer that dies in hours with nothing behind it. The shared pre-arm
    // half re-checks this off its own fresh read; this early check answers
    // before the settle below runs.
    refuse_if_disabled(&config, &canonical)?;
    // The pre-arm half: every refusal, the plan warning fact and the
    // mis-fill quarantine run BEFORE the settle below, so a refused switch
    // settles nothing, and the two warning lines describe facts that were
    // true before the arm — they print first on an arm failure too.
    let pre = match actions::precheck_rolling_token(&canonical) {
        Ok(pre) => {
            if pre.plan_incapable {
                outln!("{}", plan_incapable_warning(&canonical));
            }
            if pre.quarantined_misfill {
                outln!("{}", misfill_quarantined_line(&canonical));
            }
            pre
        }
        Err(failure) => {
            if failure.plan_incapable {
                outln!("{}", plan_incapable_warning(&canonical));
            }
            if failure.quarantined_misfill {
                outln!("{}", misfill_quarantined_line(&canonical));
            }
            match failure.refusal {
                actions::RollingArmRefusal::Open(e) => return Err(e),
                refusal => return Err(anyhow::anyhow!("{}", refusal.sentence(&canonical))),
            }
        }
    };
    // Above the arm, whose gate refreshes the chain an unsaved bare-item
    // login may have succeeded, and before the arm half below can touch the
    // flag, so a refused settle leaves nothing to roll back. Above the guard
    // too: the settle takes no lock of ours.
    #[cfg(target_os = "macos")]
    let mut config = config;
    #[cfg(target_os = "macos")]
    let _placed = if config.is_active(&canonical) {
        let writer = claude::BareItemWriter::Switch;
        let settle =
            claude::settle_bare_keychain_item(writer).map_err(actions::report_failed_cli_settle)?;
        Some(actions::bare_item_placement_for_cli(
            &mut config,
            writer,
            settle,
            actions::UnsavedLoginAnswer::Unasked,
        )?)
    } else {
        None
    };
    // The arm half: the flag persist, the arm and the rollback.
    let report = match actions::arm_rolling_token(pre, oauth::refresh_result) {
        Ok(report) => report,
        Err(failure) => {
            if let Some(save_err) = &failure.rollback_stranded {
                errln!("{}", rollback_stranded_warning(&canonical, save_err));
            }
            match failure.refusal {
                actions::RollingArmRefusal::Open(e) => return Err(e),
                refusal => return Err(anyhow::anyhow!("{}", refusal.sentence(&canonical))),
            }
        }
    };
    // The report lines FIRST, then the live install: a failed relink still
    // tells the operator the arm landed (and the flag stays on), then exits
    // non-zero.
    print_rolling_arm_report(&canonical, &report);
    if report.active {
        claude::force_link_profile_credentials(&canonical)?;
        outln!("{}", installed_live_line());
    } else {
        outln!("{}", next_switch_install_line(&canonical));
    }
    Ok(())
}

/// The stdout warning for a chain captured without
/// `user:profile`/`subscriptionType`: the minted bearers still authenticate
/// but may not unlock plan-gated models, so the roll proceeds and this line
/// says what is lost. A separate fn so the copy is unit-pinned and a deleted
/// print orphans it into a dead-code error.
fn plan_incapable_warning(canonical: &ProfileName) -> String {
    format!(
        "clauth: warning: the usage chain for '{canonical}' is missing the user:profile \
         scope or a subscriptionType stamp. Rolling tokens may not unlock plan-gated \
         models. A fresh `clauth login {canonical}` browser sign-in fixes that."
    )
}

/// The stdout line for a mis-filled sidecar the arm quarantined first: the
/// evidence is preserved under the profile's quarantine/ dir before the
/// overwrite. A separate fn so the copy is unit-pinned and a deleted print
/// orphans it into a dead-code error.
fn misfill_quarantined_line(canonical: &ProfileName) -> String {
    format!("clauth: {}", actions::misfill_quarantined_body(canonical))
}

/// The production printer of the arm's report lines, off the classification
/// the arm half made — the same fn the tests call, so a word edited in a
/// line reds a pin rather than drifting. The install lines stay with the
/// caller: the live install runs between this print and them.
fn print_rolling_arm_report(canonical: &ProfileName, report: &actions::RollingArmReport) {
    match &report.outcome {
        actions::RollingArmOutcome::Armed {
            scopes,
            plan,
            daemon,
        } => {
            outln!(
                "{}",
                rolling_token_armed_line(canonical, scopes, plan, *daemon)
            );
            outln!("{}", scope_widening_disclosure(canonical));
        }
        actions::RollingArmOutcome::MintKept => {
            outln!("{}", rolling_token_mint_kept_line(canonical));
        }
    }
}

/// The armed report line: what sessions now hold, read off the arm's
/// classification rather than assumed. A separate fn so the copy is
/// unit-pinned and a deleted print orphans it into a dead-code error.
fn rolling_token_armed_line(
    canonical: &ProfileName,
    scopes: &[String],
    plan: &Option<String>,
    daemon: crate::daemon::DaemonHealth,
) -> String {
    // The re-stamp promise is the DAEMON's to keep, so it is only made when
    // one is actually there to keep it.
    let restamp = restamp_promise(daemon);
    format!(
        "clauth: rolling token armed for '{canonical}'. Sessions now hold the \
         usage chain's access token: {} scope(s){}{}, and no refresh token. \
         {restamp}",
        scopes.len(),
        if scopes.is_empty() {
            String::new()
        } else {
            format!(" ({})", scopes.join(", "))
        },
        if let Some(plan) = plan {
            format!(", plan {plan}")
        } else {
            String::new()
        },
    )
}

/// The mint-kept report line: the gate was ready but the chain could not be
/// read, so sessions stay on the static mint while the flag's rotation hook
/// re-stamps on its next pass. A separate fn so the copy is unit-pinned and
/// a deleted print orphans it into a dead-code error.
fn rolling_token_mint_kept_line(canonical: &ProfileName) -> String {
    format!(
        "clauth: '{canonical}' usage chain could not be read just now, so \
         sessions stay on the static mint. The flag is set. The daemon \
         re-stamps on its next rotation."
    )
}

/// The install line for the active account's live install. A separate fn so
/// the copy is unit-pinned and a deleted print orphans it into a dead-code
/// error.
fn installed_live_line() -> String {
    "clauth: installed live. New sessions run on it immediately.".to_string()
}

/// The install line for an idle account: the arm lands on the next switch.
/// A separate fn so the copy is unit-pinned and a deleted print orphans it
/// into a dead-code error.
fn next_switch_install_line(canonical: &ProfileName) -> String {
    format!("clauth: it installs on the next switch:  clauth switch {canonical}")
}

/// The warning for a failed arm whose ROLLBACK also failed to save: the flag
/// is durably on with nothing armed, and this line is the only thing telling
/// the operator that state exists and how to leave it. The body lives in
/// `actions::rollback_stranded_warning_body` (the TUI toasts it without the
/// prefix); this wrapper is the CLI's `clauth: warning: ` spelling, kept as
/// a separate fn so the copy is unit-pinned and a deleted print orphans it
/// into a dead-code error — the warning is best-effort by design (the arming
/// error still propagates), which is exactly what made it silently deletable.
fn rollback_stranded_warning(canonical: &str, save_err: &anyhow::Error) -> String {
    format!(
        "clauth: warning: {}",
        actions::rollback_stranded_warning_body(canonical, save_err)
    )
}

/// The re-stamp promise `rolling_token_armed_line` closes on — the DAEMON's
/// to keep, so each health state gets its own claim and none may stand in for
/// another: `Fresh` promising while no daemon runs is the arm reading as
/// durable when nothing will re-stamp it, and `Absent`'s warning on a healthy
/// daemon buries the one real signal in noise. A separate fn so the three
/// arms are unit-pinned as DISTINCT — measured interchangeable before.
fn restamp_promise(health: crate::daemon::DaemonHealth) -> &'static str {
    match health {
        // Best-effort probe: an error reads Absent by design, so the
        // claim is hedged rather than absolute.
        crate::daemon::DaemonHealth::Absent => {
            "No daemon appears to be running. Nothing re-stamps it until \
             `clauth daemon` starts."
        }
        crate::daemon::DaemonHealth::Stale => {
            "A daemon is present but its feed looks stale. Check \
             `clauth daemon --status` or re-stamps may not land."
        }
        crate::daemon::DaemonHealth::Fresh => "The daemon re-stamps it before it expires.",
    }
}

/// The security disclosure printed after a confirmed arm — the ENTIRE
/// user-facing statement that the session credential just got wider, and the
/// way back. There is deliberately no confirm prompt (a security prompt on a
/// repeatable command gets clicked through), so this line plus the SECURITY.md
/// row IS the feature's disclosure posture: a separate fn so the copy is
/// unit-pinned and a deleted print orphans it into a dead-code error, making
/// the one copy hole that would be a posture change a compile failure instead.
fn scope_widening_disclosure(canonical: &str) -> String {
    format!(
        "clauth: that is wider than the setup-token mint it supersedes, which carried \
         two. Anything that can read this profile's session credential can now use \
         every one of those scopes. `clauth static-token {canonical}` puts the mint \
         back."
    )
}

/// `clauth static-token <profile>` — put the preserved `claude setup-token`
/// mint back in front of sessions.
///
/// The inverse of `rolling-token`: flips the flag and restores the backup. Not
/// gated on the profile being enabled — walking a disabled profile back to a
/// mint that needs no re-stamping is always allowed.
fn cmd_static_token(name: &str) -> Result<()> {
    #[cfg_attr(
        not(target_os = "macos"),
        allow(unused_mut, reason = "the macOS settle saves into it")
    )]
    let mut config = load_config()?;
    let canonical = resolve_or_bail(&config, name, "static-token")?;
    if let Some(profile) = config.find(&canonical) {
        actions::refuse_token_mode_on_proxy(profile)?;
    }
    // An active profile is relinked below; the settle takes no lock of ours.
    #[cfg(target_os = "macos")]
    let _placed = {
        let writes = config.is_active(&canonical);
        settle_bare_item_for_cli(
            &mut config,
            writes.then_some(claude::BareItemWriter::Switch),
            actions::UnsavedLoginAnswer::Unasked,
        )?
    };
    // The whole restore (flag flip + mint restore) serializes on the profile's
    // rotation guard: without it, a concurrent rotation that still sees the
    // flag set can re-stamp the sidecar AFTER the restore, leaving the flag
    // off, an hours-horizon live credential, and no backup.
    // NOT a contention hint: `RotationGuard::acquire` ends in a BLOCKING
    // `File::lock()`, so a sibling refresh makes this WAIT rather than fail.
    // Arriving at the error means the lock file could not be created or opened
    // — a filesystem or permissions problem under `~/.clauth` — and the
    // original error says which, so it is kept rather than replaced.
    #[cfg(test)]
    run_before_token_mode_guard();
    let guard = runtime::RotationGuard::acquire(&canonical)
        .with_context(|| format!("could not lock '{canonical}' to restore its static token"))?;
    // The refusal above read a snapshot from before this wait: a record that
    // landed since is refused on a read under the guard, before anything of
    // the account moves.
    actions::refuse_token_mode_on_proxy(&profile::load_profile(&canonical)?)?;
    // The relink below puts the install source in front of Claude Code, the
    // store whenever the mint does not restore: a staged pair lands first.
    #[cfg(test)]
    run_before_token_mode_landing();
    oauth::land_stage_for_install(&canonical, &guard)
        .map_err(|refused| anyhow::anyhow!("{}", refused.text_with_status()))?;
    // Asked again after the landing, as the clear does: the record's writer
    // takes no rotation guard, so it can land during the landing, and every
    // write below follows this read.
    actions::refuse_token_mode_on_proxy(&profile::load_profile(&canonical)?)?;
    // Flag OFF first, before the restore is known to land — DELIBERATE, and
    // load-bearing for every bail arm below, none of which rolls it back. The
    // command's primary effect is the disarm: with the flag still on, the
    // daemon's next scan re-stamps a rolling bearer over the very mint the
    // failure copy tells the operator to capture, so their fresh
    // `--setup-token` login visibly "doesn't take". With it off, the
    // prescribed re-mint lands and stays. The cost is owned where it bites:
    // the rolling-bearer bail says in so many words that this command is what
    // stopped the re-stamping.
    //
    // Written onto a fresh DISK read, never the pre-acquire config snapshot:
    // the blocking acquire above can WAIT out an in-flight rotation, and
    // writing the snapshot back would rewind any config edit that landed
    // meanwhile.
    profile::update_profile_config(&canonical, |p| {
        p.rolling_token = false;
        Ok(())
    })?;
    let is_active = load_config()?.is_active(&canonical);
    // The flag flip above is already durable, so a restore that ERRORS (the
    // backup unreadable, the sidecar unwritable) must own that state the same
    // way the bail arms below do — a raw filesystem error here read as though
    // the command had done nothing.
    let restored = claude::restore_static_mint(&canonical).with_context(|| {
        format!(
            "'{canonical}' is off the rolling token now, but its preserved mint could not \
             be restored. Fix the file problem, then re-run `clauth static-token {canonical}`"
        )
    })?;
    if restored {
        outln!("clauth: '{canonical}' is back on its static long-lived mint.");
        if is_active {
            claude::force_link_profile_credentials(&canonical)?;
            outln!("clauth: reinstalled live.");
        }
        return Ok(());
    }
    // Nothing was restored. What that MEANS depends on what the sidecar holds,
    // and the states do not deserve one verdict: a profile already on its mint
    // is a successful no-op, while a rolling bearer left with nothing
    // re-stamping it is a failed restore a script must see as non-zero.
    let backup_exists = claude::static_backup_path(&canonical)?.exists();
    // A backup that exists but did not restore is an EXPIRED backup
    // (`restore_static_mint` refuses to install a dead mint, and quarantines
    // away anything that is not a mint at all) — every FAILING verdict below
    // names it when present, or the operator hunts for a file that is right
    // there. The no-op success stays quiet: nothing about a dead backup
    // changes what that verdict reports.
    let backup_note = if backup_exists {
        " An expired preserved backup is on disk and was left in place."
    } else {
        ""
    };
    match claude::sidecar_summary(&canonical) {
        Some((claude::SidecarKind::Mint, token)) => {
            // The clock check the no-op verdict must make: "already on its
            // mint" is only a success while the mint is alive — an expired
            // one signs sessions out on the next switch, which is a failed
            // restore whatever the file layout says. Alive on the SAME grace
            // the restore rule uses (`BACKUP_EXPIRY_GRACE_MS`, Claude Code's
            // own five-minute refresh threshold): identical bytes must not
            // read as dead in the backup slot and fine in the live one.
            if token.expires_at.is_some_and(|exp| {
                crate::usage::now_ms() as i64 + claude::BACKUP_EXPIRY_GRACE_MS >= exp
            }) {
                anyhow::bail!(
                    "'{canonical}' is off the rolling token, but the static mint in its \
                     sidecar has EXPIRED (or sits inside Claude Code's own five-minute \
                     refresh window) and there is nothing to restore over it.{backup_note} \
                     Re-mint with `clauth login {canonical} --setup-token`."
                )
            }
            outln!(
                "clauth: '{canonical}' is already on its static long-lived mint. The \
                 rolling token is off. Nothing to restore."
            );
            Ok(())
        }
        Some((claude::SidecarKind::Rolling, _)) => {
            anyhow::bail!(
                "'{canonical}' is off the rolling token now, but there was no live static \
                 mint to restore.{backup_note} The last rolling bearer serves until it \
                 expires, and this command is what stopped its re-stamping. Capture a \
                 fresh long-lived login with `clauth login {canonical} --setup-token`."
            )
        }
        Some((claude::SidecarKind::Misfilled, _)) => {
            anyhow::bail!(
                "'{canonical}' sidecar holds a rotating pair (mis-filled), so the split is \
                 disengaged and there is no live static mint to restore.{backup_note} \
                 Re-capture with `clauth login {canonical} --setup-token`."
            )
        }
        None => {
            anyhow::bail!(
                "'{canonical}' has no session-token sidecar and no live preserved mint. \
                 Sessions run on the rotating pair.{backup_note} Capture a long-lived login \
                 with `clauth login {canonical} --setup-token`."
            )
        }
    }
}

/// `clauth __api-key <profile>` — the body CC's `apiKeyHelper` invokes for
/// an api-key profile. Loads the key from the profile's
/// `config.toml` (0o600) and prints it to stdout. The key is static: this
/// path never mints or rotates it, every call prints the same stored value
/// until the profile's key is re-captured or cleared, and a copied value
/// keeps working across any number of child sessions — the crate's
/// single-use chain is codex's refresh token, never an api key. The key
/// never reaches argv (the helper command line carries only the profile
/// name) nor the spawned CC process's env (the runtime `settings.json`
/// writes `apiKeyHelper`, not `env.ANTHROPIC_AUTH_TOKEN`). Fails closed
/// with no stdout if the profile is missing or carries no api_key, so a
/// misconfigured helper surfaces as a 401, not a silent leak of some other
/// value.
fn cmd_api_key(name: &str) -> Result<()> {
    let key = api_key_for_profile(name)?;
    // `api_key_for_profile` returns Ok(Some) only when the key is non-empty;
    // Ok(None) means the profile has no stored key to print, so the helper
    // must fail closed rather than emit a blank line CC would send as a
    // credential.
    let Some(key) = key else {
        anyhow::bail!("profile '{name}' has no api_key");
    };
    let mut stdout = std::io::stdout().lock();
    write_api_key(&mut stdout, &key, "api_key")
}

/// Write a credential verbatim to `writer` — NO trailing newline, NO framing.
/// CC's `apiKeyHelper` contract does not document whether stdout is trimmed
/// (the docs say only "any shell command that prints the current credential
/// to stdout"), so the no-newline form strictly dominates: it is correct
/// whether CC trims or not, whereas `key + "\n"` would only be correct under
/// the unverified trim assumption. For a credential path, fail safe — CC
/// reads the bytes via EOF on process exit, no line-read hang. `what` names the
/// credential in a failed write's error line, since the OAuth twin prints an
/// OAuth token, never an api key.
fn write_api_key<W: std::io::Write>(writer: &mut W, key: &str, what: &str) -> Result<()> {
    writer
        .write_all(key.as_bytes())
        .with_context(|| format!("writing {what} to stdout"))?;
    writer
        .flush()
        .with_context(|| format!("flushing {what} to stdout"))
}

/// Read a profile's stored api_key from `config.toml`. Returns `Ok(None)` for
/// a profile that exists but has no api_key, `Err` for a missing profile or
/// unreadable config. A pure reader: no call rotates or invalidates the key,
/// so consecutive calls return the same value until the key is re-captured
/// or cleared. Kept separate from [`cmd_api_key`] so the load is
/// unit-testable without capturing stdout. An empty key reads as `None`:
/// a credential that is whitespace-only is not a credential.
fn api_key_for_profile(name: &str) -> Result<Option<String>> {
    let name = ProfileName::from(name);
    // `profile::read_api_key` reads a missing `config.toml` as `Ok(None)`, so
    // a helper pointing at a typo'd or deleted name would otherwise be
    // indistinguishable from a real no-key profile. The dir-existence check
    // fails closed with a clearer message instead; both cases still surface
    // as exit 1 via `cmd_api_key`.
    if !profile::profile_dir(&name)?.exists() {
        anyhow::bail!("{}", actions::profile_not_found_head(name.as_str()));
    }
    let stored = profile::read_api_key(&name)?;
    let key = stored.as_deref().map(str::trim).filter(|s| !s.is_empty());
    // Fail closed on a hand-edited config that poisoned the key with control
    // chars: emitting it verbatim would inject a header, so refuse to print.
    if let Some(k) = key {
        claude::validate_api_key(k)?;
    }
    Ok(key.map(str::to_string))
}

/// `clauth __oauth-token <profile>`, the OAuth twin of [`cmd_api_key`]: prints
/// the access token a switch to the profile would install, with the same
/// no-newline framing. Fails closed with no stdout when the profile has no
/// OAuth login, so a script that tries `__api-key` first and falls back to this
/// one never receives an endpoint profile's key as an OAuth token.
fn cmd_oauth_token(name: &str) -> Result<()> {
    let token = oauth_token_for_profile(name, oauth::refresh_result)?;
    let mut stdout = std::io::stdout().lock();
    write_api_key(&mut stdout, &token, "oauth token")
}

/// How much life a token [`cmd_oauth_token`] prints must have left before it is
/// refreshed first. Far wider than a switch's five-minute grace because the
/// consumer runs long sessions on the bare access token, with no refresh token
/// to renew it once it dies.
const OAUTH_TOKEN_HORIZON_MS: i64 = 60 * 60 * 1000;

/// The token [`cmd_oauth_token`] prints. The refresh under the profile's
/// `RotationGuard`, the staged-pair landing and the long-lived and rolling
/// sidecars are all the switch gate's ([`oauth::ensure_installable_within`]),
/// run at [`OAUTH_TOKEN_HORIZON_MS`]. Off the active profile the token comes
/// from the install source rather than `credentials.json`, because a split
/// profile's sessions run on its sidecar and the rotating usage pair is never
/// handed to one. `refresher` is injected so the refresh leg is testable
/// offline.
fn oauth_token_for_profile(
    name: &str,
    refresher: impl Fn(
        &str,
        Option<&str>,
    ) -> std::result::Result<oauth::TokenResponse, oauth::RefreshError>,
) -> Result<String> {
    let config = load_config()?;
    let canonical = resolve_or_bail(&config, name, "__oauth-token")?;
    let Some(profile) = config.find(&canonical) else {
        anyhow::bail!("profile '{canonical}' has no OAuth login");
    };
    // Asked of where requests go, not of `base_url` alone: an `[env]`-routed
    // profile is an endpoint profile too, and the gate would pass a `base_url`
    // one through as Ready without looking at any pair it holds.
    if profile.routing_endpoint().is_some() {
        anyhow::bail!("profile '{canonical}' has no OAuth login");
    }
    refuse_if_disabled(&config, &canonical)?;
    let refresh_less = profile.refresh_token().is_none()
        && !profile.rolling_token
        && !claude::has_session_token(&canonical);
    // Whether an expired token here is one some running `claude` refreshes:
    // true on the arms that never refresh it themselves, false on a login with
    // nothing to refresh it, where re-login is the real fix.
    let refreshed_elsewhere;
    let source = if config.is_active(&canonical) {
        if claude::has_session_token(&canonical) {
            // A long-lived setup token is what the profile's sessions run on
            // and what a switch installs, so it prints for the active profile
            // too — never the live slot's or `credentials.json`'s rotating pair
            // (cloudy 2026-10-13: "year-long token wins"). The mint is static,
            // so the same five-minute window as the inactive arm and the switch
            // gate applies: inside it the re-mint line below fires, then the
            // re-login error, exactly as the inactive arm prints on the same
            // bytes.
            if let Some(claude::SessionTokenStatus::LongLived(Some(exp))) =
                claude::session_token_status(&canonical)
                && crate::usage::now_ms() as i64 + claude::BACKUP_EXPIRY_GRACE_MS >= exp
            {
                oauth::log_long_lived_token_expiry(&canonical);
                anyhow::bail!("{}", format::login_expired(&canonical).line());
            }
            refreshed_elsewhere = false;
            claude::install_source_path(&canonical)?
        } else {
            // A plain `claude` refreshes the active chain outside any clauth
            // lock and replaces the live file rather than writing through
            // clauth's link, so the store lags it: print what that `claude`
            // last wrote, and never refresh, the switch paths' rule for the
            // active profile. With no live file there is nothing newer than
            // the store, so the store prints. The logged-out shell is Claude
            // Code's record that its own refresh died, so the store's copy of
            // that chain is not printed either. A diverged slot prints only
            // once the divergence path's owner check ties it to this profile,
            // because the caller spends exactly the profile it names.
            let link = claude::classify_credentials_link(&canonical)?;
            if claude::live_credentials_are_shell() {
                anyhow::bail!("{}", format::login_expired(&canonical).line());
            }
            if link == claude::LinkState::Missing {
                // Off macOS a missing file means no `claude` holds this chain
                // at all, so only a re-login revives an expired one; on macOS
                // the live login sits in the Keychain item, where a `claude`
                // run refreshes it.
                refreshed_elsewhere = cfg!(target_os = "macos");
                claude::install_source_path(&canonical)?
            } else if link == claude::LinkState::Diverged
                && actions::identify_live_login_owner(&config).as_ref() != Some(&canonical)
            {
                anyhow::bail!("{}", format::unsaved_live_login(&canonical));
            } else {
                refreshed_elsewhere = true;
                claude::claude_credentials_path()?
            }
        }
    } else if refresh_less {
        // The gate's only move for a login with nothing to refresh it is a
        // quarantine, which is a switch's answer, not this read's.
        refreshed_elsewhere = false;
        claude::install_source_path(&canonical)?
    } else {
        // The gate refreshes everything inside the hour, so the one expired
        // token it hands back is the as-is install it leaves to a live
        // session's own refresh (`runtime::rotation_blocked_for`).
        refreshed_elsewhere = true;
        let handle: profile::ConfigHandle =
            std::sync::Arc::new(crate::lockorder::RankedMutex::new(config));
        match oauth::ensure_installable_within(
            &handle,
            &canonical,
            refresher,
            OAUTH_TOKEN_HORIZON_MS,
            None,
        ) {
            oauth::AuthGate::Ready | oauth::AuthGate::Refreshed => {}
            oauth::AuthGate::Broken => {
                anyhow::bail!("{}", format::login_expired(&canonical).line())
            }
            oauth::AuthGate::Transient(e) => {
                anyhow::bail!(
                    "{}",
                    format::refresh_transient_oauth_token(&canonical, &e).line()
                )
            }
            // Unreachable: this caller passes `None` as the spend marker.
            oauth::AuthGate::Stopping => {
                anyhow::bail!("{}", format::DAEMON_STOPPING)
            }
        }
        claude::install_source_path(&canonical)?
    };
    let Some(creds) = profile::read_json_file::<profile::ClaudeCredentials>(&source).ok() else {
        anyhow::bail!("profile '{canonical}' has no OAuth login");
    };
    let Some(token) = creds.access_token().filter(|t| !t.is_empty()) else {
        anyhow::bail!("profile '{canonical}' has no OAuth login");
    };
    // A hand-edited store can poison the token with a control char: emitting it
    // verbatim would inject the bearer CC forwards, so refuse to print (the
    // same boundary `api_key_for_profile` holds for keys).
    claude::validate_oauth_token(token)?;
    // Every arm that prints without refreshing (the active profile, a login
    // with no refresh token, the gate's own as-is installs) can reach a dead
    // token, and the session it goes to cannot renew one.
    if crate::usage::token_clock_expired(
        creds.access_token_expires_at(),
        crate::usage::now_ms() as i64,
    ) {
        if refreshed_elsewhere {
            anyhow::bail!("{}", format::expired_token_refreshed_by_claude(&canonical));
        }
        anyhow::bail!("{}", format::login_expired(&canonical).line());
    }
    Ok(token.to_string())
}

/// A bare `clauth` reached with stdout not a terminal: the full-screen TUI has
/// nowhere to draw, so this arm renders the command help the way clap renders
/// a missing subcommand — help on stderr, usage exit code 2 (owner ruling).
/// `cmd_tui` stays the whole terminal path.
fn cmd_bare_help() -> Result<()> {
    use clap::CommandFactory as _;
    let mut command = Cli::command();
    let mut buf = Vec::new();
    command
        .write_help(&mut buf)
        .context("rendering the command help")?;
    let help = String::from_utf8(buf).context("clap rendered non-UTF-8 help")?;
    // The stderr half of `out`'s contract: a reader that left drops the line
    // and the run keeps its own exit code.
    let _ = crate::out::write_chunk(
        &mut std::io::stderr().lock(),
        format_args!("{help}"),
        false,
        "stderr",
    );
    Err(HelpRendered.into())
}

fn cmd_tui(theme_override: Option<tui::theme::Tier>) -> Result<()> {
    platform::init();
    runtime::gc_stale_runtimes();
    completions::auto_install_once();
    let config = load_config()?;
    // Config-file tier: profiles.toml `[theme] name = "full"|"compatible"`
    // (an older scalar `theme = "..."` still reads). CLI flag beats config;
    // both beat auto-detect.
    let config_tier = config.state.theme_tier().map(|t| match t {
        ThemeName::Full => tui::theme::Tier::Full,
        ThemeName::Compatible => tui::theme::Tier::Compatible,
    });
    tui::theme::init(theme_override.or(config_tier));
    // herdr injects `HERDR_ENV=1` into every pane it manages, and only the
    // exact `"1"` counts (the same shape CLAUTH_NO_UPDATE reads). The settled
    // detection channel: no flag, no config key, so a normal terminal can
    // never trip it by accident.
    let herdr_mode = std::env::var("HERDR_ENV").as_deref() == Ok("1");
    let full_sprite = tui::full_sprite(std::env::var("TERM_PROGRAM").ok().as_deref());
    tui::run(config, herdr_mode, full_sprite)
}

/// Feature→test traceability map.
#[cfg(test)]
#[path = "../tests/inline/feature_coverage.rs"]
mod feature_coverage;

#[cfg(test)]
#[path = "../tests/inline/cli.rs"]
mod tests;

/// `clauth limit-reset <name> [<id>] [--list] [--yes|-y]` — list a codex or
/// claude account's banked usage-limit resets, or spend the one `<id>` names
/// ([`limit_reset`]). With no id it only lists: no reset is ever picked for
/// the operator. The confirm policy is [`cmd_delete`]'s: the spend is
/// irreversible, so a spend on a non-TTY stdin or stdout with no `--yes` is
/// refused, and refused before any request leaves the machine; a listing
/// never prompts.
fn cmd_limit_reset(name: &str, id: Option<&str>, yes: bool) -> Result<()> {
    use std::io::IsTerminal as _;
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    limit_reset_with(
        name,
        id,
        yes,
        interactive,
        &usage::codex_reset::ResetUrls::live(),
        |prompt| {
            out!("{prompt} [y/N] ");
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            Ok(reauth_confirmed(&answer))
        },
    )
}

/// [`cmd_limit_reset`] with the terminal check, the endpoints and the prompt
/// injected, so the refusals and the wire run offline.
///
/// On a spend's success stdout's first line is the one-line summary, readable
/// as it stands, unless a name both rosters hold prints its collision note
/// ahead of it; every failure is the returned error, or `FailureReported` for
/// an already-used grant, whose line prints before the re-read. Reads the
/// store as it stands: a stale token is reported, never refreshed from here,
/// because the store has one writer and it is not this command.
fn limit_reset_with(
    name: &str,
    id: Option<&str>,
    yes: bool,
    interactive: bool,
    urls: &usage::codex_reset::ResetUrls,
    confirm: impl FnOnce(&str) -> Result<bool>,
) -> Result<()> {
    // Resolution order: the claude roster first, as `delete` and `switch`
    // resolve a name, then the codex roster; a name on neither is the shared
    // unknown-profile error. A name both rosters hold says out loud which
    // account the spend lands on.
    let config = load_config()?;
    let mut surface = CliSpend {
        confirm: Some(confirm),
    };
    let spent = if let Some(canonical) = config.canonical_name(name) {
        let canonical = ProfileName::from(canonical);
        let Some(profile) = config.find(&canonical) else {
            return Err(unknown_profile_error(&config, name));
        };
        if codex_profiles::CodexState::load().is_ok_and(|s| s.canonical_name(&canonical).is_some())
        {
            outln!("{}", codex_collision_note(&canonical, "spends a reset on"));
        }
        match id {
            None => {
                print_lines(limit_reset::list_claude(&config, profile, urls)?);
                return Ok(());
            }
            Some(id) => limit_reset::spend_claude(
                &config,
                profile,
                id,
                yes,
                interactive,
                urls,
                &mut surface,
            )?,
        }
    } else if let Some(canonical) = codex_profiles::CodexState::load()?.canonical_name(name) {
        match id {
            None => {
                print_lines(limit_reset::list_codex(&canonical, urls)?);
                return Ok(());
            }
            Some(id) => {
                limit_reset::spend_codex(&canonical, id, yes, interactive, urls, &mut surface)?
            }
        }
    } else {
        return Err(unknown_profile_error(&config, name));
    };
    if let limit_reset::Spent::Declined(line) = spent {
        outln!("{line}");
    }
    Ok(())
}

fn print_lines(lines: Vec<String>) {
    for line in lines {
        outln!("{line}");
    }
}

/// The CLI's side of a spend: the `[y/N]` prompt, notes on stderr, and the
/// outcome printed the moment the reply settles. The outcome lines drop on a
/// closed reader rather than end the run, since the refresh after them is
/// still owed.
struct CliSpend<F> {
    confirm: Option<F>,
}

impl<F: FnOnce(&str) -> Result<bool>> limit_reset::SpendSurface for CliSpend<F> {
    fn confirm(&mut self, prompt: &str) -> Result<bool> {
        match self.confirm.take() {
            Some(confirm) => confirm(prompt),
            None => anyhow::bail!("a limit-reset spend asked twice for one confirmation"),
        }
    }

    fn note(&mut self, line: &str) {
        errln_or_drop!("{line}");
    }

    fn outcome(&mut self, outcome: &std::result::Result<String, String>) {
        match outcome {
            Ok(summary) => {
                outln_or_drop!("{summary}");
                outln_or_drop!("clauth: the daemon shows the new usage at its next poll.");
            }
            Err(text) => errln_or_drop!("Error: {text}"),
        }
    }

    fn refused(&mut self, _reason: &str) {
        // Only the modal has words of its own for a refusal.
    }

    fn moved_count(&mut self, _reread_stored: bool) {
        // The refusal line already names the re-list; the CLI exits here.
    }
}
