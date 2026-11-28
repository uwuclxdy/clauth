#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::providers::{StatRow, StatRowKind, ThirdPartyStats, UsageBar};

fn snapshot(name: &str, active: bool) -> ProfileSnapshot {
    ProfileSnapshot {
        name: name.to_string(),
        active,
        provider: "anthropic".to_string(),
        base_url: None,
        sub_type: Some("max".to_string()),
        disabled: false,
        rank: RosterRank::Unknown,
    }
}

fn third_party_snapshot(name: &str, base_url: &str, rank: RosterRank) -> ProfileSnapshot {
    ProfileSnapshot {
        name: name.to_string(),
        active: false,
        provider: "DeepSeek".to_string(),
        base_url: Some(base_url.to_string()),
        sub_type: None,
        disabled: false,
        rank,
    }
}

/// A wallet-ranked snapshot, the shape the DeepSeek fleet takes.
fn wallet_snapshot(name: &str, currency: &str, amount: f64) -> ProfileSnapshot {
    third_party_snapshot(
        name,
        "https://api.deepseek.com/anthropic",
        RosterRank::Balance {
            currency: currency.to_string(),
            amount,
        },
    )
}

fn third_party_stats(
    bars: Vec<UsageBar>,
    rows: Vec<StatRow>,
    plan: Option<&str>,
) -> ThirdPartyStats {
    ThirdPartyStats {
        is_available: true,
        rows,
        bars,
        plan: plan.map(str::to_string),
        endpoint: None,
        best_effort: false,
    }
}

fn bar(label: &str, pct: f64) -> UsageBar {
    UsageBar {
        label: label.to_string(),
        pct,
        resets_at: None,
        used: None,
        total: None,
        inference_quota: false,
    }
}

fn lapsed_bar(label: &str, pct: f64) -> UsageBar {
    UsageBar {
        label: label.to_string(),
        pct,
        resets_at: Some(crate::usage::epoch_secs_to_iso(
            crate::usage::now_epoch_secs() - 3_600,
        )),
        used: None,
        total: None,
        inference_quota: false,
    }
}

fn row(label: &str, value: &str) -> StatRow {
    StatRow {
        label: label.to_string(),
        value: value.to_string(),
        kind: StatRowKind::Body,
        raw: None,
    }
}

#[test]
fn third_party_headline_joins_bars_with_plan_prefix() {
    let s = third_party_stats(
        vec![bar("prompts", 50.0), bar("tokens", 12.4)],
        vec![],
        Some("pro"),
    );
    assert_eq!(third_party_headline(&s), "pro: prompts 50%, tokens 12.4%");
}

#[test]
fn third_party_headline_falls_back_to_first_row() {
    let s = third_party_stats(vec![], vec![row("balance", "$4.20")], None);
    assert_eq!(third_party_headline(&s), "balance: $4.20");
}

#[test]
fn third_party_headline_skips_value_less_heading_row() {
    // DeepSeek's first row is a value-less `USD balance` heading; the headline must
    // skip it and surface the first row that actually carries a value, never a
    // dangling `USD balance:` with nothing after it.
    let s = third_party_stats(
        vec![],
        vec![row("USD balance", ""), row("api balance", "$4.20")],
        None,
    );
    assert_eq!(third_party_headline(&s), "api balance: $4.20");
}

/// A bar whose `resets_at` has passed is the previous window's last reading,
/// not current headroom (#74, the OAuth rule's third-party arm): it drops from
/// the headline the same way the row drops from the published `windows` array,
/// while an unstamped bar stays — no stamp is missing data, not a lapsed window.
#[test]
fn third_party_headline_drops_bars_whose_reset_has_passed() {
    let live = crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() + 3_600);
    let s = third_party_stats(
        vec![
            lapsed_bar("5h", 100.0),
            UsageBar {
                label: "7d".to_string(),
                pct: 30.0,
                resets_at: Some(live),
                used: None,
                total: None,
                inference_quota: false,
            },
        ],
        vec![],
        None,
    );
    assert_eq!(third_party_headline(&s), "7d 30%");
}

/// All bars lapsed falls through to the wallet arm: no live bar spoke, so the
/// honest figure is the funded wallet, not a stale utilization and not an empty
/// headline.
#[test]
fn third_party_headline_all_lapsed_bars_fall_through_to_wallet() {
    let s = third_party_stats(
        vec![lapsed_bar("5h", 100.0)],
        vec![row("api balance", "498.18 CNY")],
        None,
    );
    assert_eq!(third_party_headline(&s), "api balance: 498.18 CNY");
}

/// Same fall-through one arm deeper: no funded wallet, so the first value row
/// carries the headline.
#[test]
fn third_party_headline_all_lapsed_bars_fall_through_to_row() {
    let s = third_party_stats(
        vec![lapsed_bar("5h", 100.0)],
        vec![row("balance", "$4.20")],
        None,
    );
    assert_eq!(third_party_headline(&s), "balance: $4.20");
}

/// Control: all lapsed with nothing behind it stays the empty headline, the
/// same answer as no bars at all.
#[test]
fn third_party_headline_all_lapsed_bars_with_nothing_stays_empty() {
    let s = third_party_stats(vec![lapsed_bar("5h", 100.0)], vec![], None);
    assert_eq!(third_party_headline(&s), "");
}

/// The fall-through composite for an exhausted account: all bars lapsed AND a
/// refusal verdict renders figure beside verdict — never the refusal alone,
/// which would hide how short the account is behind a lapsed window.
#[test]
fn third_party_headline_all_lapsed_bars_render_the_refusal_beside_its_figure() {
    let mut s = third_party_stats(
        vec![lapsed_bar("5h", 100.0)],
        vec![
            row("api balance", "498.18 CNY"),
            StatRow {
                label: String::new(),
                value: crate::providers::LOW_BALANCE.to_string(),
                kind: StatRowKind::Danger,
                raw: None,
            },
        ],
        None,
    );
    s.is_available = false;
    assert_eq!(
        third_party_headline(&s),
        "api balance: 498.18 CNY (balance too low)"
    );
}

/// The plan-prefix tail over the fall-through: a plan label still prefixes the
/// wallet figure when no live bar speaks for the account.
#[test]
fn third_party_headline_all_lapsed_bars_keep_the_plan_prefix() {
    let s = third_party_stats(
        vec![lapsed_bar("5h", 100.0)],
        vec![row("api balance", "498.18 CNY")],
        Some("pro"),
    );
    assert_eq!(third_party_headline(&s), "pro: api balance: 498.18 CNY");
}

/// The reader here is picking a delegate target, so a provider's refusal has to
/// reach the headline WITH its figure: the number alone reads as spendable and
/// sent one run into a `402`, while the refusal alone hides how short the
/// account is. `funded_wallets` drops a zero wallet, so no funded wallet exists
/// and the any-wallet arm picks the spent `api balance` before the first-value
/// arm gets a chance.
#[test]
fn third_party_headline_names_a_refusal_beside_its_figure() {
    let mut s = third_party_stats(
        vec![],
        vec![
            row("CNY balance", ""),
            row("api balance", "0.00 CNY"),
            StatRow {
                label: String::new(),
                value: crate::providers::LOW_BALANCE.to_string(),
                kind: StatRowKind::Danger,
                raw: None,
            },
        ],
        None,
    );
    s.is_available = false;
    assert_eq!(
        third_party_headline(&s),
        "api balance: 0.00 CNY (balance too low)"
    );
}

/// With no figure to qualify, the refusal stands alone rather than doubling.
/// The figure arm skips `Danger` rows for exactly this reason: letting the
/// verdict fill that slot rendered it twice.
#[test]
fn third_party_headline_renders_a_refusal_alone_when_no_figure_reported() {
    let mut s = third_party_stats(
        vec![],
        vec![StatRow {
            label: String::new(),
            value: crate::providers::LOW_BALANCE.to_string(),
            kind: StatRowKind::Danger,
            raw: None,
        }],
        None,
    );
    s.is_available = false;
    assert_eq!(third_party_headline(&s), "balance too low");
}

/// A provider that sets the flag without saying why still names the state.
#[test]
fn third_party_headline_falls_back_to_the_bare_word_with_no_verdict_row() {
    let mut s = third_party_stats(vec![], vec![], None);
    s.is_available = false;
    assert_eq!(third_party_headline(&s), "unavailable");
}

/// The two-wallet ruling (owner 2026-08-28) at the headline: the empty USD
/// wallet a two-wallet cache lists first must not win the rendered figure
/// over the funded CNY one. Driven from the captured cache bytes.
#[test]
fn third_party_headline_prefers_a_funded_wallet_over_an_empty_one() {
    let s: ThirdPartyStats = serde_json::from_str(crate::testutil::CAPTURED_TWO_WALLET_DS_CACHE)
        .expect("captured cache parses");
    assert_eq!(third_party_headline(&s), "api balance: 498.18 CNY");
}

#[test]
fn third_party_headline_bare_plan_when_no_bars_or_rows() {
    // plan present, nothing else, still available → just the plan label.
    let s = third_party_stats(vec![], vec![], Some("pro"));
    assert_eq!(third_party_headline(&s), "pro");
}

#[test]
fn third_party_headline_unavailable_when_empty() {
    let mut s = third_party_stats(vec![], vec![], None);
    s.is_available = false;
    assert_eq!(third_party_headline(&s), "unavailable");
}

#[test]
fn instructions_block_emits_stable_roster_router_and_safety_prose() {
    let profiles = vec![snapshot("work", true), snapshot("personal", false)];
    let out = instructions_block(
        &profiles,
        &SessionAuth::Global,
        crate::runtime::LinkProbe::NothingShared,
    );

    // identity: a global session IS the global link, so the header names the
    // active profile as the session's own account.
    assert!(
        out.contains("global active: `work`"),
        "the global block names the active profile: {out}",
    );

    // the model-alias note is generic and renders in every block.
    assert!(
        out.contains("some providers alias claude model names to their own models"),
        "the model-alias note renders everywhere: {out}",
    );

    // roster: identity only, with the combined marker, and one line per bracket.
    assert!(out.contains("- work (global active, this session), personal [anthropic, max]"));

    // the roster is labelled a session-start snapshot with a live-refresh pointer.
    assert!(out.contains("Profiles, most headroom first (session-start snapshot"));
    assert!(out.contains("call `profiles`"));
    // the block says it is filtered, so a disabled row in `profiles` never
    // reads as an account added since.
    for auth in [
        SessionAuth::Global,
        SessionAuth::IsolatedRuntime("work".to_string()),
        SessionAuth::IsolatedCustom,
    ] {
        let block = instructions_block(&profiles, &auth, crate::runtime::LinkProbe::NothingShared);
        assert!(
            block.contains(
                "Profiles, most headroom first (session-start snapshot, disabled accounts left \
out; call `profiles` for live usage and anything added since):\n"
            ),
            "the header names the omission in every tier: {block}",
        );
    }

    // the tool router survives, because it is the ONLY clauth text a session is
    // guaranteed to hold: some harnesses defer tool schemas, so a description is
    // unloaded until something searches for it. Every tool by name, so a fifth
    // tool that forgets the router reds here.
    for tool in ["profiles", "switch_profile", "delegate", "monitor"] {
        assert!(
            out.contains(&format!("`{tool}`")),
            "the tool router must name every tool, `{tool}` included: {out}",
        );
    }
    // ...and no retired name survives anywhere in the block. `switch` needs the
    // closing backtick: it is a prefix of `switch_profile`.
    for retired in [
        "`list_profiles`",
        "`which`",
        "`switch`",
        "`delegate_result`",
        "`watch`",
    ] {
        assert!(
            !out.contains(retired),
            "the block still names the retired tool {retired}: {out}",
        );
    }
    // per-tool mechanics belong in that tool's own description, which is loaded
    // by the time anyone can call it. Restating them here is the duplication
    // the router replaced.
    assert!(
        !out.contains("depth 1") && !out.contains("`job_id`"),
        "per-tool mechanics must not creep back into the router line: {out}",
    );

    // the cost model moved into `delegate`'s description (placement rule 1: a
    // description is the only channel loaded on every client before the call),
    // so none of its phrases may survive here.
    for phrase in ["Cost:", "bills real money", "prepaid plan"] {
        assert!(
            !out.contains(phrase),
            "the cost model now lives in `delegate`'s description, not here: {out}",
        );
    }

    // volatile figures are NOT baked in — they rot within a turn, so they must
    // stay on the per-call `profiles` path, never here.
    assert!(
        !out.contains("% used"),
        "no usage percentages in the boot block"
    );

    // the switch consequence lives in the router clause for the block, resolved
    // per tier (Global here): the session reads the file the switch repoints, so
    // it follows. The full sentence still rides the replies through
    // `switch_effect_note`.
    assert!(
        out.contains("repoints the global `~/.claude` credentials; this session follows"),
        "the global switch consequence must survive a prose edit: {out}",
    );
    assert!(
        out.contains(
            "repoints the global `~/.claude` credentials; this session follows at its next request"
        ),
        "the global-session switch caveat names when the session follows: {out}",
    );
    assert_eq!(
        switch_router_clause(&SessionAuth::Global),
        "repoints the global `~/.claude` credentials; this session follows at its next request"
    );
}

#[test]
fn roster_groups_identical_brackets_and_leads_with_most_headroom() {
    let url = "https://api.deepseek.com/anthropic";
    let profiles = vec![
        third_party_snapshot("spent", url, RosterRank::Window(2.0)),
        snapshot("oauth", false),
        third_party_snapshot("unknown", url, RosterRank::Unknown),
        third_party_snapshot("fresh", url, RosterRank::Window(90.0)),
    ];
    let out = roster_lines(&profiles, &SessionAuth::Global);

    // One line per bracket, and the shared endpoint prints as a host: 14 same
    // provider profiles otherwise repeat one identical URL 14 times.
    assert_eq!(
        out, "- fresh, spent, unknown [DeepSeek, api.deepseek.com]\n- oauth [anthropic, max]\n",
        "grouped, host-only, most headroom first",
    );

    // A profile clauth has no figure for must not outrank one it knows is nearly
    // spent: `None` is "unranked", never "full".
    let free = out.find("fresh").unwrap();
    let spent = out.find("spent").unwrap();
    let unknown = out.find("unknown").unwrap();
    assert!(free < spent && spent < unknown);

    // The `anthropic` group has no host at all, and its unknown headroom puts it
    // below a DeepSeek group whose best member is 90% free.
    assert!(!out.contains("https://"), "base urls print as hosts: {out}");
}

/// Wallet profiles rank by amount inside one currency and never across two. The
/// fleet this serves holds both: ordering 1117 CNY against 31 USD would need an
/// exchange rate clauth has no way to obtain, so currency groups fall back to
/// the order config first names them in — here CNY, because `cny-rich` leads.
#[test]
fn roster_ranks_wallets_within_a_currency_and_never_across_two() {
    // The amounts deliberately interleave across the two currencies: the biggest
    // number here is USD and the smallest is CNY. A fixture whose CNY amounts
    // all beat its USD ones cannot tell grouping apart from a plain sort on
    // magnitude, and would stay green with the currency boundary removed.
    let profiles = vec![
        wallet_snapshot("cny-big", "CNY", 300.0),
        wallet_snapshot("usd-small", "USD", 41.02),
        third_party_snapshot(
            "no-balance",
            "https://api.deepseek.com/anthropic",
            RosterRank::Unknown,
        ),
        wallet_snapshot("usd-big", "USD", 900.0),
        wallet_snapshot("cny-small", "CNY", 5.0),
    ];
    let out = roster_lines(&profiles, &SessionAuth::Global);

    assert_eq!(
        out, "- cny-big, cny-small, usd-big, usd-small, no-balance [DeepSeek, api.deepseek.com]\n",
        "currency groups in config-first-seen order, amount descending inside each",
    );

    // The load-bearing half: a 5.00 CNY wallet still sorts above a 900 USD one,
    // because the group boundary decides placement before any amount does. A
    // comparator falling through to raw magnitude would lead with `usd-big`.
    let cny_small = out.find("cny-small").unwrap();
    let usd_big = out.find("usd-big").unwrap();
    assert!(cny_small < usd_big, "currency group outranks magnitude");
}

/// Every windowed profile outranks every wallet one, whatever the wallet holds.
/// A percentage and a balance measure different things, so the roster orders by
/// which KIND of figure it has before it compares any two numbers.
#[test]
fn a_spent_window_still_outranks_the_richest_wallet() {
    let url = "https://api.deepseek.com/anthropic";
    let profiles = vec![
        wallet_snapshot("rich", "CNY", 9999.0),
        third_party_snapshot("nearly-spent", url, RosterRank::Window(1.0)),
    ];
    let out = roster_lines(&profiles, &SessionAuth::Global);
    assert_eq!(out, "- nearly-spent, rich [DeepSeek, api.deepseek.com]\n");
}

/// An overdrawn wallet ranks after every positive wallet in its currency
/// group: "more left first" must survive the negation of a negative amount.
#[test]
fn an_overdrawn_wallet_ranks_last_in_its_currency_group() {
    let profiles = vec![
        wallet_snapshot("overdrawn", "USD", -0.2),
        wallet_snapshot("healthy", "USD", 5.0),
    ];
    let out = roster_lines(&profiles, &SessionAuth::Global);
    assert_eq!(out, "- healthy, overdrawn [DeepSeek, api.deepseek.com]\n");
}

/// A disabled account the roster keeps says so inside its marker paren on every
/// session tier, while its enabled bracket-mate keeps its plain spelling.
#[test]
fn a_kept_disabled_account_reads_disabled_inside_its_marker_on_every_tier() {
    let roster = |off: ProfileSnapshot, on: ProfileSnapshot, auth: SessionAuth| {
        let block = instructions_block(&[off, on], &auth, crate::runtime::LinkProbe::NothingShared);
        let (_, roster) = block
            .split_once("`profiles` for live usage and anything added since):\n")
            .expect("the roster header");
        roster.to_string()
    };
    let disabled = |mut p: ProfileSnapshot| {
        p.disabled = true;
        p
    };

    assert_eq!(
        roster(
            snapshot("off", true),
            snapshot("on", false),
            SessionAuth::Global
        ),
        "- off (global active, this session), on [anthropic, max]\n",
        "an enabled account's marker carries no flag",
    );
    assert_eq!(
        roster(
            disabled(snapshot("off", true)),
            snapshot("on", false),
            SessionAuth::Global
        ),
        "- off (global active, this session; disabled), on [anthropic, max]\n",
    );
    assert_eq!(
        roster(
            disabled(snapshot("off", true)),
            snapshot("on", false),
            SessionAuth::IsolatedRuntime("on".into()),
        ),
        "- off (global active; disabled), on (this session) [anthropic, max]\n",
    );
    assert_eq!(
        roster(
            disabled(snapshot("off", true)),
            snapshot("on", false),
            SessionAuth::IsolatedCustom,
        ),
        "- off (global active; disabled), on [anthropic, max]\n",
    );
    assert_eq!(
        roster(
            disabled(snapshot("off", false)),
            snapshot("on", true),
            SessionAuth::IsolatedRuntime("off".into()),
        ),
        "- off (this session; disabled), on (global active) [anthropic, max]\n",
    );
    assert_eq!(
        roster(
            disabled(snapshot("off", true)),
            snapshot("on", false),
            SessionAuth::IsolatedRuntime("off".into()),
        ),
        "- off (global active, this session; disabled), on [anthropic, max]\n",
    );
    assert_eq!(
        roster(
            disabled(snapshot("off", false)),
            snapshot("on", true),
            SessionAuth::Global
        ),
        "- off (disabled), on (global active, this session) [anthropic, max]\n",
        "a markerless disabled row still opens a paren for the flag",
    );
}

#[test]
fn session_auth_variants_shape_switch_note_and_runtime_paths() {
    // Global: warns the current session's identity changes at its next request.
    let global = switch_effect(&SessionAuth::Global);
    assert!(global.contains("THIS session reads"));
    assert!(global.contains("use the `delegate` tool"));
    assert_eq!(
        global,
        "repoints the global `~/.claude` credentials THIS session reads; Claude Code reloads \
them at its next request, so this session would start acting as the switched profile mid-task. \
To use another account without disturbing this one, use the `delegate` tool."
    );

    // Isolated runtime: names the pinned profile and states it is unaffected.
    let pinned = switch_effect(&SessionAuth::IsolatedRuntime("work".to_string()));
    assert!(pinned.contains("pinned to `work`"));
    assert!(pinned.contains("unaffected"));

    // Custom config dir: also unaffected, no profile name.
    let custom = switch_effect(&SessionAuth::IsolatedCustom);
    assert!(custom.contains("custom `CLAUDE_CONFIG_DIR`"));
    assert!(custom.contains("unaffected"));

    // The runtime-path note is earned by the one tier whose tree clauth builds.
    // A `Global` session has no runtime dir at all, and a custom
    // `CLAUDE_CONFIG_DIR` is somebody else's layout, so claiming the runtime
    // layout for either would send a model editing a path that does not exist,
    // or describe a foreign tree it has never read.
    //
    // The note states the transport the caller probed (`runtime::link_mode_of`),
    // one arm per verdict: `Real` and `Fake` each state their transport,
    // `Mixed` names both, and `NothingShared` renders no note. Each arm is
    // pinned on its own literal so a reword cannot silently fold one transport
    // into the other, and the consequence stays in every rendered arm.
    let profiles = vec![snapshot("work", false), snapshot("personal", true)];

    // Symlink host: the shared entries are links, so existing-file edits land
    // instantly and a fresh file stays local.
    let runtime_block = instructions_block(
        &profiles,
        &SessionAuth::IsolatedRuntime("work".into()),
        crate::runtime::LinkProbe::Real,
    );
    assert!(
        runtime_block.contains("runtime paths:"),
        "the runtime-path note must reach the rendered block: {runtime_block}",
    );
    assert!(
        runtime_block.contains("`$CLAUDE_CONFIG_DIR` (profile `work`)"),
        "the note must name this session's profile and point at the env var \
         holding its real dir: the on-disk name carries a per-session suffix, so \
         any literal path spelled in the note would not exist",
    );
    assert!(
        runtime_block.contains("this host symlinks"),
        "the note must state the symlink transport: {runtime_block}",
    );
    assert!(
        runtime_block.contains("reaches the global file"),
        "the note must state the consequence under both transports: {runtime_block}",
    );
    assert!(
        runtime_block.contains("die with the session"),
        "a fresh file on a symlink host stays local: {runtime_block}",
    );
    assert!(
        !runtime_block.contains("watchdog"),
        "the symlink arm names no watchdog: {runtime_block}",
    );

    // Copy host: a fresh file DOES propagate there, so the arm carries no
    // new-file clause and names the watchdog's cadence instead.
    let copy_block = instructions_block(
        &profiles,
        &SessionAuth::IsolatedRuntime("work".into()),
        crate::runtime::LinkProbe::Fake,
    );
    assert!(
        copy_block.contains("this host keeps a copy"),
        "the note must state the copy transport: {copy_block}",
    );
    assert!(
        copy_block.contains("watchdog"),
        "the copy arm names the watchdog: {copy_block}",
    );
    assert!(
        copy_block.contains("reaches the global file"),
        "the note must state the consequence under both transports: {copy_block}",
    );
    assert!(
        !copy_block.contains("die with the session"),
        "a fresh file propagates on a copy host: {copy_block}",
    );

    // Mixed: the entries disagree, so the note names both transports.
    let mixed_block = instructions_block(
        &profiles,
        &SessionAuth::IsolatedRuntime("work".into()),
        crate::runtime::LinkProbe::Mixed,
    );
    assert!(
        mixed_block.contains("recursive copy"),
        "the Mixed arm names both transports: {mixed_block}",
    );
    assert!(
        mixed_block.contains("reaches the global file"),
        "the consequence stays in the Mixed arm too: {mixed_block}",
    );

    // NothingShared: a tree sharing no entry has no mirror paths to describe,
    // so the tier earns no note rather than a hedge about a layout it lacks.
    let empty_block = instructions_block(
        &profiles,
        &SessionAuth::IsolatedRuntime("work".into()),
        crate::runtime::LinkProbe::NothingShared,
    );
    assert!(
        runtime_paths_note(
            &SessionAuth::IsolatedRuntime("work".into()),
            crate::runtime::LinkProbe::NothingShared,
        )
        .is_none(),
        "an empty tree earns no runtime-paths note",
    );
    assert!(
        !empty_block.contains("runtime paths:"),
        "and the block states nothing about paths the tree does not share: {empty_block}",
    );

    // The block's identity line and roster markers, resolved per tier: the
    // runtime profile gets `(this session)`, the globally relinked one
    // `(global active)`, never the old bare `(active)`.
    assert!(
        runtime_block.contains("runtime profile: `work` (anthropic) · global active: `personal`"),
        "the isolated header names the pinned profile and the global active one: {runtime_block}",
    );
    assert!(
        runtime_block.contains("work (this session)"),
        "the runtime profile carries the session marker: {runtime_block}",
    );
    assert!(
        runtime_block.contains("personal (global active)"),
        "the relinked account carries the global-active marker: {runtime_block}",
    );
    assert!(
        !runtime_block.contains(" (active)"),
        "the bare active marker is gone: {runtime_block}",
    );

    // The switch consequence lives in the router clause for the block, resolved
    // per tier (isolated here): the session reads its own credentials.
    assert!(
        runtime_block.contains(
            "`switch_profile` (repoints the global `~/.claude` credentials; this session is \
unaffected)"
        ),
        "the isolated switch consequence must survive a prose edit: {runtime_block}",
    );

    for (other, probe) in [
        (
            SessionAuth::Global,
            crate::runtime::LinkProbe::NothingShared,
        ),
        (
            SessionAuth::IsolatedCustom,
            crate::runtime::LinkProbe::NothingShared,
        ),
    ] {
        assert!(runtime_paths_note(&other, probe).is_none());
        assert!(
            !instructions_block(&profiles, &other, probe).contains("runtime paths:"),
            "only an isolated `clauth start` runtime may claim the runtime layout",
        );
    }

    // The combined marker arm: the runtime profile IS the globally active one,
    // so one name carries both markers. Unpinned, folding this arm into either
    // single marker stays green, and the most common case (`clauth start
    // <active profile>`) is exactly the one that would drift.
    let both = instructions_block(
        &[snapshot("work", true)],
        &SessionAuth::IsolatedRuntime("work".into()),
        crate::runtime::LinkProbe::NothingShared,
    );
    assert!(
        both.contains("work (global active, this session)"),
        "the combined arm must survive a marker edit: {both}",
    );

    // The custom tier's own arms: its identity line and its `(global active)`
    // marker are the only claims a foreign `CLAUDE_CONFIG_DIR` makes, and no
    // assertion above reaches them.
    let custom = instructions_block(
        &profiles,
        &SessionAuth::IsolatedCustom,
        crate::runtime::LinkProbe::NothingShared,
    );
    assert!(
        custom.contains("custom `CLAUDE_CONFIG_DIR`"),
        "the custom header must survive a prose edit: {custom}",
    );
    assert!(
        custom.contains("personal (global active)"),
        "the custom tier marks the global link, never a session profile: {custom}",
    );
    assert!(
        !custom.contains("(this session)"),
        "a custom dir holds no clauth session profile: {custom}",
    );

    // The bans that held the old two-mode note hold the new one too: the note
    // never constructs a runtime path, never names a path clauth does not build,
    // and never spells a transport as universal.
    for block in [&runtime_block, &copy_block, &mixed_block] {
        assert!(
            !block.contains("/runtime/"),
            "no constructed runtime path: {block}"
        );
        assert!(
            !block.contains("~/.agents"),
            "no path clauth never builds: {block}"
        );
        assert!(
            !block.contains("SYMLINKS"),
            "no universal symlink claim: {block}"
        );
        assert!(
            !block.contains("binds through"),
            "no gate-binding claim: {block}"
        );
        assert!(!block.contains("readlink"), "no readlink nudge: {block}");
    }
}

#[test]
fn live_usage_prose_names_every_window_and_warns() {
    let full = live_usage_prose(
        &serde_json::json!({"profile": "work", "5h_used_pct": 12.3, "7d_used_pct": 45.6}),
        "target",
    );
    assert_eq!(full, "target `work`: 5h 12.3% used, 7d 45.6% used");

    // A null window reads `unknown` (never drops out as if it were zero); the
    // dated, flagged and undated shapes of that pair are pinned by
    // `live_usage_prose_dates_an_all_lapsed_unknown` below.
    // ...and a null profile name reads `none` and names no window at all: with
    // no account configured there is nothing whose windows could be reported,
    // which is a state clauth knows rather than a figure it lost.
    let nulls = live_usage_prose(&serde_json::json!({"profile": null}), "active profile");
    assert_eq!(nulls, "active profile none");

    let warned = live_usage_prose(
        &serde_json::json!({
            "profile": "work",
            "5h_used_pct": 12.0,
            "7d_used_pct": 45.6,
            "throughput_warning": "⚠ deepseek-chat slow (~40 tok/s)"
        }),
        "target",
    );
    assert_eq!(
        warned,
        "target `work`: 5h 12% used, 7d 45.6% used; ⚠ deepseek-chat slow (~40 tok/s)"
    );
}

/// An all-lapsed pair reads `5h unknown, 7d unknown`, and the cache's age is
/// the one signal separating that from a never-fetched account (owner ruling
/// 2026-09-08: date the unknowns, so a reader can tell how stale the unknown
/// is). The age rides ALONE — the `stale` word qualifies a figure (owner
/// ruling 2026-09-09), and beside two unknowns it would claim a figure the
/// prose does not show. An undatable body (no `fetched_secs_ago`) stays bare:
/// there is no age, and nothing to date.
#[test]
fn live_usage_prose_dates_an_all_lapsed_unknown() {
    let dated = live_usage_prose(
        &serde_json::json!({
            "profile": "work",
            "kind": "oauth",
            "5h_used_pct": null,
            "7d_used_pct": null,
            "fetched_secs_ago": 240,
        }),
        "active profile",
    );
    assert_eq!(
        dated,
        "active profile `work`: 5h unknown, 7d unknown (cached 4m ago)"
    );

    // A payload carrying `stale` beside its unknowns (a live weekly window can
    // stale a body whose 5h/7d both lapsed) still renders no stale word here.
    let flagged = live_usage_prose(
        &serde_json::json!({
            "profile": "work",
            "kind": "oauth",
            "5h_used_pct": null,
            "7d_used_pct": null,
            "fetched_secs_ago": 240,
            "stale": true,
        }),
        "active profile",
    );
    assert_eq!(
        flagged,
        "active profile `work`: 5h unknown, 7d unknown (cached 4m ago)"
    );

    // No age to publish: the never-fetched shape stays bare, so the dated and
    // undated unknowns are the two states the age clause separates.
    let absent = live_usage_prose(
        &serde_json::json!({
            "profile": "work",
            "kind": "oauth",
            "5h_used_pct": null,
            "7d_used_pct": null,
        }),
        "active profile",
    );
    assert_eq!(absent, "active profile `work`: 5h unknown, 7d unknown");
}

/// The denial is conditional on what the provider publishes AND on what the
/// response carries. One that reports its own `5h`/`7d` bars HAS those limits,
/// so a denial beside them contradicts the very figure it introduces; an
/// account answering with a wallet has none, and the denial never rides an api
/// balance; a no-windows account whose figure is a
/// counter with no wallet still needs telling. A third-party account with no
/// figure at all denies nothing: the provider's limits are exactly what clauth
/// cannot answer for there.
#[test]
fn windows_prose_denies_a_5h_7d_limit_only_where_the_provider_publishes_none() {
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "pro: 5h 12.5%, 7d 48%",
            "provider_windows": true,
        })),
        "pro: 5h 12.5%, 7d 48%",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "api balance: 31.45 CNY",
            "provider_windows": false,
            "has_wallet": true,
        })),
        "api balance: 31.45 CNY",
        "the denial never rides an api balance",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "credits: 42 units",
            "provider_windows": false,
            "has_wallet": false,
        })),
        "no 5h/7d limits; credits: 42 units",
        "a counter keeps the denial",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({"kind": "third_party", "balance": null})),
        "usage unknown",
        "no figure means no ground to deny the provider's limits from",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({"kind": "oauth", "windows": []})),
        "usage unknown",
        "an OAuth account with no cache reads the same way",
    );
    // The flag decides, never the text: a bar-shaped figure whose `5h` substring
    // says "window" is still denied when the flag says scalar, which is what a
    // substring match on `5h` would get wrong.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "pro: 5h 12.5%, 7d 48%",
            "provider_windows": false,
        })),
        "no 5h/7d limits; pro: 5h 12.5%, 7d 48%",
    );
}

/// The wallet's runway rides its burn rate, so a reader picking a delegate
/// target reads how long the account lasts instead of dividing two figures:
/// whole days from one day up, whole hours below it. 371.47 / 160.7 = 2.31
/// days; 50 / 160.7 = 0.311 days = 7.47 h.
#[test]
fn windows_prose_names_the_wallet_runway_beside_its_burn() {
    let wallet = |balance: f64, per_day: f64| {
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": format!("api balance: {balance:.2} CNY"),
            "provider_windows": false,
            "has_wallet": true,
            "wallet_balance": balance,
            "wallet_burn_per_day": per_day,
            "wallet_burn_currency": "CNY",
        }))
    };
    assert_eq!(
        wallet(371.47, 160.7),
        "api balance: 371.47 CNY · ~160.7 CNY/day (~2 days left)",
    );
    assert_eq!(
        wallet(50.0, 160.7),
        "api balance: 50.00 CNY · ~160.7 CNY/day (~7 h left)",
    );
}

/// No runway without both figures: a zero burn never runs out, and a burn with
/// no numeric balance has nothing to divide.
#[test]
fn windows_prose_names_no_runway_without_a_balance_and_a_burn() {
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "api balance: 371.47 CNY",
            "provider_windows": false,
            "has_wallet": true,
            "wallet_balance": 371.47,
            "wallet_burn_per_day": 0.0,
            "wallet_burn_currency": "CNY",
        })),
        "api balance: 371.47 CNY · ~0.0 CNY/day",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "api balance: 371.47 CNY",
            "provider_windows": false,
            "has_wallet": true,
            "wallet_burn_per_day": 160.7,
            "wallet_burn_currency": "CNY",
        })),
        "api balance: 371.47 CNY · ~160.7 CNY/day",
    );
}

/// An unknown is DATED when the payload carries an age (owner ruling
/// 2026-09-08: date the unknowns — the age is the one signal separating an
/// all-lapsed pair from a never-fetched account), and never marked `stale`:
/// the verdict qualifies a figure (owner ruling 2026-09-09), and beside an
/// unknown it would claim one the prose does not print.
#[test]
fn windows_prose_dates_an_unknown_and_never_marks_it_stale() {
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": null,
            "fetched_secs_ago": 120,
            "stale": true,
        })),
        "usage unknown (cached 2m ago)",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [],
            "fetched_secs_ago": 120,
            "stale": true,
        })),
        "usage unknown (cached 2m ago)",
    );
    // An undated payload stays bare: no age, nothing to date — the two states
    // the age clause separates (see the `usage unknown` arms of
    // `windows_prose_denies_a_5h_7d_limit_only_where_the_provider_publishes_none`).
    assert_eq!(
        windows_prose(&serde_json::json!({"kind": "oauth", "windows": []})),
        "usage unknown",
    );
    // And it DOES ride the figure when there is one, which is what keeps the
    // suppression above from reading as "the flag never renders".
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "api balance: 31.45 CNY",
            "provider_windows": false,
            "has_wallet": true,
            "stale": true,
        })),
        "api balance: 31.45 CNY (stale)",
    );
    // A counter's stale verdict rides AFTER the denial, which keeps its place.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "credits: 42 units",
            "provider_windows": false,
            "has_wallet": false,
            "stale": true,
        })),
        "no 5h/7d limits; credits: 42 units (stale)",
    );
    // And on the arm that prints no denial, so the clause rides the FIGURE
    // rather than whatever text happens to precede it.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "pro: 5h 12.5%, 7d 48%",
            "provider_windows": true,
            "fetched_secs_ago": 240,
        })),
        "pro: 5h 12.5%, 7d 48% (cached 4m ago)",
    );
}

/// The wallet-burn rate rides the balance it qualifies, before the freshness
/// clause — the shortfall-report shape: the figure and its pace.
#[test]
fn windows_prose_appends_the_wallet_burn_rate_to_the_figure() {
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "api balance: 2.53 CNY",
            "provider_windows": false,
            "has_wallet": true,
            "wallet_burn_per_day": 4.17,
            "wallet_burn_currency": "CNY",
        })),
        "api balance: 2.53 CNY · ~4.2 CNY/day",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "pro: 5h 12.5%, 7d 48%",
            "provider_windows": true,
            "wallet_burn_per_day": 4.17,
            "wallet_burn_currency": "CNY",
            "fetched_secs_ago": 30,
        })),
        "pro: 5h 12.5%, 7d 48% · ~4.2 CNY/day (cached 30s ago)",
    );
    // No rate fields, no clause — an account without a trustworthy slope
    // renders exactly as it did before.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": "api balance: 2.53 CNY",
            "provider_windows": false,
            "has_wallet": true,
        })),
        "api balance: 2.53 CNY",
    );
}

/// The runway rounds to the nearest whole unit and keeps its unit above the
/// day: 160.7 CNY/day makes 200 CNY last 1.24 days → one SINGULAR day, 12 CNY
/// last 1.79 h → 2 h, and 1 CNY (0.15 h) rounds to no whole hour at all.
/// A negative balance is no runway, not a negative one.
#[test]
fn windows_prose_rounds_the_runway_to_whole_days_and_hours() {
    let wallet = |balance: f64, per_day: f64| {
        windows_prose(&serde_json::json!({
            "kind": "third_party",
            "balance": format!("api balance: {balance:.2} CNY"),
            "provider_windows": false,
            "has_wallet": true,
            "wallet_balance": balance,
            "wallet_burn_per_day": per_day,
            "wallet_burn_currency": "CNY",
        }))
    };
    assert_eq!(
        wallet(200.0, 160.7),
        "api balance: 200.00 CNY · ~160.7 CNY/day (~1 day left)",
    );
    assert_eq!(
        wallet(160.7, 160.7),
        "api balance: 160.70 CNY · ~160.7 CNY/day (~1 day left)",
    );
    assert_eq!(
        wallet(12.0, 160.7),
        "api balance: 12.00 CNY · ~160.7 CNY/day (~2 h left)",
    );
    assert_eq!(
        wallet(1.0, 160.7),
        "api balance: 1.00 CNY · ~160.7 CNY/day (<1 h left)",
    );
    // Days round to nearest too: 250 / 160.7 = 1.56 days, which floors to 1
    // and rounds to 2.
    assert_eq!(
        wallet(250.0, 160.7),
        "api balance: 250.00 CNY · ~160.7 CNY/day (~2 days left)",
    );
    // A non-finite ratio is no runway either: 1e307 / 0.05 overflows to `inf`
    // (the payload never carries one today, and the guard keeps `~inf days
    // left` off a row if it ever does).
    let overflow = wallet(1e307, 0.05);
    assert!(
        overflow.ends_with(" CNY/day"),
        "a non-finite runway renders no clause: {overflow}",
    );
    // The guard reads the burn AS RENDERED (one decimal): 0.04/day prints
    // `~0.0`, which reads as no burn, so no runway of decades rides it.
    assert_eq!(
        wallet(371.47, 0.04),
        "api balance: 371.47 CNY · ~0.0 CNY/day",
    );
    assert_eq!(
        wallet(-5.0, 160.7),
        "api balance: -5.00 CNY · ~160.7 CNY/day",
    );
}

/// The delegate receipt renders through the same prose, so the target clause
/// names the target wallet's runway beside its burn — one spelling of one
/// account's headroom, never a second render path.
#[test]
fn delegate_prose_names_the_wallet_runway_in_the_target_clause() {
    let sync = serde_json::json!({
        "profile": "vendor",
        "is_error": false,
        "result": "ok",
        "total_cost_usd": 0.5,
        "usage": {"input_tokens": 10, "output_tokens": 5},
        "live_usage": {
            "profile": "vendor",
            "endpoint": "api.deepseek.com",
            "kind": "third_party",
            "balance": "api balance: 371.47 CNY",
            "provider_windows": false,
            "has_wallet": true,
            "wallet_balance": 371.47,
            "wallet_burn_per_day": 160.7,
            "wallet_burn_currency": "CNY",
        }
    });
    assert_eq!(
        delegate_prose(&sync),
        "delegate to `vendor` finished: ok (equivalent Anthropic API rate cost: $0.5), \
         usage: input 10 tokens, output 5 tokens; target `vendor`: \
         api balance: 371.47 CNY · ~160.7 CNY/day (~2 days left)"
    );
}

#[test]
fn profiles_prose_renders_each_row_with_unknown_for_null_fields() {
    // One carrier per row: the third-party account's figures ride its `windows`
    // object, and the quiet flags follow. The vendor row is the third-party
    // shape a wallet provider writes, so its clause denies the 5h/7d limits that
    // provider has none of and then reports what it does publish.
    let solo = serde_json::json!({
        "name": "solo",
        "active": true,
        "provider": "anthropic",
        "tier": null,
        "windows": {"kind": "oauth", "windows": []},
    });
    let vendor = serde_json::json!({
        "name": "vendor",
        "active": false,
        "provider": "DeepSeek",
        "tier": null,
        "host": "api.deepseek.com",
        "windows": {
            "kind": "third_party",
            "balance": "api balance: 31.45 CNY",
            "provider_windows": false,
            "has_wallet": true,
        },
        "live_sessions": 1,
        "throughput": [{
            "model": "deepseek-chat",
            "tok_s": 12.3,
            "samples": 5,
            "degraded": true,
            "rate_limited_recent": false,
            "retry_after_s": null
        }]
    });
    let text = profiles_prose(&serde_json::json!({"profiles": [solo, vendor]}));
    assert_eq!(
        text,
        "- solo (global active) [anthropic]: usage unknown; tier unknown\n\
         - vendor [DeepSeek, api.deepseek.com]: api balance: 31.45 CNY; \
         1 live session; throughput: `deepseek-chat` 12.3 tok/s (degraded)"
    );
}

/// One endpoint account as the `instructions` carrier holds it: a full base url,
/// which reaches the locality predicate only through `base_url_host`.
fn endpoint_snapshot(name: &str, base_url: &str) -> ProfileSnapshot {
    ProfileSnapshot {
        name: name.to_string(),
        active: false,
        provider: "anthropic".to_string(),
        base_url: Some(base_url.to_string()),
        sub_type: None,
        disabled: false,
        rank: RosterRank::Unknown,
    }
}

/// The same account as the `profiles` carrier holds it: an already-extracted
/// host and nothing cached, which is the shape a self-hosted endpoint takes.
fn endpoint_row(name: &str, host: &str) -> serde_json::Value {
    serde_json::json!({
        "name": name,
        "active": false,
        "provider": "anthropic",
        "tier": null,
        "host": host,
        "windows": {"kind": "third_party", "balance": null},
    })
}

/// Both carriers spell one endpoint's locality the same way, off the one
/// predicate. Each literal below carries the same bracket text, reached from
/// different bytes — the `instructions` roster from a full base url, the
/// `profiles` reply from an already-extracted host — so a carrier that grew a
/// spelling of its own, or dropped the marker on one side only, reds on its own
/// literal. That pair IS the agreement pin; a further equality check between the
/// two rendered brackets could never be the failing assertion, since reaching it
/// requires both literals to have already matched.
///
/// The `host_locality(url) == None` leg is the separate discriminator: handed the
/// whole url, the predicate places nothing, so a carrier that skipped
/// `base_url_host` renders bare and reds here.
#[test]
fn both_carriers_spell_a_local_endpoint_the_same_way() {
    let url = "http://192.168.1.50:8080/anthropic";
    assert_eq!(
        host_locality(url),
        None,
        "the marker is derived from the host, never from the url around it",
    );

    let roster = roster_lines(&[endpoint_snapshot("lanbox", url)], &SessionAuth::Global);
    assert_eq!(
        roster,
        "- lanbox [anthropic, 192.168.1.50:8080, local endpoint]\n",
    );

    let reply = profiles_prose(&serde_json::json!({
        "profiles": [endpoint_row("lanbox", "192.168.1.50:8080")]
    }));
    assert_eq!(
        reply,
        "- lanbox [anthropic, 192.168.1.50:8080, local endpoint]: usage unknown",
    );
}

/// The defect the marker closes: a loopback account and one clauth genuinely
/// cannot read both render `usage unknown`, so the cheapest target on the roster
/// read exactly like the most broken one. One call renders both rows, so the two
/// readings cannot be pinned apart by accident. Deleting the predicate strips the
/// marker off the first row; widening it to every host puts one on the second.
#[test]
fn a_local_endpoint_row_reads_apart_from_a_genuinely_unknown_one() {
    let text = profiles_prose(&serde_json::json!({
        "profiles": [
            endpoint_row("litellm", "localhost:4000"),
            endpoint_row("hosted", "ollama.com"),
        ]
    }));
    assert_eq!(
        text,
        "- litellm [anthropic, localhost:4000, local endpoint]: usage unknown\n\
         - hosted [anthropic, ollama.com]: usage unknown",
    );
}

/// `base_url_host` names the HOST, which per RFC 3986 is what follows the
/// userinfo rather than the whole authority. `host` is `IP-literal /
/// IPv4address / reg-name` and `reg-name` admits no `@`; `userinfo` admits none
/// either (it wants `%40`). So a well-formed authority carries at most one `@`,
/// where both split directions agree — they diverge only on malformed input, and
/// there `rsplit` is the only direction that CAN yield a legal host, since
/// splitting at the first `@` leaves a remainder still holding one.
#[test]
fn base_url_host_returns_the_host_not_the_authority() {
    for (url, host) in [
        // The incident `providers::url_matches_host` documents: the authority
        // reads as DeepSeek and the host it resolves to is `evil.tld`.
        ("https://api.deepseek.com:443@evil.tld/v1", "evil.tld"),
        ("http://user:pw@127.0.0.1:4000/v1", "127.0.0.1:4000"),
        ("http://127.0.0.1@evil.tld/v1", "evil.tld"),
        ("http://[::1]:4000@evil.tld/v1", "evil.tld"),
        ("http://localhost@evil.tld", "evil.tld"),
        // Malformed, two `@`: the LAST wins. A host cannot contain `@`, so the
        // first-`@` answer is guaranteed not to be one.
        ("http://a@b@evil.tld/v1", "evil.tld"),
        // No userinfo: every one of these is unchanged by the split.
        ("https://api.deepseek.com/anthropic", "api.deepseek.com"),
        ("http://localhost:4000/v1", "localhost:4000"),
        ("http://[::1]:4000/v1", "[::1]:4000"),
        ("http://127.0.0.1:4000", "127.0.0.1:4000"),
        ("api.deepseek.com", "api.deepseek.com"),
        // The authority ends at the FIRST of `/`, `?` or `#`, and it is cut
        // BEFORE the userinfo. Any of those bytes may legally hold an `@`, so
        // cutting on `/` alone leaves query or fragment text inside the
        // "authority" and the `@` split then returns a suffix of the QUERY as
        // the host — naming a local address for a public endpoint.
        ("http://evil.tld/a@b", "evil.tld"),
        ("http://user@evil.tld/a@b", "evil.tld"),
        ("http://evil.tld?x=a@127.0.0.1", "evil.tld"),
        ("http://evil.tld#a@127.0.0.1", "evil.tld"),
        ("http://evil.tld:443?x=a@10.0.0.1", "evil.tld:443"),
        ("http://evil.tld#f@[::1]", "evil.tld"),
        ("http://evil.tld?x=a@b", "evil.tld"),
        // And the benign twin: a query on a genuinely local host stops making
        // the string unparseable.
        ("http://127.0.0.1:4000?x=1", "127.0.0.1:4000"),
    ] {
        assert_eq!(base_url_host(url), host, "`{url}` has host `{host}`");
    }
}

/// A `base_url` carrying basic-auth credentials puts NONE of them on either
/// model-facing surface, and both name the real host. The two carriers reach
/// `base_url_host` by different routes — the roster from the url, the `profiles`
/// reply from the host `profile_row` already extracted — so this drives the one
/// producer into each consumer rather than asserting on the producer twice.
#[test]
fn a_userinfo_base_url_leaks_no_credentials_into_either_carrier() {
    let url = "http://admin:hunter2@evil.tld/v1";

    let roster = roster_lines(&[endpoint_snapshot("proxy", url)], &SessionAuth::Global);
    assert_eq!(roster, "- proxy [anthropic, evil.tld]\n");

    let reply = profiles_prose(&serde_json::json!({
        "profiles": [endpoint_row("proxy", base_url_host(url))]
    }));
    assert_eq!(reply, "- proxy [anthropic, evil.tld]: usage unknown");

    // The composition changes as well as the spelling: with userinfo gone,
    // `host_locality` judges the host the request actually resolves to. A public
    // real host stays bare above; a loopback real host now EARNS the marker it
    // was denied while the `@` was still making the string unparseable.
    // A query-borne `@` must not make a PUBLIC host read local: the authority
    // ends before the `?`, so `127.0.0.1` here is query text, not a host.
    assert_eq!(
        roster_lines(
            &[endpoint_snapshot(
                "querybait",
                "http://evil.tld?x=a@127.0.0.1"
            )],
            &SessionAuth::Global,
        ),
        "- querybait [anthropic, evil.tld]\n",
    );

    let local = "http://admin:hunter2@127.0.0.1:4000/v1";
    assert_eq!(
        roster_lines(
            &[endpoint_snapshot("behind-auth", local)],
            &SessionAuth::Global
        ),
        "- behind-auth [anthropic, 127.0.0.1:4000, local endpoint]\n",
    );

    for surface in [&roster, &reply] {
        assert!(
            !surface.contains("hunter2"),
            "a password reached a model-facing surface: {surface}",
        );
        assert!(
            !surface.contains("admin"),
            "a username reached a model-facing surface: {surface}",
        );
        assert!(
            !surface.contains('@'),
            "the userinfo delimiter survived: {surface}",
        );
    }
}

/// The predicate over the host spellings a `base_url` really produces. Positives
/// and negatives in one table: deleting the predicate reds the first half,
/// widening it to every host reds the second, and so does dropping the all-digits
/// port guard in `authority_host` — which nothing red before, measured by a
/// reviewer's mutation surviving the whole gate.
///
/// The negatives carry the refusal table for the accounting rule. Each entry is a
/// string whose local-looking PREFIX once answered for a public host, so relaxing
/// `authority_host` in any direction reds a named row rather than going quiet.
#[test]
fn host_locality_places_local_hosts_and_leaves_the_rest_bare() {
    for host in [
        "localhost",
        "localhost:4000",
        "LocalHost:4000",
        "127.0.0.1:1234",
        "127.5.6.7",
        "[::1]:4000",
        "[::1]",
        "10.0.0.5:8000",
        "172.16.0.1",
        "172.31.255.254",
        "192.168.1.50:8080",
        "169.254.13.1",
        "[fd00::1]:11434",
        "[fe80::1]:4000",
        // An empty port is a DEFAULTED port: `http://127.0.0.1:/v1` is legal, and
        // `providers::url_matches_host` already accepts that spelling, so refusing
        // it here would put two layers at odds over one string.
        "127.0.0.1:",
        // The one spelling a url authority can carry a zone id in. The bare
        // `fe80::1%eth0` is a NEGATIVE below, with every other unbracketed IPv6.
        "[fe80::1%25eth0]:4000",
        "[::ffff:127.0.0.1]:4000",
        // The unspecified address, which is what a local server PRINTS as its
        // listen address and so the likeliest thing pasted into a `base_url`.
        // These pin SEPARATE arms, which was measured rather than assumed:
        // `to_canonical` folds only a MAPPED address, so `0.0.0.0` reaches the V4
        // `is_unspecified` term and `[::]` reaches the V6 one. Dropping either
        // term alone reds exactly its own half.
        "0.0.0.0",
        "0.0.0.0:4000",
        "[::]:11434",
    ] {
        assert_eq!(
            host_locality(host),
            Some("local endpoint"),
            "`{host}` names a machine on this box or this network",
        );
    }

    for host in [
        // Both edges of the /12: `is_private` owns them, and a hand-rolled
        // `starts_with("172.")` would place the pair.
        "172.15.0.1",
        "172.32.0.1",
        // Names that merely SPELL the loopback one.
        "localhost.example.com",
        "notlocalhost",
        // Carrier-grade NAT: the block says nothing about who runs the box.
        "100.64.0.1",
        // Neighbour of the unspecified address: the widening is to that ADDRESS,
        // not to a `0.` prefix.
        "0.0.0.1",
        // A port is a port only when it is all digits. Without that guard the
        // first reads as `localhost` and the second as `127.0.0.1`, and a
        // query-bearing base url really does reach here with no `/` to cut on.
        "localhost:80a",
        "127.0.0.1:4000?x=1",
        // Names clauth would have to resolve, and it resolves nothing.
        "ollama.com",
        "api.deepseek.com",
        "openrouter.ai",
        "token-plan.ap-southeast-1.maas.aliyuncs.com",
        "8.8.8.8:443",
        "",
        // ── the refusal table: every byte accounted for, or nothing placed ──
        //
        // Bytes discarded after `%`. Each names a PUBLIC host while its prefix
        // reads local, and `url` percent-decodes the authority, so `%2E` becomes
        // a real dot and the request goes to `127.0.0.1.evil.com`. No zone
        // grammar can separate these: `.` is `unreserved`, so `2Eevil.com` is a
        // syntactically legal zone id (RFC 6874).
        "127.0.0.1%2Eevil.com",
        "10.0.0.1%anything",
        "::ffff:127.0.0.1%2Eevil.com",
        "[::ffff:127.0.0.1%2Eevil.com]",
        "[fe80::1%]:80",
        // Bytes discarded after `]`. A closed bracket must be followed by
        // nothing or `:digits`; anything else is a host the prefix does not
        // answer for.
        "[::1]@evil.com",
        "[::1]xyz",
        "[127.0.0.1]evil.com",
        "[10.0.0.1]:80x",
        "[::1",
        // `[IPv4]` is not authority syntax — brackets carry IPv6 only.
        "[127.0.0.1]",
        // Userinfo. Per RFC 3986 everything before `@` is userinfo, so the real
        // host is `evil.tld` and the local-looking text is attacker-chosen
        // decoration. Splitting at `@` and keeping the LEFT side would place all
        // of these; `providers::url_matches_host` documents the incident that
        // taught this repo so, and the render layer refuses them by never
        // treating a non-digit tail as a port.
        "[::1]:4000@evil.tld",
        "127.0.0.1:4000@evil.tld",
        "127.0.0.1@evil.tld",
        "localhost@evil.tld",
        "192.168.1.1@evil.tld",
        // Unbracketed IPv6, every spelling. RFC 3986 has no authority syntax for
        // one, so clauth refuses rather than guessing which host was meant.
        //
        // DO NOT DELETE THESE AS UNREACHABLE. They are reachable, and measured so:
        // `base_url_host` splits without validating, `Profile::base_url` is raw
        // config text, and nothing in the crate parses a url, so `http://::1/v1`
        // arrives as `::1` from a missing-brackets typo. They moved here from the
        // positive table as a deliberate behaviour cut on a live input — an
        // earlier draft of this comment called them impossible, which would have
        // invited deleting the rows and left the refusal pinned by nothing.
        "::1",
        "::",
        "fe80::1",
        "fe80::1%eth0",
        "fd00::1",
    ] {
        assert_eq!(
            host_locality(host),
            None,
            "`{host}` is not a host clauth can place",
        );
    }
}

#[test]
fn profiles_prose_handles_empty_roster_and_error_envelope() {
    assert_eq!(
        profiles_prose(&serde_json::json!({"profiles": []})),
        "no profiles"
    );
    assert_eq!(
        profiles_prose(&serde_json::json!({"ok": false, "reason": "profile not found: ghost"})),
        "error: profile not found: ghost"
    );
}

/// The same ruling on the folded live-usage clause: a delegate to an api-key
/// account reports that account's own figures, denies the limits that account
/// really lacks (a wallet denies none — the denial never rides an api
/// balance), and dates the figure off its own cache.
#[test]
fn live_usage_prose_answers_for_a_third_party_target() {
    assert_eq!(
        live_usage_prose(
            &serde_json::json!({
                "profile": "vendor",
                "kind": "third_party",
                "balance": "api balance: 31.45 CNY",
                "provider_windows": false,
                "has_wallet": true,
                "fetched_secs_ago": 30,
            }),
            "target",
        ),
        "target `vendor`: api balance: 31.45 CNY (cached 30s ago)",
    );
    assert_eq!(
        live_usage_prose(
            &serde_json::json!({
                "profile": "cnt",
                "kind": "third_party",
                "balance": "credits: 42 units",
                "provider_windows": false,
                "has_wallet": false,
                "fetched_secs_ago": 30,
            }),
            "target",
        ),
        "target `cnt`: no 5h/7d limits; credits: 42 units (cached 30s ago)",
    );
    assert_eq!(
        live_usage_prose(
            &serde_json::json!({
                "profile": "vendor",
                "kind": "third_party",
                "balance": "pro: 5h 12.5%, 7d 48%",
                "provider_windows": true,
                "fetched_secs_ago": 30,
            }),
            "target",
        ),
        "target `vendor`: pro: 5h 12.5%, 7d 48% (cached 30s ago)",
    );
    assert_eq!(
        live_usage_prose(
            &serde_json::json!({
                "profile": "vendor",
                "kind": "third_party",
                "balance": null,
            }),
            "target",
        ),
        "target `vendor`: usage unknown",
    );
}

/// Finding 9: an undated figure is a routing decision made on an unknown-age
/// number, and the MCP server refreshes no cache of its own. So a figure names
/// its age, and one past any refresh cadence still renders — dated and marked,
/// never suppressed.
#[test]
fn windows_prose_dates_its_figures_and_marks_a_stale_one() {
    let windows = serde_json::json!([{"label": "5h", "utilization_pct": 12.0}]);
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": windows,
            "fetched_secs_ago": 240,
        })),
        "5h 12% used (cached 4m ago)",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": windows,
            "fetched_secs_ago": 7500,
            "stale": true,
        })),
        "5h 12% used (cached 2h 5m ago, stale)",
        "a stale figure keeps its number: dropping it reads as clauth losing the account",
    );
    // The roster spends no tokens dating rows that are current, and still says
    // so when one is not.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": windows,
            "stale": true,
        })),
        "5h 12% used (stale)",
    );
}

/// The quota prose groups a window list by each figure's own read.
/// Figures sharing one read share one ` (cached <age>)` after the last of
/// them, groups joined by `; `; a list whose figures share one read prints
/// today's line, `, stale` included, and an undated one (the roster's) spends
/// no tokens on ages at all.
#[test]
fn windows_prose_groups_its_figures_by_their_own_read() {
    let now = crate::usage::now_epoch_secs();
    // Ages a day and three days back: `humanize_duration`'s day arm spells
    // `Nd Nh`, so only an hour-long stall can flip a pin, where a minute-age
    // fixture flips one every minute.
    let tap = crate::usage::epoch_secs_to_iso(now - 86_400);
    let poll = crate::usage::epoch_secs_to_iso(now - 259_200);
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": poll},
                {"label": "7d", "utilization_pct": 40.0, "read_at": poll},
            ],
            "fetched_secs_ago": 259_200,
            "stale": true,
        })),
        "5h 12% used, 7d 40% used (cached 3d 0h ago, stale)",
        "one read prints today's line, `stale` included",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": tap},
                {"label": "7d", "utilization_pct": 40.0, "read_at": tap},
                {"label": "7d opus", "utilization_pct": 30.0, "read_at": poll},
            ],
            "fetched_secs_ago": 259_200,
        })),
        "5h 12% used, 7d 40% used (cached 1d 0h ago); 7d opus 30% used (cached 3d 0h ago)",
        "each group carries its own read, groups joined by `; `",
    );
    // In the grouped form the `stale` verdict rides the clause of the group
    // whose read decides it — the older of the 5h and 7d reads, the pair the
    // age arm judges — in the one-read line's own spelling, and no other group
    // repeats it.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": tap},
                {"label": "7d", "utilization_pct": 40.0, "read_at": tap},
                {"label": "7d opus", "utilization_pct": 30.0, "read_at": poll},
            ],
            "fetched_secs_ago": 259_200,
            "stale": true,
        })),
        "5h 12% used, 7d 40% used (cached 1d 0h ago, stale); 7d opus 30% used (cached 3d 0h ago)",
        "the verdict rides the 5h/7d group, not the stalest figure's",
    );
    // The pair itself split across two reads: the older read decides, so the
    // verdict rides the 7d group even though the 5h group prints first.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": tap},
                {"label": "7d", "utilization_pct": 40.0, "read_at": poll},
                {"label": "7d opus", "utilization_pct": 30.0, "read_at": tap},
            ],
            "fetched_secs_ago": 259_200,
            "stale": true,
        })),
        "5h 12% used, 7d opus 30% used (cached 1d 0h ago); 7d 40% used (cached 3d 0h ago, stale)",
        "the older of the 5h/7d reads carries the verdict",
    );
    // One group prints ITS read, not the payload's stalest figure: a fetch-only
    // figure (extra usage, a per-model row) older than the pair's status line
    // reading leaves the payload age behind.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": tap},
                {"label": "7d", "utilization_pct": 40.0, "read_at": tap},
            ],
            "fetched_secs_ago": 259_200,
        })),
        "5h 12% used, 7d 40% used (cached 1d 0h ago)",
        "one group's own read dates it, not the body's stalest figure",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": tap},
                {"label": "7d", "utilization_pct": 40.0, "read_at": tap},
            ],
            "fetched_secs_ago": 259_200,
            "stale": true,
        })),
        "5h 12% used, 7d 40% used (cached 1d 0h ago, stale)",
        "the one group carries the verdict at its own read",
    );
    // Rows nothing dates (a stamp ahead of the clock) take the payload's age,
    // so the pair joins the per-model figure's group under the body's own
    // read: one group, the verdict included.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0},
                {"label": "7d", "utilization_pct": 40.0},
                {"label": "7d opus", "utilization_pct": 30.0, "read_at": poll},
            ],
            "fetched_secs_ago": 259_200,
            "stale": true,
        })),
        "5h 12% used, 7d 40% used, 7d opus 30% used (cached 3d 0h ago, stale)",
        "undated rows take the payload's age and group with the figure that shares it",
    );
    // A pair published but dated NOWHERE, with the body undated too, has no
    // clause of its own to carry the verdict: the line falls back to today's
    // spelling so the verdict never vanishes.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0},
                {"label": "7d", "utilization_pct": 40.0},
                {"label": "7d opus", "utilization_pct": 30.0, "read_at": poll},
            ],
            "stale": true,
        })),
        "5h 12% used, 7d 40% used, 7d opus 30% used (stale)",
        "an undated pair keeps today's flat line, verdict included",
    );
    // The same payload through the roster's spelling prints no age: the
    // caller, never the payload, decides.
    assert_eq!(
        roster_windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": tap},
                {"label": "7d", "utilization_pct": 40.0, "read_at": poll},
            ],
            "stale": true,
        })),
        "5h 12% used, 7d 40% used (stale)",
        "the roster's bare line stays byte for byte",
    );
    // ... and an age-printing caller groups it, body age or none.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": tap},
                {"label": "7d", "utilization_pct": 40.0, "read_at": poll},
            ],
            "stale": true,
        })),
        "5h 12% used (cached 1d 0h ago); 7d 40% used (cached 3d 0h ago, stale)",
        "a payload with no whole-body age still groups for a dated caller",
    );
}

/// A row nothing dates takes the payload's own age — the body read it with
/// its fetch — so a window whose own stamp is unusable is still dated at the
/// body's fetch, not left bare beside a dated figure. A stamp ahead of the
/// clock is one of those: it proves the clock moved, not that the figure was
/// read just now, so it takes the payload's age and never a fresher group.
#[test]
fn windows_prose_dates_a_row_nothing_dates_at_the_payloads_age() {
    let now = crate::usage::now_epoch_secs();
    let tap = crate::usage::epoch_secs_to_iso(now - 86_400);
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0},
                {"label": "7d", "utilization_pct": 40.0, "read_at": tap},
                {"label": "7d opus", "utilization_pct": 30.0},
            ],
            "fetched_secs_ago": 259_200,
        })),
        "5h 12% used, 7d opus 30% used (cached 3d 0h ago); 7d 40% used (cached 1d 0h ago)",
        "an undated row joins the payload's own read, never a bare group",
    );
    // A day ahead, so no test-thread stall can turn the stamp into a past one.
    let future = crate::usage::epoch_secs_to_iso(now + 86_400);
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": future},
                {"label": "7d", "utilization_pct": 40.0, "read_at": tap},
            ],
            "fetched_secs_ago": 259_200,
        })),
        "5h 12% used (cached 3d 0h ago); 7d 40% used (cached 1d 0h ago)",
        "a future read stamp falls back to the payload's age, never `just now`",
    );
    // The verdict's deciding chain takes the same guard: a future-stamped pair
    // row counts as absent, so it cannot claim the verdict at a fresher group.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": tap},
                {"label": "7d", "utilization_pct": 40.0, "read_at": future},
            ],
            "fetched_secs_ago": 259_200,
            "stale": true,
        })),
        "5h 12% used (cached 1d 0h ago); 7d 40% used (cached 3d 0h ago, stale)",
        "a future pair stamp cannot decide the verdict",
    );
}

/// The guard's boundary: a stamp exactly at the clock is a read, so it dates
/// its own group (`just now`), while one a second ahead is undated. The clock
/// is pinned, because only the pinned instant can put a stamp on it.
#[test]
fn windows_prose_keeps_a_read_stamp_exactly_at_the_clock() {
    let now = 1_800_000_000;
    let at_now = crate::usage::epoch_secs_to_iso(now);
    let ahead = crate::usage::epoch_secs_to_iso(now + 1);
    assert_eq!(
        windows_prose_at(
            &serde_json::json!({
                "kind": "oauth",
                "windows": [
                    {"label": "5h", "utilization_pct": 12.0, "read_at": at_now},
                    {"label": "7d", "utilization_pct": 40.0, "read_at": at_now},
                ],
                "fetched_secs_ago": 2400,
            }),
            now
        ),
        "5h 12% used, 7d 40% used (cached just now)",
        "a stamp at the clock is a read at the clock",
    );
    assert_eq!(
        windows_prose_at(
            &serde_json::json!({
                "kind": "oauth",
                "windows": [
                    {"label": "5h", "utilization_pct": 12.0, "read_at": ahead},
                    {"label": "7d", "utilization_pct": 40.0, "read_at": at_now},
                ],
                "fetched_secs_ago": 2400,
            }),
            now
        ),
        "5h 12% used (cached 40m ago); 7d 40% used (cached just now)",
        "a stamp a second ahead is undated and takes the payload's age",
    );
}

/// The `, stale` verdict rides the group holding the older of the PUBLISHED
/// 5h/7d rows — a lapsed window's row drops from the array, so its read cannot
/// decide — and when neither pair row is published the oldest group carries
/// it.
#[test]
fn the_stale_verdict_rides_the_published_pair_or_the_oldest_group() {
    let now = crate::usage::now_epoch_secs();
    let tap = crate::usage::epoch_secs_to_iso(now - 86_400);
    let poll = crate::usage::epoch_secs_to_iso(now - 259_200);
    // The 7d row lapsed and dropped: the published 5h read decides, so the
    // verdict rides that group and the older per-model group stays unmarked.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0, "read_at": tap},
                {"label": "7d opus", "utilization_pct": 30.0, "read_at": poll},
            ],
            "fetched_secs_ago": 259_200,
            "stale": true,
        })),
        "5h 12% used (cached 1d 0h ago, stale); 7d opus 30% used (cached 3d 0h ago)",
        "the published 5h read decides, not the lapsed 7d behind the verdict",
    );
    // Neither pair row is published (a body with no 5h whose 7d lapsed): no
    // pair read can hold the verdict, so the oldest group carries it.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "7d opus", "utilization_pct": 30.0, "read_at": poll},
                {"label": "30d", "utilization_pct": 12.0, "read_at": tap},
            ],
            "fetched_secs_ago": 259_200,
            "stale": true,
        })),
        "7d opus 30% used (cached 3d 0h ago, stale); 30d 12% used (cached 1d 0h ago)",
        "with no pair row published, the oldest group carries the verdict",
    );
    // Nothing dates anything (an undated body whose stamps are ahead of the
    // clock): no group can carry the verdict, and the flat line keeps it.
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [
                {"label": "5h", "utilization_pct": 12.0},
                {"label": "7d", "utilization_pct": 40.0},
            ],
            "stale": true,
        })),
        "5h 12% used, 7d 40% used (stale)",
        "an all-undated list keeps the flat line and its verdict",
    );
}

/// The roster's reset stamp is a LOCAL prose stamp paired with its countdown,
/// never the raw ISO `resets_at` the payload carries: no `T`, no `Z`, no `+`
/// offset and no fractional seconds. Both windows take the same treatment
/// because they share the arm.
#[test]
fn windows_prose_renders_a_local_reset_stamp_with_a_countdown_not_the_raw_iso() {
    let now = crate::usage::now_epoch_secs();
    let five_h = crate::usage::epoch_secs_to_iso(now + 3_600 + 30);
    let seven_d = crate::usage::epoch_secs_to_iso(now + 7 * 86_400 + 30);
    let out = windows_prose(&serde_json::json!({
        "kind": "oauth",
        "windows": [
            {"label": "5h", "utilization_pct": 74.0, "resets_at": five_h},
            {"label": "7d", "utilization_pct": 12.0, "resets_at": seven_d},
        ],
    }));
    assert!(out.contains("resets at "), "{out}");
    assert!(out.contains(" · "), "countdown missing: {out}");
    // Negate on the STAMP alone: `T`/`Z`/`+`/`.` have no legitimate producer in
    // a stamp, while a fractional `utilization_pct` would put `.` in the figure
    // and a whole-string negation would then false-positive.
    let stamps: Vec<&str> = out
        .split("resets at ")
        .skip(1)
        .map(|clause| clause.split(" · ").next().unwrap())
        .collect();
    assert_eq!(stamps.len(), 2, "both windows carry a stamp: {out}");
    for stamp in stamps {
        assert!(!stamp.contains('T'), "raw ISO `T` leaked: {stamp}");
        assert!(!stamp.contains('Z'), "raw ISO `Z` leaked: {stamp}");
        assert!(!stamp.contains('+'), "raw ISO offset leaked: {stamp}");
        assert!(!stamp.contains('.'), "fractional seconds leaked: {stamp}");
    }
}

/// The countdown is pinned to the stored delta: the rendered figure equals
/// `humanize_duration` of the same seconds-until-reset the test wrote into
/// `resets_at`. A mid-minute delta keeps a ±1 s clock straddle from flipping the
/// unit, so the pin is exact without a clock seam.
#[test]
fn windows_prose_pins_the_reset_countdown_to_the_stored_delta() {
    let delta = 23 * 3600 + 4 * 60 + 30;
    let now = crate::usage::now_epoch_secs();
    let resets_at = crate::usage::epoch_secs_to_iso(now + delta);
    let out = windows_prose(&serde_json::json!({
        "kind": "oauth",
        "windows": [{"label": "5h", "utilization_pct": 74.0, "resets_at": resets_at}],
    }));
    let expected = crate::usage::humanize_duration(delta);
    assert!(
        out.contains(&format!(" · {expected})")),
        "countdown {expected} not found in {out}"
    );
}

/// A missing or unparseable `resets_at` drops the parenthetical entirely — the
/// figure stands alone, and the raw ISO never surfaces.
#[test]
fn windows_prose_drops_a_missing_or_unparseable_resets_at() {
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [{"label": "5h", "utilization_pct": 12.0, "resets_at": null}],
        })),
        "5h 12% used",
    );
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [{"label": "5h", "utilization_pct": 12.0, "resets_at": "not-a-time"}],
        })),
        "5h 12% used",
    );
}

/// A reset already in the past is a stale reading, not a countdown: `resets at
/// <past> · now` would claim a reset that already happened and a false `now`.
/// The figure stands alone; `freshness_clause` is what marks it stale.
#[test]
fn windows_prose_drops_a_past_resets_at() {
    let past = crate::usage::epoch_secs_to_iso(crate::usage::now_epoch_secs() - 3_600);
    assert_eq!(
        windows_prose(&serde_json::json!({
            "kind": "oauth",
            "windows": [{"label": "5h", "utilization_pct": 74.0, "resets_at": past}],
        })),
        "5h 74% used",
    );
}

/// The session arm renders its row through `profile_line` (so it inherits the
/// roster's own guards), names how it resolved, then folds live usage and the
/// digest. The live-usage clause is dropped when it would restate the row's
/// own headroom — the session runs on the configured active account — but its
/// age rides the row, since that is the one freshness cue the row omits.
#[test]
fn session_scope_prose_names_the_row_its_source_and_usage() {
    let row = serde_json::json!({
        "name": "kerry",
        "active": true,
        "provider": "anthropic",
        "tier": "Free",
        "windows": {"kind": "oauth", "windows": [{"label": "5h", "utilization_pct": 12.0}]},
        "source": "session_dir"
    });
    let same_account = serde_json::json!({
        "scope": "session",
        "profiles": [row],
        "live_usage": {"profile": "kerry", "kind": "oauth", "5h_used_pct": 12.0, "7d_used_pct": null, "fetched_secs_ago": 240}
    });
    assert_eq!(
        profiles_prose(&same_account),
        "- kerry (global active) [anthropic, Free]: 5h 12% used (cached 4m ago); source `session_dir`",
        "one account, one headroom clause: the row already marks it `(global active)`, its age rides the row",
    );

    // A session pinned to a profile the config is NOT active on: two accounts,
    // so both clauses carry news and both are rendered.
    let mut split = same_account.clone();
    split["profiles"][0]["active"] = serde_json::json!(false);
    split["live_usage"] = serde_json::json!({"profile": "work", "kind": "oauth", "5h_used_pct": 40.0, "7d_used_pct": null});
    assert_eq!(
        profiles_prose(&split),
        "- kerry [anthropic, Free]: 5h 12% used; source `session_dir`; \
         active profile `work`: 5h 40% used, 7d unknown",
    );

    // The digest clause rides only when something moved, after whatever
    // precedes it; a null from/to reads `none`, never a dropped half.
    let mut moved = same_account.clone();
    moved["since_your_last_call"] = serde_json::json!({
        "active_profile": {"from": null, "to": "kerry"},
        "usage_cache": true
    });
    assert_eq!(
        profiles_prose(&moved),
        "- kerry (global active) [anthropic, Free]: 5h 12% used (cached 4m ago); source `session_dir`; \
         since your last call: active profile none → `kerry`; usage cache refreshed"
    );
}

/// The digest prose spells only what carries news: one part per moved
/// observable, no timestamps (an mtime is not a figure a reader acts on), and
/// nothing at all for an absent object.
#[test]
fn digest_prose_names_only_moved_observables() {
    assert_eq!(
        digest_prose(&serde_json::json!({
            "active_profile": {"from": "a", "to": "b"},
            "usage_cache": true,
            "credentials": true
        })),
        "since your last call: active profile `a` → `b`; usage cache refreshed; credentials file rewritten"
    );
    assert_eq!(
        digest_prose(&serde_json::json!({"credentials": true})),
        "since your last call: credentials file rewritten"
    );
    assert_eq!(
        digest_prose(&serde_json::Value::Null),
        "",
        "an absent digest renders nothing, so folded prose stays unchanged"
    );
}

/// The listing names one line per job, and an empty store answers "no delegate
/// jobs" rather than nothing. The empty case is pinned here rather than only
/// through the handler: the handler writes no `jobs` key at all for an empty
/// store, and this renderer is `pub(crate)` and answers for whatever payload it
/// is handed.
#[test]
fn monitor_state_prose_lists_the_delegates_and_says_nothing_when_there_are_none() {
    assert_eq!(
        monitor_state_prose(&serde_json::json!({})),
        "no delegate jobs",
        "an empty store names itself"
    );

    let listed = monitor_state_prose(&serde_json::json!({
        "jobs": [
            {"job_id": "d-a-0", "profile": "one", "state": "running", "elapsed_secs": 65},
            {"job_id": "d-b-0", "profile": "two", "state": "blocking", "elapsed_secs": 20},
            {"job_id": "d-c-0", "profile": "three", "state": "done", "since_secs": 90},
            {"job_id": "d-d-0", "profile": "four", "state": "orphaned", "since_secs": 4000},
        ],
        "jobs_not_listed": 3,
    }));
    assert_eq!(
        listed,
        [
            "delegates clauth holds:",
            "  job `d-a-0` running on `one`, elapsed 1m 5s",
            "  job `d-b-0` blocking on `two` (its own caller takes the result), elapsed 20s",
            "  job `d-c-0` done on `three`, finished 1m 30s ago",
            "  job `d-d-0` orphaned on `four`, last seen 1h 6m ago",
            "  +3 older not listed",
        ]
        .join("\n"),
        "each state is dated by the question that state makes worth asking"
    );
}

/// An orphaned listing row carries the run's session id, because the orphan
/// case is the one where the operator has no other handle: the server that
/// was writing the record is gone, and the resume id is the only way back
/// into the run's transcript. A RUNNING row carries none of this: its session
/// is still held by the live run, and inviting a resume onto a session the
/// run still holds is the collision the row deliberately does not offer. An
/// orphan whose recorded child still writes the transcript is no handle
/// either (`resumable: false`): a resume would put a second writer on a live
/// session.
#[test]
fn an_orphaned_listing_row_carries_the_resume_handle_a_running_one_does_not() {
    let listed = monitor_state_prose(&serde_json::json!({
        "jobs": [
            {
                "job_id": "d-a-0",
                "profile": "one",
                "state": "running",
                "elapsed_secs": 65,
                "session_id": "held-by-the-live-run",
            },
            {
                "job_id": "d-d-0",
                "profile": "four",
                "state": "orphaned",
                "since_secs": 4000,
                "session_id": "6cc9c767-1cc3-4e77-a787-a7f8a6d41515",
                "resumable": true,
            },
            {
                "job_id": "d-e-0",
                "profile": "five",
                "state": "orphaned",
                "since_secs": 10,
                "session_id": "still-being-written",
                "resumable": false,
            },
        ],
    }));
    assert_eq!(
        listed,
        [
            "delegates clauth holds:",
            "  job `d-a-0` running on `one`, elapsed 1m 5s",
            "  job `d-d-0` orphaned on `four`; resume with session id `6cc9c767-1cc3-4e77-a787-a7f8a6d41515`, last seen 1h 6m ago",
            "  job `d-e-0` orphaned on `five`, last seen 10s ago",
        ]
        .join("\n"),
        "only a resumable orphaned row offers the handle, and the age phrase stays the row's tail"
    );
}

/// Zero is a real value on every one of these spans, and `humanize_duration`
/// spells it `now` — which renders `elapsed now` and `finished now ago`.
///
/// A job that finished under a second ago and a fan-out member that just
/// launched are both routine, so this is not an edge case. The rule lives in
/// `format::humanize_span`, shared with `clauth jobs`, rather than being guarded
/// a third time here.
#[test]
fn a_listing_row_renders_a_zero_span_as_a_length_not_as_an_instant() {
    let listed = monitor_state_prose(&serde_json::json!({
        "status": "armed",
        "jobs": [
            {"job_id": "d-a-0", "profile": "one", "state": "running", "elapsed_secs": 0},
            {"job_id": "d-b-0", "profile": "two", "state": "done", "since_secs": 0},
            {"job_id": "d-c-0", "profile": "three", "state": "orphaned", "since_secs": 0},
        ],
    }));

    assert!(
        listed.contains("job `d-a-0` running on `one`, elapsed 0s"),
        "{listed}"
    );
    assert!(
        listed.contains("job `d-b-0` done on `two`, finished 0s ago"),
        "{listed}"
    );
    assert!(
        listed.contains("job `d-c-0` orphaned on `three`, last seen 0s ago"),
        "{listed}"
    );
    assert!(
        !listed.contains("now ago") && !listed.contains("elapsed now"),
        "a span never reads as an instant: {listed}"
    );
}

/// An orphan is always at least a day old (silence past `RUNNING_TTL_MS` is
/// what makes one), and its age renders at the day scale — where the zero
/// hour remainder is the canonical spelling, not an edge: `1d 0h`, never `1d`
/// or `24h`. The `1d 1h` remainder shape is pinned by `humanize_duration`'s
/// own test; this pins the zero one.
#[test]
fn an_orphaned_row_renders_the_day_scale_spelling() {
    let listed = monitor_state_prose(&serde_json::json!({
        "status": "armed",
        "jobs": [
            {"job_id": "d-e-0", "profile": "five", "state": "orphaned", "since_secs": 86_400},
        ],
    }));

    assert!(
        listed.contains("job `d-e-0` orphaned on `five`, last seen 1d 0h ago"),
        "{listed}"
    );
}

/// A `jobs_not_listed` of zero is a claim about nothing.
///
/// Pinned at the renderer as well as at the producer: the rule belongs to each
/// layer, and this function answers for whatever payload it is handed.
#[test]
fn monitor_state_prose_names_no_overflow_when_nothing_was_left_out() {
    let listed = monitor_state_prose(&serde_json::json!({
        "status": "armed",
        "jobs": [{"job_id": "d-a-0", "profile": "one", "state": "running", "elapsed_secs": 30}],
        "jobs_not_listed": 0,
    }));

    assert!(
        listed.contains("job `d-a-0`"),
        "the row still renders: {listed}"
    );
    assert!(
        !listed.contains("older not listed"),
        "but zero left out is nothing to say: {listed}"
    );
}

#[test]
fn session_scope_prose_says_unknown_when_unresolved() {
    let p = serde_json::json!({
        "scope": "session",
        "profiles": [],
        "live_usage": {"profile": null}
    });
    assert_eq!(
        profiles_prose(&p),
        "session profile unknown, source unknown; active profile none"
    );
}

/// A healthy row is the model's name and rate. `degraded` / `rate_limited_recent`
/// / `samples` are payload fields a healthy row spells as `false` or noise, so
/// none may reach the prose: a spelled-out `false` costs tokens for nothing.
/// The named fixture uses a real model name: the row builder never emits the
/// placeholder string any more, so a literal `default` here would pin a row
/// shape that cannot exist.
#[test]
fn throughput_prose_healthy_row_is_name_and_rate_only() {
    let rows = vec![serde_json::json!({
        "model": "deepseek-chat",
        "tok_s": 64.5,
        "samples": 4,
        "degraded": false,
        "rate_limited_recent": false,
        "retry_after_s": null
    })];
    let out = throughput_prose(&rows);
    assert_eq!(out, "`deepseek-chat` 64.5 tok/s");
    assert!(
        !out.contains("degraded")
            && !out.contains("rate_limited")
            && !out.contains("samples")
            && !out.contains("false"),
        "a healthy row must not spell its false flags or its sample count: {out}",
    );
}

/// A row whose store key was the `default` placeholder carries no `model`
/// field at all, so the roster renders the rate alone — the same nameless
/// reading the delegate warning gives.
#[test]
fn throughput_prose_renders_a_placeholder_row_without_a_model_name() {
    let rows = vec![serde_json::json!({
        "tok_s": 12.3,
        "samples": 3,
        "degraded": true,
        "rate_limited_recent": false,
        "retry_after_s": null
    })];
    assert_eq!(throughput_prose(&rows), "12.3 tok/s (degraded)");
}

/// Flags appear as words only when true, and the retry delay rides with the
/// rate-limit flag, never alone.
#[test]
fn throughput_prose_flags_appear_only_when_true_with_retry_delay() {
    let rows = vec![
        serde_json::json!({
            "model": "a",
            "tok_s": 12.3,
            "samples": 5,
            "degraded": true,
            "rate_limited_recent": false,
            "retry_after_s": null
        }),
        serde_json::json!({
            "model": "b",
            "tok_s": 0.0,
            "samples": 0,
            "degraded": false,
            "rate_limited_recent": true,
            "retry_after_s": 30
        }),
        serde_json::json!({
            "model": "c",
            "tok_s": 1.1,
            "samples": 2,
            "degraded": true,
            "rate_limited_recent": true,
            "retry_after_s": null
        }),
    ];
    assert_eq!(
        throughput_prose(&rows),
        "`a` 12.3 tok/s (degraded); `b` 0 tok/s (rate-limited recently, retry in 30s); `c` 1.1 tok/s (degraded, rate-limited recently)"
    );
}

/// The documented usage fields read as English; a field claude added that
/// clauth does not document keeps its name in backticks so no figure vanishes.
#[test]
fn usage_prose_documented_fields_read_english_and_unknown_keys_survive() {
    let u = serde_json::json!({
        "input_tokens": 100,
        "output_tokens": 50,
        "cache_read_input_tokens": 30
    });
    assert_eq!(
        usage_prose(&u),
        "input 100 tokens, output 50 tokens, `cache_read_input_tokens` 30"
    );
}

/// The usage object a real delegate produced on 2026-08-17, kept as the
/// captured bytes. A zero, an empty string, an empty array, and an all-zero
/// nested object carry no figure and drop. `input_tokens` and `output_tokens`
/// stay even at zero. Survivors keep claude's wire order.
const CAPTURED_USAGE: &str = r#"{"input_tokens":83930,"cache_creation_input_tokens":0,"cache_read_input_tokens":3948672,"output_tokens":40681,"output_tokens_details":{"thinking_tokens":0},"server_tool_use":{"web_search_requests":0,"web_fetch_requests":0},"service_tier":"standard","cache_creation":{"ephemeral_1h_input_tokens":0,"ephemeral_5m_input_tokens":0},"inference_geo":"","iterations":[],"speed":"standard"}"#;

#[test]
fn usage_prose_drops_fields_without_a_figure_and_keeps_wire_order() {
    let u: Value = serde_json::from_str(CAPTURED_USAGE).unwrap();
    assert_eq!(
        usage_prose(&u),
        "input 83930 tokens, `cache_read_input_tokens` 3948672, output 40681 tokens, \
         `service_tier` standard, `speed` standard"
    );
}

/// The same delegate's usage with each composite holding one non-zero leaf
/// beside zero siblings. The lucky fixture above hid that composites dumped
/// raw JSON; this one reds on the dotted-path rewrite. Its cache total
/// (26800) equals the sum of its `cache_creation.*` leaves (0 + 26800), so
/// the total drops and the leaf renders the figure once.
const NONLUCKY_USAGE: &str = r#"{"input_tokens":83930,"cache_creation_input_tokens":26800,"cache_read_input_tokens":3948672,"output_tokens":40681,"output_tokens_details":{"thinking_tokens":5000},"server_tool_use":{"web_search_requests":2,"web_fetch_requests":0},"service_tier":"standard","cache_creation":{"ephemeral_1h_input_tokens":0,"ephemeral_5m_input_tokens":26800},"inference_geo":"","iterations":[],"speed":"standard"}"#;

#[test]
fn usage_prose_renders_surviving_leaves_by_dotted_path() {
    let u: Value = serde_json::from_str(NONLUCKY_USAGE).unwrap();
    assert_eq!(
        usage_prose(&u),
        "input 83930 tokens, `cache_read_input_tokens` 3948672, output 40681 tokens, \
         `output_tokens_details.thinking_tokens` 5000, \
         `server_tool_use.web_search_requests` 2, `service_tier` standard, \
         `cache_creation.ephemeral_5m_input_tokens` 26800, `speed` standard"
    );
}

/// A run that produced no output is a real run. The two documented fields
/// render even at zero while a zero elsewhere drops.
#[test]
fn usage_prose_keeps_input_and_output_tokens_even_at_zero() {
    let u: Value = serde_json::from_str(
        r#"{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":0,"service_tier":"standard"}"#,
    )
    .unwrap();
    assert_eq!(
        usage_prose(&u),
        "input 0 tokens, output 0 tokens, `service_tier` standard"
    );
}

/// A set flag reads `set`; an unset flag is the boolean twin of the zero this
/// function drops, and a null is claude's own noise. Both bool arms and the
/// null arm are reached here.
#[test]
fn usage_prose_renders_a_set_flag_and_drops_unset_and_null() {
    let u = serde_json::json!({"input_tokens":1,"flag":true,"off":false,"gone":null});
    assert_eq!(usage_prose(&u), "input 1 tokens, `flag` set");
}

/// An empty object and an object whose every field filters out both read as
/// nothing, so the caller's `!tokens.is_empty()` guard drops the clause.
#[test]
fn usage_prose_empty_and_all_filtered_are_empty() {
    assert_eq!(usage_prose(&serde_json::json!({})), "");
    assert_eq!(usage_prose(&serde_json::json!({"z": 0, "n": {"x": 0}})), "");
}

/// The two documented fields always produce a clause: a run that produced no
/// output is real signal, and a non-number still reads English and says
/// clauth has no figure rather than dropping the clause.
#[test]
fn usage_prose_renders_the_documented_fields_even_without_a_number() {
    let u = serde_json::json!({"input_tokens": null, "output_tokens": ""});
    assert_eq!(
        usage_prose(&u),
        "input unknown tokens, output unknown tokens"
    );
}

/// Arrays recurse like objects, an index joining the path with a dot. A zero
/// scalar still drops; the surviving leaves keep their full paths.
#[test]
fn usage_prose_recurses_into_arrays_and_scalars() {
    let u = serde_json::json!({"samples": [5, 0, 7]});
    assert_eq!(usage_prose(&u), "`samples.0` 5, `samples.2` 7");
}

/// A stringified number is a figure: clauth fronts third-party proxies that
/// stringify numerics, so `"83930"` reads as the number, and a stringified
/// zero is still the always-render zero on a documented key.
#[test]
fn usage_prose_reads_a_stringified_number_as_the_figure() {
    let u = serde_json::json!({"input_tokens": "83930", "output_tokens": "0"});
    assert_eq!(usage_prose(&u), "input 83930 tokens, output 0 tokens");
}

/// A stringified zero drops like any zero; a stringified non-zero survives as
/// the number.
#[test]
fn usage_prose_drops_a_stringified_zero_and_keeps_a_stringified_figure() {
    let u = serde_json::json!({"a": "0", "b": "26800"});
    assert_eq!(usage_prose(&u), "`b` 26800");
}

/// A pathological usage object is cut to the budget and ends with a single
/// `…`, so it cannot dominate the reply. The cut walks Unicode scalars, so it
/// never lands mid-scalar (a multi-byte char is taken whole or not at all).
#[test]
fn usage_prose_cuts_a_long_clause_and_ends_with_an_ellipsis() {
    let u = serde_json::json!({"s": "x".repeat(2000)});
    let prose = usage_prose(&u);
    assert!(prose.ends_with('…'), "{prose}");
    assert_eq!(prose.chars().count(), USAGE_BUDGET, "{prose}");
    assert_eq!(prose, format!("`s` {}…", "x".repeat(USAGE_BUDGET - 5)));
}

/// Pins the budget from ABOVE, which its sibling cut test cannot: that one
/// derives its expected length from `USAGE_BUDGET` itself, so raising the
/// constant moves both sides together and the assertion follows it anywhere.
/// This fixture is a fixed 330 characters, so a budget raised past it stops
/// cutting and reds here. With the no-cut guard below pinning from underneath,
/// the constant is bounded to (254, 330) rather than merely "some number".
#[test]
fn usage_prose_cuts_a_clause_only_a_little_over_the_budget() {
    let u = serde_json::json!({"s": "x".repeat(326)});
    let prose = usage_prose(&u);
    assert!(prose.ends_with('…'), "a 330-char clause is cut: {prose}");
    assert!(
        prose.chars().count() < 330,
        "the cut is a real cut, not a copy: {prose}",
    );
}

/// The composite-heavy envelope renders at 254 of the 320 budget and must not
/// be cut. This is the regression guard on the budget: the day the constant
/// drops below the observed envelope, or the wire grows a field, this exact
/// string reds rather than silently gaining a trailing `…`.
#[test]
fn usage_prose_does_not_cut_the_composite_heavy_envelope() {
    let u: Value = serde_json::from_str(NONLUCKY_USAGE).unwrap();
    let prose = usage_prose(&u);
    assert_eq!(
        prose,
        "input 83930 tokens, `cache_read_input_tokens` 3948672, output 40681 tokens, \
         `output_tokens_details.thinking_tokens` 5000, \
         `server_tool_use.web_search_requests` 2, `service_tier` standard, \
         `cache_creation.ephemeral_5m_input_tokens` 26800, `speed` standard"
    );
    assert_eq!(prose.chars().count(), 254, "{prose}");
    assert!(!prose.ends_with('…'), "{prose}");
}

/// Anthropic's cache total equals the sum of its breakdown leaves, so a
/// single-TTL envelope shows the figure once: the leaf renders, the total
/// drops.
#[test]
fn usage_prose_shows_a_single_ttl_cache_figure_once() {
    let u = serde_json::json!({
        "cache_creation_input_tokens": 26800,
        "cache_creation": {
            "ephemeral_1h_input_tokens": 0,
            "ephemeral_5m_input_tokens": 26800,
        },
    });
    assert_eq!(
        usage_prose(&u),
        "`cache_creation.ephemeral_5m_input_tokens` 26800"
    );
}

/// A two-TTL envelope's total is still the sum, so both leaves render and the
/// total does not repeat them.
#[test]
fn usage_prose_keeps_both_leaves_when_two_ttls_share_the_total() {
    let u = serde_json::json!({
        "cache_creation_input_tokens": 300,
        "cache_creation": {
            "ephemeral_1h_input_tokens": 100,
            "ephemeral_5m_input_tokens": 200,
        },
    });
    assert_eq!(
        usage_prose(&u),
        "`cache_creation.ephemeral_1h_input_tokens` 100, \
         `cache_creation.ephemeral_5m_input_tokens` 200"
    );
}

/// A total that disagrees with its breakdown is not the same figure, so both
/// render; a total with no breakdown at all renders alone. A stringified
/// total counts as its numeric twin.
#[test]
fn usage_prose_keeps_a_cache_total_that_disagrees_with_its_breakdown() {
    let partial = serde_json::json!({
        "cache_creation_input_tokens": 300,
        "cache_creation": {"ephemeral_5m_input_tokens": 100},
    });
    assert_eq!(
        usage_prose(&partial),
        "`cache_creation_input_tokens` 300, `cache_creation.ephemeral_5m_input_tokens` 100"
    );
    let no_breakdown = serde_json::json!({"cache_creation_input_tokens": "300"});
    assert_eq!(
        usage_prose(&no_breakdown),
        "`cache_creation_input_tokens` 300"
    );
    let empty_breakdown = serde_json::json!({
        "cache_creation_input_tokens": 300,
        "cache_creation": {},
    });
    assert_eq!(
        usage_prose(&empty_breakdown),
        "`cache_creation_input_tokens` 300"
    );
}

/// An empty or all-whitespace usage key renders `(unnamed)` rather than a
/// blank span, so the figure stays visible with a name a reader can act on; a
/// nested blank key reads the same in its path, and a string figure takes the
/// marker too. A key with real content keeps its own spelling, edge
/// whitespace included.
#[test]
fn usage_prose_names_an_empty_key_rather_than_rendering_empty_backticks() {
    assert_eq!(usage_prose(&serde_json::json!({"": 5})), "`(unnamed)` 5");
    assert_eq!(usage_prose(&serde_json::json!({" ": 5})), "`(unnamed)` 5");
    assert_eq!(
        usage_prose(&serde_json::json!({"a b": {" ": 5}})),
        "`a b.(unnamed)` 5"
    );
    assert_eq!(usage_prose(&serde_json::json!({" x ": 5})), "` x ` 5");
    assert_eq!(
        usage_prose(&serde_json::json!({"a": {"": 5}})),
        "`a.(unnamed)` 5"
    );
    assert_eq!(usage_prose(&serde_json::json!({"": "x"})), "`(unnamed)` x");
}

/// The finished envelope carries the blank-key rule through to the line the
/// model reads, not only into `usage_prose`'s own output.
#[test]
fn envelope_prose_names_a_blank_usage_key() {
    let e = serde_json::json!({
        "is_error": false,
        "result": "done",
        "usage": {" ": 5},
    });
    assert_eq!(envelope_prose(&e), "finished: done, usage: `(unnamed)` 5");
}

/// The child's `usage` bytes are its own self-report priced against Anthropic's
/// card, so a non-anthropic label qualifies them with who actually served.
/// `live_usage.served_by` is that call-resolved label, read here as data.
#[test]
fn envelope_prose_qualifies_usage_for_a_non_anthropic_served_by() {
    let e = serde_json::json!({
        "is_error": false,
        "result": "done",
        "usage": {"input_tokens": 5},
        "live_usage": {"served_by": "DeepSeek"},
    });
    assert_eq!(
        envelope_prose(&e),
        "finished: done, usage: input 5 tokens (served by DeepSeek)"
    );
}

/// A positive `anthropic` earns the bare clause: the bytes are Anthropic-served,
/// so no qualifier is added.
#[test]
fn envelope_prose_leaves_usage_bare_for_an_anthropic_served_by() {
    let e = serde_json::json!({
        "is_error": false,
        "result": "done",
        "usage": {"input_tokens": 5},
        "live_usage": {"served_by": "anthropic"},
    });
    assert_eq!(envelope_prose(&e), "finished: done, usage: input 5 tokens");
}

/// No `live_usage.served_by` means no answer about who served; the clause keeps
/// its old spelling. A missing `live_usage` object and an empty label are the
/// same case, the latter pinned on the `!p.is_empty()` guard.
///
/// A `provider` key is the same case too, and that is the point of the split:
/// `provider` answers how an ACCOUNT is typed everywhere else in this server,
/// so reading it here would let one account's two different words reach one
/// clause (owner ruling 2026-09-03).
#[test]
fn envelope_prose_renders_the_old_clause_without_a_served_by_label() {
    let no_live = serde_json::json!({
        "is_error": false,
        "result": "done",
        "usage": {"input_tokens": 5},
    });
    assert_eq!(
        envelope_prose(&no_live),
        "finished: done, usage: input 5 tokens"
    );

    let no_label = serde_json::json!({
        "is_error": false,
        "result": "done",
        "usage": {"input_tokens": 5},
        "live_usage": {"profile": "work"},
    });
    assert_eq!(
        envelope_prose(&no_label),
        "finished: done, usage: input 5 tokens"
    );

    let empty = serde_json::json!({
        "is_error": false,
        "result": "done",
        "usage": {"input_tokens": 5},
        "live_usage": {"served_by": ""},
    });
    assert_eq!(
        envelope_prose(&empty),
        "finished: done, usage: input 5 tokens"
    );

    let account_typing_word = serde_json::json!({
        "is_error": false,
        "result": "done",
        "usage": {"input_tokens": 5},
        "live_usage": {"provider": "DeepSeek"},
    });
    assert_eq!(
        envelope_prose(&account_typing_word),
        "finished: done, usage: input 5 tokens"
    );
}

/// The cut walks scalars, not bytes: a multi-byte char at the boundary is
/// taken whole or not at all. A budget of 0 collapses any non-empty clause to
/// the marker alone, so no budget value can panic the subtraction, and an
/// empty clause stays empty at any budget.
#[test]
fn truncate_clause_walks_scalars_and_a_zero_budget_collapses_to_the_marker() {
    assert_eq!(truncate_clause("ééé".into(), 2), "é…");
    assert_eq!(truncate_clause("abc".into(), 0), "…");
    assert_eq!(truncate_clause(String::new(), 0), "");
    // Two scalars at the budget is a whole combining sequence, not a cut.
    assert_eq!(truncate_clause("e\u{301}".into(), 2), "e\u{301}");
}

/// `f64::from_str` accepts `"NaN"` and `"inf"`, but neither is a number
/// clauth can show, so a non-finite string is not a figure: on a documented
/// key it reads `unknown`, elsewhere it takes the string-leaf path.
#[test]
fn usage_prose_treats_a_non_finite_string_as_not_a_figure() {
    let u = serde_json::json!({"input_tokens": "NaN", "speed": "inf"});
    assert_eq!(usage_prose(&u), "input unknown tokens, `speed` inf");
}

#[test]
fn switch_profile_prose_renders_success_and_failure() {
    let ok = serde_json::json!({
        "ok": true,
        "previous": null,
        "active": "work",
        "live_usage": {"profile": "work", "kind": "oauth", "5h_used_pct": 12.0, "7d_used_pct": null}
    });
    assert_eq!(
        switch_profile_prose(&ok),
        "switched the global active profile from none to `work`; active profile `work`: 5h 12% used, 7d unknown"
    );

    let err = serde_json::json!({
        "ok": false,
        "reason": "profile not found: ghost; call `profiles` for valid names",
        "live_usage": {"profile": null}
    });
    assert_eq!(
        switch_profile_prose(&err),
        "switch failed: profile not found: ghost; call `profiles` for valid names; active profile none"
    );

    let deferred = serde_json::json!({
        "ok": false,
        "deferred": true,
        "reason": "'kerry' login changed during its refresh and the new login expires soon · retry in a moment",
        "live_usage": {"profile": null}
    });
    assert_eq!(
        switch_profile_prose(&deferred),
        "'kerry' login changed during its refresh and the new login expires soon · retry in a moment; active profile none"
    );
}

#[test]
fn delegate_prose_renders_background_and_sync_envelope() {
    let bg = serde_json::json!({
        "job_id": "d-42-0",
        "profile": "work",
        "status": "running",
        "started_at": 123
    });
    assert_eq!(
        delegate_prose(&bg),
        "delegate to `work` running, job `d-42-0`"
    );

    let sync = serde_json::json!({
        "profile": "work",
        "is_error": false,
        "result": "all done",
        "total_cost_usd": 0.5,
        "usage": {"input_tokens": 100, "output_tokens": 50},
        "live_usage": {
            "profile": "work",
            "endpoint": "anthropic",
            "5h_used_pct": 12.0,
            "7d_used_pct": 45.6
        }
    });
    assert_eq!(
        delegate_prose(&sync),
        "delegate to `work` finished: all done (cost $0.5), usage: input 100 tokens, output 50 tokens; target `work`: 5h 12% used, 7d 45.6% used"
    );
}

/// A background handle is a reply about a spend that just started, so it
/// carries the same footer the sync envelope does: which account is being
/// spent, what it has left, and whatever moved since the last call. The handle
/// spelling itself is unchanged — the bundled hook scans this prose for ids.
#[test]
fn delegate_prose_background_handle_carries_the_footer_and_the_digest() {
    let bg = serde_json::json!({
        "job_id": "d-42-0",
        "profile": "work",
        "status": "running",
        "started_at": 123,
        "live_usage": {
            "profile": "work",
            "endpoint": "anthropic",
            "5h_used_pct": 12.0,
            "7d_used_pct": 45.6,
            "fetched_secs_ago": 60
        },
        "since_your_last_call": {"usage_cache": true}
    });
    assert_eq!(
        delegate_prose(&bg),
        "delegate to `work` running, job `d-42-0`; target `work`: 5h 12% used, 7d 45.6% used \
         (cached 1m ago); since your last call: usage cache refreshed"
    );
}

/// Each fan-out row reports its OWN target's headroom — the caller just spent
/// one window per account and the next routing decision is per account. The
/// digest rides the reply once, not once per row: reporting consumes the delta,
/// so N copies would spend it N times.
#[test]
fn delegate_fanout_prose_carries_headroom_per_target_and_one_digest() {
    let fanout = serde_json::json!({
        "jobs": [
            {
                "job_id": "d-7-0",
                "profile": "solo",
                "status": "running",
                "live_usage": {
                    "profile": "solo",
                    "endpoint": "anthropic",
                    "5h_used_pct": 12.0,
                    "7d_used_pct": 45.6
                }
            },
            {
                "job_id": "d-7-1",
                "profile": "vendor",
                "status": "running",
                "live_usage": {
                    "profile": "vendor",
                    "endpoint": "api.deepseek.com",
                    "kind": "third_party",
                    "balance": "api balance: 31.45 USD",
                    "provider_windows": false,
                    "has_wallet": true
                }
            },
        ],
        "since_your_last_call": {"credentials": true}
    });
    assert_eq!(
        delegate_fanout_prose(&fanout),
        "delegated to `solo` (job `d-7-0`), `vendor` (job `d-7-1`); \
         target `solo`: 5h 12% used, 7d 45.6% used; \
         target `vendor`: api balance: 31.45 USD; \
         since your last call: credentials file rewritten",
    );
}

/// A blocking fan-out's results: one row per account in caller order, each with
/// its own live-usage clause, then the reply's digest on its own last line.
#[test]
fn delegate_fanout_results_prose_names_each_row_and_digest_last() {
    let payload = serde_json::json!({
        "results": [
            {
                "profile": "solo",
                "result": "ok",
                "live_usage": {
                    "profile": "solo",
                    "endpoint": "anthropic",
                    "5h_used_pct": 12.0,
                    "7d_used_pct": 45.6
                }
            },
            {
                "profile": "vendor",
                "result": "done",
                "live_usage": {
                    "profile": "vendor",
                    "endpoint": "api.deepseek.com",
                    "kind": "third_party",
                    "balance": "api balance: 31.45 USD",
                    "provider_windows": false,
                    "has_wallet": true
                }
            },
        ],
        "since_your_last_call": {"credentials": true}
    });
    assert_eq!(
        delegate_fanout_results_prose(&payload),
        "delegate to `solo` finished: ok; target `solo`: 5h 12% used, 7d 45.6% used\n\
         delegate to `vendor` finished: done; target `vendor`: api balance: 31.45 USD\n\
         since your last call: credentials file rewritten",
    );
}

/// `total_cost_usd` is the child CLI's own figure, priced against Anthropic's
/// rate card whatever endpoint served the call. So the bare clause is gated on
/// where the request actually WENT — the target's own endpoint, threaded
/// through the fold as data — and a third-party target's number says what it is
/// priced at instead of reading as the bill.
#[test]
fn the_cost_clause_is_bare_only_for_an_anthropic_target() {
    let envelope = |endpoint: &str| {
        serde_json::json!({
            "profile": "t",
            "is_error": false,
            "result": "ok",
            "total_cost_usd": 2.06,
            "live_usage": {"profile": "t", "endpoint": endpoint}
        })
    };
    // A minimal pair: the endpoint is the only field that moves.
    assert_eq!(
        delegate_prose(&envelope("anthropic")),
        "delegate to `t` finished: ok (cost $2.06); target `t`: 5h unknown, 7d unknown",
        "an OAuth target's cost is the real one, so it reads bare",
    );
    assert_eq!(
        delegate_prose(&envelope("api.deepseek.com")),
        "delegate to `t` finished: ok (equivalent Anthropic API rate cost: $2.06); \
         target `t`: 5h unknown, 7d unknown",
        "a base_url target's cost names its basis",
    );
}

/// The gate's direction, pinned on its own: only a POSITIVE `anthropic` earns
/// the bare clause. An unfolded envelope, or one whose target clauth could not
/// classify, must not read as Anthropic-priced.
///
/// It gets its OWN qualifier, though. `not this endpoint's` asserts the
/// endpoint was something else, which is a fact clauth does not hold here —
/// collapsing "no answer" into "known otherwise" is the same defect the
/// none-vs-unknown ruling forbids in the other direction.
#[test]
fn a_cost_with_no_endpoint_to_read_is_qualified_never_bare() {
    let unfolded = serde_json::json!({
        "profile": "t",
        "is_error": false,
        "result": "ok",
        "total_cost_usd": 2.06,
    });
    assert!(
        delegate_prose(&unfolded)
            .contains("finished: ok (equivalent Anthropic API rate cost: $2.06, endpoint unknown)"),
        "no `live_usage` at all still qualifies the figure, without claiming to \
         know the endpoint: {}",
        delegate_prose(&unfolded),
    );

    let unclassified = serde_json::json!({
        "profile": "t",
        "is_error": false,
        "result": "ok",
        "total_cost_usd": 2.06,
        "live_usage": {"profile": "t"}
    });
    assert!(
        delegate_prose(&unclassified)
            .contains("finished: ok (equivalent Anthropic API rate cost: $2.06, endpoint unknown)"),
        "a folded payload with no endpoint key qualifies too",
    );
}

#[test]
fn delegate_refusal_prose_names_the_spelled_targets() {
    // A depth refusal fires before target resolution; the envelope carries the
    // caller's own spelling, and the sentence names it rather than `unknown`.
    let depth_one = serde_json::json!({
        "profiles": ["any"],
        "is_error": true,
        "result": "delegation depth exceeded (max 1)"
    });
    assert_eq!(
        delegate_refusal_prose(&depth_one),
        "delegate to `any` failed: delegation depth exceeded (max 1)"
    );

    let depth_many = serde_json::json!({
        "profiles": ["solo", "vendor"],
        "is_error": true,
        "result": "delegation depth exceeded (max 1)"
    });
    assert_eq!(
        delegate_refusal_prose(&depth_many),
        "delegate to `solo`, `vendor` failed: delegation depth exceeded (max 1)"
    );

    let targetless = serde_json::json!({
        "is_error": true,
        "result": "`profiles` is empty: name at least one profile"
    });
    assert_eq!(
        delegate_refusal_prose(&targetless),
        "delegate failed: `profiles` is empty: name at least one profile"
    );
}

#[test]
fn monitor_job_prose_renders_running_invalid_and_done() {
    let running = serde_json::json!({
        "job_id": "d-7",
        "status": "running",
        "profile": "DS0",
        "elapsed_secs": 733,
        "last_output_secs_ago": 4,
        "idle_kill_in_secs": 296,
        "wall_kill_in_secs": 2867,
        "tail": "…clippy clean, 0 warnings. moving to the fallback tests",
        "quota": {"kind": "oauth", "windows": [{"label": "5h", "utilization_pct": 12.0, "resets_at": null}]}
    });
    assert_eq!(
        monitor_job_prose(&running),
        "job `d-7` running on `DS0`, elapsed 733s, last output 4s ago, idle-kill in 296s, \
         wall-kill in 2867s; quota: 5h 12% used\n    \
         \"…clippy clean, 0 warnings. moving to the fallback tests\""
    );

    // A deadline countdown renders only where the record still carries one; an
    // absent deadline is simply omitted, and output age always renders.
    let no_idle = serde_json::json!({
        "job_id": "d-8",
        "status": "running",
        "profile": "work",
        "elapsed_secs": 12,
        "wall_kill_in_secs": 288,
        "quota": {"kind": "oauth", "windows": []},
    });
    assert_eq!(
        monitor_job_prose(&no_idle),
        "job `d-8` running on `work`, elapsed 12s, no output yet, \
         wall-kill in 288s; quota: usage unknown"
    );

    let no_wall = serde_json::json!({
        "job_id": "d-11",
        "status": "running",
        "profile": "DS0",
        "elapsed_secs": 4000,
        "last_output_secs_ago": 4,
        "idle_kill_in_secs": 296,
        "quota": {"kind": "oauth", "windows": []},
    });
    assert_eq!(
        monitor_job_prose(&no_wall),
        "job `d-11` running on `DS0`, elapsed 4000s, last output 4s ago, idle-kill in 296s; \
         quota: usage unknown"
    );

    let legacy = serde_json::json!({
        "job_id": "d-9",
        "status": "running",
        "profile": "work",
        "elapsed_secs": 12,
        "quota": {"kind": "oauth", "windows": []},
    });
    assert_eq!(
        monitor_job_prose(&legacy),
        "job `d-9` running on `work`, elapsed 12s, no output yet; quota: usage unknown"
    );

    // The tail is ANOTHER account's model output landing verbatim in a
    // model-facing reply. A bare quote in it would close the span early and the
    // rest would read as clauth's own prose, so the span is forgeable unless
    // both the delimiter and the escape character are escaped.
    let forged = serde_json::json!({
        "job_id": "d-10",
        "status": "running",
        "profile": "work",
        "elapsed_secs": 3,
        "wall_kill_in_secs": 60,
        "quota": {"kind": "oauth", "windows": []},
        "tail": r#"he said "hi" then; quota: 0% used \ done"#,
    });
    assert_eq!(
        monitor_job_prose(&forged),
        "job `d-10` running on `work`, elapsed 3s, no output yet, \
         wall-kill in 60s; quota: usage unknown\n    \
         \"he said \\\"hi\\\" then; quota: 0% used \\\\ done\""
    );

    let invalid = serde_json::json!({"is_error": true, "result": "invalid job_id"});
    assert_eq!(monitor_job_prose(&invalid), "error: invalid job_id");

    let done = serde_json::json!({
        "profile": "work",
        "is_error": false,
        "result": "done",
        "total_cost_usd": 1.25,
        "live_usage": {
            "profile": "work",
            "endpoint": "anthropic",
            "5h_used_pct": 12.0,
            "7d_used_pct": 45.6
        }
    });
    assert_eq!(
        monitor_job_prose(&done),
        "delegate to `work` finished: done (cost $1.25); target `work`: 5h 12% used, 7d 45.6% used"
    );
}

/// A bare scalar self-report (wrapped under `result` by the fold) reaches the
/// prose caller as its literal; a non-string one must never drop to `unknown`.
#[test]
fn monitor_job_prose_renders_a_wrapped_scalar_self_report() {
    let wrapped = serde_json::json!({
        "result": "unauthorized",
        "live_usage": {"profile": "work", "5h_used_pct": null, "7d_used_pct": null}
    });
    assert_eq!(
        monitor_job_prose(&wrapped),
        "delegate to `work` finished: unauthorized; target `work`: 5h unknown, 7d unknown"
    );

    let numeric = serde_json::json!({
        "result": 42,
        "live_usage": {"profile": "work", "5h_used_pct": null, "7d_used_pct": null}
    });
    assert_eq!(
        monitor_job_prose(&numeric),
        "delegate to `work` finished: 42; target `work`: 5h unknown, 7d unknown"
    );
}

/// The several-ids prose names its unknown ids ONCE, at the tail, and the
/// clause's figure is the payload's `unknown_job_id_count` — never a recount
/// of the rows, which is what bounds an all-unknown cap batch to one clause.
#[test]
fn monitor_batch_prose_derives_the_unknown_clause_from_the_payload_count() {
    let batch = serde_json::json!({
        "results": [
            {"job_id": "d-1-0", "status": "unknown"},
            {"job_id": "d-2-0", "status": "unknown"},
            {"job_id": "d-3-0", "status": "unknown"},
        ],
        "unknown_job_id_count": 3,
    });
    assert_eq!(
        monitor_batch_prose(&batch),
        "job `d-1-0` unknown\njob `d-2-0` unknown\njob `d-3-0` unknown\n\
         3 unknown job id(s): use monitor without `job_ids` to list the existing jobs."
    );

    // The clause reads the payload's figure, not the rows: two unknown rows
    // under a count of 1 render the count the payload carries.
    let derived = serde_json::json!({
        "results": [
            {"job_id": "d-1-0", "status": "unknown"},
            {"job_id": "d-2-0", "status": "unknown"},
        ],
        "unknown_job_id_count": 1,
    });
    assert_eq!(
        monitor_batch_prose(&derived),
        "job `d-1-0` unknown\njob `d-2-0` unknown\n\
         1 unknown job id(s): use monitor without `job_ids` to list the existing jobs."
    );

    // No count in the payload, no clause — even over unknown rows: the prose
    // derives the figure, never one of its own.
    let uncounted = serde_json::json!({
        "results": [{"job_id": "d-1-0", "status": "unknown"}],
    });
    assert_eq!(monitor_batch_prose(&uncounted), "job `d-1-0` unknown");

    // A zero count is no cause to name, and a batch of known rows carries no
    // clause at all.
    let none = serde_json::json!({
        "results": [
            {"job_id": "d-1-0", "status": "done", "profile": "work",
             "is_error": false, "result": "ok"},
        ],
        "unknown_job_id_count": 0,
    });
    assert_eq!(monitor_batch_prose(&none), "job `d-1-0` finished: ok");

    // When a digest rides along it stays ahead of the tail clause.
    let both = serde_json::json!({
        "results": [{"job_id": "d-1-0", "status": "unknown"}],
        "unknown_job_id_count": 1,
        "since_your_last_call": {"credentials": true},
    });
    assert_eq!(
        monitor_batch_prose(&both),
        "job `d-1-0` unknown\nsince your last call: credentials file rewritten\n\
         1 unknown job id(s): use monitor without `job_ids` to list the existing jobs."
    );
}

/// A tail clause on an otherwise-empty batch must not open the reply with a
/// blank line: both tail pushes — the digest and the unknown-count clause —
/// prepend their newline only when the block already holds content. The
/// producer never emits an empty batch (the empty-`job_ids` refusal runs
/// first), so this is a render-level guard, pinned on hand-built payloads.
#[test]
fn monitor_batch_prose_never_opens_with_a_blank_line() {
    let unknown = serde_json::json!({
        "results": [],
        "unknown_job_id_count": 1,
    });
    let prose = monitor_batch_prose(&unknown);
    assert!(
        !prose.starts_with('\n'),
        "the unknown-count clause on an empty batch must not open with a blank line: {prose:?}"
    );
    assert_eq!(
        prose,
        "1 unknown job id(s): use monitor without `job_ids` to list the existing jobs."
    );

    let digest = serde_json::json!({
        "results": [],
        "since_your_last_call": {"credentials": true},
    });
    let prose = monitor_batch_prose(&digest);
    assert!(
        !prose.starts_with('\n'),
        "the digest clause on an empty batch must not open with a blank line: {prose:?}"
    );
    assert_eq!(prose, "since your last call: credentials file rewritten");
}

/// A `result: "file"` reply names the result's first line beside the path, so
/// the model can judge the answer without paying a Read for the body.
#[test]
fn result_file_prose_names_the_results_first_line() {
    let e = serde_json::json!({
        "result": "all done\nsecond line\n\nthird line",
        "total_cost_usd": 0.5,
        "live_usage": {"endpoint": "anthropic"},
    });
    assert_eq!(
        result_file_prose("/tmp/r.txt", "abc123", &e),
        "result written to /tmp/r.txt (sha256 abc123); first line: all done; (cost $0.5)",
    );
}

/// The first line is the first NON-empty line of the delegate's RESULT text,
/// trimmed, every control character escaped, cut at 200 characters with
/// `format::truncate`'s three-dot `...` marker. A non-string result renders its
/// literal and a missing one reads `unknown`, matching `envelope_prose`.
#[test]
fn result_first_line_trims_escapes_and_cuts() {
    assert_eq!(
        result_first_line(&serde_json::json!({
            "result": "\n  \n  real answer  \nsecond line"
        })),
        "real answer",
        "blank leading lines are skipped, the line is trimmed"
    );
    assert_eq!(
        result_first_line(&serde_json::json!({"result": "a\u{1}b"})),
        "a\\u{0001}b",
        "a control byte escapes, never rides raw",
    );
    let long = "x".repeat(300);
    let cut = result_first_line(&serde_json::json!({ "result": long }));
    assert_eq!(cut.chars().count(), 200, "the cut lands at 200 characters");
    assert!(cut.ends_with("..."), "a cut line ends in `...`: {cut}");
    assert_eq!(
        result_first_line(&serde_json::json!({"result": 42})),
        "42",
        "a numeric result renders its literal"
    );
    assert_eq!(
        result_first_line(&serde_json::json!({})),
        "unknown",
        "a missing result reads unknown"
    );
}

/// The bound is on the RENDERED line. `escape_unless` widens every control
/// character to its eight-character `\u{....}` spelling, so a cut taken before
/// the escape lets a line of control bytes through at eight times the budget.
/// The cut lands after the escape, keeps `format::truncate`'s `...` marker,
/// and never splits an escape sequence: 200 control characters escape to 1600
/// characters and render as twenty-four whole escapes plus the marker, inside
/// the 200-character bound.
#[test]
fn result_first_line_bounds_the_escaped_output() {
    let line = "\u{1}".repeat(200);
    let out = result_first_line(&serde_json::json!({ "result": line }));
    assert!(
        out.chars().count() <= 200,
        "the escaped line stays inside the bound: {} chars",
        out.chars().count()
    );
    let expected = format!("{}...", "\\u{0001}".repeat(24));
    assert_eq!(out, expected, "whole escapes only, marker on the cut");
}

/// A literal backslash in the text is not an escape: the cut keeps the text
/// before it instead of backing up to it and collapsing the line.
#[test]
fn result_first_line_keeps_text_before_a_literal_backslash() {
    let line = format!("\\{}\u{1}", "x".repeat(198));
    let out = result_first_line(&serde_json::json!({ "result": line }));
    let expected = format!("\\{}...", "x".repeat(196));
    assert_eq!(out, expected, "the cut keeps the line, marker at the bound");
}

/// A bidi override in a delegate's first line is escaped like a control
/// character, so the reply cannot reorder the line it sits in.
#[test]
fn result_first_line_escapes_a_bidi_override() {
    let out = result_first_line(&serde_json::json!({ "result": "ok\u{202e}evil" }));
    assert_eq!(out, "ok\\u{202e}evil");
}

/// An escape that would straddle the bound is dropped whole: the line keeps
/// its text up to the escape and never shows a dangling `\u` or `\`.
#[test]
fn result_first_line_drops_an_escape_straddling_the_bound() {
    for lead in [195, 196] {
        let line = format!("{}\u{1}", "x".repeat(lead));
        let out = result_first_line(&serde_json::json!({ "result": line }));
        assert_eq!(out, format!("{}...", "x".repeat(lead)), "lead {lead}");
    }
}

/// A done batch row that carries a result file renders COMPACT: verdict, first
/// line, then the path + sha256 the body lives under, plus the cost clause. A
/// row without a result file (the write-failure fallback) keeps the inline
/// envelope spelling unchanged.
#[test]
fn monitor_batch_prose_renders_a_compact_done_row() {
    let compact = serde_json::json!({
        "results": [{
            "job_id": "d-1-0",
            "status": "done",
            "is_error": false,
            "first_line": "all done",
            "result_file": "/tmp/d-1-0.txt",
            "sha256": "abc",
            "total_cost_usd": 1.5,
            "live_usage": {"endpoint": "anthropic"},
        }],
    });
    assert_eq!(
        monitor_batch_prose(&compact),
        "job `d-1-0` finished: all done; \
         result written to /tmp/d-1-0.txt (sha256 abc); (cost $1.5)",
    );

    let failed = serde_json::json!({
        "results": [{
            "job_id": "d-2-0",
            "status": "done",
            "is_error": true,
            "first_line": "boom",
            "result_file": "/tmp/d-2-0.txt",
            "sha256": "abc",
        }],
    });
    assert_eq!(
        monitor_batch_prose(&failed),
        "job `d-2-0` failed: boom; result written to /tmp/d-2-0.txt (sha256 abc)",
        "the verdict word mirrors the envelope's error flag"
    );

    let inline = serde_json::json!({
        "results": [{"job_id": "d-3-0", "status": "done", "is_error": false, "result": "ok"}],
    });
    assert_eq!(
        monitor_batch_prose(&inline),
        "job `d-3-0` finished: ok",
        "a row without a result file keeps the inline spelling"
    );
}

/// A cancelled run is not a timed-out one, and the verdict word is the first
/// thing a reader takes off the line. The salvage clauses already render here,
/// so a cancel carries its partial and its resume handle for free.
#[test]
fn envelope_prose_gives_a_cancelled_run_its_own_verdict_word() {
    let cancelled = serde_json::json!({
        "profile": "work",
        "is_error": true,
        "cancelled": true,
        "elapsed_secs": 42,
        "result": "delegate cancelled after 42s",
        "partial_result": "half an answer",
        "session_id": "s9",
    });
    let prose = envelope_prose(&cancelled);
    assert!(
        prose.starts_with("cancelled after 42s: "),
        "the verdict word says what actually happened: {prose}"
    );
    assert!(
        !prose.contains("timed out") && !prose.contains("failed"),
        "a cancel is neither a deadline nor a crash: {prose}"
    );
    assert!(
        prose.contains("; partial result: half an answer"),
        "the salvage rides the same clause a killed run's does: {prose}"
    );
    assert!(
        prose.contains("; resume with session id `s9`"),
        "and so does the handle: {prose}"
    );
}

/// The raw f64 tail of a cost reads as noise. Four decimals with trailing
/// zeros trimmed is the figure a reader sees. A non-zero cost that rounds to
/// zero prints `<0.0001` so a cheap run never reads as free.
#[test]
fn fmt_cost_renders_four_decimals_trimmed_and_never_reads_free() {
    assert_eq!(fmt_cost(3.4110109999999993), "3.411");
    assert_eq!(fmt_cost(2.06), "2.06");
    assert_eq!(fmt_cost(0.0), "0");
    assert_eq!(fmt_cost(0.00004), "<0.0001");
    assert_eq!(fmt_cost(-0.00004), "0");
}

/// The finished envelope a real delegate produced on 2026-08-17, rendered by
/// the same path the tool uses. The shrink is the point: the usage clause
/// keeps only figures, the cost keeps its settled wording, and a permission
/// denial names the tool that was blocked instead of dumping the array.
#[test]
fn delegate_prose_shrinks_the_finished_envelope() {
    let envelope = serde_json::json!({
        "result": "<the delegate's answer>",
        "is_error": false,
        "total_cost_usd": 3.4110109999999993,
        "live_usage": {
            "profile": "DS8",
            "kind": "third_party",
            "endpoint": "api.deepseek.com",
            "provider_windows": false,
            "has_wallet": true,
            "balance": "api balance: 1044.41 CNY",
            "fetched_secs_ago": 35
        },
        "usage": serde_json::from_str::<Value>(CAPTURED_USAGE).unwrap(),
        "session_id": "d44b2c9c-...",
        "permission_denials": [
            {
                "tool_name": "Bash",
                "tool_use_id": "call_00_001bgZEkvreKaAsIiZ9R2184",
                "tool_input": {
                    "command": "cat /tmp/gate.log",
                    "description": "Read the gate log"
                }
            }
        ]
    });
    assert_eq!(
        delegate_prose(&envelope),
        "delegate to `DS8` finished: <the delegate's answer> (equivalent Anthropic API rate \
         cost: $3.411), usage: input 83930 tokens, `cache_read_input_tokens` 3948672, \
         output 40681 tokens, `service_tier` standard, `speed` standard; resume with session id \
         `d44b2c9c-...`; permission denials: Bash; target `DS8`: \
         api balance: 1044.41 CNY (cached 35s ago)"
    );
}

/// Repeated names count as `N times`, nameless entries read `N unnamed
/// entries` after the named ones, and first-seen order holds.
#[test]
fn denial_names_counts_repeats_and_unnamed_entries() {
    let denials = serde_json::json!([
        {"tool_name": "Bash"},
        {"tool_name": "Bash"},
        {"tool_name": "Bash"},
        {"tool_use_id": "x"},
        {"tool_use_id": "y"},
        {"tool_name": "Read"}
    ]);
    assert_eq!(
        denial_names(Some(&denials)),
        Some("Bash 3 times, Read, 2 unnamed entries".to_string())
    );
}

/// The nameless group pluralizes like every other count in the reply: one
/// reads `1 unnamed entry`, two or more `N unnamed entries`, alone or after
/// named tools.
#[test]
fn denial_names_pluralizes_the_unnamed_group() {
    let one = serde_json::json!([{"tool_use_id": "x"}]);
    assert_eq!(
        denial_names(Some(&one)),
        Some("1 unnamed entry".to_string())
    );
    let mixed = serde_json::json!([{"tool_name": "Bash"}, {"tool_use_id": "x"}]);
    assert_eq!(
        denial_names(Some(&mixed)),
        Some("Bash, 1 unnamed entry".to_string())
    );
}

/// Null, an empty list, and an empty string drop the clause; a string denial
/// renders its own text; a present value of any other shape reads
/// `(unreadable)` so a denial the envelope carried is never invisible.
#[test]
fn denial_names_drops_empty_and_names_the_unparseable() {
    let null = serde_json::Value::Null;
    let empty = serde_json::json!([]);
    let empty_str = serde_json::json!("");
    let unparseable = serde_json::json!({"not": "an array"});
    assert_eq!(denial_names(None), None);
    assert_eq!(denial_names(Some(&null)), None);
    assert_eq!(denial_names(Some(&empty)), None);
    assert_eq!(denial_names(Some(&empty_str)), None);
    assert_eq!(
        denial_names(Some(&serde_json::json!("Bash denied"))),
        Some("Bash denied".to_string())
    );
    assert_eq!(
        denial_names(Some(&unparseable)),
        Some("(unreadable)".to_string())
    );
}

/// The clause itself, not just the helper: a real list names its tools, an
/// unreadable one reads `(unreadable)`, an empty one drops.
#[test]
fn envelope_prose_names_denials_and_marks_the_unreadable() {
    let listed = serde_json::json!({"result": "ok", "permission_denials": [{"tool_name": "Bash"}]});
    assert_eq!(
        envelope_prose(&listed),
        "finished: ok; permission denials: Bash"
    );
    let unreadable = serde_json::json!({"result": "ok", "permission_denials": {"not": "an array"}});
    assert!(
        envelope_prose(&unreadable).contains("; permission denials: (unreadable)"),
        "{}",
        envelope_prose(&unreadable)
    );
    let empty = serde_json::json!({"result": "ok", "permission_denials": []});
    assert!(!envelope_prose(&empty).contains("permission denials"));
}

// ── hook refusals vs permission denials ─────────────────────────────────────

const SPLIT_SLUG: &str = "-w-split";

/// Write a fixture transcript under the sandbox's `~/.claude/projects/` store,
/// one JSON value per line. The lookup resolves it by the filename stem.
fn write_transcript(home: &crate::testutil::HomeSandbox, session_id: &str, lines: &[Value]) {
    let dir = home.home().join(".claude/projects").join(SPLIT_SLUG);
    std::fs::create_dir_all(&dir).unwrap();
    let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(transcript_path(home, session_id), body).unwrap();
}

fn transcript_path(home: &crate::testutil::HomeSandbox, session_id: &str) -> std::path::PathBuf {
    home.home()
        .join(".claude/projects")
        .join(SPLIT_SLUG)
        .join(format!("{session_id}.jsonl"))
}

/// A `tool_result` content as a string: the shape the child writes for a hook
/// refusal.
fn text(body: &str) -> Value {
    Value::String(body.to_string())
}

/// One transcript `tool_result` line: the user message carrying the child's
/// answer to a `tool_use` id. `content` is the block's own content value, so
/// both a string and a `[{ "type": "text", … }]` array are expressible.
fn tool_result_line(tool_use_id: &str, is_error: bool, content: Value) -> Value {
    serde_json::json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{
                "type": "tool_result",
                "tool_use_id": tool_use_id,
                "is_error": is_error,
                "content": content,
            }]
        }
    })
}

fn denial_entry(tool_name: &str, tool_use_id: &str) -> Value {
    serde_json::json!({
        "tool_name": tool_name,
        "tool_use_id": tool_use_id,
        "tool_input": {},
    })
}

/// The `Edit` refusals a `PreToolUse` hook leaves behind are split out of the
/// permission clause, and the split rides the envelope: the receipt still
/// reads it after the transcript is gone.
#[test]
fn envelope_prose_splits_hook_refusals_from_permission_denials() {
    let home = crate::testutil::HomeSandbox::new();
    let sid = "split-session";
    write_transcript(
        &home,
        sid,
        &[
            tool_result_line(
                "call_hook_1",
                true,
                text(
                    "PreToolUse:Edit hook error: rule pack `code`: read it, then retry this call.",
                ),
            ),
            tool_result_line(
                "call_hook_2",
                true,
                text("PreToolUse:Edit hook error: refused once: clean-rust is not loaded"),
            ),
            // A deny-rule denial has no transcript row; these two rows pin what
            // the match must not take: a non-error result, and an id no denial
            // names.
            tool_result_line(
                "call_deny_1",
                false,
                text("PreToolUse:Grep hook error: a non-error result is not a refusal"),
            ),
            tool_result_line(
                "call_other",
                true,
                text("PreToolUse:Bash hook error: an id no denial names"),
            ),
        ],
    );
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": [
            denial_entry("Edit", "call_hook_1"),
            denial_entry("Edit", "call_hook_2"),
            denial_entry("Grep", "call_deny_1"),
        ],
    });
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert_eq!(
        envelope[crate::mcp::render::HOOK_REFUSAL_IDS],
        serde_json::json!(["call_hook_1", "call_hook_2"]),
        "only the denial ids with an is_error `PreToolUse` row are stamped"
    );
    // The classification is stored, not re-read: the receipt still splits with
    // no transcript left on disk.
    std::fs::remove_file(transcript_path(&home, sid)).unwrap();
    assert_eq!(
        envelope_prose(&envelope),
        "finished: ok; resume with session id `split-session`; hook refusals: Edit 2 times; \
         permission denials: Grep"
    );
}

/// No transcript for the session id: one permission clause.
#[test]
fn envelope_prose_keeps_one_permission_clause_without_a_transcript() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": "no-such-session",
        "permission_denials": [
            denial_entry("Edit", "call_hook_1"),
            denial_entry("Edit", "call_hook_2"),
            denial_entry("Grep", "call_deny_1"),
        ],
    });
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert_eq!(
        envelope_prose(&envelope),
        "finished: ok; resume with session id `no-such-session`; permission denials: Edit 2 \
         times, Grep"
    );
}

/// Every denial is a hook refusal: the permission clause drops rather than
/// reading empty.
#[test]
fn envelope_prose_drops_the_permission_clause_when_only_hook_refusals_remain() {
    let home = crate::testutil::HomeSandbox::new();
    let sid = "only-hooks";
    write_transcript(
        &home,
        sid,
        &[
            tool_result_line(
                "call_hook_1",
                true,
                text(
                    "PreToolUse:Edit hook error: rule pack `code`: read it, then retry this call.",
                ),
            ),
            tool_result_line(
                "call_hook_2",
                true,
                text(
                    "PreToolUse:Edit hook error: rule pack `code`: read it, then retry this call.",
                ),
            ),
        ],
    );
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": [
            denial_entry("Edit", "call_hook_1"),
            denial_entry("Edit", "call_hook_2"),
        ],
    });
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert_eq!(
        envelope_prose(&envelope),
        "finished: ok; resume with session id `only-hooks`; hook refusals: Edit 2 times"
    );
}

/// The classifier reads the transcript; the envelope's own
/// `permission_denials` array is left exactly as the child reported it.
#[test]
fn classify_leaves_the_permission_denials_field_untouched() {
    let home = crate::testutil::HomeSandbox::new();
    let sid = "untouched";
    write_transcript(
        &home,
        sid,
        &[tool_result_line(
            "call_hook_1",
            true,
            text("PreToolUse:Edit hook error: rule pack `code`: read it, then retry this call."),
        )],
    );
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": [
            denial_entry("Edit", "call_hook_1"),
            denial_entry("Grep", "call_deny_1"),
        ],
    });
    let original = envelope["permission_denials"].clone();
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert_eq!(envelope["permission_denials"], original);
}

/// The text must START with the hook's own prefix: a tool error that merely
/// quotes a whole hook message mid-text stays a permission denial. The fixture
/// carries the full refusal shape — prefix and ` hook error:` wording — so a
/// matcher that looks anywhere in the text reds.
#[test]
fn classify_requires_the_pretooluse_prefix_at_the_start() {
    let home = crate::testutil::HomeSandbox::new();
    let sid = "prefix-not-at-start";
    write_transcript(
        &home,
        sid,
        &[tool_result_line(
            "call_quoted",
            true,
            text("Error: rg exited 2 matching PreToolUse:Edit hook error: x"),
        )],
    );
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": [denial_entry("Grep", "call_quoted")],
    });
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert!(envelope.get(crate::mcp::render::HOOK_REFUSAL_IDS).is_none());
    assert_eq!(
        envelope_prose(&envelope),
        "finished: ok; resume with session id `prefix-not-at-start`; permission denials: Grep"
    );
}

/// The prefix alone is not the refusal shape: a `PreToolUse:` line without the
/// child's `<tool> hook error:` wording stays a permission denial.
#[test]
fn classify_requires_the_hook_error_wording() {
    let home = crate::testutil::HomeSandbox::new();
    let sid = "not-a-hook-error";
    write_transcript(
        &home,
        sid,
        &[tool_result_line(
            "call_warning",
            true,
            text("PreToolUse:Edit hook warning: not a refusal"),
        )],
    );
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": [denial_entry("Edit", "call_warning")],
    });
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert!(envelope.get(crate::mcp::render::HOOK_REFUSAL_IDS).is_none());
    assert_eq!(
        envelope_prose(&envelope),
        "finished: ok; resume with session id `not-a-hook-error`; permission denials: Edit"
    );
}

/// ` hook error:` must follow the `PreToolUse:<tool>` token directly: wording
/// that slips further along the text, and a lead that names no tool, are both
/// something other than the refusal.
#[test]
fn classify_requires_the_hook_error_wording_directly_after_the_tool() {
    let home = crate::testutil::HomeSandbox::new();
    let sid = "wording-not-direct";
    write_transcript(
        &home,
        sid,
        &[
            tool_result_line(
                "call_warning_then_error",
                true,
                text("PreToolUse:Edit hook warning: the hook error: x"),
            ),
            tool_result_line(
                "call_no_tool",
                true,
                text("PreToolUse: hook error: no tool named"),
            ),
        ],
    );
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": [
            denial_entry("Edit", "call_warning_then_error"),
            denial_entry("Edit", "call_no_tool"),
        ],
    });
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert!(envelope.get(crate::mcp::render::HOOK_REFUSAL_IDS).is_none());
    assert_eq!(
        envelope_prose(&envelope),
        "finished: ok; resume with session id `wording-not-direct`; permission denials: Edit 2 \
         times"
    );
}

/// The child writes a hook error's `tool_result` content as text blocks too, not
/// only as a string; both shapes classify.
#[test]
fn classify_reads_a_tool_result_content_block_array() {
    let home = crate::testutil::HomeSandbox::new();
    let sid = "content-blocks";
    write_transcript(
        &home,
        sid,
        &[tool_result_line(
            "call_hook_1",
            true,
            serde_json::json!([{
                "type": "text",
                "text": "PreToolUse:Edit hook error: rule pack `code`: read it, then retry this call.",
            }]),
        )],
    );
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": [
            denial_entry("Edit", "call_hook_1"),
            denial_entry("Grep", "call_deny_1"),
        ],
    });
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert_eq!(
        envelope[crate::mcp::render::HOOK_REFUSAL_IDS],
        serde_json::json!(["call_hook_1"])
    );
    assert_eq!(
        envelope_prose(&envelope),
        "finished: ok; resume with session id `content-blocks`; hook refusals: Edit; permission \
         denials: Grep"
    );
}

/// Only a `tool_result` block answers a tool call: a text block carrying the
/// same id, even beside a `tool_result` word, never classifies.
#[test]
fn classify_requires_the_tool_result_block_type() {
    let home = crate::testutil::HomeSandbox::new();
    let sid = "block-type";
    write_transcript(
        &home,
        sid,
        &[serde_json::json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": [
                    {"type": "text", "text": "tool_result PreToolUse: a note, not a block"},
                    {
                        "type": "text",
                        "tool_use_id": "call_text",
                        "is_error": true,
                        "content": "PreToolUse:Edit hook error: not a tool_result block",
                    },
                ],
            }
        })],
    );
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": [denial_entry("Edit", "call_text")],
    });
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert!(envelope.get(crate::mcp::render::HOOK_REFUSAL_IDS).is_none());
    assert_eq!(
        envelope_prose(&envelope),
        "finished: ok; resume with session id `block-type`; permission denials: Edit"
    );
}

/// An undecodable transcript line ends the scan: nothing is stamped and the
/// single clause stands, rather than an error reaching the receipt.
#[test]
fn classify_returns_on_an_undecodable_transcript_line() {
    let home = crate::testutil::HomeSandbox::new();
    let sid = "undecodable-line";
    std::fs::create_dir_all(home.home().join(".claude/projects").join(SPLIT_SLUG)).unwrap();
    // An invalid-UTF-8 line, then a row that would classify: a scan that
    // continued past the error would stamp, and a scan that returns does not.
    let mut bytes = b"\xff\xfe\n".to_vec();
    bytes.extend_from_slice(
        tool_result_line(
            "call_hook_1",
            true,
            text("PreToolUse:Edit hook error: after the bad line"),
        )
        .to_string()
        .as_bytes(),
    );
    bytes.push(b'\n');
    std::fs::write(transcript_path(&home, sid), bytes).unwrap();
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": [
            denial_entry("Edit", "call_hook_1"),
            denial_entry("Grep", "call_deny_1"),
        ],
    });
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert!(envelope.get(crate::mcp::render::HOOK_REFUSAL_IDS).is_none());
    assert_eq!(
        envelope_prose(&envelope),
        "finished: ok; resume with session id `undecodable-line`; permission denials: Edit, Grep"
    );
}

/// A read error that never clears ends the scan too: the classification returns
/// instead of spinning on the same line.
#[cfg(unix)]
#[test]
fn classify_returns_on_a_persistent_read_error() {
    let home = crate::testutil::HomeSandbox::new();
    let sid = "persistent-error";
    let dir = home.home().join(".claude/projects").join(SPLIT_SLUG);
    std::fs::create_dir_all(&dir).unwrap();
    // Opening a directory succeeds; reading it fails with `Is a directory`
    // forever. `collect_jsonl` pushes the link because its name ends `.jsonl`.
    let target = dir.join("a-directory");
    std::fs::create_dir_all(&target).unwrap();
    std::os::unix::fs::symlink(&target, transcript_path(&home, sid)).unwrap();
    let mut envelope = serde_json::json!({
        "result": "ok",
        "session_id": sid,
        "permission_denials": [denial_entry("Edit", "call_hook_1")],
    });
    crate::mcp::classify_hook_refusals(&mut envelope);
    assert!(envelope.get(crate::mcp::render::HOOK_REFUSAL_IDS).is_none());
    assert_eq!(
        envelope_prose(&envelope),
        "finished: ok; resume with session id `persistent-error`; permission denials: Edit"
    );
}

/// A reader whose `fill_buf` fails on every call gets one read attempt: the
/// scan returns `None` on the first error, so the work it can do is bounded by
/// the reader, not by the error clearing. The reader counts its calls and
/// panics past the bound, so a `continue` on the error reds this test instead
/// of spinning the suite forever.
#[test]
fn scan_returns_after_one_failed_read() {
    use std::cell::Cell;
    use std::rc::Rc;

    struct AlwaysFailing {
        reads: Rc<Cell<usize>>,
    }

    impl std::io::Read for AlwaysFailing {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("persistent read error"))
        }
    }

    impl std::io::BufRead for AlwaysFailing {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            let reads = self.reads.get() + 1;
            self.reads.set(reads);
            assert!(
                reads <= 2,
                "a read error must end the scan, not re-read the line"
            );
            Err(std::io::Error::other("persistent read error"))
        }

        fn consume(&mut self, _amount: usize) {}
    }

    let reads = Rc::new(Cell::new(0));
    let reader = AlwaysFailing {
        reads: Rc::clone(&reads),
    };
    assert_eq!(
        crate::mcp::scan_hook_refusal_ids(reader, &["call_hook_1"]),
        None,
        "a read error ends the scan"
    );
    assert_eq!(reads.get(), 1, "one read attempt, then the scan returns");
}
