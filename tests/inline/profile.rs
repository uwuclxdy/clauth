//! Regression tests pinning the serde alias that lets clauth 0.2.0 users
//! upgrade without losing their persisted settings: `kick_timer` (per-profile
//! config.toml) was renamed to `auto_start` after 0.2.0. Drop the alias and the
//! test below fails.

use super::*;
use sha2::{Digest as _, Sha256};

#[test]
fn profile_config_reads_kick_timer_as_auto_start() {
    let toml = "kick_timer = true\n";
    let cfg: ProfileConfig = toml::from_str(toml).expect("parse old config");
    assert!(cfg.auto_start);
}

#[test]
fn profile_config_reads_auto_start_directly() {
    let toml = "auto_start = true\n";
    let cfg: ProfileConfig = toml::from_str(toml).expect("parse new config");
    assert!(cfg.auto_start);
}

// Drop `bell_threshold` from `ProfileConfig` and the hand-edited value is
// silently ignored on load (the bug this pins): the field must round-trip.
#[test]
fn profile_config_reads_bell_threshold() {
    let toml = "bell_threshold = 90.0\n";
    let cfg: ProfileConfig = toml::from_str(toml).expect("parse bell config");
    assert_eq!(cfg.bell_threshold, Some(90.0));
}

// `last_resort` (issue #8 follow-up) must default to `false` so every existing
// config.toml written before this field existed keeps loading unchanged.
#[test]
fn profile_config_last_resort_defaults_false() {
    let cfg: ProfileConfig = toml::from_str("").expect("parse empty config");
    assert!(!cfg.last_resort);
}

#[test]
fn profile_config_reads_last_resort_true() {
    let toml = "last_resort = true\n";
    let cfg: ProfileConfig = toml::from_str(toml).expect("parse last_resort config");
    assert!(cfg.last_resort);
}

// `last_resort` must survive a config.toml render→parse round-trip, matching
// the guarantee `model_settings_round_trip_through_config_toml` pins for models.
#[test]
fn last_resort_round_trips_through_config_toml() {
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.last_resort = true;
    let rendered = render_config_toml(&profile);
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert!(parsed.last_resort);
}

// The generated auto-start comment says a plan with no 5-hour limit gets no
// ping, beside the cost line it qualifies.
#[test]
fn the_auto_start_comment_names_a_plan_with_no_five_hour_limit() {
    let profile = Profile::new("p".to_string(), None, None);
    let rendered = render_config_toml(&profile);
    let block = "# Auto-start the 5-hour usage window for this profile. clauth fires a\n\
                 # 1-token Haiku ping at launch and on every 30s refresh while there's\n\
                 # no running window. ~0.001¢ per ping. OAuth profiles only.\n\
                 # A plan with no 5-hour limit gets no ping.\n\
                 # Old name `kick_timer = true` is still accepted.\n\
                 # auto_start = true\n";
    assert!(
        rendered.contains(block),
        "the auto-start block, whole, in order"
    );
    let probe = "# Probe this account's usage with a 1-token Haiku message, for a\n\
                 # `claude setup-token` login that /usage cannot read (no OAuth pair\n\
                 # stored). Every probe is an inference request and may start the 5h\n\
                 # window. A plan with no 5-hour limit has none to start. Inert while an\n\
                 # OAuth pair is stored. OAuth profiles only.\n\
                 # usage_probe = true\n";
    assert!(
        rendered.contains(probe),
        "the usage-probe block, whole, in order"
    );
}

// `preferred_days` must default to empty so every config.toml written before
// the field existed keeps loading with `preferred` alone in charge.
#[test]
fn profile_config_preferred_days_defaults_empty() {
    let cfg: ProfileConfig = toml::from_str("").expect("parse empty config");
    assert!(cfg.preferred_days.is_empty());
}

// Full names, short forms and mixed case name the same day, and a typo costs
// its own entry instead of the whole profile.
#[test]
fn preferred_days_parse_drops_only_what_it_cannot_read() {
    let raw = vec![
        "Saturday".to_string(),
        "sun".to_string(),
        "funday".to_string(),
        "SAT".to_string(),
    ];
    assert_eq!(
        parse_preferred_days(&raw),
        vec![Weekday::Sat, Weekday::Sun],
        "duplicates collapse and an unparseable entry drops"
    );
}

// The rewrite settles on one spelling instead of alternating with whatever the
// operator typed.
#[test]
fn preferred_days_round_trip_through_config_toml() {
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.preferred_days = vec![Weekday::Sat, Weekday::Sun];
    let rendered = render_config_toml(&profile);
    assert!(
        rendered.contains("preferred_days = [\"sat\", \"sun\"]"),
        "rendered config: {rendered}"
    );
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert_eq!(
        parse_preferred_days(&parsed.preferred_days),
        vec![Weekday::Sat, Weekday::Sun]
    );
}

// Chain membership does not matter to `is_home_on` — it reads the profile
// list — so the fixture only has to hold the profiles themselves. The
// day-claim axes (disabled, off-chain, the flag) judge a member that holds a
// login; a login-less member reads "logged out" on the same exclusion the walk
// applies, so the fixture holds one by default unless a test set its own.
fn config_of(profiles: Vec<Profile>) -> AppConfig {
    let profiles: Vec<Profile> = profiles
        .into_iter()
        .map(|mut p| {
            if p.credentials.is_none() {
                p.credentials = Some(crate::testutil::oauth_pair(p.name.as_str()));
            }
            p
        })
        .collect();
    let names: Vec<ProfileName> = profiles.iter().map(|p| p.name.clone()).collect();
    AppConfig {
        state: AppState {
            profiles: names.clone(),
            fallback_chain: names,
            ..AppState::default()
        },
        profiles,
    }
}

// A day nobody names leaves `preferred` in charge, so a config that never
// grew a list behaves exactly as it did before the key existed.
#[test]
fn an_unclaimed_day_leaves_the_flag_in_charge() {
    let mut flagged = Profile::new("work".to_string(), None, None);
    flagged.preferred = true;
    let cfg = config_of(vec![flagged]);
    assert!(cfg.is_home_on(&ProfileName::from("work"), Weekday::Mon, &HashSet::new()));
    assert!(cfg.is_home_on(&ProfileName::from("work"), Weekday::Sat, &HashSet::new()));
}

// A list on an account the walk never visits claims nothing. Letting it count
// would stand the flag down on a day its own account can never serve, leaving
// nobody home — the opposite of what the list was written for.
#[test]
fn a_non_members_list_reads_inert() {
    let mut off_chain = Profile::new("personal".to_string(), None, None);
    off_chain.preferred_days = vec![Weekday::Sat];
    let mut flagged = Profile::new("work".to_string(), None, None);
    flagged.preferred = true;
    flagged.credentials = Some(crate::testutil::oauth_pair("work"));
    let cfg = AppConfig {
        state: AppState {
            profiles: vec![ProfileName::from("work"), ProfileName::from("personal")],
            fallback_chain: vec![ProfileName::from("work")],
            ..AppState::default()
        },
        profiles: vec![flagged, off_chain],
    };

    assert!(
        cfg.is_home_on(&ProfileName::from("work"), Weekday::Sat, &HashSet::new()),
        "an off-chain list does not stand the flag down"
    );
    assert!(!cfg.is_home_on(
        &ProfileName::from("personal"),
        Weekday::Sat,
        &HashSet::new()
    ));
}

// Same for a member the walk skips: disabled here, and auth-broken and
// unresolvable read identically through `walk_excluded`. Its days go back to
// the flag rather than to nobody.
#[test]
fn a_dead_members_list_hands_its_days_back_to_the_flag() {
    let mut dead = Profile::new("personal".to_string(), None, None);
    dead.preferred_days = vec![Weekday::Sat];
    dead.disabled = true;
    let mut flagged = Profile::new("work".to_string(), None, None);
    flagged.preferred = true;
    let cfg = config_of(vec![flagged, dead]);

    assert!(
        cfg.is_home_on(&ProfileName::from("work"), Weekday::Sat, &HashSet::new()),
        "a disabled lister leaves saturday to the flag"
    );
    assert!(
        !cfg.is_home_on(
            &ProfileName::from("personal"),
            Weekday::Sat,
            &HashSet::new()
        ),
        "and cannot be home itself"
    );
}

// A claimed day is claimed against everyone: the weekend account is home on
// Saturday and the flagged one stands down, which is the split an operator
// gets from one line in one profile. Resolving this per profile would leave
// the flag claiming Saturday too, and which of the two won would come down to
// chain order.
#[test]
fn a_listed_day_stands_the_flag_down_elsewhere() {
    let mut weekend = Profile::new("personal".to_string(), None, None);
    weekend.preferred_days = vec![Weekday::Sat, Weekday::Sun];
    let mut flagged = Profile::new("work".to_string(), None, None);
    flagged.preferred = true;
    let cfg = config_of(vec![flagged, weekend]);

    let work = ProfileName::from("work");
    let personal = ProfileName::from("personal");

    assert!(
        cfg.is_home_on(&personal, Weekday::Sat, &HashSet::new()),
        "the list claims sat"
    );
    assert!(
        !cfg.is_home_on(&work, Weekday::Sat, &HashSet::new()),
        "the flag stands down on a claimed day"
    );
    assert!(
        cfg.is_home_on(&work, Weekday::Mon, &HashSet::new()),
        "monday is unclaimed"
    );
    assert!(!cfg.is_home_on(&personal, Weekday::Mon, &HashSet::new()));
}

// One claimant is the ordinary case the whole feature is for, and zero is
// every config that never grew a list — neither is worth a word.
#[test]
fn one_claimant_or_none_raises_no_collision() {
    let mut weekend = Profile::new("personal".to_string(), None, None);
    weekend.preferred_days = vec![Weekday::Sat];
    let flagged = Profile::new("work".to_string(), None, None);
    let cfg = config_of(vec![flagged, weekend]);

    assert_eq!(
        cfg.day_claim_collision(Weekday::Sat, &HashSet::new()),
        None,
        "one claimant"
    );
    assert_eq!(
        cfg.day_claim_collision(Weekday::Mon, &HashSet::new()),
        None,
        "no claimant"
    );
}

// Two lists naming the same day break nothing — the return pass takes the
// first of them that reads clear — but the operator wrote two lines expecting
// one home, so the notice names the day and both claimants.
#[test]
fn two_claimants_raise_a_collision_naming_both() {
    let mut a = Profile::new("work".to_string(), None, None);
    a.preferred_days = vec![Weekday::Sat];
    let mut b = Profile::new("personal".to_string(), None, None);
    b.preferred_days = vec![Weekday::Sat];
    let cfg = config_of(vec![a, b]);

    let notice = cfg
        .day_claim_collision(Weekday::Sat, &HashSet::new())
        .expect("collision");
    assert!(notice.contains("2 accounts claim sat"), "got {notice}");
    assert!(notice.contains("'work'"), "got {notice}");
    assert!(notice.contains("'personal'"), "got {notice}");
}

// A dead account cannot serve the day, so it is not a second claimant — the
// notice would send the operator to fix a collision that `is_home_on` never
// saw. Same `walk_excluded` scan the claim itself runs.
#[test]
fn a_dead_listers_claim_does_not_count_as_a_collision() {
    let mut live = Profile::new("work".to_string(), None, None);
    live.preferred_days = vec![Weekday::Sat];
    let mut dead = Profile::new("personal".to_string(), None, None);
    dead.preferred_days = vec![Weekday::Sat];
    dead.disabled = true;
    let cfg = config_of(vec![live, dead]);

    assert_eq!(cfg.day_claim_collision(Weekday::Sat, &HashSet::new()), None);
}

// The notice is its callers' once-gate key, so it has to be byte-stable while
// nothing changes and different once the day or the claimants do. Without
// this the TUI toast repaints every tick.
#[test]
fn the_collision_notice_is_stable_per_day_and_moves_with_the_claimants() {
    let mut a = Profile::new("work".to_string(), None, None);
    a.preferred_days = vec![Weekday::Sat, Weekday::Sun];
    let mut b = Profile::new("personal".to_string(), None, None);
    b.preferred_days = vec![Weekday::Sat, Weekday::Sun];
    let cfg = config_of(vec![a, b]);

    let sat = cfg
        .day_claim_collision(Weekday::Sat, &HashSet::new())
        .expect("collision");
    assert_eq!(
        cfg.day_claim_collision(Weekday::Sat, &HashSet::new())
            .as_deref(),
        Some(sat.as_str()),
        "the same day re-derives the same bytes"
    );
    assert_ne!(
        cfg.day_claim_collision(Weekday::Sun, &HashSet::new()),
        Some(sat.clone()),
        "the rollover changes it"
    );

    let mut third = Profile::new("spare".to_string(), None, None);
    third.preferred_days = vec![Weekday::Sat];
    third.credentials = Some(crate::testutil::oauth_pair("spare"));
    let mut widened = cfg;
    widened.state.profiles.push(ProfileName::from("spare"));
    widened
        .state
        .fallback_chain
        .push(ProfileName::from("spare"));
    widened.profiles.push(third);
    assert_ne!(
        widened.day_claim_collision(Weekday::Sat, &HashSet::new()),
        Some(sat),
        "a config edit changes it"
    );
}

// The gap the round-2 review found: `walk_excluded` reads an off-chain account
// as eligible, so a healthy non-member with a matching list answered home while
// the lister scan — which walks `fallback_chain` — refused it the same claim.
// `claimed` has to be true for the branch to be reached, so a chain member has
// to name the day as well.
#[test]
fn an_off_chain_list_is_not_home_on_a_day_the_chain_claims() {
    let mut member = Profile::new("work".to_string(), None, None);
    member.preferred_days = vec![Weekday::Sat];
    member.credentials = Some(crate::testutil::oauth_pair("work"));
    let mut off_chain = Profile::new("personal".to_string(), None, None);
    off_chain.preferred_days = vec![Weekday::Sat];

    let cfg = AppConfig {
        state: AppState {
            profiles: vec![ProfileName::from("work"), ProfileName::from("personal")],
            fallback_chain: vec![ProfileName::from("work")],
            ..AppState::default()
        },
        profiles: vec![member, off_chain],
    };

    assert!(cfg.is_home_on(&ProfileName::from("work"), Weekday::Sat, &HashSet::new()));
    assert!(
        !cfg.is_home_on(
            &ProfileName::from("personal"),
            Weekday::Sat,
            &HashSet::new()
        ),
        "a healthy account off the chain cannot be home on a day it cannot serve"
    );
}

// The flag half had the gap the list half did: an account the walk never
// visits is home on no day, so its projected hop was marking a homecoming that
// cannot happen. Both ways of being unreachable are pinned, since one guard
// answers for both.
#[test]
fn a_flag_on_an_account_the_walk_skips_is_home_on_no_day() {
    let mut disabled = Profile::new("old".to_string(), None, None);
    disabled.preferred = true;
    disabled.disabled = true;
    let cfg = config_of(vec![Profile::new("work".to_string(), None, None), disabled]);
    assert!(
        !cfg.is_home_on(&ProfileName::from("old"), Weekday::Mon, &HashSet::new()),
        "a disabled account carrying the flag is home on no day"
    );

    let mut off_chain = Profile::new("spare".to_string(), None, None);
    off_chain.preferred = true;
    let cfg = AppConfig {
        state: AppState {
            profiles: vec![ProfileName::from("work"), ProfileName::from("spare")],
            fallback_chain: vec![ProfileName::from("work")],
            ..AppState::default()
        },
        profiles: vec![Profile::new("work".to_string(), None, None), off_chain],
    };
    assert!(
        !cfg.is_home_on(&ProfileName::from("spare"), Weekday::Mon, &HashSet::new()),
        "and neither is one off the chain"
    );
}

// The guard must not cost a healthy account its flag: the day is unclaimed, so
// `preferred` is exactly what should answer.
#[test]
fn a_healthy_members_flag_still_answers_an_unclaimed_day() {
    let mut flagged = Profile::new("work".to_string(), None, None);
    flagged.preferred = true;
    let cfg = config_of(vec![flagged]);
    assert!(cfg.is_home_on(&ProfileName::from("work"), Weekday::Mon, &HashSet::new()));
}

// A list that cannot claim is worth saying at tick time, not just at save
// time: it goes inert later (the account leaves the chain, is disabled, its
// login breaks) and a hand-edited config.toml never passes the editor.
#[test]
fn a_passed_over_lister_names_what_became_of_the_day() {
    let mut carrier = Profile::new("work".to_string(), None, None);
    carrier.preferred_days = vec![Weekday::Sat];
    let mut dead = Profile::new("old".to_string(), None, None);
    dead.preferred_days = vec![Weekday::Sat];
    dead.disabled = true;
    let cfg = config_of(vec![carrier, dead]);

    let notice = cfg
        .day_claim_passed_over(Weekday::Sat, &HashSet::new())
        .expect("a notice");
    assert_eq!(
        notice,
        "sat: the list on 'old' (the account is disabled) cannot claim it. 'work' carries it"
    );
}

// With nobody left to carry it the day is unclaimed, so the flag takes over —
// a different outcome from the carried case and worth wording apart.
#[test]
fn a_passed_over_lister_with_no_carrier_names_the_fallback() {
    let mut dead = Profile::new("old".to_string(), None, None);
    dead.preferred_days = vec![Weekday::Sat];
    dead.disabled = true;
    let cfg = config_of(vec![dead]);

    let notice = cfg
        .day_claim_passed_over(Weekday::Sat, &HashSet::new())
        .expect("a notice");
    assert_eq!(
        notice,
        "sat: the list on 'old' (the account is disabled) cannot claim it. Nothing else claims \
         sat, so `preferred` decides it"
    );
}

// The ordinary case says nothing: every lister could serve, so no line is
// doing anything the operator did not write it to do.
#[test]
fn listers_that_can_all_serve_raise_no_passed_over_notice() {
    let mut a = Profile::new("work".to_string(), None, None);
    a.preferred_days = vec![Weekday::Sat];
    let mut b = Profile::new("personal".to_string(), None, None);
    b.preferred_days = vec![Weekday::Sun];
    let cfg = config_of(vec![a, b]);

    assert_eq!(
        cfg.day_claim_passed_over(Weekday::Sat, &HashSet::new()),
        None
    );
    assert_eq!(
        cfg.day_claim_passed_over(Weekday::Sun, &HashSet::new()),
        None
    );
    assert_eq!(
        cfg.day_claim_passed_over(Weekday::Mon, &HashSet::new()),
        None
    );
}

// `disabled` (the per-account exclusion toggle) must default to `false` so
// every existing config.toml written before this field existed keeps loading
// unchanged, matching `last_resort`'s guarantee above.
#[test]
fn profile_config_disabled_defaults_false() {
    let cfg: ProfileConfig = toml::from_str("").expect("parse empty config");
    assert!(!cfg.disabled);
}

#[test]
fn profile_config_reads_disabled_true() {
    let toml = "disabled = true\n";
    let cfg: ProfileConfig = toml::from_str(toml).expect("parse disabled config");
    assert!(cfg.disabled);
}

// `disabled` must survive a config.toml render→parse round-trip, matching
// `last_resort_round_trips_through_config_toml` above. `off` (the default)
// must render as a comment, not a live key — mirroring every sibling
// default-off boolean's on-disk shape.
#[test]
fn disabled_round_trips_through_config_toml() {
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.disabled = true;
    let rendered = render_config_toml(&profile);
    assert!(
        rendered.contains("disabled = true"),
        "disabled=true must be a real, uncommented key"
    );
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert!(parsed.disabled);

    let off = Profile::new("p".to_string(), None, None);
    let rendered_off = render_config_toml(&off);
    assert!(
        !rendered_off.contains("\ndisabled = true"),
        "disabled=false (the default) must be omitted entirely, not written as a live key"
    );
    let parsed_off: ProfileConfig = toml::from_str(&rendered_off).expect("parse rendered toml");
    assert!(!parsed_off.disabled);
}

// The per-account usage gates must default ON (unset = `None` = checked) so
// every config.toml written before they existed keeps its stock gating.
#[test]
fn profile_config_usage_gates_default_unset() {
    let cfg: ProfileConfig = toml::from_str("").expect("parse empty config");
    assert_eq!(cfg.check_weekly, None);
    assert_eq!(cfg.check_scoped, None);
}

// Only the non-default (`false`) value renders uncommented, and it must
// survive a render→parse round-trip; the default renders as a commented
// example that parses back to unset.
#[test]
fn usage_gates_round_trip_through_config_toml() {
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.check_weekly = false;
    profile.check_scoped = false;
    let rendered = render_config_toml(&profile);
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert_eq!(parsed.check_weekly, Some(false));
    assert_eq!(parsed.check_scoped, Some(false));

    let stock = render_config_toml(&Profile::new("p".to_string(), None, None));
    let parsed: ProfileConfig = toml::from_str(&stock).expect("parse stock toml");
    assert_eq!(parsed.check_weekly, None);
    assert_eq!(parsed.check_scoped, None);
}

// `context_nudge_threshold_tokens` defaults to off (`None`), so the key is
// omitted from a stock profiles.toml; a set threshold must round-trip exactly.
#[test]
fn context_nudge_threshold_defaults_off_and_round_trips() {
    let off = AppState::default();
    let rendered_off = toml::to_string_pretty(&off).expect("render default state");
    assert!(
        !rendered_off.contains("context_nudge"),
        "off (default) must be omitted, got:\n{rendered_off}"
    );

    let on = AppState {
        context_nudge_threshold_tokens: Some(600_000),
        ..AppState::default()
    };
    let rendered_on = toml::to_string_pretty(&on).expect("render on state");
    assert!(
        rendered_on.contains("context_nudge_threshold_tokens = 600000"),
        "on must render explicitly, got:\n{rendered_on}"
    );
    let reparsed: AppState = toml::from_str(&rendered_on).expect("reparse on state");
    assert_eq!(reparsed.context_nudge_threshold_tokens, Some(600_000));
}

// `burn_aware_switching` must default to `false` so
// every existing profiles.toml written before this field existed keeps
// loading unchanged, matching the `last_resort` guarantee above at the
// `AppState` level.
#[test]
fn app_state_burn_aware_switching_defaults_false() {
    let state: AppState = toml::from_str("profiles = []\n").expect("parse state");
    assert!(!state.burn_aware_switching);
}

#[test]
fn app_state_reads_burn_aware_switching_true() {
    let toml = "profiles = []\nburn_aware_switching = true\n";
    let state: AppState = toml::from_str(toml).expect("parse state");
    assert!(state.burn_aware_switching);
}

// `walk_order` (issue #86) defaults to `chain` and its on-disk spellings are
// the hyphenated `soonest-weekly-reset` and `most-weekly-headroom` — the serde
// rename is the load boundary, so a rename typo must red here, not on an
// operator's first save. Unset is omitted from a stock file (the
// `reset_display` Option contract), and EVERY value round-trips.
#[test]
fn app_state_walk_order_defaults_chain_and_every_value_round_trips() {
    let state: AppState = toml::from_str("profiles = []\n").expect("parse state");
    assert_eq!(state.walk_order(), WalkOrder::Chain);
    assert!(
        state.walk_order.is_none(),
        "unset stays unset, so a stock file omits the key"
    );

    let soonest = AppState {
        walk_order: Some(WalkOrder::SoonestWeeklyReset),
        ..AppState::default()
    };
    let rendered = toml::to_string_pretty(&soonest).expect("render soonest state");
    assert!(
        rendered.contains("walk_order = \"soonest-weekly-reset\""),
        "must render the hyphenated spelling, got:\n{rendered}"
    );
    let reparsed: AppState = toml::from_str(&rendered).expect("reparse soonest state");
    assert_eq!(reparsed.walk_order(), WalkOrder::SoonestWeeklyReset);

    let chain = AppState {
        walk_order: Some(WalkOrder::Chain),
        ..AppState::default()
    };
    let rendered_chain = toml::to_string_pretty(&chain).expect("render chain state");
    assert!(
        rendered_chain.contains("walk_order = \"chain\""),
        "an explicit chain round-trips, got:\n{rendered_chain}"
    );
    let reparsed_chain: AppState = toml::from_str(&rendered_chain).expect("reparse chain state");
    assert_eq!(reparsed_chain.walk_order(), WalkOrder::Chain);

    let headroom: AppState =
        toml::from_str("profiles = []\nwalk_order = \"most-weekly-headroom\"\n")
            .expect("parse the hand-written spelling");
    assert_eq!(headroom.walk_order(), WalkOrder::MostWeeklyHeadroom);
    let rendered_headroom = toml::to_string_pretty(&headroom).expect("render headroom state");
    assert!(
        rendered_headroom.contains("walk_order = \"most-weekly-headroom\""),
        "must render the hyphenated spelling, got:\n{rendered_headroom}"
    );
}

// `walk_order` takes exactly three spellings: `soonest-plan-end`, like any
// other, fails the parse and the error names the three.
#[test]
fn app_state_walk_order_refuses_soonest_plan_end_like_any_unknown_spelling() {
    for spelling in ["soonest-plan-end", "fastest"] {
        let err =
            toml::from_str::<AppState>(&format!("profiles = []\nwalk_order = \"{spelling}\"\n"))
                .expect_err("an unknown walk order fails the parse");
        assert_eq!(
            err.message(),
            format!(
                "unknown variant `{spelling}`, expected one of `chain`, \
                 `soonest-weekly-reset`, `most-weekly-headroom`"
            )
        );
    }
}

// On must round-trip explicitly; off (the default) is omitted entirely from
// the rendered profiles.toml, matching `show_pace`/`count_cache`'s treatment
// of their own default-off booleans.
#[test]
fn burn_aware_switching_round_trips_and_is_omitted_when_off() {
    let on = AppState {
        burn_aware_switching: true,
        ..AppState::default()
    };
    let rendered_on = toml::to_string_pretty(&on).expect("render on state");
    assert!(
        rendered_on.contains("burn_aware_switching = true"),
        "on must render explicitly, got:\n{rendered_on}"
    );
    let reparsed: AppState = toml::from_str(&rendered_on).expect("reparse on state");
    assert!(reparsed.burn_aware_switching);

    let off = AppState::default();
    let rendered_off = toml::to_string_pretty(&off).expect("render default state");
    assert!(
        !rendered_off.contains("burn_aware_switching"),
        "off (default) must be omitted, got:\n{rendered_off}"
    );
}

// `preemptive_rotation` defaults ON, so it takes `refresh_spent_accounts`'s
// default-true serde contract, not `burn_aware_switching`'s: a state file
// written before the key existed must read as ON (`serde(default)` alone would
// hand back `false` whatever `AppState::default()` says), and an explicitly-OFF
// toggle must be WRITTEN — `skip_serializing_if = "is_false"` would drop the
// key and the next load would silently turn it back on.
#[test]
fn preemptive_rotation_defaults_true_and_an_explicit_off_survives_a_round_trip() {
    let state: AppState = toml::from_str("profiles = []\n").expect("parse state");
    assert!(
        state.preemptive_rotation,
        "a state file predating the key must read as the new default (on)"
    );
    assert!(AppState::default().preemptive_rotation);

    let off = AppState {
        preemptive_rotation: false,
        ..AppState::default()
    };
    let rendered_off = toml::to_string_pretty(&off).expect("render off state");
    assert!(
        rendered_off.contains("preemptive_rotation = false"),
        "off must render explicitly or the next load reverts it to on, got:\n{rendered_off}"
    );
    let reparsed: AppState = toml::from_str(&rendered_off).expect("reparse off state");
    assert!(
        !reparsed.preemptive_rotation,
        "the operator's off must survive save + reload"
    );

    let rendered_on = toml::to_string_pretty(&AppState::default()).expect("render default state");
    assert!(
        !rendered_on.contains("preemptive_rotation"),
        "on (default) must be omitted, got:\n{rendered_on}"
    );
}

// `preserve_non_login_keys` defaults ON with the same serde contract: a state
// file written before the key existed reads as on, which is what makes the
// preservation reach every host with no config, and an explicit off renders so
// the next load does not turn it back on.
#[test]
fn preserve_non_login_keys_defaults_true_and_an_explicit_off_survives_a_round_trip() {
    let state: AppState = toml::from_str("profiles = []\n").expect("parse state");
    assert!(
        state.preserve_non_login_keys,
        "a state file predating the key must read as on"
    );
    assert!(AppState::default().preserve_non_login_keys);

    let off = AppState {
        preserve_non_login_keys: false,
        ..AppState::default()
    };
    let rendered_off = toml::to_string_pretty(&off).expect("render off state");
    assert!(
        rendered_off.contains("preserve_non_login_keys = false"),
        "off must render explicitly, got:\n{rendered_off}"
    );
    let reparsed: AppState = toml::from_str(&rendered_off).expect("reparse off state");
    assert!(!reparsed.preserve_non_login_keys);

    let rendered_on = toml::to_string_pretty(&AppState::default()).expect("render default state");
    assert!(
        !rendered_on.contains("preserve_non_login_keys"),
        "on (default) must be omitted, got:\n{rendered_on}"
    );
}

// `auto_rescue` was the opt-in behind the isolated-transcript rescue, which every
// isolated run now gets unconditionally. `AppState` carries no
// `deny_unknown_fields`, so a profiles.toml written while the key existed still
// loads — the key is ignored rather than refused, and nothing renders it back
// through the model. A save leaves it where it sits, like any unmodelled key
// (`save_app_state_keeps_unknown_keys_the_file_already_holds`): retired here
// is indistinguishable from future-here, and the file is the record. The load
// half is the one that matters: refusing it would lock an operator out of
// every account on the first launch after an upgrade.
#[test]
fn a_profiles_toml_carrying_the_removed_auto_rescue_key_still_loads() {
    let state: AppState = toml::from_str("profiles = []\nauto_rescue = true\n")
        .expect("a state file from before the key was removed must still parse");
    assert!(
        state.active_profile.is_none() && state.profiles.is_empty(),
        "the rest of the file loads as it always did"
    );

    let rendered = toml::to_string_pretty(&state).expect("render state");
    assert!(
        !rendered.contains("auto_rescue"),
        "the model itself never re-emits the key: \n{rendered}"
    );
}

// `save_app_state` rewrites profiles.toml over itself, and the file is shared
// with writers this binary does not model: a newer clauth (the
// `auto_start_queue` erasure, issue #75) or an operator's hand-edit. The key
// belongs to whoever put it in the file; a save that only changes a modelled
// field must keep it.
#[test]
fn save_app_state_keeps_unknown_keys_the_file_already_holds() {
    let _home = HomeSandbox::new();

    let state = AppState {
        profiles: vec![crate::profile::ProfileName::from("holder")],
        ..AppState::default()
    };
    save_app_state(&state).expect("save clean state");

    let path = app_state_path().expect("app_state_path");
    let with_unknown = format!(
        "{}some_unknown_future_key = \"keepme\"\n",
        std::fs::read_to_string(&path).expect("read state file")
    );
    std::fs::write(&path, with_unknown).expect("write state file + unknown key");

    let next = AppState {
        profiles: vec![
            crate::profile::ProfileName::from("holder"),
            crate::profile::ProfileName::from("fixture"),
        ],
        ..AppState::default()
    };
    save_app_state(&next).expect("save state again");

    let after = std::fs::read_to_string(&path).expect("read after");
    assert!(
        after.contains("some_unknown_future_key = \"keepme\""),
        "the unknown key survived the save:\n{after}"
    );
    assert!(
        after.contains("\"fixture\""),
        "the modelled change landed:\n{after}"
    );
}

// A modelled key the new state moved off its on-disk value must take the new
// value: only keys the model does not hold stay as the file has them.
#[test]
fn save_app_state_does_not_resurrect_a_modelled_key_from_disk() {
    let _home = HomeSandbox::new();

    save_app_state(&AppState {
        burn_aware_switching: true,
        ..AppState::default()
    })
    .expect("save with burn_aware on");

    let path = app_state_path().expect("app_state_path");
    std::fs::write(
        &path,
        std::fs::read_to_string(&path).expect("read") + "\nsome_unknown_future_key = \"keepme\"\n",
    )
    .expect("append unknown key");

    save_app_state(&AppState::default()).expect("save burn_aware off");
    let after = std::fs::read_to_string(&path).expect("read after");
    assert!(
        !after.contains("burn_aware_switching = true"),
        "the modelled change is not resurrected from disk:\n{after}"
    );
    assert!(
        after.contains("some_unknown_future_key = \"keepme\""),
        "the unknown key survives:\n{after}"
    );
}

// A future nested key inside a MODELLED table must survive the next save — the
// recursive half of `save_app_state_keeps_unknown_keys_the_file_already_holds`.
#[test]
fn save_app_state_keeps_unknown_nested_keys_inside_a_modelled_table() {
    let _home = HomeSandbox::new();

    let mut state = AppState {
        profiles: vec![crate::profile::ProfileName::from("holder")],
        herdr: HerdrSettings {
            pane_tag: false,
            ..HerdrSettings::default()
        },
        serve: ServeSettings {
            session_creation: true,
            ..ServeSettings::default()
        },
        ..AppState::default()
    };
    save_app_state(&state).expect("save non-default tables");
    let path = app_state_path().expect("app_state_path");
    let disk = std::fs::read_to_string(&path).expect("read state file");
    // Append future nested keys under the modelled tables, the shape a newer
    // clauth (or a hand-edit) would write.
    std::fs::write(
        &path,
        format!(
            "{disk}[update]\nauto_update = false\nfuture = \"keepme\"\n\
             [herdr.extra]\nwait2 = 7\n[serve.extra]\nwait3 = true\n"
        ),
    )
    .expect("write state file + future nested keys");

    // A save that only adds a profile must keep every future nested key.
    state = toml::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse state");
    state
        .profiles
        .push(crate::profile::ProfileName::from("fixture"));
    save_app_state(&state).expect("save again");

    let after = std::fs::read_to_string(&path).expect("read after");
    let parsed: toml::Table = toml::from_str(&after).expect("after parses");
    let nested = |path: &[&str]| {
        let mut cur = &parsed;
        for key in path {
            cur = match cur.get(*key).and_then(toml::Value::as_table) {
                Some(t) => t,
                None => panic!("{key:?} missing from the saved file:\n{after}"),
            };
        }
        cur
    };
    assert_eq!(
        nested(&["herdr", "extra"])
            .get("wait2")
            .and_then(toml::Value::as_integer),
        Some(7),
        "the future nested key under [herdr] survived:\n{after}"
    );
    assert_eq!(
        nested(&["serve", "extra"])
            .get("wait3")
            .and_then(toml::Value::as_bool),
        Some(true),
        "the future nested key under [serve] survived:\n{after}"
    );
    assert_eq!(
        nested(&["update"])
            .get("future")
            .and_then(toml::Value::as_str),
        Some("keepme"),
        "the future nested key under [update] survived:\n{after}"
    );
    assert!(
        after.contains("\"fixture\""),
        "the modelled change landed:\n{after}"
    );
}

// `[update]` defaults ON with the whole table omitted at the default — the
// `preemptive_rotation` serde contract, on a table: a state file written
// before the table existed reads as ON, an explicit OFF serializes, a partial
// or explicitly-ON table loads, and the default renders nothing.
#[test]
fn update_settings_defaults_on_and_an_explicit_off_survives_a_round_trip() {
    let state: AppState = toml::from_str("profiles = []\n").expect("parse state");
    assert!(
        state.update.auto_update,
        "a state file predating the table must read as the new default (on)"
    );
    assert!(AppState::default().update.auto_update);

    let partial: AppState = toml::from_str("profiles = []\n[update]\nauto_update = false\n")
        .expect("parse partial table");
    assert!(
        !partial.update.auto_update,
        "a partial table fills its key from the file"
    );
    let explicit_on: AppState =
        toml::from_str("profiles = []\n[update]\nauto_update = true\n").expect("parse explicit on");
    assert!(explicit_on.update.auto_update);

    let off = AppState {
        update: UpdateSettings { auto_update: false },
        ..AppState::default()
    };
    let rendered_off = toml::to_string_pretty(&off).expect("render off state");
    assert!(
        rendered_off.contains("[update]") && rendered_off.contains("auto_update = false"),
        "off must render explicitly or the next load reverts it to on, got:\n{rendered_off}"
    );
    let reparsed: AppState = toml::from_str(&rendered_off).expect("reparse off state");
    assert!(
        !reparsed.update.auto_update,
        "the operator's off must survive save + reload"
    );

    let rendered_on = toml::to_string_pretty(&AppState::default()).expect("render default state");
    assert!(
        !rendered_on.contains("update"),
        "on (default) must omit the whole [update] table, got:\n{rendered_on}"
    );
}

/// Writes `body` as `profiles.toml` in the sandbox and returns its path.
fn write_state_file(body: &str) -> std::path::PathBuf {
    let path = app_state_path().expect("app_state_path");
    crate::profile::mkdir_700(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&path, body).expect("write disk state");
    path
}

// A modelled key flipping back to its default inside a table that also holds a
// key this clauth does not model: the modelled key goes (its default renders
// absent), the unknown sibling stays where it was, under its own header.
#[test]
fn save_app_state_keeps_an_unknown_nested_key_in_place_when_the_table_returns_to_default() {
    let _home = HomeSandbox::new();
    let path =
        write_state_file("profiles = []\n\n[update]\nauto_update = false\nfuture = \"keepme\"\n");

    let mut state = load_app_state().expect("load");
    assert!(!state.update.auto_update, "the saved off loads");
    state.update.auto_update = true;
    save_app_state(&state).expect("save");

    let after = std::fs::read_to_string(&path).expect("read after");
    assert_eq!(
        after, "profiles = []\n\n[update]\nfuture = \"keepme\"\n",
        "only the modelled key left; the unknown one stayed in place"
    );
}

// `[plugin] idle_wake` round-trips through the in-place writer beside other
// tables: off writes the table, the load reads it back, and back on removes
// the key and the emptied table, the `[update]` and `[herdr]` keys untouched.
#[test]
fn save_app_state_writes_the_plugin_table_only_while_the_idle_wake_is_off() {
    let _home = HomeSandbox::new();
    let before = "profiles = []\n\n[update]\nauto_update = false\n\n[herdr]\npane_tag = false\n";
    let path = write_state_file(before);

    let mut state = load_app_state().expect("load");
    assert!(state.plugin.idle_wake, "an absent table reads on");
    state.plugin.idle_wake = false;
    save_app_state(&state).expect("save off");
    let off = std::fs::read_to_string(&path).expect("read off");
    assert_eq!(
        off,
        format!("{before}\n[plugin]\nidle_wake = false\n"),
        "off appends the table, the other tables kept byte for byte"
    );

    let mut state = load_app_state().expect("reload");
    assert!(!state.plugin.idle_wake, "the saved off loads");
    assert!(!state.update.auto_update && !state.herdr.pane_tag);
    state.plugin.idle_wake = true;
    save_app_state(&state).expect("save on");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read on"),
        before,
        "back on removes the key and its emptied table"
    );
}

// A table holding only a key this clauth does not model gains a modelled key:
// the new key lands at the table's end, the unknown one stays where it was.
#[test]
fn save_app_state_adds_a_modelled_key_beside_an_unknown_one_in_place() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = []\n\n[serve]\nfuture = \"keepme\"\n");

    let mut state = load_app_state().expect("load");
    assert!(
        !state.serve.session_creation,
        "the table loads at its default"
    );
    state.serve.session_creation = true;
    save_app_state(&state).expect("save");

    let after = std::fs::read_to_string(&path).expect("read after");
    assert_eq!(
        after, "profiles = []\n\n[serve]\nfuture = \"keepme\"\nsession_creation = true\n",
        "the modelled key appended inside [serve]; nothing else moved"
    );
}

#[test]
fn a_state_save_edits_profiles_toml_in_place_keeping_comments_and_unknown_keys() {
    let _home = HomeSandbox::new();
    let before = "# top note\n\
                  wrap_off = false   # trailing\n\
                  # an unknown key a newer clauth wrote\n\
                  from_the_future = 7\n\
                  active_profile = \"a\"\n\
                  profiles = [\"a\"]\n";
    let path = write_state_file(before);

    let mut state = load_app_state().expect("load");
    state.switch_off_when_spent = true;
    save_app_state(&state).expect("save");

    let after = std::fs::read_to_string(&path).expect("read after");
    assert_eq!(
        after,
        before.replace(
            "wrap_off = false   # trailing",
            "wrap_off = true   # trailing"
        ),
        "only the changed value moved; comments, key order and the unknown key stayed"
    );
}

#[test]
fn a_new_profile_appends_into_the_existing_list_with_comments_intact() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\n  \"a\",\n  # note for b\n  \"b\",\n]\n");

    let mut state = load_app_state().expect("load");
    state.profiles.push(ProfileName::from("c"));
    save_app_state(&state).expect("save");

    let after = std::fs::read_to_string(&path).expect("read after");
    assert_eq!(
        after, "profiles = [\n  \"a\",\n  # note for b\n  \"b\",\n  \"c\",\n]\n",
        "the new name lands on its own line in the list's own style"
    );
}

#[test]
fn a_one_line_list_stays_one_line_through_an_append() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\"a\", \"b\"]\n");

    let mut state = load_app_state().expect("load");
    state.profiles.push(ProfileName::from("c"));
    save_app_state(&state).expect("save");

    let after = std::fs::read_to_string(&path).expect("read after");
    assert_eq!(after, "profiles = [\"a\", \"b\", \"c\"]\n");
}

#[test]
fn a_profile_reorder_moves_the_element_with_its_comment() {
    let _home = HomeSandbox::new();
    let path = write_state_file(
        "profiles = [\n  \"a\",\n  # note for b\n  \"b\",\n  \"c\",\n  \"d\",\n]\n",
    );

    let mut state = load_app_state().expect("load");
    state.profiles = ["a", "c", "d", "b"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");

    let after = std::fs::read_to_string(&path).expect("read after");
    assert_eq!(
        after, "profiles = [\n  \"a\",\n  \"c\",\n  \"d\",\n  # note for b\n  \"b\",\n]\n",
        "the moved name carries its comment; the others keep their lines"
    );
}

#[test]
fn a_chain_delete_moves_the_removed_elements_comment_onto_the_next() {
    let _home = HomeSandbox::new();
    let path = write_state_file(
        "profiles = [\"a\", \"b\", \"c\"]\n\
         fallback_chain = [\n  \"a\",\n  # note for b\n  \"b\",\n  \"c\",\n]\n",
    );

    let mut state = load_app_state().expect("load");
    state.fallback_chain = ["a", "c"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");

    let after = std::fs::read_to_string(&path).expect("read after");
    assert_eq!(
        after,
        "profiles = [\"a\", \"b\", \"c\"]\n\
         fallback_chain = [\n  \"a\",\n  # note for b\n  \"c\",\n]\n",
        "the comment moves onto the next name, with no blank line left behind"
    );
}

#[test]
fn a_profiles_key_of_the_wrong_type_refuses_the_save_naming_it() {
    let _home = HomeSandbox::new();
    let before = "# hand note\nprofiles = \"oops\"\nwrap_off = true\n";
    let path = write_state_file(before);

    let err = save_app_state(&AppState {
        profiles: vec![ProfileName::from("a")],
        ..AppState::default()
    })
    .expect_err("a save over an unreadable key refuses");

    let expected = "profiles.toml has `profiles` in a shape clauth cannot read; \
                    fix or remove that line, then try again";
    assert!(
        err.chain().any(|cause| cause.to_string() == expected),
        "the refusal names the key: {err:#}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read after"),
        before,
        "nothing written"
    );
}

#[test]
fn a_state_save_whose_edits_change_no_bytes_writes_nothing() {
    let _home = HomeSandbox::new();
    let before = "# hand note\nprofiles = [\"a\"]   # mine\nwrap_off = false\n";
    let path = write_state_file(before);
    let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    crate::testutil::set_mtime(&path, stamp);

    let state = load_app_state().expect("load");
    save_app_state(&state).expect("save");

    assert_eq!(std::fs::read_to_string(&path).expect("read after"), before);
    assert_eq!(
        std::fs::metadata(&path)
            .expect("stat")
            .modified()
            .expect("mtime"),
        stamp,
        "a save that changes no bytes leaves the file unwritten"
    );
}

// The config.toml twin of the disk-side skip: a disk `[models]` holding ONLY
// an unmodelled key parses with ModelSettings at its default (every field
// skip-if-none), so the round-trip classifies nothing, and a save whose
// profile HAS a model renders the block — the key must survive.
#[test]
fn save_profile_keeps_an_unknown_subkey_when_the_disk_table_is_all_unmodelled() {
    let _home = HomeSandbox::new();
    let mut profile = Profile::new("cfgnested".to_string(), None, None);
    profile.models.default = Some("claude-opus".to_string());
    save_profile(&profile).expect("save");

    let config_path =
        profile_config_path(&crate::profile::ProfileName::from("cfgnested")).expect("config path");
    // Overwrite the disk file so [models] holds ONLY the unmodelled key: the
    // shape a hand-edit or a newer clauth leaves when the model's own fields
    // are unset in the file.
    std::fs::write(
        &config_path,
        "base_url = \"https://api.example.com\"\n\n[models]\nfuture_model = \"keepme\"\n",
    )
    .expect("write all-unmodelled models table");

    profile.disabled = true;
    save_profile(&profile).expect("save the disable");

    let after = std::fs::read_to_string(&config_path).expect("read after");
    let parsed: toml::Table = toml::from_str(&after).expect("after parses");
    assert_eq!(
        parsed["models"]["future_model"],
        toml::Value::String("keepme".into()),
        "the unmodelled sub-key survives beside the rendered [models] block:\n{after}"
    );
    assert_eq!(
        parsed["models"]["default"],
        toml::Value::String("claude-opus".into()),
        "the modelled change landed:\n{after}"
    );
}

// The reset-display pair (issue #39) renders as its own on-disk vocabulary, so
// these pin the literal keys AND values rather than round-tripping through the
// same enum both ways: a renamed variant would keep a round-trip green while
// every existing profiles.toml silently reverted to the default.
#[test]
fn reset_display_pair_round_trips_and_is_omitted_at_the_default() {
    let state: AppState = toml::from_str("profiles = []\n").expect("parse state");
    assert_eq!(state.reset_display(), ResetDisplay::Relative);
    assert_eq!(state.clock_format(), ClockFormat::H24);

    let on = AppState {
        reset_display: Some(ResetDisplay::Both),
        clock_format: Some(ClockFormat::H12),
        ..AppState::default()
    };
    let rendered_on = toml::to_string_pretty(&on).expect("render on state");
    assert!(
        rendered_on.contains(r#"reset_display = "both""#),
        "reset_display renders its lowercase name, got:\n{rendered_on}"
    );
    assert!(
        rendered_on.contains(r#"clock_format = "12h""#),
        "clock_format renders as 12h/24h, not the Rust variant, got:\n{rendered_on}"
    );
    let reparsed: AppState = toml::from_str(&rendered_on).expect("reparse on state");
    assert_eq!(reparsed.reset_display(), ResetDisplay::Both);
    assert_eq!(reparsed.clock_format(), ClockFormat::H12);

    // 24h is the default but still a real stored choice: it must survive a
    // round trip rather than reading back as "never set".
    let h24 = AppState {
        clock_format: Some(ClockFormat::H24),
        ..AppState::default()
    };
    let rendered_h24 = toml::to_string_pretty(&h24).expect("render 24h state");
    assert!(rendered_h24.contains(r#"clock_format = "24h""#));

    let rendered_off = toml::to_string_pretty(&AppState::default()).expect("render default state");
    assert!(
        !rendered_off.contains("reset_display") && !rendered_off.contains("clock_format"),
        "an untouched state file gains neither key, got:\n{rendered_off}"
    );
}

// `refresh_spent_accounts` defaults to TRUE (poll every account — today's
// behavior) so pre-field profiles.toml files load unchanged; only an explicit
// `false` opt-out renders, and the default is omitted (the inverse serde shape
// of the default-off toggles above, matching `show_estimates`).
#[test]
fn refresh_spent_accounts_defaults_true_and_round_trips() {
    let state: AppState = toml::from_str("profiles = []\n").expect("parse state");
    assert!(state.refresh_spent_accounts, "absent → default on");

    let off = AppState {
        refresh_spent_accounts: false,
        ..AppState::default()
    };
    let rendered_off = toml::to_string_pretty(&off).expect("render off state");
    assert!(
        rendered_off.contains("refresh_spent_accounts = false"),
        "an explicit opt-out must render, got:\n{rendered_off}"
    );
    let reparsed: AppState = toml::from_str(&rendered_off).expect("reparse off state");
    assert!(!reparsed.refresh_spent_accounts);

    let rendered_on = toml::to_string_pretty(&AppState::default()).expect("render default state");
    assert!(
        !rendered_on.contains("refresh_spent_accounts"),
        "default (on) must be omitted, got:\n{rendered_on}"
    );
}

#[test]
fn profile_name_is_serde_transparent() {
    // `ProfileName` must serialize as a bare string so profiles.toml stays
    // byte-identical to the pre-newtype format (a non-transparent newtype
    // would silently migrate every user's state file).
    let toml = r#"active_profile = "work"
profiles = ["work", "play"]
fallback_chain = ["work"]
"#;
    let state: AppState = toml::from_str(toml).expect("parse bare-string state");
    assert_eq!(state.active_profile.as_deref(), Some("work"));
    assert_eq!(state.profiles, ["work", "play"]);
    assert_eq!(state.fallback_chain, ["work"]);

    let rendered = toml::to_string_pretty(&state).expect("render state");
    let reparsed: AppState = toml::from_str(&rendered).expect("reparse");
    assert_eq!(reparsed.active_profile.as_deref(), Some("work"));
    assert_eq!(reparsed.profiles, ["work", "play"]);
    assert_eq!(reparsed.fallback_chain, ["work"]);
    assert!(
        rendered.contains("active_profile = \"work\""),
        "active_profile must render as a bare string, got:\n{rendered}"
    );
    assert!(
        rendered.contains("\"work\"") && rendered.contains("\"play\""),
        "profile names must render as bare strings, got:\n{rendered}"
    );
    assert!(
        !rendered.contains("ProfileName") && !rendered.contains("[profiles."),
        "no newtype wrapper may appear on disk, got:\n{rendered}"
    );

    // Byte-for-byte equality with a String-typed control — no format migration.
    // Field order and serde attrs mirror `AppState`'s ON-DISK shape exactly, so
    // this field is spelled `wrap_off` (the published key) rather than
    // `switch_off_when_spent` (the Rust name behind `serde(rename)`).
    #[derive(serde::Serialize, Default)]
    struct BareState {
        active_profile: Option<String>,
        profiles: Vec<String>,
        fallback_chain: Vec<String>,
        wrap_off: bool,
        refresh_interval_ms: u64,
    }
    let control = BareState {
        active_profile: Some("work".to_string()),
        profiles: vec!["work".to_string(), "play".to_string()],
        fallback_chain: vec!["work".to_string()],
        refresh_interval_ms: 90_000,
        ..Default::default()
    };
    assert_eq!(
        rendered,
        toml::to_string_pretty(&control).expect("render control"),
        "ProfileName AppState must serialize byte-identically to a String one"
    );
}

// ── AUTH-1: `auth_broken` quarantine set semantics + persistence ──────────────

// `set_auth_broken` returns whether the set actually changed — the transition
// signal `mark_auth_broken` keys its single stderr line off of. Both directions
// flip once and then no-op.
#[test]
fn set_auth_broken_reports_transitions_and_is_idempotent() {
    let mut config = AppConfig {
        state: AppState::default(),
        profiles: Vec::new(),
    };
    assert!(
        config.set_auth_broken(&crate::profile::ProfileName::from("x"), true),
        "clear→broken is a transition"
    );
    assert!(config.is_auth_broken(&crate::profile::ProfileName::from("x")));
    assert!(
        !config.set_auth_broken(&crate::profile::ProfileName::from("x"), true),
        "broken→broken is a no-op (no duplicate log)"
    );
    assert!(
        config.set_auth_broken(&crate::profile::ProfileName::from("x"), false),
        "broken→clear is a transition"
    );
    assert!(!config.is_auth_broken(&crate::profile::ProfileName::from("x")));
    assert!(
        !config.set_auth_broken(&crate::profile::ProfileName::from("x"), false),
        "clear→clear is a no-op"
    );
}

// A quarantined account must survive a save/load of profiles.toml, and an older
// state file written before the field existed must still load (serde default →
// empty), or upgrading would either forget a dead login or fail to parse.
#[test]
fn auth_broken_round_trips_and_is_omitted_when_empty() {
    let on = AppState {
        auth_broken: vec!["dead".into()],
        ..AppState::default()
    };
    let rendered = toml::to_string_pretty(&on).expect("render quarantined state");
    assert!(
        rendered.contains("auth_broken"),
        "a populated quarantine must render, got:\n{rendered}"
    );
    let reparsed: AppState = toml::from_str(&rendered).expect("reparse quarantined state");
    assert_eq!(
        reparsed
            .auth_broken
            .iter()
            .map(ProfileName::as_str)
            .collect::<Vec<_>>(),
        ["dead"],
        "the quarantined name survives the round-trip"
    );

    let rendered_off = toml::to_string_pretty(&AppState::default()).expect("render default state");
    assert!(
        !rendered_off.contains("auth_broken"),
        "an empty quarantine is omitted from disk, got:\n{rendered_off}"
    );

    let older: AppState = toml::from_str("profiles = []\n").expect("parse pre-field state");
    assert!(
        older.auth_broken.is_empty(),
        "a state file without the field defaults to an empty quarantine"
    );
}

// `remove` must drop the removed name from the quarantine list too — a stale
// entry would otherwise linger and could re-attach to a re-created same-name
// profile.
#[test]
fn remove_drops_auth_broken_entry() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["a".into(), "b".into()],
            ..AppState::default()
        },
        profiles: vec![
            Profile::new("a".to_string(), None, None),
            Profile::new("b".to_string(), None, None),
        ],
    };
    config.set_auth_broken(&crate::profile::ProfileName::from("a"), true);
    config.set_auth_broken(&crate::profile::ProfileName::from("b"), true);
    crate::lock::with_state_lock(|held| {
        config.remove(&crate::profile::ProfileName::from("a"), held);
        Ok(())
    })
    .expect("remove");
    assert!(
        !config.is_auth_broken(&crate::profile::ProfileName::from("a")),
        "removed name leaves the quarantine"
    );
    assert!(
        config.is_auth_broken(&crate::profile::ProfileName::from("b")),
        "the other quarantine is untouched"
    );
}

// `rename_all_occurrences` must carry the quarantine to the new name — a rename
// that dropped it would silently un-quarantine a dead login.
#[test]
fn rename_carries_auth_broken_entry() {
    let _home = crate::testutil::HomeSandbox::new();
    let mut config = AppConfig {
        state: AppState {
            profiles: vec!["old".into()],
            ..AppState::default()
        },
        profiles: vec![Profile::new("old".to_string(), None, None)],
    };
    config.set_auth_broken(&crate::profile::ProfileName::from("old"), true);
    crate::lock::with_state_lock(|held| {
        config.rename_all_occurrences(
            &crate::profile::ProfileName::from("old"),
            &crate::profile::ProfileName::from("new"),
            held,
        );
        Ok(())
    })
    .expect("rename");
    assert!(
        !config.is_auth_broken(&crate::profile::ProfileName::from("old")),
        "old name no longer quarantined"
    );
    assert!(
        config.is_auth_broken(&crate::profile::ProfileName::from("new")),
        "quarantine follows the rename"
    );
}

// Ungated on purpose, unlike the mode assertions around them:
// `disabling_persists_and_leaves_credentials_byte_unchanged` asserts bytes and
// dir entries rather than modes, so it runs on windows too.
use crate::testutil::HomeSandbox;

fn oauth_credentials() -> ClaudeCredentials {
    ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "tok-access".to_string(),
            refresh_token: Some("tok-refresh".to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

/// Out-of-band per-profile thresholds are CLAMPED to the band at load, while the
/// app-level weekly line RESETS TO DEFAULT (pinned separately by
/// `weekly_switch_threshold_out_of_band_resets_to_default_at_load`). Two
/// deliberately different normalizations, one line apart in the source —
/// exactly the shape a well-meaning "unify
/// the threshold handling" refactor collapses into one rule, silently moving
/// every hand-edited config to the wrong value. A garbage `fallback_threshold`
/// left raw would also drive the auto-switch walk off a nonsense line, so the
/// clamp is load-bearing rather than cosmetic. Both fields, both directions.
#[test]
fn out_of_band_per_profile_thresholds_clamp_to_the_band_at_load() {
    let _home = HomeSandbox::new();
    let name = "clamp-test";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");

    // Hand-edit the per-profile config the way a user would.
    let config_path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
        .expect("config path");
    std::fs::write(
        &config_path,
        "fallback_threshold = 250.0\nbell_threshold = -30.0\n",
    )
    .expect("write config.toml");

    let loaded = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert_eq!(
        loaded.fallback_threshold,
        Some(100.0),
        "an over-band fallback_threshold clamps to the top of the band, it does not \
         reset to default and is never left raw",
    );
    assert_eq!(
        loaded.bell_threshold,
        Some(0.0),
        "an under-band bell_threshold clamps to the bottom of the band",
    );

    // In-band values are untouched — the clamp must not round or default them.
    std::fs::write(
        &config_path,
        "fallback_threshold = 73.5\nbell_threshold = 12.0\n",
    )
    .expect("rewrite config.toml");
    let loaded = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert_eq!(loaded.fallback_threshold, Some(73.5));
    assert_eq!(loaded.bell_threshold, Some(12.0));
}

/// The Rust field is `switch_off_when_spent`; the ON-DISK key must stay
/// `wrap_off`. Nothing else pins this: `status.json`'s contract test covers its
/// own key, and every round-trip test goes through serde in both directions, so
/// a rename of the serde name passes them all while silently resetting the
/// setting to `false` in every profiles.toml already on disk. A blind
/// find-and-replace across the field name did exactly that (2026-07-17), which
/// is what this test exists to catch.
#[test]
fn switch_off_when_spent_keeps_its_wrap_off_key_on_disk() {
    let from_disk: AppState = toml::from_str("profiles = []\nwrap_off = true\n")
        .expect("the legacy key must still parse");
    assert!(
        from_disk.switch_off_when_spent,
        "an existing profiles.toml's `wrap_off = true` must survive the rename"
    );

    let rendered = toml::to_string(&AppState {
        switch_off_when_spent: true,
        ..AppState::default()
    })
    .expect("serialize");
    assert!(
        rendered.contains("wrap_off = true"),
        "writes must keep the published key, else an older clauth reads the file \
         and silently loses the setting: {rendered}"
    );
    assert!(
        !rendered.contains("switch_off_when_spent"),
        "the Rust name must not reach disk: {rendered}"
    );
}

/// `max_auto_spend` is a dollar ceiling on unattended spending, so its load
/// normalization is a money guard, not a tidy-up. `inf` and `nan` are both
/// valid TOML floats: left raw, an infinite ceiling means an account with no
/// declared cap has infinite room (`fallback::spend_room`), i.e. unbounded
/// spending from one hand-edited word. Anything non-finite reads as the
/// never-spend default instead.
#[test]
fn non_finite_max_auto_spend_reads_as_zero_at_load() {
    let _home = HomeSandbox::new();
    let name = "spend-ceiling-test";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");
    let config_path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
        .expect("config path");

    for raw in ["max_auto_spend = inf\n", "max_auto_spend = nan\n"] {
        std::fs::write(&config_path, raw).expect("write config.toml");
        assert_eq!(
            load_profile(&crate::profile::ProfileName::from(name))
                .expect("load_profile")
                .max_auto_spend,
            Some(0.0),
            "{raw:?} must not survive the load boundary as a spendable ceiling"
        );
    }

    // A negative ceiling floors at $0 rather than staying raw...
    std::fs::write(&config_path, "max_auto_spend = -5.0\n").expect("write config.toml");
    assert_eq!(
        load_profile(&crate::profile::ProfileName::from(name))
            .expect("load_profile")
            .max_auto_spend,
        Some(0.0)
    );

    // ...and an ordinary ceiling is passed through untouched.
    std::fs::write(&config_path, "max_auto_spend = 12.5\n").expect("write config.toml");
    assert_eq!(
        load_profile(&crate::profile::ProfileName::from(name))
            .expect("load_profile")
            .max_auto_spend,
        Some(12.5)
    );
}

/// `nan` is a valid TOML float that survives `clamp`, and every `>=` against a
/// NaN threshold reads false, so a hand-edited one silently disables the gate
/// it was meant to set. Worse, `render_config_toml` writes it back out as
/// `NaN`, which TOML rejects, so the next `load_profile` fails on the file
/// clauth itself just rewrote. Non-finite reads as unset on both percent
/// fields, matching `max_auto_spend`'s guard above.
#[test]
fn non_finite_percent_fields_read_as_unset_at_load() {
    let _home = HomeSandbox::new();
    let name = "finite-pct-test";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");
    let config_path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
        .expect("config path");

    for raw in ["nan", "inf", "-inf"] {
        std::fs::write(&config_path, format!("fallback_threshold = {raw}\n"))
            .expect("write config.toml");
        assert_eq!(
            load_profile(&crate::profile::ProfileName::from(name))
                .expect("load_profile")
                .fallback_threshold,
            None,
            "fallback_threshold = {raw} must not survive the load boundary"
        );
        // The rewrite that load just performed has to still be parseable.
        load_profile(&crate::profile::ProfileName::from(name))
            .expect("re-load after the fallback_threshold rewrite");

        std::fs::write(&config_path, format!("bell_threshold = {raw}\n"))
            .expect("write config.toml");
        assert_eq!(
            load_profile(&crate::profile::ProfileName::from(name))
                .expect("load_profile")
                .bell_threshold,
            None,
            "bell_threshold = {raw} must not survive the load boundary"
        );
        load_profile(&crate::profile::ProfileName::from(name))
            .expect("re-load after the bell_threshold rewrite");
    }
}

/// A load's canonical rewrite writes only while the file still holds what the
/// load read: a peer's write landed between that read and the rewrite's flock
/// is kept. The profile's NaN ceiling renders differently from the file the
/// load read, so the render reads as non-canonical.
#[test]
fn a_load_rewrite_keeps_a_peer_write_landed_before_its_hold() {
    let _home = crate::testutil::HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p");
    save_profile(&Profile::new("p".to_string(), None, None)).expect("save_profile");
    let config_path = profile_subpath(&name, "config.toml").expect("config path");
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.max_auto_spend = Some(f64::NAN);

    let read = std::fs::read_to_string(&config_path).expect("the load's read");
    maybe_rewrite_config_toml(&config_path, &read, &profile);
    let rewritten = std::fs::read_to_string(&config_path).expect("after the rewrite");
    assert_ne!(
        rewritten, read,
        "control: an unchanged file takes the rewrite"
    );

    std::fs::write(&config_path, "max_auto_spend = 7.0\n").expect("peer write");
    maybe_rewrite_config_toml(&config_path, &read, &profile);
    assert_eq!(
        std::fs::read_to_string(&config_path).expect("after the skipped rewrite"),
        "max_auto_spend = 7.0\n",
        "the peer's write survives the rewrite rendered from the earlier read"
    );
}

/// The load boundary drops a base_url ONLY when a stored OAuth pair could leak
/// to it (pair present + no usable key AND no env token — an
/// `ANTHROPIC_AUTH_TOKEN` / `ANTHROPIC_API_KEY` env entry authenticates the
/// spawned `claude`, so the bearer never reaches the endpoint; the same env
/// reading `has_inference_auth` applies on the preserve side). A pure api
/// account with a cleared key keeps its base_url shell so
/// `clear_profile_api_key` stays re-loginable — the same normalize-at-load
/// discipline as `max_auto_spend`, scoped to the leak.
#[test]
fn base_url_dropped_only_when_a_stored_pair_could_leak() {
    let _home = HomeSandbox::new();
    let name = "endpoint-key-gate";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");
    let config_path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
        .expect("config path");
    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let endpoint = "https://api.z.ai/anthropic";

    // No stored pair + no key: nothing to leak, so the base_url shell is kept —
    // a cleared api account (`clear_profile_api_key`) must stay re-loginable.
    std::fs::write(&config_path, format!("base_url = \"{endpoint}\"\n")).expect("write config");
    let pure = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert_eq!(
        pure.base_url.as_deref(),
        Some(endpoint),
        "no pair means no leak, so the base_url shell is kept"
    );

    // Seed an OAuth pair (a hybrid). With no key the pair would reach the
    // endpoint, so base_url (and its provider) is dropped; CC routes to Anthropic.
    std::fs::write(
        &cred_path,
        serde_json::to_string(&oauth_credentials()).expect("ser creds"),
    )
    .expect("write credentials.json");
    let hybrid = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert_eq!(
        hybrid.base_url, None,
        "a stored pair with no key must not route to the endpoint"
    );
    assert!(
        hybrid.provider.is_none(),
        "a dropped endpoint has no provider"
    );

    // A whitespace-only key is still no usable key → still dropped.
    std::fs::write(
        &config_path,
        format!("base_url = \"{endpoint}\"\napi_key = \"   \"\n"),
    )
    .expect("write config");
    assert_eq!(
        load_profile(&crate::profile::ProfileName::from(name))
            .expect("load_profile")
            .base_url,
        None
    );

    // A real key on the same hybrid keeps the endpoint and its provider.
    std::fs::write(
        &config_path,
        format!("base_url = \"{endpoint}\"\napi_key = \"sk-real\"\n"),
    )
    .expect("write config");
    let keyed = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert_eq!(keyed.base_url.as_deref(), Some(endpoint));
    assert!(
        keyed.provider.is_some(),
        "a keyed z.ai endpoint keeps its provider"
    );

    // An env token is the third credential shape the pair cannot leak through:
    // the settings writer applies `profile.env` last, so the spawned claude
    // authenticates with the token and the bearer never reaches the endpoint.
    // The preserve arm counts this shape (`has_inference_auth`), so the load
    // boundary must keep it too, or a preserved endpoint dies at the next load.
    std::fs::write(
        &config_path,
        format!("base_url = \"{endpoint}\"\n\n[env]\nANTHROPIC_AUTH_TOKEN = \"env-bearer\"\n"),
    )
    .expect("write config");
    let env_token = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert_eq!(
        env_token.base_url.as_deref(),
        Some(endpoint),
        "an env token authenticates the endpoint, so the pair cannot leak"
    );

    // The `ANTHROPIC_API_KEY` env spelling counts the same way.
    std::fs::write(
        &config_path,
        format!("base_url = \"{endpoint}\"\n\n[env]\nANTHROPIC_API_KEY = \"env-key\"\n"),
    )
    .expect("write config");
    let env_key = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert_eq!(env_key.base_url.as_deref(), Some(endpoint));

    // A whitespace-only env token is no token, the same trim test the
    // preserve side applies — the pair would still reach the endpoint.
    std::fs::write(
        &config_path,
        format!("base_url = \"{endpoint}\"\n\n[env]\nANTHROPIC_AUTH_TOKEN = \"   \"\n"),
    )
    .expect("write config");
    assert_eq!(
        load_profile(&crate::profile::ProfileName::from(name))
            .expect("load_profile")
            .base_url,
        None,
        "a blank env token is no credential, so the pair would still leak"
    );
}

/// `stored_usage_cache_is_third_party` answers the question
/// `load_profile(&crate::profile::ProfileName::from(…)).usage_cache_is_third_party()` answers, without recovering a
/// staged rotation — that recovery takes the state flock and rewrites
/// `credentials.json`, which a caller under a leaf lock (the MCP digest's 5 Hz
/// sample) can never do.
///
/// Two readers of one rule, so they are pinned to agree across every state the
/// rule branches on: both disjuncts (a recognised provider, and a generic
/// endpoint with a key) and both answers, or a reader stuck on either constant
/// passes. The ONE state where they legitimately disagree is pinned separately
/// below, in its direction, rather than left out of a docstring claiming
/// agreement everywhere.
#[test]
fn the_lock_free_third_party_read_agrees_with_a_full_load() {
    let _home = HomeSandbox::new();
    let name = "endpoint-agreement";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");
    let config_path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
        .expect("config path");
    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let known = "https://api.z.ai/anthropic";
    // No typed integration claims this one, so it exercises the second disjunct
    // (`base_url` + `api_key`) that `provider.is_some()` alone never reaches.
    let generic = "http://127.0.0.1:4000";
    let creds = serde_json::to_string(&oauth_credentials()).expect("ser creds");

    let mut seen = Vec::new();
    for (label, config, pair) in [
        ("no endpoint at all", String::new(), false),
        (
            "recognised endpoint, no pair, no key",
            format!("base_url = \"{known}\"\n"),
            false,
        ),
        (
            "recognised endpoint + pair, no usable key",
            format!("base_url = \"{known}\"\napi_key = \"   \"\n"),
            true,
        ),
        (
            "recognised endpoint + pair + real key",
            format!("base_url = \"{known}\"\napi_key = \"sk-real\"\n"),
            true,
        ),
        (
            "generic endpoint + key",
            format!("base_url = \"{generic}\"\napi_key = \"sk-real\"\n"),
            false,
        ),
        (
            "generic endpoint, no key",
            format!("base_url = \"{generic}\"\n"),
            false,
        ),
    ] {
        std::fs::write(&config_path, &config).expect("write config");
        if pair {
            std::fs::write(&cred_path, &creds).expect("write credentials.json");
        } else {
            let _ = std::fs::remove_file(&cred_path);
        }
        let full = load_profile(&crate::profile::ProfileName::from(name))
            .expect("load_profile")
            .usage_cache_is_third_party();
        assert_eq!(
            stored_usage_cache_is_third_party(&crate::profile::ProfileName::from(name)),
            full,
            "the lock-free read disagrees with the load boundary on: {label}",
        );
        seen.push(full);
    }
    assert!(
        seen.contains(&true) && seen.contains(&false),
        "the fixture must exercise both answers, or a constant reader passes: {seen:?}",
    );
    assert!(
        seen[4],
        "a generic api-key endpoint's usage lives in the third-party cache too, \
         which is the half `provider.is_some()` answers wrong: {seen:?}",
    );
}

/// The ruled preserve shape must keep reading the figures the chain feeds:
/// an env-token account's inference spends on the token, and the pair serves
/// usage polling — so the load boundary classifies it OAuth-cache even though
/// the endpoint (and its provider) survive. The third-party leg can never
/// fetch it (`third_party_credentialed` is api-key-only), so classifying it
/// third-party would leave every usage surface reading a cache nothing
/// writes, over the chain-fed figures the ruling assigns it.
#[test]
fn an_env_token_profile_with_a_stored_pair_reads_usage_from_the_chain_cache() {
    let _home = HomeSandbox::new();
    let name = "env-token-usage";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");
    let config_path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
        .expect("config path");
    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let endpoint = "https://api.z.ai/anthropic";
    std::fs::write(
        &config_path,
        format!("base_url = \"{endpoint}\"\n\n[env]\nANTHROPIC_AUTH_TOKEN = \"env-bearer\"\n"),
    )
    .expect("write config");
    std::fs::write(
        &cred_path,
        serde_json::to_string(&oauth_credentials()).expect("ser creds"),
    )
    .expect("write credentials.json");

    let loaded = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert_eq!(
        loaded.base_url.as_deref(),
        Some(endpoint),
        "fixture: the endpoint survives (the env token authenticates it)"
    );
    assert!(
        loaded.provider.is_some(),
        "fixture: the recognised provider derives from the surviving endpoint"
    );
    assert!(
        !loaded.usage_cache_is_third_party(),
        "the chain feeds usage polling for an env-token account, so the \
         figures live in the OAuth cache"
    );
    assert!(
        !stored_usage_cache_is_third_party(&crate::profile::ProfileName::from(name)),
        "the lock-free reader answers the same"
    );

    // The pairless env-token shape stays third-party: with no chain there are
    // no chain figures, so the third-party reading — and its keyless hint — is
    // what remains.
    let _ = std::fs::remove_file(&cred_path);
    let pairless = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert!(
        pairless.usage_cache_is_third_party(),
        "no chain means no chain figures, so the third-party reading (and its \
         keyless hint) is the honest answer"
    );
}

/// The one state the two readers do NOT agree on, pinned in its direction so it
/// stays a known cost rather than a surprise: a pair staged as
/// `credentials.json.pending` and never committed. The lock-free read stats the
/// COMMITTED file only, so it sees no credentials, keeps the `base_url` that a
/// full load would drop (the pair would otherwise reach the endpoint), and
/// answers `true` where `load_profile` answers `false`. Both spellings are
/// pinned in the same direction: with an env token the endpoint survives BOTH
/// reads (the pair never reaches it) and the disagreement is the
/// classification alone — the adopting load reads the chain cache, the stored
/// read still answers third-party.
///
/// Only the MCP digest's sample can observe it — every other caller runs
/// `load_config` first, and `recover_pending_credentials` consumes the sidecar —
/// and the cost is one digest call watching the wrong cache, so no refresh is
/// reported for it.
#[test]
fn a_staged_pair_is_the_one_state_the_lock_free_read_reads_differently() {
    let _home = HomeSandbox::new();
    let name = "endpoint-staged";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");
    let config_path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
        .expect("config path");
    let endpoint = "https://api.z.ai/anthropic";
    std::fs::write(&config_path, format!("base_url = \"{endpoint}\"\n")).expect("write config");
    // Staged but never committed: no `credentials.json` on disk.
    let pending = profile_subpath(
        &crate::profile::ProfileName::from(name),
        "credentials.json.pending",
    )
    .expect("pending path");
    std::fs::write(
        &pending,
        serde_json::to_string(&oauth_credentials()).expect("ser creds"),
    )
    .expect("write pending sidecar");

    // The lock-free read FIRST: `load_profile` consumes the sidecar, and after
    // that there is nothing left to disagree about.
    assert!(
        stored_usage_cache_is_third_party(&crate::profile::ProfileName::from(name)),
        "the committed file is empty, so this read keeps the endpoint",
    );
    assert!(
        !load_profile(&crate::profile::ProfileName::from(name))
            .expect("load_profile")
            .usage_cache_is_third_party(),
        "the full load adopts the staged pair and drops the endpoint with it",
    );

    // The env-token spelling of the same state, in the same direction. Its own
    // name: the first leg's adopt commits `credentials.json`, which would read
    // as "has credentials" and there would be nothing to disagree about.
    let env_name = "endpoint-staged-env";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(env_name),
    ))
    .expect("save env profile");
    let env_config = profile_subpath(&crate::profile::ProfileName::from(env_name), "config.toml")
        .expect("env config path");
    let env_pending = profile_subpath(
        &crate::profile::ProfileName::from(env_name),
        "credentials.json.pending",
    )
    .expect("env pending path");
    std::fs::write(
        &env_config,
        format!("base_url = \"{endpoint}\"\n\n[env]\nANTHROPIC_AUTH_TOKEN = \"env-bearer\"\n"),
    )
    .expect("write env config");
    std::fs::write(
        &env_pending,
        serde_json::to_string(&oauth_credentials()).expect("ser creds"),
    )
    .expect("write env pending sidecar");

    assert!(
        stored_usage_cache_is_third_party(&crate::profile::ProfileName::from(env_name)),
        "the committed file is empty, so this read answers third-party",
    );
    let env_loaded =
        load_profile(&crate::profile::ProfileName::from(env_name)).expect("load_profile");
    assert_eq!(
        env_loaded.base_url.as_deref(),
        Some(endpoint),
        "the env token keeps the endpoint on both readers — only the \
         classification disagrees"
    );
    assert!(
        !env_loaded.usage_cache_is_third_party(),
        "the adopting load reads the chain cache, the same answer the ruled \
         shape gets with a committed pair"
    );
}

// ── crash-durable rotation: the pending sidecar's adopt/discard decision ─────
//
// `stage_rotated_credentials` writes a rotated pair to `credentials.json.pending`
// BEFORE `save_profile`, so a crash between the OAuth response and the commit
// can't lose a single-use refresh token. That guarantee reduces to ONE mtime
// compare in
// `recover_pending_credentials`, and until now only the sidecar's file *mode* was
// tested — never the decision. Both ways of getting it wrong are silent and
// unrecoverable: adopt too eagerly and a clean commit is overwritten by the pair
// it already superseded (a spent token reinstalled, next refresh 400s), discard
// too eagerly and a genuinely orphaned rotation is dropped (that pair is gone
// and the account needs a manual re-login). Each arm below is one of those.

fn pair(access: &str, refresh: &str) -> ClaudeCredentials {
    ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: access.to_string(),
            refresh_token: Some(refresh.to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    }
}

fn refresh_token_of(creds: &Option<ClaudeCredentials>) -> Option<&str> {
    creds
        .as_ref()?
        .claude_ai_oauth
        .as_ref()?
        .refresh_token
        .as_deref()
}

fn seed_committed(name: &str, creds: &ClaudeCredentials) {
    let mut profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from(name));
    profile.credentials = Some(creds.clone());
    save_profile(&profile).expect("save_profile");
}

/// Sidecar NEWER than `credentials.json`: the rotation was staged but the commit
/// never landed, so the staged pair is the only live one — adopt it, write it
/// through to `credentials.json`, and consume the sidecar.
#[test]
fn pending_sidecar_newer_than_the_commit_is_adopted_and_written_through() {
    let _home = HomeSandbox::new();
    let name = "pending-adopt-newer";
    let committed = pair("old-access", "old-refresh");
    seed_committed(name, &committed);

    let staged = pair("new-access", "new-refresh");
    stage_rotated_credentials(&crate::profile::ProfileName::from(name), &staged)
        .expect("stage_rotated_credentials");

    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let pending_path = profile_subpath(
        &crate::profile::ProfileName::from(name),
        "credentials.json.pending",
    )
    .expect("pending path");
    let now = std::time::SystemTime::now();
    crate::testutil::set_mtime(&cred_path, now - std::time::Duration::from_secs(60));
    crate::testutil::set_mtime(&pending_path, now);

    let got = recover_pending_credentials(
        &crate::profile::ProfileName::from(name),
        Some(committed.clone()),
        true,
    );
    assert_eq!(
        refresh_token_of(&got),
        Some("new-refresh"),
        "a rotation staged after the last commit is the live pair and must be adopted",
    );

    // Written through, so the next load sees it even without the sidecar.
    let on_disk: ClaudeCredentials = read_json_file(&cred_path).expect("re-read credentials.json");
    assert_eq!(
        on_disk
            .claude_ai_oauth
            .and_then(|o| o.refresh_token)
            .as_deref(),
        Some("new-refresh"),
        "the adopted pair must be committed to credentials.json, not just returned",
    );
    assert!(
        !pending_path.exists(),
        "the sidecar must be consumed so the next load can't adopt it a second time",
    );
}

/// Sidecar OLDER than `credentials.json`: the commit landed cleanly and the
/// sidecar is its already-superseded predecessor. Adopting it would reinstall a
/// spent refresh token, so it must be discarded — and still cleaned up.
#[test]
fn pending_sidecar_older_than_the_commit_is_discarded_not_reinstalled() {
    let _home = HomeSandbox::new();
    let name = "pending-discard-older";
    let committed = pair("live-access", "live-refresh");
    seed_committed(name, &committed);

    let superseded = pair("spent-access", "spent-refresh");
    stage_rotated_credentials(&crate::profile::ProfileName::from(name), &superseded)
        .expect("stage_rotated_credentials");

    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let pending_path = profile_subpath(
        &crate::profile::ProfileName::from(name),
        "credentials.json.pending",
    )
    .expect("pending path");
    let now = std::time::SystemTime::now();
    crate::testutil::set_mtime(&pending_path, now - std::time::Duration::from_secs(60));
    crate::testutil::set_mtime(&cred_path, now);

    let got = recover_pending_credentials(
        &crate::profile::ProfileName::from(name),
        Some(committed.clone()),
        true,
    );
    assert_eq!(
        refresh_token_of(&got),
        Some("live-refresh"),
        "a commit newer than the sidecar already won; reinstalling the sidecar would \
         resurrect a spent refresh token",
    );

    let on_disk: ClaudeCredentials = read_json_file(&cred_path).expect("re-read credentials.json");
    assert_eq!(
        on_disk
            .claude_ai_oauth
            .and_then(|o| o.refresh_token)
            .as_deref(),
        Some("live-refresh"),
        "a discarded sidecar must not touch credentials.json",
    );
    assert!(
        !pending_path.exists(),
        "even a discarded sidecar is cleaned up, or it is re-evaluated on every load",
    );
}

/// The boundary is `>=`, not `>`: equal mtimes adopt. Staging and committing
/// within one filesystem timestamp tick is the common case on a coarse-grained
/// mtime, and treating that as "the commit won" would drop a rotation that may
/// never have landed.
#[test]
fn pending_sidecar_with_an_equal_mtime_is_adopted() {
    let _home = HomeSandbox::new();
    let name = "pending-adopt-equal";
    let committed = pair("old-access", "old-refresh");
    seed_committed(name, &committed);

    let staged = pair("tie-access", "tie-refresh");
    stage_rotated_credentials(&crate::profile::ProfileName::from(name), &staged)
        .expect("stage_rotated_credentials");

    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let pending_path = profile_subpath(
        &crate::profile::ProfileName::from(name),
        "credentials.json.pending",
    )
    .expect("pending path");
    let same = std::time::SystemTime::now();
    crate::testutil::set_mtime(&cred_path, same);
    crate::testutil::set_mtime(&pending_path, same);

    assert_eq!(
        refresh_token_of(&recover_pending_credentials(
            &crate::profile::ProfileName::from(name),
            Some(committed),
            true,
        )),
        Some("tie-refresh"),
        "an equal mtime must adopt: the compare is `pending >= committed`",
    );
}

/// No `credentials.json` at all (the crash landed between staging and the first
/// commit): there is nothing to compare against and the sidecar is the only pair
/// in existence — adopt unconditionally rather than treating the missing file as
/// a reason to discard.
#[test]
fn pending_sidecar_is_adopted_when_no_commit_exists_at_all() {
    let _home = HomeSandbox::new();
    let name = "pending-adopt-absent";
    // Seed the profile dir without credentials so only the sidecar exists.
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");

    let staged = pair("only-access", "only-refresh");
    stage_rotated_credentials(&crate::profile::ProfileName::from(name), &staged)
        .expect("stage_rotated_credentials");
    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    assert!(
        !cred_path.exists(),
        "precondition: no committed credentials"
    );

    assert_eq!(
        refresh_token_of(&recover_pending_credentials(
            &crate::profile::ProfileName::from(name),
            None,
            true,
        )),
        Some("only-refresh"),
        "with no commit to compare against, the staged pair is the only live one",
    );
}

/// A stale legacy `.pending` (older than the committed store) is one the RESOLVE
/// half discards: `read_profile` answers with the committed store and neither
/// adopts nor removes the sidecar — a read-only question must not mutate a
/// credential store. `load_profile` keeps its land behaviour for the same shape
/// (pinned by `pending_sidecar_older_than_the_commit_is_discarded_not_reinstalled`).
#[test]
fn read_profile_neither_adopts_nor_removes_a_stale_pending_sidecar() {
    let _home = HomeSandbox::new();
    let name = "pending-read-stale";
    let committed = pair("live-access", "live-refresh");
    seed_committed(name, &committed);

    let superseded = pair("spent-access", "spent-refresh");
    stage_rotated_credentials(&crate::profile::ProfileName::from(name), &superseded)
        .expect("stage_rotated_credentials");

    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let pending_path = profile_subpath(
        &crate::profile::ProfileName::from(name),
        "credentials.json.pending",
    )
    .expect("pending path");
    let now = std::time::SystemTime::now();
    crate::testutil::set_mtime(&pending_path, now - std::time::Duration::from_secs(60));
    crate::testutil::set_mtime(&cred_path, now);

    let got = read_profile(&crate::profile::ProfileName::from(name)).expect("read_profile");
    assert_eq!(
        refresh_token_of(&got.credentials),
        Some("live-refresh"),
        "a stale sidecar resolves as the committed store, never the superseded pair"
    );
    assert!(
        pending_path.exists(),
        "the read must not remove a stale sidecar; only the load's land leg does"
    );
}

/// The adopt rule compares WRITE times, and a per-session swap moves a store's
/// mtime with no bytes behind it so Claude Code re-reads it. Reading that stamp
/// as a commit discards a sidecar staged before it — a refresh pair that may be
/// the only live one, gone on the next load with nothing left to recover it.
#[test]
fn a_bare_store_stamp_does_not_discard_a_sidecar_staged_before_it() {
    let _home = HomeSandbox::new();
    let name = "pending-stamped-store";
    // The receipt below is a cache write, gated on the on-disk record.
    crate::testutil::register_names(&[name]);
    let committed = pair("old-access", "old-refresh");
    seed_committed(name, &committed);

    let staged = pair("orphan-access", "orphan-refresh");
    stage_rotated_credentials(&crate::profile::ProfileName::from(name), &staged)
        .expect("stage_rotated_credentials");

    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let pending_path = profile_subpath(
        &crate::profile::ProfileName::from(name),
        "credentials.json.pending",
    )
    .expect("pending path");
    let now = std::time::SystemTime::now();
    let last_write = now - std::time::Duration::from_secs(120);
    crate::testutil::set_mtime(&cred_path, last_write);
    crate::testutil::set_mtime(&pending_path, now - std::time::Duration::from_secs(60));

    // What a swap onto this member leaves: the store's mtime moved to `now`, no
    // byte of it written, and the receipt that says so.
    crate::profile_cache::write_touch_receipt(
        &crate::profile::ProfileName::from(name),
        &cred_path,
        now,
        Some(last_write),
    );
    crate::testutil::set_mtime(&cred_path, now);

    assert_eq!(
        refresh_token_of(&recover_pending_credentials(
            &crate::profile::ProfileName::from(name),
            Some(committed),
            true,
        )),
        Some("orphan-refresh"),
        "the stamp moved no bytes, so the staged pair is still the newest write",
    );
}

/// The other direction of the same rule: a real commit landing after the stamp
/// moves the store's mtime off the receipt, which retires it. The sidecar is a
/// superseded predecessor again and reinstalling it would resurrect a spent
/// refresh token.
#[test]
fn a_commit_landing_after_a_stamp_still_discards_the_sidecar() {
    let _home = HomeSandbox::new();
    let name = "pending-stamped-then-committed";
    let superseded = pair("spent-access", "spent-refresh");
    seed_committed(name, &superseded);
    stage_rotated_credentials(&crate::profile::ProfileName::from(name), &superseded)
        .expect("stage_rotated_credentials");

    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let pending_path = profile_subpath(
        &crate::profile::ProfileName::from(name),
        "credentials.json.pending",
    )
    .expect("pending path");
    let now = std::time::SystemTime::now();
    let stamped = now - std::time::Duration::from_secs(30);
    crate::testutil::set_mtime(&pending_path, now - std::time::Duration::from_secs(60));
    crate::profile_cache::write_touch_receipt(
        &crate::profile::ProfileName::from(name),
        &cred_path,
        stamped,
        Some(now - std::time::Duration::from_secs(120)),
    );
    crate::testutil::set_mtime(&cred_path, stamped);

    // A rotation commits after the swap: real bytes, and an mtime the receipt
    // no longer describes.
    let live = pair("live-access", "live-refresh");
    seed_committed(name, &live);
    crate::testutil::set_mtime(&cred_path, now);

    assert_eq!(
        refresh_token_of(&recover_pending_credentials(
            &crate::profile::ProfileName::from(name),
            Some(live),
            true,
        )),
        Some("live-refresh"),
        "a commit newer than the sidecar still wins; the stamp's receipt is spent",
    );
}

/// A receipt names the store it stamped. A profile can hold both a
/// `credentials.json` and a `session-token.json`, a swap stamps exactly one of
/// them, and a coarse-granularity mtime ticks the two together — so resolving one
/// store through the other's receipt would report a write time that never was.
#[test]
fn a_touch_receipt_only_resolves_the_store_it_names() {
    let _home = HomeSandbox::new();
    let name = "receipt-scope";
    crate::testutil::register_names(&[name]);
    seed_committed(name, &pair("access", "refresh"));
    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let sidecar = profile_subpath(
        &crate::profile::ProfileName::from(name),
        "session-token.json",
    )
    .expect("sidecar path");
    std::fs::write(&sidecar, b"{}\n").expect("write sidecar");

    let now = std::time::SystemTime::now();
    let displaced = now - std::time::Duration::from_secs(300);
    crate::testutil::set_mtime(&cred_path, now);
    crate::testutil::set_mtime(&sidecar, now);
    crate::profile_cache::write_touch_receipt(
        &crate::profile::ProfileName::from(name),
        &sidecar,
        now,
        Some(displaced),
    );

    assert_eq!(
        crate::profile_cache::effective_write_time(&sidecar),
        Some(displaced),
        "the stamped store resolves to the write its stamp displaced",
    );
    assert_eq!(
        crate::profile_cache::effective_write_time(&cred_path),
        Some(now),
        "a store the receipt does not name keeps its own mtime, tie or not",
    );
}

/// One MCP login sync pass rewrites both of a profile's stores, so the receipt
/// file holds one receipt per store: stamping one never replaces the other's.
/// A file an older clauth wrote, holding one receipt, still resolves its store.
#[test]
fn a_touch_receipt_for_one_store_keeps_the_other_stores_receipt() {
    let _home = HomeSandbox::new();
    let name = "receipt-pair";
    let profile = crate::profile::ProfileName::from(name);
    crate::testutil::register_names(&[name]);
    seed_committed(name, &pair("access", "refresh"));
    let cred_path = profile_subpath(&profile, "credentials.json").expect("cred path");
    let sidecar = profile_subpath(&profile, "session-token.json").expect("sidecar path");
    std::fs::write(&sidecar, b"{}\n").expect("write sidecar");

    let now = std::time::SystemTime::now();
    let cred_written = now - std::time::Duration::from_secs(300);
    let sidecar_written = now - std::time::Duration::from_secs(200);
    crate::testutil::set_mtime(&cred_path, now);
    crate::testutil::set_mtime(&sidecar, now);
    crate::profile_cache::write_touch_receipt(&profile, &cred_path, now, Some(cred_written));
    crate::profile_cache::write_touch_receipt(&profile, &sidecar, now, Some(sidecar_written));

    assert_eq!(
        crate::profile_cache::effective_write_time(&cred_path),
        Some(cred_written),
        "the first store's receipt survives the second store's stamp",
    );
    assert_eq!(
        crate::profile_cache::effective_write_time(&sidecar),
        Some(sidecar_written),
    );

    let receipt_file =
        profile_subpath(&profile, crate::profile_cache::TOUCH_RECEIPT_FILE).expect("receipt path");
    std::fs::write(
        &receipt_file,
        serde_json::json!({ "store": "credentials.json", "stamped": now, "prev": cred_written })
            .to_string(),
    )
    .expect("an older clauth's receipt");
    assert_eq!(
        crate::profile_cache::effective_write_time(&cred_path),
        Some(cred_written),
        "a single receipt an older clauth wrote still resolves its store",
    );
}

/// `scopes_joined` feeds the refresh `scope` field (Claude Code echoes its
/// credential's granted scopes on refresh). Order must survive and an empty set
/// must read as `None` so the refresh path falls back instead of sending `""`.
#[test]
fn scopes_joined_space_joins_preserving_order_and_maps_empty_to_none() {
    let creds = |scopes: Option<Vec<String>>| ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: "at".to_string(),
            refresh_token: Some("rt".to_string()),
            expires_at: None,
            scopes,
            subscription_type: None,
            ..crate::profile::OAuthToken::default_extra()
        }),
    };
    assert_eq!(
        creds(Some(vec!["user:profile".into(), "user:inference".into()])).scopes_joined(),
        Some("user:profile user:inference".to_string())
    );
    assert_eq!(creds(Some(Vec::new())).scopes_joined(), None);
    assert_eq!(creds(None).scopes_joined(), None);
    assert_eq!(
        ClaudeCredentials {
            claude_ai_oauth: None
        }
        .scopes_joined(),
        None
    );
}

/// credentials.json, its `.pending` rotation sidecar, and the per-profile dir
/// must carry tightened permissions: 0o600 files, 0o700 dir.
#[cfg(unix)]
#[test]
fn credential_and_cache_files_have_restricted_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let name = "perm-test-credentials";
    let creds = oauth_credentials();

    let profile = Profile {
        model_picker: None,
        name: name.into(),
        base_url: None,
        api_key: None,
        auto_start: false,
        usage_probe: false,
        usage_probe_interval_ms: crate::profile::DEFAULT_USAGE_PROBE_INTERVAL_MS,
        env: std::collections::BTreeMap::new(),
        models: Default::default(),
        effort: None,
        model_effort: Default::default(),
        fallback_threshold: None,
        weekly_threshold: None,
        last_resort: false,
        preferred: false,
        preferred_days: Vec::new(),
        plan_ends: None,
        plan_renews: None,
        rolling_token: false,
        max_auto_spend: None,
        check_weekly: true,
        check_scoped: true,
        check_credit_cap: true,
        bell_threshold: None,
        disabled: false,
        console: None,
        credentials: Some(creds.clone()),
        has_long_lived_sidecar: false,
        unreadable_credentials_store: None,
        setup_token_digest: None,
        provider: None,
        typed_endpoint: Default::default(),
        proxy: None,
        has_unreadable_proxy_record: false,
    };
    // Goes through ConfigHandle-equivalent path: save_profile takes the state
    // flock (rank-ordered) and writes credentials.json before config.toml.
    save_profile(&profile).expect("save_profile");

    let dir_mode = std::fs::metadata(
        profile_dir(&crate::profile::ProfileName::from(name)).expect("profile_dir"),
    )
    .expect("dir metadata")
    .permissions()
    .mode();
    assert_eq!(
        dir_mode & 0o777,
        0o700,
        "profile dir mode should be 0o700, got {:#o}",
        dir_mode & 0o777,
    );

    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let cred_mode = std::fs::metadata(&cred_path)
        .expect("credentials.json metadata")
        .permissions()
        .mode();
    assert_eq!(
        cred_mode & 0o777,
        0o600,
        "credentials.json mode should be 0o600, got {:#o}",
        cred_mode & 0o777,
    );

    // Stage the rotation sidecar and assert its mode too.
    stage_rotated_credentials(&crate::profile::ProfileName::from(name), &creds)
        .expect("stage_rotated_credentials");
    let pending_path = profile_subpath(
        &crate::profile::ProfileName::from(name),
        "credentials.json.pending",
    )
    .expect("pending path");
    let pending_mode = std::fs::metadata(&pending_path)
        .expect("credentials.json.pending metadata")
        .permissions()
        .mode();
    assert_eq!(
        pending_mode & 0o777,
        0o600,
        "credentials.json.pending mode should be 0o600, got {:#o}",
        pending_mode & 0o777,
    );

    // profiles.toml goes through the same `atomic_write_600` and names every
    // account plus the active one; it was the one state file this test never
    // covered, so a writer swapped back to a plain `fs::write` would land it at
    // the process umask (world-readable on a default 022) with nothing failing.
    save_app_state(&AppState::default()).expect("save_app_state");
    let state_mode = std::fs::metadata(app_state_path().expect("app_state_path"))
        .expect("profiles.toml metadata")
        .permissions()
        .mode();
    assert_eq!(
        state_mode & 0o777,
        0o600,
        "profiles.toml mode should be 0o600, got {:#o}",
        state_mode & 0o777,
    );

    // The swap executor's touch receipt: it holds no secret, but it is a writer
    // under `~/.clauth` and the invariant is the whole tree, so a future writer
    // swapped off the per-profile cache path has to fail here.
    // Registered AFTER the empty `save_app_state` above, which rewrote the
    // record the cache-write gate reads.
    crate::testutil::register_names(&[name]);
    crate::profile_cache::write_touch_receipt(
        &crate::profile::ProfileName::from(name),
        &cred_path,
        std::time::SystemTime::now(),
        None,
    );
    let receipt_mode = std::fs::metadata(
        profile_subpath(
            &crate::profile::ProfileName::from(name),
            crate::profile_cache::TOUCH_RECEIPT_FILE,
        )
        .expect("receipt path"),
    )
    .expect("touch-receipt.json metadata")
    .permissions()
    .mode();
    assert_eq!(
        receipt_mode & 0o777,
        0o600,
        "touch-receipt.json mode should be 0o600, got {:#o}",
        receipt_mode & 0o777,
    );
}

/// Disabling an account is a `config.toml`-only edit: flipping it must persist
/// on reload and never touch the profile directory or stored credentials.
/// `disabled = false` (the default) leaves stock behaviour bit-identical, so
/// this pins both halves of the exclusion feature's storage contract.
#[test]
fn disabling_persists_and_leaves_credentials_byte_unchanged() {
    let _home = HomeSandbox::new();
    let name = "disable-round-trip";
    let mut profile = Profile::new(name.to_string(), None, None);
    profile.credentials = Some(oauth_credentials());
    save_profile(&profile).expect("save_profile (enabled)");
    assert!(
        !load_profile(&crate::profile::ProfileName::from(name))
            .expect("load_profile")
            .is_disabled()
    );

    let cred_path =
        profile_credentials_path(&crate::profile::ProfileName::from(name)).expect("cred path");
    let creds_before = std::fs::read(&cred_path).expect("read credentials.json");
    let mut dir_entries_before: Vec<_> = std::fs::read_dir(
        profile_dir(&crate::profile::ProfileName::from(name)).expect("profile_dir"),
    )
    .expect("read_dir")
    .map(|e| e.expect("dir entry").file_name())
    .collect();
    dir_entries_before.sort_unstable();

    profile.disabled = true;
    save_profile(&profile).expect("save_profile (disabled)");

    let creds_after = std::fs::read(&cred_path).expect("re-read credentials.json");
    assert_eq!(
        creds_before, creds_after,
        "disabling an account must never touch its stored credentials"
    );
    let mut dir_entries_after: Vec<_> = std::fs::read_dir(
        profile_dir(&crate::profile::ProfileName::from(name)).expect("profile_dir"),
    )
    .expect("read_dir")
    .map(|e| e.expect("dir entry").file_name())
    .collect();
    dir_entries_after.sort_unstable();
    assert_eq!(
        dir_entries_before, dir_entries_after,
        "disabling an account must never add or remove files in its profile directory"
    );

    let raw = std::fs::read_to_string(
        profile_config_path(&crate::profile::ProfileName::from(name)).expect("config path"),
    )
    .expect("read config.toml");
    assert!(
        raw.contains("disabled = true"),
        "disabled=true must be a real, serialized key in config.toml"
    );

    let reloaded = load_profile(&crate::profile::ProfileName::from(name))
        .expect("load_profile (&crate::profile::ProfileName::from(disabled))");
    assert!(reloaded.is_disabled(), "reload must observe the toggle");
    assert_eq!(
        reloaded.access_token(),
        profile.access_token(),
        "reload must carry the same credentials through unchanged"
    );
    assert_eq!(reloaded.refresh_token(), profile.refresh_token());
}

/// The per-profile cache file write every cache writer ends in must
/// create usage_cache.json at 0o600 and, when it has to create the per-profile
/// dir, that dir at 0o700. Driven on a FRESH profile name so the dir does not
/// pre-exist.
#[cfg(unix)]
#[test]
fn usage_cache_write_creates_restricted_file_and_dir() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let name = "perm-test-usage-cache";
    // The record carries the name, the dir does not — the write under test is
    // the thing that has to create it.
    crate::testutil::register_names(&[name]);

    // Fresh profile: its dir must not exist before the cache write.
    let dir = profile_dir(&crate::profile::ProfileName::from(name)).expect("profile_dir");
    assert!(
        !dir.exists(),
        "precondition: profile dir must not pre-exist for a fresh profile"
    );

    // Drive the cache file write every production writer ends in.
    let info = crate::usage::UsageInfo::default();
    crate::profile_cache::write_profile_cache(
        &crate::profile::ProfileName::from(name),
        crate::profile_cache::USAGE_CACHE_FILE,
        &info,
    );

    let dir_mode = std::fs::metadata(&dir)
        .expect("freshly-created profile dir metadata")
        .permissions()
        .mode();
    assert_eq!(
        dir_mode & 0o777,
        0o700,
        "freshly-created profile dir mode should be 0o700, got {:#o}",
        dir_mode & 0o777,
    );

    let cache_path = profile_subpath(&crate::profile::ProfileName::from(name), "usage_cache.json")
        .expect("cache path");
    let cache_mode = std::fs::metadata(&cache_path)
        .expect("usage_cache.json metadata")
        .permissions()
        .mode();
    assert_eq!(
        cache_mode & 0o777,
        0o600,
        "usage_cache.json mode should be 0o600, got {:#o}",
        cache_mode & 0o777,
    );
}

/// The perms sweep stops at a codex home's threshold: the home NODE keeps the
/// 0700 invariant, while the PATH-alias helper binaries codex plants inside
/// keep their exec bits — a blanket 0600 would break them. The exemption is
/// positional, so a claude profile literally NAMED `codex-home` (the charset
/// allows it) is still a profile dir and still fully retightened.
#[cfg(unix)]
#[test]
fn the_perms_sweep_stops_at_a_codex_homes_threshold() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let clauth = clauth_dir().expect("clauth_dir");

    let codex_home = clauth.join("profiles").join("cx").join("codex-home-4242-0");
    std::fs::create_dir_all(&codex_home).expect("mkdir codex home");
    let helper = codex_home.join("codex-alias");
    std::fs::write(&helper, b"#!/bin/sh\n").expect("write helper");
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    std::fs::set_permissions(&codex_home, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let impostor = clauth.join("profiles").join("codex-home");
    std::fs::create_dir_all(&impostor).expect("mkdir impostor profile");
    std::fs::write(impostor.join("config.toml"), b"").expect("write config");
    std::fs::set_permissions(
        impostor.join("config.toml"),
        std::fs::Permissions::from_mode(0o644),
    )
    .expect("chmod");

    enforce_clauth_perms(&clauth);

    let mode =
        |p: &std::path::Path| std::fs::metadata(p).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(
        mode(&codex_home),
        0o700,
        "the home node itself keeps the invariant"
    );
    assert_eq!(
        mode(&helper),
        0o755,
        "the helper binary inside keeps its exec bits"
    );
    assert_eq!(
        mode(&impostor.join("config.toml")),
        0o600,
        "a profile NAMED codex-home is a profile dir, retightened in full"
    );
}

/// #122: Claude Code writes `chrome/chrome-native-host` 0755 into a runtime
/// tree and points the browser's native-messaging manifest at it, so the
/// browser execs it. The sweep keeps an owner-executable file executable by
/// its owner alone and strips every group and other bit; a file the owner
/// could not execute stays 0600, whatever group or other carried.
#[cfg(unix)]
#[test]
fn the_perms_sweep_keeps_an_executables_owner_exec_bit() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let clauth = clauth_dir().expect("clauth_dir");
    let chrome = clauth
        .join("profiles")
        .join("p")
        .join("runtime-4242-7")
        .join("chrome");
    std::fs::create_dir_all(&chrome).expect("mkdir chrome");
    let chmod = |p: &std::path::Path, mode: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).expect("chmod");
    };
    let wrapper = chrome.join("chrome-native-host");
    std::fs::write(&wrapper, b"#!/bin/sh\nexit 7\n").expect("write wrapper");
    chmod(&wrapper, 0o755);
    let manifest = chrome.join("manifest.json");
    std::fs::write(&manifest, b"{}").expect("write manifest");
    chmod(&manifest, 0o644);
    let other_exec = chrome.join("other-exec");
    std::fs::write(&other_exec, b"#!/bin/sh\n").expect("write other-exec");
    chmod(&other_exec, 0o651);
    let open_exec = chrome.join("open-exec");
    std::fs::write(&open_exec, b"#!/bin/sh\n").expect("write open-exec");
    chmod(&open_exec, 0o777);
    let open_plain = chrome.join("open-plain");
    std::fs::write(&open_plain, b"{}").expect("write open-plain");
    chmod(&open_plain, 0o666);
    let open_dir = chrome.join("open-dir");
    std::fs::create_dir(&open_dir).expect("mkdir open-dir");
    chmod(&open_dir, 0o777);

    enforce_clauth_perms(&clauth);

    let mode =
        |p: &std::path::Path| std::fs::metadata(p).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(mode(&wrapper), 0o700, "the wrapper stays owner-executable");
    assert_eq!(
        mode(&manifest),
        0o600,
        "a plain file is retightened to 0600"
    );
    assert_eq!(
        mode(&other_exec),
        0o600,
        "group and other exec bits never make a file owner-executable"
    );
    assert_eq!(
        mode(&open_exec),
        0o700,
        "an executable loses every group and other bit, write included"
    );
    assert_eq!(
        mode(&open_plain),
        0o600,
        "a plain file loses every group and other bit, write included"
    );
    assert_eq!(mode(&open_dir), 0o700, "a nested open dir is retightened");
    assert_eq!(mode(&chrome), 0o700, "the dir keeps the invariant");

    // The exec the browser performs. A sibling test thread forking while the
    // write fd was open can leave the file text-busy for a moment (ETXTBSY).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let status = loop {
        match std::process::Command::new(&wrapper)
            .stdin(std::process::Stdio::null())
            .status()
        {
            Err(e)
                if e.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            other => break other.expect("exec the wrapper"),
        }
    };
    assert_eq!(status.code(), Some(7), "the swept wrapper still runs");
}

/// The owner-only checker every tree test leans on stays as strict as the rule
/// clauth's own state writers follow: a file is 0600 and a dir 0700, so a
/// state writer that leaves any other mode, an owner exec bit included, is
/// named (the sweep's exec-bit carry-over serves the executables Claude Code
/// writes and the fake-mode tree copy carries in, never a state file).
/// Each of the 512 modes is posed on a file and on an empty dir directly under
/// the root, which pins the per-bit rule there; a 0o755 root, two 0o755
/// non-empty dirs below it and a 0o644 file at the bottom pin that the walk
/// reads the root and descends. A per-bit rule that differs only at another
/// depth is not pinned here.
#[cfg(unix)]
#[test]
fn the_owner_only_checker_names_every_mode_but_0600_files_and_0700_dirs() {
    use crate::testutil::owner_only_violations;
    use std::os::unix::fs::PermissionsExt;

    /// Hands every posed dir back to 0o700 on drop, a panic included, so the
    /// tempdir's own removal can read each one.
    struct RestoreDirs(Vec<std::path::PathBuf>);
    impl Drop for RestoreDirs {
        fn drop(&mut self) {
            for dir in &self.0 {
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
        }
    }

    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("tree");
    let nest = root.join("nest");
    let inner = nest.join("inner");
    std::fs::create_dir_all(&inner).expect("mkdir");
    let chmod = |p: &std::path::Path, mode: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).expect("chmod");
    };
    let line = |mode: u32, path: &std::path::Path, want: u32| {
        format!("{mode:#o} {} (want {want:#o})", path.display())
    };
    let mut want = Vec::new();
    let mut dirs = RestoreDirs(Vec::new());
    for mode in 0..=0o777u32 {
        let file = root.join(format!("f{mode:03o}"));
        std::fs::write(&file, b"").expect("write");
        chmod(&file, mode);
        if mode != 0o600 {
            want.push(line(mode, &file, 0o600));
        }
        let dir = root.join(format!("d{mode:03o}"));
        std::fs::create_dir(&dir).expect("mkdir");
        dirs.0.push(dir.clone());
        chmod(&dir, mode);
        if mode != 0o700 {
            want.push(line(mode, &dir, 0o700));
        }
    }
    let deep = inner.join("deep");
    std::fs::write(&deep, b"").expect("write");
    chmod(&deep, 0o644);
    want.push(line(0o644, &deep, 0o600));
    chmod(&inner, 0o755);
    want.push(line(0o755, &inner, 0o700));
    chmod(&nest, 0o755);
    want.push(line(0o755, &nest, 0o700));
    chmod(&root, 0o755);
    want.push(line(0o755, &root, 0o700));

    let mut got = owner_only_violations(&root);
    drop(dirs);
    got.sort();
    want.sort();
    // Every file mode but 0o600, every dir mode but 0o700, the nested three and
    // the root.
    assert_eq!(want.len(), 511 + 511 + 4);
    let missing: Vec<_> = want.iter().filter(|l| !got.contains(l)).collect();
    assert!(missing.is_empty(), "the checker missed: {missing:?}");
    let extra: Vec<_> = got.iter().filter(|l| !want.contains(l)).collect();
    assert!(
        extra.is_empty(),
        "the checker named a compliant path: {extra:?}"
    );
    assert_eq!(got, want);
}

/// Installs from before the 0o600/0o700 rule carry a umask-moded tree that no
/// writer ever revisits: bytes that never change keep their mode forever. Every
/// entry point loads the config, so that is where the tree gets retightened.
#[cfg(unix)]
#[test]
fn load_config_repairs_a_loose_clauth_tree() {
    use crate::testutil::owner_only_violations;
    use std::os::unix::fs::PermissionsExt;

    let home = HomeSandbox::new();
    let name = "perm-test-repair";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");
    save_app_state(&AppState {
        profiles: vec![name.into()],
        ..Default::default()
    })
    .expect("save_app_state");

    let clauth = clauth_dir().expect("clauth_dir");
    let profile = profile_dir(&crate::profile::ProfileName::from(name)).expect("profile_dir");
    let runtime = profile.join("runtime");
    let sessions = profile.join("sessions");
    std::fs::create_dir_all(&runtime).expect("mkdir runtime");
    std::fs::create_dir_all(&sessions).expect("mkdir sessions");
    std::fs::write(runtime.join("settings.json"), b"{}").expect("write settings");
    std::fs::write(profile.join("usage_history.jsonl"), b"").expect("write history");

    // What an older build left behind: umask modes top to bottom.
    for dir in [&clauth, &clauth.join("profiles"), &profile, &runtime] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).expect("chmod dir");
    }
    for file in [
        profile.join("config.toml"),
        profile.join("usage_history.jsonl"),
        runtime.join("settings.json"),
    ] {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))
            .expect("chmod file");
    }

    // A runtime links into the operator's ~/.claude, and `set_permissions`
    // resolves links — walking one would chmod a file clauth does not own.
    let outside = home.home().join("outside.json");
    std::fs::write(&outside, b"{}").expect("write outside");
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    std::os::unix::fs::symlink(&outside, runtime.join("CLAUDE.md")).expect("symlink");

    load_config().expect("load_config");

    let left = owner_only_violations(&clauth);
    assert!(
        left.is_empty(),
        "load_config must leave the whole ~/.clauth tree owner-only; still loose: {left:#?}"
    );
    let outside_mode = std::fs::metadata(&outside)
        .expect("outside metadata")
        .permissions()
        .mode();
    assert_eq!(
        outside_mode & 0o777,
        0o644,
        "the repair followed a symlink out of the tree and chmodded {:#o} onto a file clauth does not own",
        outside_mode & 0o777,
    );
}

#[test]
fn profile_config_reads_models_table() {
    let toml = "[models]\n\
        default = \"opusplan\"\n\
        haiku = \"claude-haiku-4-5\"\n\
        fable = \"claude-fable-5\"\n";
    let cfg: ProfileConfig = toml::from_str(toml).expect("parse models table");
    assert_eq!(cfg.models.default.as_deref(), Some("opusplan"));
    assert_eq!(cfg.models.haiku.as_deref(), Some("claude-haiku-4-5"));
    assert_eq!(cfg.models.fable.as_deref(), Some("claude-fable-5"));
    assert_eq!(cfg.models.sonnet, None);
}

// Model config must survive a config.toml render→parse round-trip, or
// a load would normalize a hand-set value away or thrash the file on every
// reload.
#[test]
fn model_settings_round_trip_through_config_toml() {
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.models = ModelSettings {
        default: Some("opusplan".to_string()),
        opus: Some("claude-opus-4-8[1m]".to_string()),
        sonnet: None,
        haiku: None,
        fable: Some("claude-fable-5".to_string()),
        subagent: Some("claude-haiku-4-5".to_string()),
        advisor: Some("opus".to_string()),
    };
    let rendered = render_config_toml(&profile);
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert_eq!(parsed.models, profile.models);
    assert!(
        rendered.contains("advisor = \"opus\"\n"),
        "the advisor row is written under [models]: {rendered}"
    );
    assert!(
        rendered.contains(
            "`advisor` is the\n# server-side advisor model (the `advisorModel` setting)."
        ),
        "the generated comment block names the row"
    );
}

/// Per-model effort is its own `[model_effort]` table, outside `[models]`
/// (presets replace `[models]` whole), keyed by a tier or a model id, and
/// survives a render→parse round-trip; an empty map writes only the commented
/// example.
#[test]
fn model_effort_round_trips_as_its_own_table() {
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.models.default = Some("opus".to_string());
    let rendered = render_config_toml(&profile);
    assert!(
        rendered.contains("# [model_effort]\n# sonnet = \"xhigh\"\n"),
        "{rendered}"
    );
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert!(parsed.model_effort.is_empty());

    profile.model_effort = BTreeMap::from([
        ("sonnet".to_string(), "xhigh".to_string()),
        ("claude-opus-4-5-20251101".to_string(), "medium".to_string()),
    ]);
    let rendered = render_config_toml(&profile);
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert_eq!(parsed.model_effort, profile.model_effort);
    assert_eq!(
        parsed.models, profile.models,
        "per-model effort never lands in [models]"
    );
    assert!(
        rendered.contains(
            "[model_effort]\nclaude-opus-4-5-20251101 = \"medium\"\nsonnet = \"xhigh\"\n"
        ),
        "{rendered}"
    );
}

/// The account's effort is its own top-level `effort` key, outside `[models]`
/// (presets re-bind and launch demand read `[models]`), and survives a
/// render→parse round-trip; an unset effort writes no key at all.
#[test]
fn effort_round_trips_as_its_own_account_key() {
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.effort = Some("max".to_string());
    profile.models.default = Some("opus".to_string());
    let rendered = render_config_toml(&profile);
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert_eq!(parsed.effort.as_deref(), Some("max"));
    assert_eq!(
        parsed.models, profile.models,
        "effort never lands in [models]"
    );
    let doc: toml::Table = toml::from_str(&rendered).expect("parse as a table");
    assert_eq!(
        doc.get("effort").and_then(toml::Value::as_str),
        Some("max"),
        "`effort` is a top-level key: {rendered}"
    );
    assert!(
        doc.get("models")
            .and_then(toml::Value::as_table)
            .is_none_or(|m| !m.contains_key("effort")),
        "`effort` is not a [models] row"
    );

    let unset = render_config_toml(&Profile::new("q".to_string(), None, None));
    let doc: toml::Table = toml::from_str(&unset).expect("parse as a table");
    assert!(!doc.contains_key("effort"), "an unset effort writes no key");
}

/// The generated `config.toml` names the effort key and its one carrier in
/// its comment block, so a hand-editor knows which `settings.json` key it
/// feeds.
#[test]
fn the_config_comment_names_the_effort_carrier() {
    let rendered = render_config_toml(&Profile::new("p".to_string(), None, None));
    assert!(
        rendered.contains(concat!(
            "# Reasoning effort for this account. With one model selected, low, medium,\n",
            "# high and xhigh set that model's level unless [model_effort] sets it.\n",
            "# Account-wide effort uses CLAUDE_CODE_EFFORT_LEVEL.\n",
        )),
        "the comment describes model and account-wide effort: {rendered}"
    );
    assert!(
        rendered.contains("# effort = \"high\"\n"),
        "an unset effort renders as a commented example: {rendered}"
    );
}

#[test]
fn model_settings_advisor_row_is_a_settable_field() {
    let mut models = ModelSettings::default();
    assert!(models.is_empty());
    models.set_field("advisor", Some("opus".to_string()));
    assert_eq!(models.field("advisor").map(String::as_str), Some("opus"));
    assert_eq!(models.advisor.as_deref(), Some("opus"));
    assert!(
        !models.is_empty(),
        "a lone advisor row is not an empty block"
    );
    models.set_field("advisor", None);
    assert!(models.field("advisor").is_none());
    assert!(models.is_empty());
}

/// Write `profiles.toml` into the sandboxed home and read it back through the
/// real load boundary — the point of these tests is where normalization
/// happens, so nothing may bypass `load_app_state`.
fn load_state_from_toml(toml: &str) -> AppState {
    std::fs::create_dir_all(clauth_dir().expect("clauth dir")).expect("create clauth dir");
    std::fs::write(app_state_path().expect("state path"), toml).expect("write profiles.toml");
    load_app_state().expect("load state")
}

// A hand-edited out-of-band line must be normalized on LOAD, not on read
// alone: left raw on disk it survives every save and any direct field read
// trusts it. The reset target is the DEFAULT, never the nearest bound —
// honoring a hand-edited 40.0 as 50.0 keeps the weakened gate the edit asked
// for, so fail-safe high instead.
#[test]
fn weekly_switch_threshold_out_of_band_resets_to_default_at_load() {
    let _home = crate::testutil::HomeSandbox::new();
    let low = load_state_from_toml("profiles = []\nweekly_switch_threshold = 40.0\n");
    assert_eq!(
        low.weekly_switch_threshold,
        Some(DEFAULT_WEEKLY_SWITCH_PCT),
        "40.0 resets to the default, never clamps up to MIN"
    );
    let high = load_state_from_toml("profiles = []\nweekly_switch_threshold = 150.0\n");
    assert_eq!(
        high.weekly_switch_threshold,
        Some(DEFAULT_WEEKLY_SWITCH_PCT),
        "150.0 resets to the default, never clamps down to MAX"
    );
}

#[test]
fn weekly_switch_threshold_in_band_survives_load() {
    let _home = crate::testutil::HomeSandbox::new();
    let state = load_state_from_toml("profiles = []\nweekly_switch_threshold = 75.0\n");
    assert_eq!(state.weekly_switch_threshold, Some(75.0));
}

#[test]
fn weekly_switch_threshold_absent_loads_as_default() {
    let _home = crate::testutil::HomeSandbox::new();
    let state = load_state_from_toml("profiles = []\n");
    // Unset stays unset: materializing a value here would start writing the
    // key into every state file that never had it (`skip_serializing_if`).
    assert_eq!(state.weekly_switch_threshold, None);
    assert_eq!(
        state.weekly_switch_threshold_pct(),
        DEFAULT_WEEKLY_SWITCH_PCT
    );
}

// `reload_fingerprint` is the reload trigger for BOTH detectors. These pin the
// three ways it must shift — the profiles.toml mtime (the pre-existing trigger,
// unchanged), a per-account config.toml appearing/vanishing (count), and an
// existing config.toml edited (newest mtime) — plus stability when nothing moved.
#[test]
fn reload_fingerprint_is_stable_with_no_change() {
    let _home = crate::testutil::HomeSandbox::new();
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from("p"),
    ))
    .expect("save_profile");
    save_app_state(&AppState {
        profiles: vec!["p".into()],
        ..Default::default()
    })
    .expect("save_app_state");
    let first = reload_fingerprint();
    let second = reload_fingerprint();
    assert_eq!(
        first, second,
        "no filesystem change must leave the fingerprint identical"
    );
}

#[test]
fn reload_fingerprint_changes_when_profiles_toml_mtime_bumps() {
    let _home = crate::testutil::HomeSandbox::new();
    save_app_state(&AppState {
        profiles: vec![],
        ..Default::default()
    })
    .expect("save_app_state");
    let before = reload_fingerprint();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(10);
    crate::testutil::set_mtime(&app_state_path().expect("state path"), later);
    let after = reload_fingerprint();
    assert_ne!(
        before, after,
        "a profiles.toml mtime bump must change the fingerprint"
    );
}

/// A codex switch or chain edit writes `codex-profiles.toml` and nothing else,
/// so the fingerprint must move on that file appearing and on its mtime alone
/// — otherwise the TUI and daemon would run on stale codex state forever.
#[test]
fn reload_fingerprint_covers_the_codex_state_file() {
    let _home = crate::testutil::HomeSandbox::new();
    let dir = clauth_dir().expect("clauth dir");
    std::fs::create_dir_all(&dir).expect("mkdir .clauth");
    let before = reload_fingerprint();
    let path = dir.join("codex-profiles.toml");
    crate::testutil::write_codex_roster(&[]);
    let appeared = reload_fingerprint();
    assert_ne!(before, appeared, "the file appearing must shift it");
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(10);
    crate::testutil::set_mtime(&path, later);
    assert_ne!(
        appeared,
        reload_fingerprint(),
        "a bare mtime bump must shift it"
    );
}

#[test]
fn reload_fingerprint_bumps_when_a_config_toml_is_added() {
    let _home = crate::testutil::HomeSandbox::new();
    let bare = profiles_root().expect("profiles_root").join("newcomer");
    std::fs::create_dir_all(&bare).expect("mkdir profile");
    let before = reload_fingerprint();
    assert_eq!(
        before
            .config_mtimes
            .iter()
            .find(|(n, _, _, _)| n == "newcomer")
            .map(|(_, m, _, _)| m.is_some()),
        Some(false),
        "the dir exists but has no config.toml yet"
    );
    std::fs::write(bare.join("config.toml"), b"auto_start = true\n").expect("write config");
    let after = reload_fingerprint();
    assert_eq!(
        after
            .config_mtimes
            .iter()
            .find(|(n, _, _, _)| n == "newcomer")
            .map(|(_, m, _, _)| m.is_some()),
        Some(true),
        "adding a config.toml gives the entry an mtime"
    );
    assert_ne!(before, after);
}

#[test]
fn reload_fingerprint_advances_when_a_config_toml_is_edited() {
    let _home = crate::testutil::HomeSandbox::new();
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from("p"),
    ))
    .expect("save_profile");
    let cfg = profile_dir(&crate::profile::ProfileName::from("p"))
        .expect("profile_dir")
        .join("config.toml");
    let before = reload_fingerprint();
    let before_mtime = before
        .config_mtimes
        .iter()
        .find(|(n, _, _, _)| n == "p")
        .and_then(|(_, m, _, _)| *m);
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(30);
    crate::testutil::set_mtime(&cfg, later);
    let after = reload_fingerprint();
    let after_mtime = after
        .config_mtimes
        .iter()
        .find(|(n, _, _, _)| n == "p")
        .and_then(|(_, m, _, _)| *m);
    assert!(
        after_mtime > before_mtime,
        "editing a config.toml must advance its recorded mtime"
    );
    assert_ne!(
        before, after,
        "a config.toml edit must change the fingerprint"
    );
}

#[test]
fn reload_fingerprint_drops_when_a_config_toml_is_removed() {
    let _home = crate::testutil::HomeSandbox::new();
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from("p"),
    ))
    .expect("save_profile");
    let cfg = profile_dir(&crate::profile::ProfileName::from("p"))
        .expect("profile_dir")
        .join("config.toml");
    let before = reload_fingerprint();
    assert!(
        before
            .config_mtimes
            .iter()
            .any(|(n, m, _, _)| n == "p" && m.is_some()),
        "the saved profile has a config.toml"
    );
    std::fs::remove_file(&cfg).expect("remove config");
    let after = reload_fingerprint();
    assert!(
        after
            .config_mtimes
            .iter()
            .any(|(n, m, _, _)| n == "p" && m.is_none()),
        "removing the config.toml drops its recorded mtime to None"
    );
    assert_ne!(before, after);
}

/// Block until a fresh write beside `sidecar` lands a mtime strictly later than
/// `sidecar`'s own, by writing one and reading back what the filesystem stored.
///
/// The two `write_session_token` calls in the tests below are microseconds
/// apart, and a filesystem only stores what its resolution allows: NTFS tied
/// them on a GitHub runner, and any 1 s-granularity mount (HFS+, FAT32, ext3,
/// some NFS) would tie them every run rather than intermittently. Without this
/// the assertions are claims about timestamp resolution, not about the
/// fingerprint.
///
/// Deliberately NOT `testutil::set_mtime`, which is how the sibling tests force
/// a stamp: stamping by hand skips the production write path, so a write that
/// genuinely stopped moving the mtime would still pass. This keeps the real
/// write as the thing under test and only waits for it to be observable. The
/// probe is invisible to `reload_fingerprint`, which stats `config.toml` and
/// `session-token.json` by name and never reads the directory.
fn wait_for_a_distinguishable_mtime(sidecar: &std::path::Path) {
    let after = std::fs::metadata(sidecar)
        .and_then(|m| m.modified())
        .expect("sidecar mtime");
    let probe = sidecar.with_file_name(".mtime-probe");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        std::fs::write(&probe, b"x").expect("probe write");
        let stored = std::fs::metadata(&probe)
            .and_then(|m| m.modified())
            .expect("probe mtime");
        let _ = std::fs::remove_file(&probe);
        if stored > after {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no write got a mtime past {after:?} within 2 s"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

// A `login --setup-token` re-mint writes only `session-token.json` (touches no
// config.toml, no profiles.toml), so the fingerprint must fold that file in or
// the hot reload never sees a new / re-minted long-lived token. What rides is
// when the file was WRITTEN, so every real mint trips it — see the two tests
// below for the timestamp that is not a write, and the write no expiry can see.
#[test]
fn reload_fingerprint_bumps_when_a_session_token_is_added_or_changed() {
    let _home = crate::testutil::HomeSandbox::new();
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from("p"),
    ))
    .expect("save_profile");
    let minted_at: i64 = 1_700_000_000_000;
    let before = reload_fingerprint();

    crate::claude::write_session_token(
        &crate::profile::ProfileName::from("p"),
        &format!("sk-ant-{}", "m".repeat(40)),
        minted_at,
    )
    .expect("mint a session token");
    let after_add = reload_fingerprint();
    assert_ne!(
        before, after_add,
        "adding a session-token.json must trip the fingerprint"
    );

    wait_for_a_distinguishable_mtime(
        &profile_dir(&crate::profile::ProfileName::from("p"))
            .expect("profile_dir")
            .join("session-token.json"),
    );
    crate::claude::write_session_token(
        &crate::profile::ProfileName::from("p"),
        &format!("sk-ant-{}", "r".repeat(40)),
        minted_at + 60 * 60 * 1000,
    )
    .expect("re-mint");
    let after_remint = reload_fingerprint();
    assert_ne!(
        after_add, after_remint,
        "a re-mint is a fresh write of the sidecar and must trip the fingerprint"
    );
}

/// Two writes the sidecar's PARSED contents cannot tell apart, both of which the
/// surfaces reading that file would render differently. A re-mint stamped with
/// the same `expiresAt` (a mint inside the same clock tick, or a hand-edited
/// horizon restored to its old value) changes the bearer and nothing else; an
/// unparseable sidecar appearing is a state the reader reports as "no sidecar"
/// while the operator sees a file. A write time catches both.
#[test]
fn reload_fingerprint_catches_a_sidecar_write_no_expiry_can_see() {
    let _home = crate::testutil::HomeSandbox::new();
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from("p"),
    ))
    .expect("save_profile");
    let sidecar = profile_dir(&crate::profile::ProfileName::from("p"))
        .expect("profile_dir")
        .join("session-token.json");

    let before_any = reload_fingerprint();
    std::fs::write(&sidecar, b"{}\n").expect("write an unparseable sidecar");
    let after_junk = reload_fingerprint();
    assert_ne!(
        before_any, after_junk,
        "a sidecar that parses to nothing is still a file that appeared"
    );

    let minted_at: i64 = 1_700_000_000_000;
    crate::claude::write_session_token(
        &crate::profile::ProfileName::from("p"),
        &format!("sk-ant-{}", "m".repeat(40)),
        minted_at,
    )
    .expect("mint");
    let after_mint = reload_fingerprint();
    wait_for_a_distinguishable_mtime(&sidecar);
    crate::claude::write_session_token(
        &crate::profile::ProfileName::from("p"),
        &format!("sk-ant-{}", "r".repeat(40)),
        minted_at,
    )
    .expect("re-mint at the same stamped horizon");
    assert_ne!(
        after_mint,
        reload_fingerprint(),
        "a new bearer under an unchanged expiry is still a re-mint",
    );
}

/// The swap executor stamps the store it repoints to, and for a token-mode member
/// that store IS `session-token.json` (`claude::install_source_path`). Reading
/// that bump as a re-mint forced a full reload of every profile on the next tick.
/// Only a RECEIPTED stamp is discounted — a timestamp that moved with no receipt
/// is indistinguishable from a write and must still trip the reload.
#[test]
fn reload_fingerprint_ignores_a_bare_session_token_stamp() {
    let _home = crate::testutil::HomeSandbox::new();
    // The receipt below is a cache write, gated on the on-disk record.
    crate::testutil::register_names(&["p"]);
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from("p"),
    ))
    .expect("save_profile");
    crate::claude::write_session_token(
        &crate::profile::ProfileName::from("p"),
        &format!("sk-ant-{}", "m".repeat(40)),
        1_700_000_000_000,
    )
    .expect("mint a session token");
    let sidecar = profile_dir(&crate::profile::ProfileName::from("p"))
        .expect("profile_dir")
        .join("session-token.json");
    // Backdated rather than read off the mint, so the re-mint at the bottom
    // CANNOT land on the same `SystemTime`. Both writes are real and both
    // stamp "now": two of them inside one filesystem timestamp tick left the
    // two fingerprints byte-identical at 100ns precision, and the closing
    // `assert_ne!` then read a retired receipt as a live one — 1 run in 3
    // under the full suite. An hour is a value the clock cannot produce here.
    //
    // NOT the sibling tests' `wait_for_a_distinguishable_mtime`, which is the
    // established answer to this same hazard: it waits for a write to land past
    // the path's CURRENT mtime, and by the re-mint below that is the receipted
    // `stamped` half a minute in the FUTURE, so it would wait out its own 2 s
    // deadline and fail. Backdating still leaves the re-mint a real write and
    // the thing under test — a write that stopped moving the mtime leaves the
    // sidecar on this value, which is the one `before` was taken at, so the
    // closing assertion reds exactly as it should.
    let minted = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    crate::testutil::set_mtime(&sidecar, minted);

    let before = reload_fingerprint();
    // What a swap onto this token-mode member leaves behind.
    let stamped = std::time::SystemTime::now() + std::time::Duration::from_secs(30);
    crate::profile_cache::write_touch_receipt(
        &crate::profile::ProfileName::from("p"),
        &sidecar,
        stamped,
        Some(minted),
    );
    crate::testutil::set_mtime(&sidecar, stamped);

    assert_eq!(
        before,
        reload_fingerprint(),
        "a timestamp that moved with no byte behind it is not a config change",
    );

    // And the receipt covers exactly that one stamp: the next real write retires
    // it, so the reload fires again.
    crate::claude::write_session_token(
        &crate::profile::ProfileName::from("p"),
        &format!("sk-ant-{}", "r".repeat(40)),
        1_700_000_000_000,
    )
    .expect("re-mint");
    assert_ne!(
        before,
        reload_fingerprint(),
        "a write landing on a stamped sidecar retires the receipt",
    );
}

/// Regression: an edit to a config.toml that is NOT the newest one — its mtime
/// stays below another profile's — must still flip the fingerprint. A max-only
/// fingerprint (count + newest mtime) would miss this (max unchanged, count
/// unchanged, profiles.toml unchanged), silently reintroducing the very
/// "config edit not detected" bug this feature exists to fix.
#[test]
fn reload_fingerprint_catches_a_non_newest_config_edit() {
    let _home = crate::testutil::HomeSandbox::new();
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from("a"),
    ))
    .expect("save a");
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from("b"),
    ))
    .expect("save b");
    let cfg_a = profile_dir(&crate::profile::ProfileName::from("a"))
        .expect("profile_dir a")
        .join("config.toml");
    let cfg_b = profile_dir(&crate::profile::ProfileName::from("b"))
        .expect("profile_dir b")
        .join("config.toml");
    let base = std::time::SystemTime::now();
    // b stays the newest throughout; a is edited but kept below b.
    crate::testutil::set_mtime(&cfg_b, base + std::time::Duration::from_secs(100));
    crate::testutil::set_mtime(&cfg_a, base + std::time::Duration::from_secs(10));
    let before = reload_fingerprint();
    crate::testutil::set_mtime(&cfg_a, base + std::time::Duration::from_secs(50));
    let after = reload_fingerprint();
    assert_ne!(
        before, after,
        "an edit to a non-newest config.toml must still flip the fingerprint"
    );
}

/// An anchor-only write (a re-anchor) moves the reload fingerprint, so a
/// detector picks it up even though no config/credential file changed.
#[test]
fn reload_fingerprint_moves_on_an_anchor_only_write() {
    let _home = crate::testutil::HomeSandbox::new();
    save_profile(&crate::testutil::blank_profile(&ProfileName::from("p"))).expect("save p");
    save_app_state(&AppState {
        profiles: vec!["p".into()],
        ..Default::default()
    })
    .expect("app state");
    let before = reload_fingerprint();
    let anchor = profile_dir(&ProfileName::from("p"))
        .expect("profile_dir")
        .join(crate::profile_cache::ACCOUNT_ID_CACHE_FILE);
    std::fs::write(&anchor, "\"uuid-A\"").expect("write the anchor");
    crate::testutil::set_mtime(
        &anchor,
        std::time::SystemTime::now() + std::time::Duration::from_secs(30),
    );
    let after = reload_fingerprint();
    assert_ne!(
        before, after,
        "an anchor-only write must flip the fingerprint"
    );
}

/// A codex `auth.json`-only write moves the reload fingerprint, so a codex
/// in-place rewrite (which touches nothing else) still triggers a reload.
#[test]
fn reload_fingerprint_moves_on_an_auth_json_only_write() {
    let _home = crate::testutil::HomeSandbox::new();
    save_profile(&crate::testutil::blank_profile(&ProfileName::from("p"))).expect("save p");
    let auth = profile_dir(&ProfileName::from("p"))
        .expect("profile_dir")
        .join("auth.json");
    std::fs::write(&auth, r#"{"tokens":{"account_id":"codex-A"}}"#).expect("write auth");
    let before = reload_fingerprint();
    std::fs::write(&auth, r#"{"tokens":{"account_id":"codex-B"}}"#).expect("rewrite auth");
    crate::testutil::set_mtime(
        &auth,
        std::time::SystemTime::now() + std::time::Duration::from_secs(30),
    );
    let after = reload_fingerprint();
    assert_ne!(
        before, after,
        "an auth.json-only write must flip the fingerprint"
    );
}

// The burn-aware tunable accessors reset a hand-edited out-of-band value to the
// default (fail-safe, like the weekly line) and keep an in-band one. An unset
// field reads as the default so `skip_serializing_if` keeps omitting it.
#[test]
fn burn_switch_floor_pct_resets_out_of_band_and_keeps_in_band() {
    let mut st = AppState::default();
    assert_eq!(st.burn_switch_floor_pct(), DEFAULT_BURN_FLOOR_PCT);

    st.burn_switch_floor_pct = Some(MIN_BURN_FLOOR_PCT - 1.0);
    assert_eq!(
        st.burn_switch_floor_pct(),
        DEFAULT_BURN_FLOOR_PCT,
        "below-band floor resets to the default, not clamped to the bound"
    );
    st.burn_switch_floor_pct = Some(99.0);
    assert_eq!(st.burn_switch_floor_pct(), 99.0);
}

// The tests above compare accessors against the constants themselves, so a
// value mutation moves both sides together and nothing reds. Pin the two
// defaults against hardcoded literals so a moved constant fails a named test
// instead of only ever being caught by coincidence (`tui_render_chain.rs`'s
// 98.0 override happens to equal `DEFAULT_WEEKLY_SWITCH_PCT` today).
#[test]
fn default_switch_percentages_are_pinned_at_98() {
    assert_eq!(DEFAULT_WEEKLY_SWITCH_PCT, 98.0);
    assert_eq!(DEFAULT_BURN_FLOOR_PCT, 98.0);
}

#[test]
fn burn_horizon_cap_ms_resets_out_of_band_and_keeps_in_band() {
    let mut st = AppState::default();
    assert_eq!(st.burn_horizon_cap_ms(), DEFAULT_BURN_HORIZON_MS);

    st.burn_horizon_cap_ms = Some(MIN_REFRESH_INTERVAL_MS - 1);
    assert_eq!(st.burn_horizon_cap_ms(), DEFAULT_BURN_HORIZON_MS);
    st.burn_horizon_cap_ms = Some(45_000);
    assert_eq!(st.burn_horizon_cap_ms(), 45_000);
}

#[test]
fn burn_tunables_round_trip_and_omit_when_unset() {
    let on = AppState {
        burn_switch_floor_pct: Some(99.0),
        burn_horizon_cap_ms: Some(45_000),
        ..AppState::default()
    };
    let rendered = toml::to_string_pretty(&on).expect("render");
    let reparsed: AppState = toml::from_str(&rendered).expect("reparse");
    assert_eq!(reparsed.burn_switch_floor_pct, Some(99.0));
    assert_eq!(reparsed.burn_horizon_cap_ms, Some(45_000));

    let off = toml::to_string_pretty(&AppState::default()).expect("render default");
    assert!(
        !off.contains("burn_switch_floor_pct") && !off.contains("burn_horizon_cap_ms"),
        "unset burn tunables must be omitted, got:\n{off}"
    );
}

// The per-account weekly-line override must default unset (follow the chain)
// and round-trip through config.toml. Its LOAD normalization is reset-not-
// clamp, pinned separately by
// `weekly_threshold_out_of_band_resets_to_unset_at_load` — through the real
// disk boundary, where the normalization actually lives.
#[test]
fn weekly_threshold_round_trips_through_config_toml() {
    let cfg: ProfileConfig = toml::from_str("").expect("parse empty config");
    assert_eq!(cfg.weekly_threshold, None);

    let mut profile = Profile::new("p".to_string(), None, None);
    profile.weekly_threshold = Some(90.0);
    let rendered = render_config_toml(&profile);
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert_eq!(parsed.weekly_threshold, Some(90.0));

    let stock = render_config_toml(&Profile::new("p".to_string(), None, None));
    let parsed: ProfileConfig = toml::from_str(&stock).expect("parse stock toml");
    assert_eq!(parsed.weekly_threshold, None);
}

/// The override RESETS to unset out of band, mirroring the chain-wide line it
/// overrides (never clamps — a `0.98` fraction-vs-percent typo clamped to the
/// band's floor would weekly-block the account from about 1% into its week,
/// chipped as a plausible-looking `WeeklySoft`). Through the real disk
/// boundary: `load_profile` is where the normalization lives.
#[test]
fn weekly_threshold_out_of_band_resets_to_unset_at_load() {
    let _home = HomeSandbox::new();
    let name = "weekly-reset-test";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");
    let config_path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
        .expect("config path");

    for (raw, expect, why) in [
        (
            "weekly_threshold = 0.98
",
            None,
            "fraction typo resets",
        ),
        (
            "weekly_threshold = 40.0
",
            None,
            "under-band resets, never clamps to MIN",
        ),
        (
            "weekly_threshold = 150.0
",
            None,
            "over-band resets, never clamps to MAX",
        ),
        (
            "weekly_threshold = nan
",
            None,
            "nan is valid TOML and must not survive",
        ),
        (
            "weekly_threshold = 98.0
",
            Some(98.0),
            "in-band survives",
        ),
    ] {
        std::fs::write(&config_path, raw).expect("write config.toml");
        assert_eq!(
            load_profile(&crate::profile::ProfileName::from(name))
                .expect("load_profile")
                .weekly_threshold,
            expect,
            "{why}: {raw:?}"
        );
    }
}

/// The usage gates default ON through the REAL load boundary — an absent key
/// in a config.toml written before the gates existed keeps stock gating.
/// `profile_config_usage_gates_default_unset` stops at `ProfileConfig` (the
/// unset is `None` there); this pins the `unwrap_or(true)` resolution where
/// it lives, so flipping it to `unwrap_or(false)` cannot stay green.
#[test]
fn usage_gates_default_on_through_the_load_boundary() {
    let _home = HomeSandbox::new();
    let name = "gate-default-test";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");
    let config_path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
        .expect("config path");
    std::fs::write(&config_path, "").expect("write empty config.toml");

    let loaded = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert!(loaded.check_weekly, "absent check_weekly loads as ON");
    assert!(loaded.check_scoped, "absent check_scoped loads as ON");

    std::fs::write(
        &config_path,
        "check_weekly = false
check_scoped = false
",
    )
    .expect("write config.toml");
    let loaded = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    assert!(!loaded.check_weekly, "an explicit false survives the load");
    assert!(!loaded.check_scoped, "an explicit false survives the load");
}

/// The Alibaba console session survives a save/load round trip through
/// `config.toml`'s `[console]` table, and its file keeps the 0600 posture every
/// credential under `~/.clauth` carries.
#[test]
fn a_console_session_round_trips_through_config_toml() {
    let _home = HomeSandbox::new();
    let name = "console-round-trip";
    let mut profile = crate::testutil::blank_profile(&crate::profile::ProfileName::from(name));
    profile.base_url =
        Some("https://token-plan.ap-southeast-1.maas.aliyuncs.com/apps/anthropic".to_string());
    profile.console = Some(crate::profile::ConsoleCredential {
        token: "console-token-value".to_string(),
        site: crate::profile::ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile(&profile).expect("save_profile");

    let loaded = load_profile(&crate::profile::ProfileName::from(name)).expect("load_profile");
    let console = loaded
        .console
        .expect("console session survives the round trip");
    assert_eq!(console.token, "console-token-value");
    assert_eq!(console.site, crate::profile::ConsoleSite::International);
    assert_eq!(console.region, "ap-southeast-1");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
            .expect("config path");
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the console token is a credential");
    }
}

/// A `[console]` table with no token is no session at all — a half-filled table
/// (a hand-edit, or a login that never completed) must not reach the fetch layer
/// as a credential. An unset site/region takes the vendor default instead of
/// failing the whole profile load.
#[test]
fn a_console_table_without_a_token_reads_as_no_session() {
    let _home = HomeSandbox::new();
    let name = "console-partial";
    save_profile(&crate::testutil::blank_profile(
        &crate::profile::ProfileName::from(name),
    ))
    .expect("save_profile");
    let config_path = profile_subpath(&crate::profile::ProfileName::from(name), "config.toml")
        .expect("config path");

    std::fs::write(&config_path, "[console]\nsite = \"international\"\n").expect("write");
    assert!(
        load_profile(&crate::profile::ProfileName::from(name))
            .expect("load_profile")
            .console
            .is_none()
    );

    std::fs::write(&config_path, "[console]\ntoken = \"   \"\n").expect("write");
    assert!(
        load_profile(&crate::profile::ProfileName::from(name))
            .expect("load_profile")
            .console
            .is_none(),
        "a blank token is the same state as an absent one"
    );

    std::fs::write(&config_path, "[console]\ntoken = \"t\"\n").expect("write");
    let console = load_profile(&crate::profile::ProfileName::from(name))
        .expect("load_profile")
        .console
        .expect("a token alone is a usable session");
    assert_eq!(console.region, "cn-beijing", "the default region");
    assert_eq!(console.site, crate::profile::ConsoleSite::Domestic);
}

/// The `[console]` block ships into every `config.toml`, so its copy is the one
/// place this claim reaches users unprompted — and "the session lasts 48 hours"
/// is false. The 48h runs from the operator's aliyun BROWSER sign-in, not from
/// the `clauth login`: two tokens minted ~4h apart report the same
/// `sessionCreateTimeStamp`/`sessionExpireTimeStamp`, so a fresh login inherits
/// whatever is left and can be worth minutes.
#[test]
fn the_console_template_does_not_promise_a_fresh_48_hours() {
    let rendered = render_config_toml(&Profile::new("p".to_string(), None, None));
    assert!(
        !rendered.contains("lasts 48 hours"),
        "a login does not restart the clock, so the template must not say it does",
    );
    assert!(
        rendered.contains("browser sign-in"),
        "the template has to name what the clock actually runs from",
    );
}

/// The dead-credential record is a new writer under `~/.clauth`, so the
/// tree-wide 0600/0700 invariant covers it — the rule is the TREE, not the
/// secrets in it, and this file holds a hash of a live credential.
#[cfg(unix)]
#[test]
fn the_auth_expired_record_is_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["perm-auth-record"]);
    crate::profile_cache::write_auth_expired(
        &crate::profile::ProfileName::from("perm-auth-record"),
        0x0123_4567_89ab_cdef,
    );
    assert!(crate::profile_cache::auth_expired_matches(
        &crate::profile::ProfileName::from("perm-auth-record"),
        0x0123_4567_89ab_cdef
    ));
    assert!(
        !crate::profile_cache::auth_expired_matches(
            &crate::profile::ProfileName::from("perm-auth-record"),
            1
        ),
        "a record for another credential is inert"
    );

    let path = crate::profile_cache::profile_cache_path(
        &crate::profile::ProfileName::from("perm-auth-record"),
        crate::profile_cache::THIRD_PARTY_AUTH_FILE,
    )
    .expect("cache path");
    let mode = std::fs::metadata(&path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "got {mode:#o}");

    crate::profile_cache::clear_auth_expired(&crate::profile::ProfileName::from(
        "perm-auth-record",
    ));
    assert!(!crate::profile_cache::auth_expired_matches(
        &crate::profile::ProfileName::from("perm-auth-record"),
        0x0123_4567_89ab_cdef
    ));
}

/// The dead-key record is another writer under `~/.clauth`, holding a hash of a
/// live api key: the tree-wide 0600 rule covers it.
#[cfg(unix)]
#[test]
fn the_dead_key_record_is_owner_only() {
    use std::os::unix::fs::PermissionsExt as _;

    let _home = HomeSandbox::new();
    crate::testutil::register_names(&["perm-dead-key"]);
    let name = crate::profile::ProfileName::from("perm-dead-key");
    crate::profile_cache::write_dead_key(&name, 0x0123_4567_89ab_cdef);
    assert!(crate::profile_cache::dead_key_matches(
        &name,
        0x0123_4567_89ab_cdef
    ));
    assert!(
        !crate::profile_cache::dead_key_matches(&name, 1),
        "a record for another key is inert"
    );

    let path = crate::profile_cache::profile_cache_path(&name, crate::profile_cache::DEAD_KEY_FILE)
        .expect("cache path");
    let mode = std::fs::metadata(&path)
        .expect("the dead-key record exists")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "got {mode:#o}");
}

/// `save_profile` must not drop non-login blocks (e.g. `mcpOAuth`) that a Claude
/// login-token refresh rewrites over — those are per-MCP-server logins
/// independent of the account. Synthetic tokens only.
#[test]
fn save_profile_preserves_mcp_oauth_across_a_login_refresh() {
    let _home = HomeSandbox::new();

    let mut profile = Profile::new("acct".to_string(), None, None);
    profile.credentials = Some(pair("login-v1", "refresh-v1"));
    save_profile(&profile).expect("save v1");

    // Claude Code authenticates an MCP server, writing an mcpOAuth block into the
    // store file alongside the login.
    let cred_path =
        profile_credentials_path(&crate::profile::ProfileName::from("acct")).expect("cred path");
    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read store")).expect("parse");
    stored["mcpOAuth"] = serde_json::json!({ "linear": { "accessToken": "mock-linear" } });
    std::fs::write(&cred_path, serde_json::to_vec(&stored).unwrap()).expect("write mcp block");

    // A Claude login-token rotation re-saves the profile with a new login.
    profile.credentials = Some(pair("login-v2", "refresh-v2"));
    save_profile(&profile).expect("save v2");

    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read after")).expect("parse");
    assert_eq!(
        after["claudeAiOauth"]["accessToken"], "login-v2",
        "the Claude login rotated to v2"
    );
    assert_eq!(
        after["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "the MCP-server login survived the login refresh"
    );
}

/// An OAuth block holding keys `OAuthToken` does not model (`rateLimitTier`,
/// `refreshTokenExpiresAt`, `clientId` — all written by Claude Code through the
/// symlinked store) keeps them through a plain load → mutate → save, the exact
/// shape of every config mutation (`clauth disable`, a TUI toggle): the parse
/// must carry the subkeys into memory and the save must write them back
/// (issue #75).
#[test]
fn save_profile_preserves_unmodelled_claude_ai_oauth_keys() {
    let _home = HomeSandbox::new();

    let mut profile = Profile::new("subkey".to_string(), None, None);
    profile.credentials = Some(pair("login-v1", "refresh-v1"));
    save_profile(&profile).expect("save v1");

    let name = crate::profile::ProfileName::from("subkey");
    let cred_path = profile_credentials_path(&name).expect("cred path");
    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read store")).expect("parse");
    stored["claudeAiOauth"]["rateLimitTier"] = serde_json::json!("default_claude_max_5x");
    stored["claudeAiOauth"]["refreshTokenExpiresAt"] = serde_json::json!(1_790_000_000_000_i64);
    stored["claudeAiOauth"]["clientId"] = serde_json::json!("client-abc");
    std::fs::write(&cred_path, serde_json::to_vec(&stored).unwrap()).expect("write subkeys");

    // The config-mutation shape: load (parse), flip a modelled field, save.
    let mut loaded = load_profile(&name).expect("load profile");
    loaded.disabled = true;
    save_profile(&loaded).expect("save the disable");

    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read after")).expect("parse");
    assert_eq!(
        after["claudeAiOauth"]["accessToken"], "login-v1",
        "the login is untouched"
    );
    assert_eq!(
        after["claudeAiOauth"]["rateLimitTier"], "default_claude_max_5x",
        "rateLimitTier survived the rewrite"
    );
    assert_eq!(
        after["claudeAiOauth"]["refreshTokenExpiresAt"], 1_790_000_000_000_i64,
        "refreshTokenExpiresAt survived the rewrite"
    );
    assert_eq!(
        after["claudeAiOauth"]["clientId"], "client-abc",
        "clientId survived the rewrite"
    );
}

/// A login captured FROM a live file holding unmodelled OAuth subkeys keeps
/// them: the capture parses the live store into `ClaudeCredentials` and saves
/// it into a fresh profile store, so the subkeys must survive the parse — the
/// write-side merge has no disk bytes to merge from on a first capture
/// (issue #75).
#[test]
fn a_captured_login_keeps_the_unmodelled_oauth_keys_it_was_minted_with() {
    let _home = HomeSandbox::new();

    let login: ClaudeCredentials = serde_json::from_value(serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "access-1",
            "refreshToken": "refresh-1",
            "expiresAt": 1_789_000_000_000_i64,
            "scopes": ["user:inference"],
            "subscriptionType": "team",
            "rateLimitTier": "default_claude_max_5x",
            "refreshTokenExpiresAt": 1_790_000_000_000_i64,
            "clientId": "client-abc"
        },
        "mcpOAuth": { "linear": { "accessToken": "mock-linear" } }
    }))
    .expect("a live CC store with unmodelled subkeys parses");

    // The capture sink: store the parsed login into a fresh profile.
    let mut profile = Profile::new("caught".to_string(), None, None);
    profile.credentials = Some(login);
    save_profile(&profile).expect("save captured profile");

    let cred_path =
        profile_credentials_path(&crate::profile::ProfileName::from("caught")).expect("cred path");
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read store")).expect("parse");
    let oauth = &stored["claudeAiOauth"];
    assert_eq!(
        oauth["rateLimitTier"], "default_claude_max_5x",
        "rateLimitTier"
    );
    assert_eq!(
        oauth["refreshTokenExpiresAt"], 1_790_000_000_000_i64,
        "refreshTokenExpiresAt"
    );
    assert_eq!(oauth["clientId"], "client-abc", "clientId");
}

/// The parse and the serialize are the two boundaries that can drop an
/// unmodelled key; this pins the round trip through the typed model.
#[test]
fn a_round_trip_through_the_typed_model_keeps_the_extras() {
    let login: ClaudeCredentials = serde_json::from_value(serde_json::json!({
        "claudeAiOauth": {
            "accessToken": "access-1",
            "refreshToken": "refresh-1",
            "rateLimitTier": "default_claude_max_5x",
            "clientId": "client-abc"
        }
    }))
    .expect("parse");
    let round: serde_json::Value =
        serde_json::to_value(&login).expect("serialize the parsed login back");
    assert_eq!(
        round["claudeAiOauth"]["rateLimitTier"],
        "default_claude_max_5x"
    );
    assert_eq!(round["claudeAiOauth"]["clientId"], "client-abc");
}

/// The stamp lands under Claude Code's own key and reads back through the
/// accessor, from a freshly minted block and from a parsed store alike (#78).
#[test]
fn the_rate_limit_tier_stamp_uses_claude_codes_key() {
    let mut login = pair("access", "refresh");
    let oauth = login.claude_ai_oauth.as_mut().expect("oauth");
    assert_eq!(
        oauth.rate_limit_tier(),
        None,
        "a fresh mint carries no tier"
    );
    oauth.set_rate_limit_tier("default_claude_max_5x".to_string());
    assert_eq!(oauth.rate_limit_tier(), Some("default_claude_max_5x"));
    let round: serde_json::Value = serde_json::to_value(&login).expect("serialize");
    assert_eq!(
        round["claudeAiOauth"][RATE_LIMIT_TIER_KEY], "default_claude_max_5x",
        "serialized as a sibling of accessToken, the shape Claude Code writes"
    );

    let parsed: ClaudeCredentials = serde_json::from_value(serde_json::json!({
        "claudeAiOauth": {"accessToken": "a", "rateLimitTier": "default_claude_max_20x"}
    }))
    .expect("parse");
    assert_eq!(
        parsed.claude_ai_oauth.expect("oauth").rate_limit_tier(),
        Some("default_claude_max_20x")
    );
}

/// A login minted by clauth's own browser flow carries no extras, and the
/// serialized store must not grow an empty catch-all key for it.
#[test]
fn a_fresh_login_serializes_with_no_catch_all_key() {
    let login = pair("access", "refresh");
    let round: serde_json::Value = serde_json::to_value(&login).expect("serialize");
    let oauth = &round["claudeAiOauth"];
    let mut keys: Vec<&str> = oauth
        .as_object()
        .expect("oauth object")
        .keys()
        .map(|k| k.as_str())
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["accessToken", "refreshToken"],
        "a fresh login serializes only its modelled fields, got {oauth}"
    );
}

/// The crash-recovery leg is the one write that reaches `credentials.json`
/// without going through `save_profile`, so it owes the same preservation. The
/// staged sidecar holds the rotated login alone; writing those bytes raw drops
/// the MCP-server logins the store carries, and the sidecar is consumed right
/// after, so nothing can recover them.
#[test]
fn pending_recovery_preserves_the_stores_mcp_oauth() {
    let _home = HomeSandbox::new();
    let name = "pending-preserve-mcp";
    let committed = pair("old-access", "old-refresh");
    seed_committed(name, &committed);

    // Claude Code authenticated an MCP server through the store.
    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read store")).expect("parse");
    stored["mcpOAuth"] = serde_json::json!({ "linear": { "accessToken": "mock-linear" } });
    std::fs::write(&cred_path, serde_json::to_vec(&stored).unwrap()).expect("write mcp block");

    // A rotation stages, then the commit never lands.
    let staged = pair("new-access", "new-refresh");
    stage_rotated_credentials(&crate::profile::ProfileName::from(name), &staged)
        .expect("stage_rotated_credentials");
    let pending_path = profile_subpath(
        &crate::profile::ProfileName::from(name),
        "credentials.json.pending",
    )
    .expect("pending path");
    let now = std::time::SystemTime::now();
    crate::testutil::set_mtime(&cred_path, now - std::time::Duration::from_secs(60));
    crate::testutil::set_mtime(&pending_path, now);

    recover_pending_credentials(
        &crate::profile::ProfileName::from(name),
        Some(committed),
        true,
    );

    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("re-read")).expect("parse");
    assert_eq!(
        after["claudeAiOauth"]["refreshToken"], "new-refresh",
        "the adopted rotation still lands"
    );
    assert_eq!(
        after["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "the MCP-server login survives an interrupted rotation"
    );
}

// ── #80 backfill: the usage poll stamps a missing tier into pre-#80 chains ──
//
// `clauth login` stamps `rateLimitTier` since #80; a chain minted earlier
// carries none. The poll's hourly `/profile` leg backfills it (decision 1 of
// the #80 review), write-if-missing onto the stored chain, under
// the state flock.

/// A stored chain that predates the stamp, polled with the token the `/profile`
/// body answered for: the tier lands under Claude Code's own key. A second
/// call — even with a different polled tier — writes nothing.
#[test]
fn the_poll_backfill_stamps_a_missing_tier_into_the_stored_chain() {
    let _home = HomeSandbox::new();
    let name = "feed-tier";
    crate::testutil::register_names(&[name]);
    seed_committed(name, &pair("at-poll", "rt-poll"));

    let stamped = stamp_rate_limit_tier_if_missing(
        &crate::profile::ProfileName::from(name),
        "at-poll",
        "default_claude_max_5x",
    )
    .expect("stamp");
    assert!(stamped, "a matching chain missing the tier is stamped");

    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read store")).expect("parse");
    assert_eq!(
        stored["claudeAiOauth"]["rateLimitTier"], "default_claude_max_5x",
        "the tier lands under Claude Code's own key"
    );
    let before = std::fs::read(&cred_path).expect("read store");

    let again = stamp_rate_limit_tier_if_missing(
        &crate::profile::ProfileName::from(name),
        "at-poll",
        "default_claude_max_20x",
    )
    .expect("stamp");
    assert!(!again, "a stamped chain is never rewritten");
    assert_eq!(
        std::fs::read(&cred_path).expect("read store"),
        before,
        "the no-op call leaves the store byte-identical"
    );
}

/// The tier is evidence about the exact token the `/profile` body answered for:
/// a chain that moved (a re-login, a concurrent rotation) is never stamped with
/// a reading that belongs to a superseded pair.
#[test]
fn the_poll_backfill_skips_a_chain_the_tier_was_not_fetched_for() {
    let _home = HomeSandbox::new();
    let name = "feed-mismatch";
    crate::testutil::register_names(&[name]);
    seed_committed(name, &pair("at-stored", "rt-stored"));

    let stamped = stamp_rate_limit_tier_if_missing(
        &crate::profile::ProfileName::from(name),
        "at-polled",
        "default_claude_max_5x",
    )
    .expect("stamp");
    assert!(
        !stamped,
        "a moved chain is not stamped with a stale reading"
    );
    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read store")).expect("parse");
    assert!(
        stored["claudeAiOauth"].get("rateLimitTier").is_none(),
        "no tier lands on the mismatched chain"
    );
}

/// No OAuth block means nothing to stamp — an api-key profile's store may hold
/// other top-level blocks but no chain — and no `credentials.json` is ever
/// created by the backfill.
#[test]
fn the_poll_backfill_skips_without_an_oauth_chain() {
    let _home = HomeSandbox::new();
    let name = "feed-apikey";
    crate::testutil::register_names(&[name]);

    let stamped = stamp_rate_limit_tier_if_missing(
        &crate::profile::ProfileName::from(name),
        "at-poll",
        "default_claude_max_5x",
    )
    .expect("stamp");
    assert!(!stamped, "no store, no stamp");
    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    assert!(
        !cred_path.exists(),
        "the backfill never mints a credentials file"
    );

    // A store carrying blocks but no chain (an MCP login alone) is just as
    // un-stampable, and is left byte-identical.
    std::fs::create_dir_all(
        crate::profile::profile_dir(&crate::profile::ProfileName::from(name)).expect("dir"),
    )
    .expect("mkdir");
    std::fs::write(
        &cred_path,
        r#"{"mcpOAuth":{"linear":{"accessToken":"mock-linear"}}}"#,
    )
    .expect("write store");
    let before = std::fs::read(&cred_path).expect("read store");

    let stamped = stamp_rate_limit_tier_if_missing(
        &crate::profile::ProfileName::from(name),
        "at-poll",
        "default_claude_max_5x",
    )
    .expect("stamp");
    assert!(!stamped, "a chain-less store is never stamped");
    assert_eq!(
        std::fs::read(&cred_path).expect("read store"),
        before,
        "the chain-less store is left byte-identical"
    );
}

/// A staged rotation means a commit never landed: writing the pre-rotation
/// pair would move `credentials.json` past the sidecar and get the minted pair
/// discarded by `recover_pending_credentials`. The backfill stands down.
#[test]
fn the_poll_backfill_skips_while_a_rotation_sidecar_is_staged() {
    let _home = HomeSandbox::new();
    let name = "feed-sidecar";
    crate::testutil::register_names(&[name]);
    seed_committed(name, &pair("at-old", "rt-old"));
    stage_rotated_credentials(
        &crate::profile::ProfileName::from(name),
        &pair("at-new", "rt-new"),
    )
    .expect("stage");

    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let before = std::fs::read(&cred_path).expect("read store");

    let stamped = stamp_rate_limit_tier_if_missing(
        &crate::profile::ProfileName::from(name),
        "at-old",
        "default_claude_max_5x",
    )
    .expect("stamp");
    assert!(!stamped, "a staged rotation stands the backfill down");
    assert_eq!(
        std::fs::read(&cred_path).expect("read store"),
        before,
        "the store is untouched while the sidecar sits"
    );
    assert!(
        profile_subpath(
            &crate::profile::ProfileName::from(name),
            "credentials.json.pending"
        )
        .expect("pending path")
        .exists(),
        "the sidecar is left for recovery, not consumed"
    );
}

/// The tier write goes through the preserving serializer: a top-level block
/// the model does not carry (an MCP-server login) survives the stamp.
#[test]
fn the_poll_backfill_preserves_other_store_blocks() {
    let _home = HomeSandbox::new();
    let name = "feed-preserve";
    crate::testutil::register_names(&[name]);
    seed_committed(name, &pair("at-poll", "rt-poll"));

    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let mut stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read store")).expect("parse");
    stored["mcpOAuth"] = serde_json::json!({ "linear": { "accessToken": "mock-linear" } });
    std::fs::write(&cred_path, serde_json::to_vec(&stored).expect("serialize")).expect("write");

    stamp_rate_limit_tier_if_missing(
        &crate::profile::ProfileName::from(name),
        "at-poll",
        "default_claude_max_5x",
    )
    .expect("stamp");

    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("re-read")).expect("parse");
    assert_eq!(
        after["mcpOAuth"]["linear"]["accessToken"], "mock-linear",
        "the MCP-server login survives the tier stamp"
    );
}

/// A persist leg writes nothing for a profile the roster no longer lists: the
/// poll's work list can lag a concurrent delete/rename by a tick.
#[test]
fn the_poll_backfill_skips_an_unconfigured_profile() {
    let _home = HomeSandbox::new();
    let name = "feed-gone";
    seed_committed(name, &pair("at-poll", "rt-poll"));

    let stamped = stamp_rate_limit_tier_if_missing(
        &crate::profile::ProfileName::from(name),
        "at-poll",
        "default_claude_max_5x",
    )
    .expect("stamp");
    assert!(!stamped, "a profile off the roster is never written");
    let cred_path = profile_subpath(&crate::profile::ProfileName::from(name), "credentials.json")
        .expect("cred path");
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&cred_path).expect("read store")).expect("parse");
    assert!(
        stored["claudeAiOauth"].get("rateLimitTier").is_none(),
        "no tier lands off-roster"
    );
}

#[test]
fn rolling_token_round_trips_through_config_toml() {
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.rolling_token = true;
    let rendered = render_config_toml(&profile);
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert!(parsed.rolling_token);
}

/// `save_profile` rewrites `config.toml` over itself, and the file is shared
/// with writers this binary does not model (a newer clauth, a hand-edit).
/// A save that changes one modelled field must keep the keys it does not know
/// (issue #75, the config.toml sibling of the profiles.toml erasure).
#[test]
fn save_profile_keeps_unknown_config_toml_keys() {
    let _home = HomeSandbox::new();

    let mut profile = Profile::new("cfgkeep".to_string(), None, None);
    profile.fallback_threshold = Some(95.0);
    save_profile(&profile).expect("save");

    let config_path =
        profile_config_path(&crate::profile::ProfileName::from("cfgkeep")).expect("config path");
    let with_unknown = format!(
        "{}\nsome_future_knob = true\n",
        std::fs::read_to_string(&config_path).expect("read config")
    );
    std::fs::write(&config_path, with_unknown).expect("write config + unknown key");

    profile.disabled = true;
    save_profile(&profile).expect("save the disable");

    let after = std::fs::read_to_string(&config_path).expect("read after");
    assert!(
        after.contains("some_future_knob = true"),
        "the unknown key survived the config rewrite:\n{after}"
    );
    assert!(
        after.contains("disabled = true"),
        "the modelled change landed:\n{after}"
    );
}

/// A carried scalar must land at TOP LEVEL, never inside the render's trailing
/// `[env]`/`[models]`/`[console]` table: appended after the header it becomes
/// an env var (wrong type for `env` bricks `load_profile`; a string silently
/// joins the env block and leaks into CC settings). The reviewer round caught
/// the trailing-append shape doing exactly that.
#[test]
fn a_carried_scalar_stays_top_level_beside_a_trailing_table() {
    let _home = HomeSandbox::new();

    let name = crate::profile::ProfileName::from("cfgenv");
    let config_path = profile_config_path(&name).expect("config path");
    std::fs::create_dir_all(config_path.parent().expect("parent")).expect("create profile dir");
    // The knob sits top-level ABOVE [env] — the placement a hand-edit or an
    // older clauth's file has. The test's point is where the SAVE puts it, not
    // where a corrupted file left it.
    std::fs::write(
        &config_path,
        "fallback_threshold = 95.0\n\nsome_future_knob = true\n\n[env]\nHTTP_PROXY = \"http://localhost:8080\"\n",
    )
    .expect("write config");

    let mut loaded = load_profile(&name).expect("load profile");
    loaded.disabled = true;
    save_profile(&loaded).expect("save the disable");

    let after = std::fs::read_to_string(&config_path).expect("read after");
    // must still parse as a profile config, with the knob top-level
    let parsed: ProfileConfig =
        toml::from_str(&after).expect("the carried knob must not corrupt the file");
    assert!(
        !parsed.env.contains_key("some_future_knob"),
        "the carried knob must not land inside [env]:\n{after}"
    );
    let table: toml::Table = after.parse().expect("whole file parses as TOML");
    assert_eq!(
        table.get("some_future_knob"),
        Some(&toml::Value::Boolean(true)),
        "the knob is a top-level key:\n{after}"
    );
}

/// An unknown top-level key above a non-default `[herdr]` block stays top-level
/// through a save: inside `[herdr]`, `HerdrSettings` would silently drop it on
/// the next load.
#[test]
fn an_unknown_profiles_toml_scalar_stays_top_level_beside_herdr() {
    let _home = HomeSandbox::new();

    let mut state = AppState {
        herdr: HerdrSettings {
            popup_width: crate::profile::PopupWidth::Half,
            ..HerdrSettings::default()
        },
        profiles: vec![crate::profile::ProfileName::from("holder")],
        ..AppState::default()
    };
    save_app_state(&state).expect("save with herdr non-default");

    // The unknown key must be planted TOP-LEVEL, above the rendered [herdr]
    // block: appending after it would nest the key inside [herdr] in the
    // fixture itself, which is the corrupted-file shape. A hand-edit or an
    // older clauth writes it top-level.
    let path = app_state_path().expect("app_state_path");
    let raw = std::fs::read_to_string(&path).expect("read");
    let herdr_at = raw.find("[herdr]").expect("herdr block present");
    let planted = format!(
        "{}some_unknown_future_key = \"keepme\"\n\n{}",
        &raw[..herdr_at],
        &raw[herdr_at..]
    );
    std::fs::write(&path, planted).expect("plant unknown key top-level");

    // The second save adds a root key, so it writes: the new key and the
    // unknown one must both stay above [herdr], where a root key appended at
    // the end of the file would nest inside the table.
    state.show_pace = true;
    save_app_state(&state).expect("save again, herdr still non-default");
    let after = std::fs::read_to_string(&path).expect("read after");
    let table: toml::Table = after.parse().expect("whole file parses");
    assert_eq!(
        table.get("some_unknown_future_key"),
        Some(&toml::Value::String("keepme".into())),
        "the unknown key is top-level, not inside [herdr]:\n{after}"
    );
    assert!(
        table
            .get("herdr")
            .and_then(|h| h.get("some_unknown_future_key"))
            .is_none(),
        "the unknown key did not nest inside [herdr]:\n{after}"
    );
    assert_eq!(
        table.get("show_pace"),
        Some(&toml::Value::Boolean(true)),
        "the second save wrote its change, top-level:\n{after}"
    );
}

/// A modelled key whose on-disk value EQUALS its `skip_serializing_if` default
/// (`show_pace = false`, a hand-edit writing the default) reads absent from the
/// typed view. When the new state moves the key OFF default, the edit must take
/// the line that is there: a second `show_pace` is a duplicate top-level key,
/// which TOML hard-rejects, bricking profiles.toml.
#[test]
fn a_modelled_key_moved_off_default_edits_the_explicit_default_line() {
    let _home = HomeSandbox::new();

    save_app_state(&AppState::default()).expect("save a default state");
    let path = app_state_path().expect("app_state_path");
    // A hand-edit writes the default explicitly: modelled, but the round-trip
    // of THIS file omits it (its value is the skipped one).
    std::fs::write(
        &path,
        std::fs::read_to_string(&path).expect("read") + "show_pace = false\n",
    )
    .expect("plant an explicit default");

    // The state moves the key off its default, so the render emits it.
    save_app_state(&AppState {
        show_pace: true,
        ..AppState::default()
    })
    .expect("save with show_pace on");

    let after = std::fs::read_to_string(&path).expect("read after");
    let table: toml::Table = after
        .parse()
        .unwrap_or_else(|e| panic!("a duplicate show_pace would fail this parse: {e}\n{after}"));
    assert_eq!(
        table.get("show_pace"),
        Some(&toml::Value::Boolean(true)),
        "exactly one show_pace, the rendered one:\n{after}"
    );
}

/// A file that is not TOML is never written over: the save refuses with the
/// load's own position-only parse error and leaves the bytes as they were.
#[test]
fn a_state_save_over_an_unparseable_file_refuses_and_writes_nothing() {
    let _home = HomeSandbox::new();
    let before = "profiles = [\"holder\"\nnot toml at all {{{\n";
    let path = write_state_file(before);
    let load_err = load_app_state()
        .expect_err("the fixture does not load")
        .to_string();
    assert!(
        load_err.starts_with("failed to parse ") && load_err.contains(" at line "),
        "the load names a position: {load_err}"
    );

    let err = save_app_state(&AppState {
        profiles: vec![crate::profile::ProfileName::from("holder")],
        ..AppState::default()
    })
    .expect_err("a save over a file that is not TOML refuses");

    assert!(
        err.chain().any(|cause| cause.to_string() == load_err),
        "the refusal is the load's own parse error ({load_err}): {err:#}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("read after"),
        before,
        "nothing written"
    );
}

/// A plain load must not rewrite `config.toml` just because it holds unknown
/// keys — the drift check compares typed-vs-typed, so unknown keys must not
/// count as drift and must not trigger a write.
#[test]
fn loading_a_config_toml_with_unknown_keys_does_not_rewrite_it() {
    let _home = HomeSandbox::new();

    let name = crate::profile::ProfileName::from("cfgload");
    let config_path = profile_config_path(&name).expect("config path");
    std::fs::create_dir_all(config_path.parent().expect("parent")).expect("create profile dir");
    let body = "fallback_threshold = 95.0\n\nsome_future_knob = true\n";
    std::fs::write(&config_path, body).expect("write config");

    let before = std::fs::read_to_string(&config_path).expect("read before");
    let _profile = load_profile(&name).expect("load");
    let after = std::fs::read_to_string(&config_path).expect("read after");
    assert_eq!(
        before, after,
        "a load rewrites config.toml over unknown keys:\n{after}"
    );
}

/// A non-bare `[env]` key renders as a single-line quoted key that parses back
/// to the same map, one fixture per encoding a key encoder can pick: a
/// TUI-entered `A:B`, a space, a dot (which a bare render reads as a nested
/// table), `=`, a `"` or `\`, both quote kinds, a newline and a control
/// character. A bare-safe key stays bare, byte for byte. Residual: a key class
/// outside these encodings is not exercised.
#[test]
fn an_env_key_that_needs_quotes_renders_quoted_and_round_trips() {
    let mut profile = Profile::new("p".to_string(), None, None);
    for (k, v) in [
        ("A:B", "colon"),
        ("HAS SPACE", "space"),
        ("dot.ted", "dot"),
        ("K=V", "equals"),
        ("say\"hi", "quote"),
        ("back\\slash", "backslash"),
        ("it's \"both\"", "both quotes"),
        ("A\nB", "newline"),
        ("ctl\u{1}", "control"),
        ("PLAIN_KEY-1", "bare"),
    ] {
        profile.env.insert(k.to_string(), v.to_string());
    }
    let rendered = render_config_toml(&profile);
    let parsed: ProfileConfig = toml::from_str(&rendered)
        .unwrap_or_else(|e| panic!("the render does not parse: {e}\n{rendered}"));
    assert_eq!(
        parsed.env, profile.env,
        "the env map round-trips:\n{rendered}"
    );
    assert!(
        rendered.lines().any(|l| l == "PLAIN_KEY-1 = \"bare\""),
        "a bare-safe key stays bare:\n{rendered}"
    );
}

/// A quoted `[env]` key survives the real write path: a save writes it, a load
/// reads it back, and the file still parses for the load after that.
#[test]
fn a_saved_quoted_env_key_loads_and_reloads() {
    let _home = HomeSandbox::new();

    let mut profile = Profile::new("envquote".to_string(), None, None);
    profile.env.insert("A.B".to_string(), "x".to_string());
    profile.env.insert("A:B".to_string(), "y".to_string());
    save_profile(&profile).expect("save");

    let name = crate::profile::ProfileName::from("envquote");
    let config_path = profile_config_path(&name).expect("config path");
    let on_disk = std::fs::read_to_string(&config_path).expect("read config");
    let parsed: ProfileConfig = toml::from_str(&on_disk)
        .unwrap_or_else(|e| panic!("the saved config.toml does not parse: {e}\n{on_disk}"));
    assert_eq!(parsed.env, profile.env, "{on_disk}");

    let first = load_profile(&name).expect("first load");
    assert_eq!(first.env, profile.env);
    let second = load_profile(&name).expect("second load");
    assert_eq!(second.env, profile.env);
}

/// A hand-quoted key a value encoder would write multi-line survives two
/// loads: the first load must not rewrite the file into one that no longer
/// parses.
#[test]
fn a_hand_quoted_newline_env_key_survives_two_loads() {
    let _home = HomeSandbox::new();
    save_profile(&Profile::new("envnl".to_string(), None, None)).expect("save");
    let name = crate::profile::ProfileName::from("envnl");
    let config_path = profile_config_path(&name).expect("config path");
    std::fs::write(&config_path, "[env]\n\"A\\nB\" = \"x\"\n").expect("write config");
    load_profile(&name).expect("first load");
    let second = load_profile(&name).expect("second load");
    assert_eq!(second.env.get("A\nB").map(String::as_str), Some("x"));
}

/// The pre-rename `session_feed` spelling is deliberately NOT aliased: no
/// released clauth ever wrote it, and a permanent alias for something that
/// never shipped is pure legacy surface. An unknown key parses as OFF.
#[test]
fn the_pre_rename_session_feed_key_is_not_carried() {
    let legacy: ProfileConfig =
        toml::from_str("session_feed = true\n").expect("parse legacy config");
    assert!(
        !legacy.rolling_token,
        "installs that ran the feature branch re-run `clauth rolling-token <p>` once"
    );
}

/// A test that forgets its sandbox must fail rather than reach the operator's
/// tree: `~/.clauth` is live state a running clauth writes and flocks, so a
/// stray write lands in their accounts and a stray `~/.clauth/.lock` wait times
/// the test out on contention it never staged.
#[test]
fn resolving_a_home_with_no_sandbox_held_panics() {
    // Hold the lock a sandbox holds and set NO override: under a shared-process
    // runner a parallel sandbox would otherwise answer this call.
    let _guard = HOME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let reached = std::panic::catch_unwind(|| home_dir().map(|p| p.display().to_string()));

    let payload = match reached {
        Ok(home) => panic!("a sandbox-less test resolved a home instead of panicking: {home:?}"),
        Err(payload) => payload,
    };
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_default();
    assert!(
        message.contains("HomeSandbox"),
        "the panic must name the fix, got: {message}"
    );
}

/// `login_is_oauth` answers credential typing; its doc must say so rather
/// than claiming the routing question for the managed field. Pinned in
/// source: a doc that reads as the whole routing rule is what routed
/// readers to the wrong answer.
#[test]
fn login_is_oauth_doc_names_the_managed_half_and_points_at_the_routing_answer() {
    let src = include_str!("../../src/profile.rs");
    let before = &src[..src
        .find("pub(crate) fn login_is_oauth(")
        .expect("login_is_oauth is defined")];
    let doc = &before[before
        .rfind("/// Credential typing")
        .expect("the doc opens with its subject")..];
    assert!(
        doc.contains("managed `base_url` field alone"),
        "the doc names the half: {doc}"
    );
    assert!(
        doc.contains("[`stored_endpoint`]"),
        "the doc points at the reader that answers both halves: {doc}"
    );
}

/// `routing_endpoint` reads both halves in the producer's order: an explicit
/// env entry wins over the managed field, and a blank one is no override.
/// Pinned because the blank test is what keeps an empty
/// `ANTHROPIC_BASE_URL` from rerouting a roster row and a cost clause to
/// nothing.
#[test]
fn routing_endpoint_reads_env_first_and_a_blank_entry_is_no_override() {
    let mut p = Profile::new(
        "p".to_string(),
        Some("https://api.deepseek.com/anthropic".to_string()),
        None,
    );
    assert_eq!(
        p.routing_endpoint(),
        Some("https://api.deepseek.com/anthropic"),
        "the managed field alone answers when no env entry exists"
    );
    p.env.insert(
        "ANTHROPIC_BASE_URL".to_string(),
        "http://localhost:4000".to_string(),
    );
    assert_eq!(
        p.routing_endpoint(),
        Some("http://localhost:4000"),
        "an explicit env entry wins, the producer's own order"
    );
    p.env
        .insert("ANTHROPIC_BASE_URL".to_string(), "   ".to_string());
    assert_eq!(
        p.routing_endpoint(),
        Some("https://api.deepseek.com/anthropic"),
        "a blank entry is no override"
    );
}

// ── [serve] ────────────────────────────────────────────────────────────────

/// `[serve]` round-trips like `[herdr]`: a set key loads, a default state
/// serializes no `[serve]` block, and a partial table fills from the default.
#[test]
fn a_serve_table_round_trips() {
    let _home = HomeSandbox::new();
    let path = app_state_path().expect("app_state_path");
    crate::profile::mkdir_700(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&path, "profiles = []\n\n[serve]\nsession_creation = true\n")
        .expect("write profiles.toml");

    let loaded = load_app_state().expect("load");
    assert!(loaded.serve.session_creation, "the [serve] key loads");

    save_app_state(&AppState::default()).expect("save default");
    let raw = std::fs::read_to_string(&path).expect("read");
    assert!(
        !raw.contains("[serve]"),
        "a default [serve] is omitted:\n{raw}"
    );

    std::fs::write(&path, "profiles = []\n\n[serve]\n").expect("partial table");
    let partial = load_app_state().expect("load partial");
    assert!(
        !partial.serve.session_creation,
        "a missing key fills from the default"
    );
}

/// A key inside `[serve]` that `ServeSettings` does not model stays where it
/// is, beside the modelled key, through a save that changes another key.
#[test]
fn a_stray_serve_key_stays_in_place_while_the_table_renders_non_default() {
    let _home = HomeSandbox::new();
    let path =
        write_state_file("profiles = []\n\n[serve]\nsession_creation = true\nstray = \"gone\"\n");

    let mut state = load_app_state().expect("load");
    assert!(state.serve.session_creation, "the modelled key loads");
    state.switch_off_when_spent = true;
    save_app_state(&state).expect("save");

    let after = std::fs::read_to_string(&path).expect("read");
    let parsed: toml::Table = after.parse().expect("whole file parses as TOML");
    assert_eq!(
        parsed.get("serve").and_then(|serve| serve.get("stray")),
        Some(&toml::Value::String("gone".into())),
        "the stray key stays inside [serve]:\n{after}"
    );
    assert!(
        after.ends_with("[serve]\nsession_creation = true\nstray = \"gone\"\n"),
        "the [serve] block is byte for byte as written:\n{after}"
    );
}

/// The boundary of an entry past the shapes a page can send: each near-miss
/// names its own reason, and the forms a browser serializes all count.
#[test]
fn an_origin_entry_counts_only_as_a_browser_would_send_it() {
    use crate::profile::origin_entry_fault as fault;

    for (entry, reason) in [
        (
            "https://x.example.com:",
            "its port is not a number a browser would send",
        ),
        (
            "https://x.example.com:+8443",
            "its port is not a number a browser would send",
        ),
        (
            "https://x.example.com:08443",
            "its port is not a number a browser would send",
        ),
        (
            "https://x.example.com:0",
            "its port is not a number a browser would send",
        ),
        (
            "https://x.example.com:65536",
            "its port is not a number a browser would send",
        ),
        (
            "https://[::1",
            "its host is empty, not lowercase, or malformed",
        ),
        (
            "https://[zz]:8443",
            "its host is empty, not lowercase, or malformed",
        ),
        (
            "https://[2001:DB8::1]",
            "its host is empty, not lowercase, or malformed",
        ),
        (
            "https://b\u{fc}cher.example.com",
            "its host is empty, not lowercase, or malformed",
        ),
        ("https://[::1]x", "it is not scheme://host[:port]"),
        (
            "https://a\u{a0}b.example.com",
            "it holds whitespace or a control character",
        ),
        (
            "https://a.example.com\r\nX: y",
            "it holds whitespace or a control character",
        ),
        (
            "http://[::2]:5173",
            "it is plain http on a host other than loopback",
        ),
        (
            "https://x.example.com/p",
            "it has a path or a trailing slash",
        ),
        ("https://x.example.com?q", "it has a query or a fragment"),
        ("https://u@x.example.com", "it has userinfo"),
        ("https://*.example.com", "it holds a wildcard"),
    ] {
        assert_eq!(fault(entry), Some(reason), "{entry:?}");
    }

    for entry in [
        "https://a_b.example.com",
        "https://x.example.com:65535",
        "https://[::1]",
        "http://[::1]",
        "http://127.0.0.1",
    ] {
        assert_eq!(fault(entry), None, "{entry:?}");
    }
}

/// `[serve] app_url` takes an absolute https page a pairing link can carry:
/// a page with a path counts, and a plain-http scheme, a fragment, userinfo,
/// a wildcard host or a port-less, uppercase or default-port origin does not.
#[test]
fn an_app_url_counts_only_an_https_page_the_link_can_carry() {
    use crate::profile::app_url_fault as fault;

    for url in [
        "https://app.example.net",
        "https://example.net/clauth/",
        "https://app.example.net:8443/page?q=1",
    ] {
        assert_eq!(fault(url), None, "{url:?}");
    }
    for (url, reason) in [
        ("http://app.example.net", "its scheme is not https"),
        (
            "https://app.example.net/#x",
            "it has a fragment, which the link's own fragment replaces",
        ),
        (
            "https:///page",
            "its host is empty, not lowercase, or malformed",
        ),
        ("app.example.net", "it is not an absolute https:// URL"),
        (
            "https://App.example.net",
            "its host is empty, not lowercase, or malformed",
        ),
        (
            "https://app.example.net:443",
            "it names its scheme's default port",
        ),
        ("https://user@app.example.net", "it has userinfo"),
        ("https://*.example.net", "it holds a wildcard"),
        (
            "https://app example.net",
            "it holds whitespace or a control character",
        ),
    ] {
        assert_eq!(fault(url), Some(reason), "{url:?}");
    }
}

/// `[serve] public_address` is exactly a `host:port` as a browser would send
/// it: a scheme, no port, port zero, a leading zero, a non-number and an
/// uppercase or empty host are each refused with their own reason.
#[test]
fn a_public_address_is_exactly_a_host_and_a_sendable_port() {
    use crate::profile::public_address_fault as fault;

    for address in [
        "clauth.example.net:443",
        "box.tail1234.ts.net:8443",
        "127.0.0.1:5173",
        "[::1]:5173",
    ] {
        assert_eq!(fault(address), None, "{address:?}");
    }
    for (address, reason) in [
        (
            "https://host:443",
            "it has a scheme; it takes host:port alone",
        ),
        ("host", "it is not host:port"),
        ("host:0", "its port is not a number from 1 to 65535"),
        ("host:65536", "its port is not a number from 1 to 65535"),
        ("host:0443", "its port is not a number from 1 to 65535"),
        ("host:84a3", "its port is not a number from 1 to 65535"),
        ("host:", "its port is not a number from 1 to 65535"),
        (":443", "its host is empty, not lowercase, or malformed"),
        ("Host:443", "its host is empty, not lowercase, or malformed"),
    ] {
        assert_eq!(fault(address), Some(reason), "{address:?}");
    }
}

/// A hand-set list survives every other writer's save, in order and verbatim,
/// an entry that does not count included, and names its key exactly once: a
/// duplicate key would stop the file parsing.
#[test]
fn a_set_app_origins_list_survives_a_state_save() {
    let _home = HomeSandbox::new();
    let path = app_state_path().expect("app_state_path");
    crate::profile::mkdir_700(path.parent().expect("parent")).expect("mkdir");

    // From memory alone, so no carry of the old file can stand in for the field.
    let state = AppState {
        serve: ServeSettings {
            app_origins: crate::profile::AppOrigins {
                entries: vec![
                    "https://b.example.com".to_string(),
                    "https://a.example.com/not-an-origin".to_string(),
                ],
                ..Default::default()
            },
            ..ServeSettings::default()
        },
        ..AppState::default()
    };
    save_app_state(&state).expect("save");
    let want = [
        "https://b.example.com".to_string(),
        "https://a.example.com/not-an-origin".to_string(),
    ];
    assert_eq!(
        load_app_state().expect("load").serve.app_origins.entries,
        want
    );

    // A save over that file, the shape every other writer takes.
    let state = load_app_state().expect("load");
    save_app_state(&state).expect("save again");
    let after = std::fs::read_to_string(&path).expect("read");
    assert_eq!(after.matches("app_origins").count(), 1, "{after}");
    assert_eq!(
        load_app_state().expect("load").serve.app_origins.entries,
        want
    );
}

/// A value of the wrong type stays on disk through a save, so the next read
/// meets what the user typed rather than a key that silently vanished.
#[test]
fn a_wrong_type_on_app_origins_survives_a_state_save() {
    let _home = HomeSandbox::new();
    let path = app_state_path().expect("app_state_path");
    crate::profile::mkdir_700(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(
        &path,
        "profiles = []\n\n[serve]\napp_origins = \"https://x.example.com\"\n",
    )
    .expect("write");

    let state = load_app_state().expect("load");
    assert_eq!(
        state.serve.app_origins.entries,
        Vec::<String>::new(),
        "a bare string lists nothing"
    );
    assert_eq!(
        state.serve.app_origins.unreadable,
        ["\"https://x.example.com\""]
    );
    save_app_state(&state).expect("save");

    let after = std::fs::read_to_string(&path).expect("read");
    let parsed: toml::Table = after.parse().expect("whole file parses as TOML");
    assert_eq!(
        parsed
            .get("serve")
            .and_then(|serve| serve.get("app_origins")),
        Some(&toml::Value::String("https://x.example.com".into())),
        "{after}"
    );
}

/// A `[serve]` table holding only a key clauth does not model loads at its
/// default and stays exactly as written through a save that changes another key.
#[test]
fn a_default_serve_table_keeps_a_stray_key_in_place() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = []\n\n[serve]\nstray = \"gone\"\n");

    let mut state = load_app_state().expect("load");
    assert!(
        !state.serve.session_creation,
        "the table loads at its default"
    );
    state.switch_off_when_spent = true;
    save_app_state(&state).expect("save");

    let after = std::fs::read_to_string(&path).expect("read");
    let parsed: toml::Table = after.parse().expect("whole file parses as TOML");
    assert!(
        parsed.get("stray").is_none(),
        "the stray key is not hoisted to the top level:\n{after}"
    );
    assert!(
        after.ends_with("\n[serve]\nstray = \"gone\"\n"),
        "the [serve] block is byte for byte as written:\n{after}"
    );
    assert!(
        !after.lines().any(|line| line.trim_start().starts_with('#')),
        "the save writes no comment line of its own:\n{after}"
    );
}

/// `[serve.files]` as it counts: each range's two ends as written, one past
/// either end as that end, any other type as the default, every one of those
/// with its fault. A key that does not count leaves the others alone.
#[test]
fn upload_limits_count_inside_their_ranges() {
    let read = |files: &str| {
        toml::from_str::<AppState>(&format!("profiles = []\n{files}\n"))
            .expect("no value stops the file reading")
            .serve
            .files
    };
    let limits = |settings: &crate::profile::UploadSettings| {
        [
            settings.max_mb,
            settings.per_prompt,
            settings.store_mb,
            settings.upload_minutes,
            settings.keep_hours,
        ]
    };
    let defaults = [30, 20, 1024, 10, 24];
    for absent in ["", "[serve]", "[serve.files]", "[serve.files]\nfuture = 1"] {
        assert_eq!(read(absent).faults, [], "{absent}");
        assert_eq!(limits(&read(absent)), defaults, "{absent}");
    }

    let keys = [
        "max_mb",
        "per_prompt",
        "store_mb",
        "upload_minutes",
        "keep_hours",
    ];
    for (at, (low, high)) in [(1, 200), (1, 50), (100, 10_240), (1, 60), (1, 168)]
        .into_iter()
        .enumerate()
    {
        let key = keys[at];
        let with = |counts: u32| {
            let mut want = defaults;
            want[at] = counts;
            want
        };
        for counts in [low, low + 1, high] {
            let settings = read(&format!("[serve.files]\n{key} = {counts}"));
            assert_eq!(limits(&settings), with(counts), "{key} = {counts}");
            assert_eq!(settings.faults, [], "{key} = {counts}");
        }
        for (written, counts) in [
            (i64::from(low) - 1, low),
            (i64::MIN, low),
            (i64::from(high) + 1, high),
            (i64::MAX, high),
        ] {
            let settings = read(&format!("[serve.files]\n{key} = {written}"));
            assert_eq!(limits(&settings), with(counts), "{key} = {written}");
            assert_eq!(
                settings.faults,
                [crate::profile::UploadFault {
                    key: format!("[serve.files] {key}"),
                    written: written.to_string(),
                    reason: format!("it is outside {low} to {high}, so {counts} counts"),
                }]
            );
        }
        for (written, shown) in [
            ("30.0", "30.0"),
            ("nan", "nan"),
            ("true", "true"),
            ("\"30\"", "\"30\""),
            ("1979-05-27", "1979-05-27"),
            ("[30]", "[30]"),
            ("{ a = 1 }", "{ a = 1 }"),
            // Past what TOML holds: the parser hands no value on.
            ("99999999999999999999", "a number too large for TOML"),
            ("[18446744073709551615]", "a number too large for TOML"),
        ] {
            let settings = read(&format!("[serve.files]\n{key} = {written}"));
            assert_eq!(limits(&settings), defaults, "{key} = {written}");
            assert_eq!(
                settings.faults,
                [crate::profile::UploadFault {
                    key: format!("[serve.files] {key}"),
                    written: shown.to_string(),
                    reason: format!(
                        "it is not a whole number, so the default {} counts",
                        defaults[at]
                    ),
                }]
            );
        }
    }

    let mixed = read("[serve.files]\nmax_mb = \"big\"\nkeep_hours = 48\nstore_mb = 5");
    assert_eq!(limits(&mixed), [30, 20, 100, 10, 48]);
    assert_eq!(mixed.faults.len(), 2);

    for no_table in [
        "[serve]\nfiles = 5",
        "[serve]\nfiles = \"x\"",
        "[[serve.files]]\nmax_mb = 5",
    ] {
        let settings = read(no_table);
        assert_eq!(limits(&settings), defaults, "{no_table}");
        assert_eq!(settings.faults.len(), 1, "{no_table}");
        assert_eq!(settings.faults[0].key, "[serve] files", "{no_table}");
    }
}

/// A save changes the key it is about and nothing under `[serve.files]`, in
/// each form the table can take, the values that did not count included, and
/// with another `[serve]` key moving beside it.
#[test]
fn a_save_keeps_every_upload_limit_as_written() {
    let _home = HomeSandbox::new();
    for written in [
        "# mine\n[serve.files]\nmax_mb = 500 # big\nstore_mb = 0x1F4\nkeep_hours = nan\n\
         upload_minutes = \"ten\"\nfuture = 1\n",
        "[serve]\nfiles = \"all of them\"\n",
        "[serve]\nfiles = { max_mb = 500, keep_hours = 2 }\n",
        "[[serve.files]]\nmax_mb = 5\n",
    ] {
        let path = write_state_file(&format!("profiles = []\n\n{written}"));
        let before: toml::Table = toml::from_str(written).expect("the fixture parses");
        let kept = |raw: &str| {
            let after: toml::Table = toml::from_str(raw).expect("the file parses");
            // `nan` equals nothing, itself included, so text stands in.
            (
                after["serve"]["files"].to_string(),
                before["serve"]["files"].to_string(),
            )
        };

        let mut state = load_app_state().expect("load");
        state.switch_off_when_spent = true;
        save_app_state(&state).expect("save");
        let after = std::fs::read_to_string(&path).expect("read");
        assert!(
            after.contains(written.trim_end()),
            "the table is byte for byte as written:\n{after}"
        );

        for creation in [true, false] {
            let mut state = load_app_state().expect("load");
            state.serve.session_creation = creation;
            save_app_state(&state).expect("save");
            assert_eq!(
                load_app_state().expect("load").serve.session_creation,
                creation
            );
            let after = std::fs::read_to_string(&path).expect("read");
            let (after, before) = kept(&after);
            assert_eq!(after, before);
        }
    }
}

/// A config.toml an older clauth wrote spells `auto_start` as its pre-rename
/// alias `kick_timer`. Serde counts an alias and its field as one field, so a
/// save that writes `auto_start` beside the alias would fail the next load with
/// a duplicate field. The in-place writer leaves the alias untouched when
/// `auto_start` is unchanged, so the file keeps exactly one spelling.
#[test]
fn an_aliased_key_on_disk_is_never_carried_beside_its_field() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["alias"]);
    let name = ProfileName::from("alias");
    let mut profile = crate::testutil::blank_profile(&name);
    save_profile(&profile).expect("first save");
    let path = profile_config_path(&name).expect("config path");
    let rendered = std::fs::read_to_string(&path).expect("read");
    // Off, the render writes only the commented `# auto_start = true` hint.
    assert!(!rendered.contains("\nauto_start"), "{rendered}");
    std::fs::write(&path, rendered + "kick_timer = true\n").expect("plant the pre-rename spelling");

    profile.auto_start = true;
    save_profile(&profile).expect("save over the aliased file");

    let after = std::fs::read_to_string(&path).expect("read after");
    let back = load_profile(&name).unwrap_or_else(|e| panic!("reload failed: {e:#}\n{after}"));
    assert!(back.auto_start);
    let table: toml::Table = after.parse().expect("parses");
    assert!(
        table.contains_key("kick_timer") && !table.contains_key("auto_start"),
        "unchanged auto_start leaves the alias as the file's one spelling:\n{after}"
    );
}

/// Turning auto-start OFF on a file that spells it `kick_timer = true`: the
/// render leaves `auto_start` at its skipped default, so the alias is not a
/// duplicate there, but carried back it would turn auto-start on again at the
/// next load. The inert rule drops it because it changes a parsed value.
#[test]
fn turning_auto_start_off_never_carries_the_alias_back() {
    let _home = crate::testutil::HomeSandbox::new();
    crate::testutil::register_names(&["alias"]);
    let name = ProfileName::from("alias");
    let profile = crate::testutil::blank_profile(&name);
    save_profile(&profile).expect("first save");
    let path = profile_config_path(&name).expect("config path");
    let rendered = std::fs::read_to_string(&path).expect("read");
    std::fs::write(&path, rendered + "kick_timer = true\n").expect("plant the pre-rename spelling");

    let mut on = load_profile(&name).expect("the alias loads");
    assert!(on.auto_start, "kick_timer = true reads as auto-start on");
    on.auto_start = false;
    save_profile(&on).expect("save auto-start off");

    let after = std::fs::read_to_string(&path).expect("read after");
    let back = load_profile(&name).unwrap_or_else(|e| panic!("reload failed: {e:#}\n{after}"));
    assert!(!back.auto_start, "auto-start stays off:\n{after}");
    let table: toml::Table = after.parse().expect("parses");
    assert!(!table.contains_key("kick_timer"), "{after}");
}

// `bell_command` is a hand-edited key: a rewrite keeps the operator's quoting
// byte for byte.
#[test]
fn app_state_bell_command_round_trips_through_a_save() {
    let _home = HomeSandbox::new();
    let template = "notify-send 'clauth alert' %s";
    save_app_state(&AppState {
        bell_command: Some(template.to_string()),
        ..AppState::default()
    })
    .expect("save state with a bell command");
    assert_eq!(
        load_app_state().expect("reload").bell_command.as_deref(),
        Some(template)
    );
}

// ── the refresh chain's stage, from the loader's side ────────────────────────

use crate::testutil::hold_state_flock;

/// A live `credentials.json.staged` (its base is the store's refresh token, its
/// pair unrecorded) is what a failed rotation persist leaves: `load_profile`
/// must hand back the staged pair, without waiting on the state flock and
/// without consuming the stage, because a loader that writes the pair through
/// raced installs and refused the rotation's own persist.
#[test]
fn a_live_stage_loads_into_memory_without_the_flock_or_a_write() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("stage-live-load");
    seed_committed(name.as_str(), &pair("at-1", "rt-1"));
    let dir = profile_dir(&name).expect("dir");
    // `base` is the hand-computed first 8 bytes of SHA-256("rt-1"), hex.
    std::fs::write(
        dir.join("credentials.json.staged"),
        r#"{"base":"a33d8c625833429d","base_access":"at-1",
            "creds":{"claudeAiOauth":{"accessToken":"at-2","refreshToken":"rt-2"}}}"#,
    )
    .expect("write the stage");
    let _held = hold_state_flock();
    crate::lock::set_state_lock_timeout_override(Some(std::time::Duration::from_secs(3)));

    let started = std::time::Instant::now();
    let loaded = load_profile(&name);
    let waited = started.elapsed();
    crate::lock::set_state_lock_timeout_override(None);

    let loaded = loaded.expect("load the profile");
    assert_eq!(
        loaded.refresh_token(),
        Some("rt-2"),
        "the live stage's pair is the chain head and must be what loads"
    );
    assert!(
        waited < std::time::Duration::from_millis(1500),
        "a stage read takes no lock, so a held flock must not delay the load: {waited:?}"
    );
    assert!(
        dir.join("credentials.json.staged").is_file(),
        "a loader never consumes the stage"
    );
    let stored: ClaudeCredentials =
        read_json_file(&dir.join("credentials.json")).expect("read the store");
    assert_eq!(
        stored.refresh_token(),
        Some("rt-1"),
        "a loader never writes the staged pair through"
    );
}

/// A legacy `.pending` newer than the store, read while another process holds
/// the state flock past its deadline: the write-through cannot take the lock,
/// so the sidecar must survive for a later load to land, and this load still
/// hands back the staged pair it judged live.
#[test]
fn a_legacy_pending_survives_a_load_that_cannot_take_the_flock() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("pending-flock-held");
    seed_committed(name.as_str(), &pair("old-access", "old-refresh"));
    let dir = profile_dir(&name).expect("dir");
    let pending_path = dir.join("credentials.json.pending");
    std::fs::write(
        &pending_path,
        serde_json::to_vec(&pair("new-access", "new-refresh")).expect("serialize"),
    )
    .expect("write the legacy sidecar");
    let now = std::time::SystemTime::now();
    crate::testutil::set_mtime(
        &dir.join("credentials.json"),
        now - std::time::Duration::from_secs(60),
    );
    crate::testutil::set_mtime(&pending_path, now);
    let _held = hold_state_flock();
    crate::lock::set_state_lock_timeout_override(Some(std::time::Duration::from_millis(200)));

    let got = recover_pending_credentials(&name, Some(pair("old-access", "old-refresh")), true);
    crate::lock::set_state_lock_timeout_override(None);

    assert_eq!(
        refresh_token_of(&got),
        Some("new-refresh"),
        "the sidecar newer than the store is the live pair"
    );
    assert!(
        pending_path.is_file(),
        "a sidecar whose write-through never landed must not be deleted"
    );
}

/// F8: a legacy sidecar OLDER than the store is discarded lock-free, as before
/// the flock rule: a busy flock never holds a load of this profile up, and the
/// stale sidecar still goes.
#[test]
fn a_stale_legacy_pending_goes_without_waiting_on_the_flock() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("pending-stale-flock-held");
    seed_committed(name.as_str(), &pair("old-access", "old-refresh"));
    let dir = profile_dir(&name).expect("dir");
    let pending_path = dir.join("credentials.json.pending");
    std::fs::write(
        &pending_path,
        serde_json::to_vec(&pair("new-access", "new-refresh")).expect("serialize"),
    )
    .expect("write the legacy sidecar");
    let now = std::time::SystemTime::now();
    crate::testutil::set_mtime(&pending_path, now - std::time::Duration::from_secs(60));
    crate::testutil::set_mtime(&dir.join("credentials.json"), now);
    let _held = hold_state_flock();
    crate::lock::set_state_lock_timeout_override(Some(std::time::Duration::from_millis(200)));

    let got = recover_pending_credentials(&name, Some(pair("old-access", "old-refresh")), true);
    crate::lock::set_state_lock_timeout_override(None);

    assert_eq!(refresh_token_of(&got), Some("old-refresh"));
    assert!(
        !pending_path.exists(),
        "a stale sidecar goes without the flock"
    );
}

/// The no-rewrite read (the MCP handshake) answers an adoptable legacy
/// `.pending` sidecar with the pair the rule judges live — read lock-free and
/// never written through — even while another process holds the state flock:
/// the sidecar's pair comes back at once and both `credentials.json` and the
/// sidecar are left for the next ordinary load to land under the flock.
#[test]
fn the_no_rewrite_read_adopts_a_pending_sidecar_lock_free_and_never_writes() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("pending-norewrite");
    seed_committed(name.as_str(), &pair("old-access", "old-refresh"));
    let dir = profile_dir(&name).expect("dir");
    let cred_path = dir.join("credentials.json");
    let pending_path = dir.join("credentials.json.pending");
    std::fs::write(
        &pending_path,
        serde_json::to_vec(&pair("new-access", "new-refresh")).expect("serialize"),
    )
    .expect("write the legacy sidecar");
    let now = std::time::SystemTime::now();
    crate::testutil::set_mtime(&cred_path, now - std::time::Duration::from_secs(60));
    crate::testutil::set_mtime(&pending_path, now);

    let _held = hold_state_flock();
    crate::lock::set_state_lock_timeout_override(Some(std::time::Duration::from_secs(2)));

    let started = std::time::Instant::now();
    let profile = read_profile(&name).expect("the no-rewrite read succeeds");
    let waited = started.elapsed();
    crate::lock::set_state_lock_timeout_override(None);

    assert_eq!(
        refresh_token_of(&profile.credentials),
        Some("new-refresh"),
        "the no-rewrite read answers with the sidecar's live pair"
    );
    assert!(
        waited < std::time::Duration::from_secs(1),
        "the no-rewrite read never waits on the state flock (2 s timeout): {waited:?}"
    );
    assert!(
        pending_path.is_file(),
        "the sidecar stays for the next ordinary load to land under the flock"
    );
    let on_disk: ClaudeCredentials = read_json_file(&cred_path).expect("re-read credentials.json");
    assert_eq!(
        on_disk
            .claude_ai_oauth
            .and_then(|o| o.refresh_token)
            .as_deref(),
        Some("old-refresh"),
        "the no-rewrite read never writes the adopted pair through"
    );
}

// The credit gate (#93) defaults ON: an absent key in every config.toml
// written before it existed keeps the cap checked, only `false` renders live,
// and the load boundary turns absence into ON.
#[test]
fn the_credit_gate_defaults_on_and_round_trips_through_config_toml() {
    let cfg: ProfileConfig = toml::from_str("").expect("parse empty config");
    assert_eq!(cfg.check_credit_cap, None);

    let mut profile = Profile::new("p".to_string(), None, None);
    assert!(
        profile.check_credit_cap,
        "a new profile checks its credit cap"
    );
    profile.check_credit_cap = false;
    let rendered = render_config_toml(&profile);
    assert!(
        rendered.contains("\ncheck_credit_cap = false\n"),
        "{rendered}"
    );
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert_eq!(parsed.check_credit_cap, Some(false));

    let stock = render_config_toml(&Profile::new("p".to_string(), None, None));
    assert!(
        stock.contains(
            "\n\n# Whether auto-switching keeps off this account while its usage-credit cap\n\
             # is spent (Claude Code then refuses credit-billed models such as Fable).\n\
             # Set false to keep it in rotation for other models.\n\
             # check_credit_cap = false\n"
        ),
        "the key carries its own comment block (cloudy, 2026-10-19): {stock}"
    );
    let parsed: ProfileConfig = toml::from_str(&stock).expect("parse stock toml");
    assert_eq!(parsed.check_credit_cap, None);

    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("credit-gate");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save_profile");
    let config_path = profile_subpath(&name, "config.toml").expect("config path");
    std::fs::write(&config_path, "").expect("write empty config.toml");
    assert!(
        load_profile(&name).expect("load").check_credit_cap,
        "absent loads as ON"
    );
    std::fs::write(&config_path, "check_credit_cap = false\n").expect("write config.toml");
    assert!(
        !load_profile(&name).expect("load").check_credit_cap,
        "an explicit false survives"
    );
}

/// The MCP handshake's profile read never waits on the state flock, while the
/// ordinary load DOES take it to land an adoptable legacy
/// `credentials.json.pending` sidecar (`land_pending_credentials` writes it
/// through under the flock). The fixture is that sidecar: with a peer holding
/// the flock, `read_profile` answers at once from memory and leaves the sidecar
/// for the next ordinary load, while `load_profile` blocks on the flock to land
/// it.
#[test]
fn the_handshake_profile_read_never_waits_on_the_state_flock() {
    let _home = HomeSandbox::new();
    let clauth = clauth_dir().expect("clauth dir");
    std::fs::create_dir_all(clauth.join("profiles").join("held")).expect("create profile dir");
    let config_path = clauth.join("profiles").join("held").join("config.toml");
    std::fs::write(&config_path, "[env]\n\"A:B\" = \"x\"\n").expect("write config.toml");
    // An adoptable legacy `.pending` sidecar (no `credentials.json` to be newer
    // than): an ordinary load takes the state flock and writes it through.
    let pending_path = clauth
        .join("profiles")
        .join("held")
        .join("credentials.json.pending");
    let pending_json =
        "{\"claudeAiOauth\":{\"accessToken\":\"new-access\",\"refreshToken\":\"new-refresh\"}}";
    std::fs::write(&pending_path, pending_json).expect("write the legacy sidecar");

    // This process holds the flock a peer process would hold. `try_lock` so a
    // second holder can never hang the suite; a lock file is never truncated.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(clauth.join(".lock"))
        .expect("open the state lock");
    lock.try_lock().expect("take the state flock");
    crate::lock::set_state_lock_timeout_override(Some(std::time::Duration::from_secs(2)));
    let name = ProfileName::from("held");

    let started = std::time::Instant::now();
    let profile = read_profile(&name).expect("the no-rewrite read succeeds");
    let waited = started.elapsed();
    assert_eq!(
        profile.env.get("A:B").map(String::as_str),
        Some("x"),
        "the no-rewrite read still reads the profile"
    );
    assert!(
        waited < std::time::Duration::from_secs(1),
        "the handshake read never waits on the state flock (2 s timeout): {waited:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&config_path).expect("read back"),
        "[env]\n\"A:B\" = \"x\"\n",
        "the no-rewrite read leaves the file as it is"
    );
    assert_eq!(
        std::fs::read_to_string(&pending_path).expect("read back the sidecar"),
        pending_json,
        "the no-rewrite read leaves the sidecar for the next ordinary load"
    );

    // The control: the ordinary load takes the flock to land the same sidecar,
    // so the test would fail if the fixture stopped being adoptable.
    let (tx, rx) = std::sync::mpsc::channel();
    let control_name = name.clone();
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let outcome = load_profile(&control_name);
        let _ = tx.send((started.elapsed(), outcome.is_ok()));
    });
    let (control_waited, ok) = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the control load returns after the scaled flock timeout");
    assert!(ok, "the control load still succeeds");
    assert!(
        control_waited >= std::time::Duration::from_millis(1500),
        "the control: load_profile waits on the flock: {control_waited:?}"
    );
    drop(lock);
}

// ---- `stored_login` (the on-disk drain read) ----

/// A `credentials.json` that exists but cannot be parsed proves nothing: the
/// read is unknown — a store that exists but cannot be read or parsed — never
/// "no login".
#[test]
fn stored_login_reads_a_torn_credentials_file_as_unknown() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-creds");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save_profile");
    let dir = crate::profile::profile_dir(&name).expect("profile dir");
    std::fs::write(
        dir.join("credentials.json"),
        "{\"claudeAiOauth\": {\"accessToken\": ",
    )
    .expect("write torn credentials.json");

    assert_eq!(
        crate::profile::stored_login(&name),
        crate::profile::StoredLogin::Unknown,
        "an unreadable credentials.json must not read as no login"
    );
}

/// A `config.toml` that exists but cannot be parsed proves nothing: the read
/// is unknown — a store that exists but cannot be read or parsed — never "no
/// key".
#[test]
fn stored_login_reads_a_torn_config_as_unknown() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-config");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save_profile");
    let dir = crate::profile::profile_dir(&name).expect("profile dir");
    std::fs::write(
        dir.join("config.toml"),
        "api_key = \"sk-test\"\nbase_url = [",
    )
    .expect("write torn config.toml");

    assert_eq!(
        crate::profile::stored_login(&name),
        crate::profile::StoredLogin::Unknown,
        "an unreadable config.toml must not read as no login"
    );
}

/// A `session-token.json` that exists but cannot be parsed proves nothing: the
/// read is unknown, never "no sidecar" (`session_token_status` disengages on a
/// corrupt sidecar, which is right for installing, wrong for proving absence).
#[test]
fn stored_login_reads_a_torn_sidecar_as_unknown() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-sidecar");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save_profile");
    let dir = crate::profile::profile_dir(&name).expect("profile dir");
    std::fs::write(
        dir.join("session-token.json"),
        "{\"claudeAiOauth\": {\"accessToken\": ",
    )
    .expect("write torn session-token.json");

    assert_eq!(
        crate::profile::stored_login(&name),
        crate::profile::StoredLogin::Unknown,
        "an unreadable session-token.json must not read as no login"
    );
}

/// Any readable fact proving a login wins, whatever else is unreadable: a
/// `config.toml` with a usable api key holds a login even beside a torn
/// `credentials.json`.
#[test]
fn stored_login_reads_a_torn_credentials_file_beside_a_readable_api_key_as_holding_a_login() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-beside-key");
    let mut keyed = crate::testutil::blank_profile(&name);
    keyed.api_key = Some("sk-test".to_string());
    save_profile(&keyed).expect("save_profile");
    let dir = crate::profile::profile_dir(&name).expect("profile dir");
    std::fs::write(
        dir.join("credentials.json"),
        "{\"claudeAiOauth\": {\"accessToken\": ",
    )
    .expect("write torn credentials.json");

    assert_eq!(
        crate::profile::stored_login(&name),
        crate::profile::StoredLogin::HoldsLogin,
        "a readable api key holds a login even beside an unreadable credentials.json"
    );
}

/// With no store files at all, the read proves none: every store that exists is
/// readable and holds nothing.
#[test]
fn stored_login_reads_no_files_as_holding_none() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("no-files");

    assert_eq!(
        crate::profile::stored_login(&name),
        crate::profile::StoredLogin::HoldsNone,
        "no store files prove no login"
    );
}

// ---- a torn `credentials.json` at load ----

const TORN_STORE: &str = "{\"claudeAiOauth\": {\"accessToken\": ";

fn tear_store(name: &crate::profile::ProfileName) -> std::path::PathBuf {
    let path = crate::profile::profile_dir(name)
        .expect("profile dir")
        .join("credentials.json");
    std::fs::write(&path, TORN_STORE).expect("write torn credentials.json");
    path
}

/// One unparseable store costs its own account its login and nothing else: the
/// roster loads, the torn account keeps its settings and reads logged out, and
/// the torn bytes stay on disk for a later read or a re-login.
#[test]
fn a_torn_store_loads_its_account_logged_out_beside_the_rest() {
    let _home = HomeSandbox::new();
    let torn = crate::profile::ProfileName::from("torn");
    let fine = crate::profile::ProfileName::from("fine");
    let mut torn_profile = crate::testutil::blank_profile(&torn);
    torn_profile.fallback_threshold = Some(80.0);
    torn_profile.credentials = Some(crate::testutil::oauth_pair("torn-access"));
    save_profile(&torn_profile).expect("save torn");
    let mut fine_profile = crate::testutil::blank_profile(&fine);
    fine_profile.credentials = Some(crate::testutil::oauth_pair("fine-access"));
    save_profile(&fine_profile).expect("save fine");
    save_app_state(&AppState {
        profiles: vec![torn.clone(), fine.clone()],
        ..AppState::default()
    })
    .expect("save state");
    let store = tear_store(&torn);

    let config = load_config().expect("one torn store must not fail the roster's load");

    assert_eq!(config.profiles.len(), 2, "both accounts load");
    let torn_loaded = config.find(&torn).expect("the torn account loads");
    assert!(
        torn_loaded.credentials.is_none(),
        "the torn account reads logged out"
    );
    assert!(!torn_loaded.holds_login(), "a torn store proves no login");
    assert_eq!(
        torn_loaded.fallback_threshold,
        Some(80.0),
        "the torn account keeps its config"
    );
    assert_eq!(
        config.find(&fine).and_then(|p| p.access_token()),
        Some("fine-access"),
        "the other account keeps its login"
    );
    assert_eq!(
        std::fs::read_to_string(&store).expect("read torn store"),
        TORN_STORE,
        "the load leaves the torn bytes as they were"
    );

    let without_rewrite = load_config_without_rewrite()
        .expect("the handshake's no-rewrite load must not fail on a torn store either");
    assert_eq!(without_rewrite.profiles.len(), 2);
}

/// An OAuth account whose `config.toml` also names an endpoint (and carries no
/// key of its own) loads with that endpoint dropped, so its bearer never goes
/// there. A torn store is a store that exists, so the endpoint stays dropped:
/// the load must agree with the lock-free endpoint readers, which judge by the
/// file existing.
#[test]
fn a_torn_store_keeps_an_oauth_accounts_endpoint_dropped() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("hybrid");
    let mut hybrid = crate::testutil::blank_profile(&name);
    hybrid.base_url = Some("https://api.deepseek.com/anthropic".to_string());
    hybrid.credentials = Some(crate::testutil::oauth_pair("hybrid-access"));
    save_profile(&hybrid).expect("save hybrid");
    assert_eq!(
        load_profile(&name).expect("intact load").base_url,
        None,
        "control: an intact store drops the endpoint"
    );
    tear_store(&name);

    let loaded = load_profile(&name).expect("a torn store loads");

    assert_eq!(
        loaded.base_url, None,
        "a torn store drops the endpoint as an intact one does"
    );
    assert_eq!(loaded.provider, None);
    assert!(
        matches!(
            crate::profile::stored_endpoint(&name),
            crate::profile::StoredEndpoint::Anthropic
        ),
        "the lock-free endpoint reader agrees"
    );
}

/// An account that runs on its own api key records the same spawn identity
/// whether its OAuth store reads or not: the identity of a keyed account never
/// reads the login, so a torn store must not cost a delegate's speed sample.
#[test]
fn a_torn_store_keeps_a_keyed_accounts_spawn_identity() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-spawn");
    let mut keyed = crate::testutil::blank_profile(&name);
    keyed.base_url = Some("https://api.deepseek.com/anthropic".to_string());
    keyed.api_key = Some("sk-torn-spawn".to_string());
    keyed.credentials = Some(crate::testutil::oauth_pair("torn-spawn-access"));
    save_profile(&keyed).expect("save keyed");
    let intact = crate::usage::throughput_identity_for_spawn(
        &name,
        &load_profile(&name).expect("intact load"),
    );
    assert!(
        intact.is_some(),
        "control: an intact store records an identity"
    );
    tear_store(&name);

    let loaded = load_profile(&name).expect("a torn store loads");

    assert_eq!(
        crate::usage::throughput_identity_for_spawn(&name, &loaded),
        intact,
        "a torn store leaves a keyed account's spawn identity as it was"
    );
}

/// A store that cannot be read at all (here a directory in its place) loads
/// logged out like a torn one, and the account carries the read error the
/// notice names instead of a parse failure.
#[test]
fn an_unreadable_store_loads_logged_out_and_names_the_os_error() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p1");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save p1");
    let store = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join("credentials.json");
    std::fs::create_dir(&store).expect("a directory in the store's place");

    let loaded = load_profile(&name).expect("an unreadable store loads");

    assert!(loaded.credentials.is_none(), "it reads logged out");
    // The OS renders the read error (`Is a directory (os error 21)` on unix,
    // `Access is denied. (os error 5)` on windows): read it off the same path.
    let os_error = crate::testutil::directory_read_error(&store);
    assert_eq!(
        crate::profile::unreadable_store_notice(&loaded),
        Some(format!(
            "clauth: p1: its stored login could not be read (credentials.json: {os_error}), so it shows as logged out until `clauth login p1`"
        )),
    );
    assert!(store.is_dir(), "the load leaves it as it was");
}

/// The notice for an unparseable store names the parse failure, and a loaded
/// account with a readable store has none.
#[test]
fn the_unreadable_store_notice_names_a_parse_failure() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p1");
    let mut p1 = crate::testutil::blank_profile(&name);
    p1.credentials = Some(crate::testutil::oauth_pair("p1-access"));
    save_profile(&p1).expect("save p1");
    assert_eq!(
        crate::profile::unreadable_store_notice(&load_profile(&name).expect("intact")),
        None,
        "a readable store has no notice"
    );
    tear_store(&name);

    assert_eq!(
        crate::profile::unreadable_store_notice(&load_profile(&name).expect("torn")).as_deref(),
        Some(
            "clauth: p1: its stored login could not be read (credentials.json does not parse), so it shows as logged out until `clauth login p1`"
        ),
    );
}

/// A store truncated inside a multi-byte character is a content tear, not an
/// OS read failure: the notice names a parse failure, not std's fixed
/// "stream did not contain valid UTF-8".
#[test]
fn a_store_cut_mid_utf8_names_a_parse_failure() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("p1");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save p1");
    let store = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join("credentials.json");
    // Cut inside the two-byte UTF-8 sequence for é (0xC3 0xA9): the file ends
    // mid-codepoint, so `read_to_string` fails with `InvalidData`.
    std::fs::write(&store, b"{\"claudeAiOauth\": {\"accessToken\": \"\xC3")
        .expect("write mid-UTF-8 store");

    let loaded = load_profile(&name).expect("a mid-UTF-8 store loads logged out");

    assert!(loaded.credentials.is_none(), "it reads logged out");
    assert_eq!(
        crate::profile::unreadable_store_notice(&loaded).as_deref(),
        Some(
            "clauth: p1: its stored login could not be read (credentials.json does not parse), so it shows as logged out until `clauth login p1`"
        ),
        "a mid-codepoint cut is a parse failure, not an OS read error"
    );
}

/// The torn-store notice prints at most once per account per process, however
/// many times the roster loads, and only while the CLI dispatch has enabled it.
#[test]
fn a_torn_store_notice_prints_once_per_account_per_process() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-notice-once");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save_profile");
    save_app_state(&AppState {
        profiles: vec![name.clone()],
        ..AppState::default()
    })
    .expect("save state");
    let _store = tear_store(&name);

    let capture = crate::out::ErrCapture::new();
    let guard = capture.capture_here();
    let _armed = crate::profile::LoadNoticesArmed::new();

    load_config().expect("first load");
    load_config().expect("second load");

    drop(guard);

    let expected = format!(
        "clauth: {name}: its stored login could not be read (credentials.json does not parse), so it shows as logged out until `clauth login {name}`\n"
    );
    assert_eq!(
        String::from_utf8(capture.snapshot()).expect("utf-8 stderr"),
        expected,
        "two roster loads print the notice exactly once"
    );
}

/// A torn store's reason can change between two loads of one account (a read
/// failure, then a parse failure): the torn notice keys per account, so the
/// second load prints nothing.
#[test]
fn a_torn_store_notice_prints_once_per_account_though_its_reason_changes() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-notice-reason");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save_profile");
    let store = crate::profile::profile_dir(&name)
        .expect("profile dir")
        .join("credentials.json");
    std::fs::create_dir_all(&store).expect("a directory in the store's place");
    let io_error = crate::testutil::directory_read_error(&store);

    let capture = crate::out::ErrCapture::new();
    let guard = capture.capture_here();
    let _armed = crate::profile::LoadNoticesArmed::new();

    load_profile(&name).expect("a store that is a directory still loads");
    std::fs::remove_dir(&store).expect("remove the directory");
    std::fs::write(&store, TORN_STORE).expect("write torn credentials.json");
    load_profile(&name).expect("a parse-torn store loads");

    drop(guard);

    let expected = format!(
        "clauth: {name}: its stored login could not be read (credentials.json: {io_error}), so it \
         shows as logged out until `clauth login {name}`\n"
    );
    assert_eq!(
        String::from_utf8(capture.snapshot()).expect("utf-8 stderr"),
        expected,
        "one account keeps one torn line though its reason's text moved"
    );
}

/// A stored name the roster never validated prints its bytes a name cannot
/// hold as escapes: the notice cannot drive or reorder the terminal.
#[test]
fn a_name_notice_escapes_bytes_a_name_cannot_hold() {
    let notice = crate::profile::NameNotice::of(
        &crate::profile::ProfileName::from("-\u{1b}red"),
        crate::harness::Harness::Claude,
    )
    .expect("a dash-led name is noticed");
    assert_eq!(
        notice.cli_line(),
        "clauth: -\\u{001b}red: a name starting with '-' reads as a flag, so the commands clauth \
         prints for it fail; rename it with `clauth rename -- -\\u{001b}red <new-name>`"
    );
    assert_eq!(
        notice.toast_body(),
        "-\\u{001b}red starts with '-', so the commands clauth prints for it fail\n\
         rename it on the Setup tab"
    );
}

/// A notice's remedy clause follows its roster: a claude account is renamed
/// (`clauth rename` on the CLI line, Setup in the toast), a codex account has
/// no rename and is deleted and logged in again.
/// Each surface's copy is pinned whole, so a clause cannot drift between them.
#[test]
fn a_name_notice_copy_picks_the_remedy_its_roster_has() {
    let claude = |name: &str| {
        crate::profile::NameNotice::of(
            &crate::profile::ProfileName::from(name),
            crate::harness::Harness::Claude,
        )
        .expect("a hazardous name is noticed")
    };
    let codex = |name: &str| {
        crate::profile::NameNotice::of(
            &crate::profile::ProfileName::from(name),
            crate::harness::Harness::Codex,
        )
        .expect("a hazardous name is noticed")
    };

    assert_eq!(
        claude("-x").cli_line(),
        "clauth: -x: a name starting with '-' reads as a flag, so the commands clauth prints \
         for it fail; rename it with `clauth rename -- -x <new-name>`"
    );
    assert_eq!(
        claude("-x").toast_body(),
        "-x starts with '-', so the commands clauth prints for it fail\nrename it on the Setup tab"
    );
    assert_eq!(
        codex("-c").cli_line(),
        "clauth: -c: a name starting with '-' reads as a flag, so the commands clauth prints \
         for it fail; delete it and log in again under another name"
    );
    assert_eq!(
        codex("-c").toast_body(),
        "-c starts with '-', so the commands clauth prints for it fail\ndelete it and log in \
         again under another name"
    );
    assert_eq!(
        claude("list").cli_line(),
        "clauth: list: a bare `clauth list` runs clauth's own list command, never a switch to \
         this account; switch with `clauth switch list`, or rename it with \
         `clauth rename list <new-name>`"
    );
    assert_eq!(
        claude("list").toast_body(),
        "`clauth list` runs clauth's own command, not a switch to list\nswitch with `clauth \
         switch list`, or rename it on the Setup tab"
    );
    assert_eq!(
        codex("list").cli_line(),
        "clauth: list: a bare `clauth list` runs clauth's own list command, never a switch to \
         this account; switch with `clauth switch list`, or delete it and log in again under \
         another name"
    );
    assert_eq!(
        codex("list").toast_body(),
        "`clauth list` runs clauth's own command, not a switch to list\nswitch with `clauth \
         switch list`, or delete it and log in again under another name"
    );
}

/// A torn store's notice and refusal print a stored name's bytes a name cannot
/// hold as escapes, like the name notices: neither line can drive or reorder
/// the terminal.
#[test]
fn a_torn_store_line_escapes_bytes_a_name_cannot_hold() {
    let mut profile =
        crate::testutil::blank_profile(&crate::profile::ProfileName::from("x\u{1b}[31mred"));
    profile.unreadable_credentials_store = Some(crate::profile::UnreadableStoreReason::Parse);

    assert_eq!(
        crate::profile::unreadable_store_notice(&profile).expect("a torn store notices"),
        "clauth: x\\u{001b}\\u{005b}31mred: its stored login could not be read \
         (credentials.json does not parse), so it shows as logged out until \
         `clauth login x\\u{001b}\\u{005b}31mred`"
    );
    assert_eq!(
        crate::profile::unreadable_store_refusal(&profile).expect("a torn store refuses"),
        "x\\u{001b}\\u{005b}31mred: its stored login could not be read \
         (credentials.json does not parse); log in again with \
         `clauth login x\\u{001b}\\u{005b}31mred` first, or the re-key would drop it"
    );
}

/// The load notices print only on the thread the CLI dispatch armed: a roster
/// load on a background thread (the `clauth start` watchdog's settings sync)
/// writes nothing there, and must not spend the line the foreground load still
/// owes.
#[test]
fn load_notices_print_only_on_the_arming_thread() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("-x");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save -x");
    save_app_state(&AppState {
        profiles: vec![name.clone()],
        ..AppState::default()
    })
    .expect("save state");

    let capture = crate::out::ErrCapture::new();
    let _guard = capture.capture_here();
    let _armed = crate::profile::LoadNoticesArmed::new();

    let behind = capture.clone();
    std::thread::spawn(move || {
        let _guard = behind.capture_here();
        load_config().expect("a background roster load still loads");
    })
    .join()
    .expect("the background load thread");

    let before = capture.snapshot();
    assert!(
        before.is_empty(),
        "a background load printed: {:?}",
        String::from_utf8_lossy(&before)
    );

    load_config().expect("a load on the arming thread");
    let after = capture.snapshot();
    assert_eq!(
        String::from_utf8_lossy(&after[before.len()..]),
        "clauth: -x: a name starting with '-' reads as a flag, so the commands clauth prints \
         for it fail; rename it with `clauth rename -- -x <new-name>`\n",
        "the background load must not spend the arming thread's line"
    );
}

/// The notice is off by default: a roster load no CLI dispatch armed prints
/// nothing, so the TUI's alternate screen, the daemon's log and a machine
/// channel never carry it.
#[test]
fn a_torn_store_load_without_the_notice_armed_prints_nothing() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-notice-off");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save_profile");
    save_app_state(&AppState {
        profiles: vec![name.clone()],
        ..AppState::default()
    })
    .expect("save state");
    let _store = tear_store(&name);

    let capture = crate::out::ErrCapture::new();
    let guard = capture.capture_here();

    load_config().expect("an un-armed load still loads");

    drop(guard);

    assert!(
        capture.snapshot().is_empty(),
        "an un-armed load prints nothing: {:?}",
        String::from_utf8_lossy(&capture.snapshot())
    );
}

/// A legacy `.pending` sidecar beside a torn store still adopts: the load
/// repairs `credentials.json` from the sidecar, and the account reads with the
/// pair, not as torn.
#[test]
fn a_pending_sidecar_beside_a_torn_store_adopts_and_is_not_flagged() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("torn-adopt");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save_profile");
    let store = tear_store(&name);
    let pending = profile_subpath(&name, "credentials.json.pending").expect("pending path");
    std::fs::write(
        &pending,
        serde_json::to_string(&oauth_credentials()).expect("ser creds"),
    )
    .expect("write pending sidecar");

    let loaded = load_profile(&name).expect("a torn store beside a pending sidecar loads");

    assert_eq!(
        loaded.access_token(),
        Some("tok-access"),
        "the adoptable sidecar supplies the pair"
    );
    assert!(
        loaded.unreadable_credentials_store.is_none(),
        "an adopted pair is a login, not a torn store"
    );
    assert_ne!(
        std::fs::read_to_string(&store).expect("read store"),
        TORN_STORE,
        "the adopt repairs the committed store"
    );
}

/// A torn `config.toml` line would otherwise quote the api key in the parser's
/// own message; the load renders the position alone, so the key never reaches
/// `{e:?}`/`{e:#}` on any surface.
#[test]
fn a_torn_config_toml_names_the_position_and_never_the_secret() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("c2-torn");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save_profile");
    let config_path = profile_subpath(&name, "config.toml").expect("config path");
    // `api_key = "sk-c2probe-NOTAKEY` is an unterminated string: the span sits
    // at end-of-input, so the position is line 1, column 30 (29 chars, one
    // past the last).
    std::fs::write(&config_path, "api_key = \"sk-c2probe-NOTAKEY").expect("write torn config");
    let err = load_profile(&name).expect_err("a torn config fails the load");
    let rendered = format!("{err:#}");
    assert_eq!(
        rendered,
        "failed to parse c2-torn/config.toml at line 1, column 30"
    );
    assert!(
        err.source().is_none(),
        "the parse error must not ride as a source: {err:?}"
    );
}

#[test]
fn read_toml_file_names_the_position_and_never_the_secret() {
    let _home = HomeSandbox::new();
    let clauth = crate::profile::clauth_dir().expect("clauth dir");
    crate::profile::mkdir_700(&clauth).expect("mkdir .clauth");
    let roster = clauth.join("profiles.toml");
    std::fs::write(&roster, "api_key = \"sk-c2probe-NOTAKEY").expect("write torn roster");
    let err = read_toml_file::<toml::Value>(&roster).expect_err("a torn roster fails the read");
    let rendered = format!("{err:#}");
    assert_eq!(
        rendered,
        format!("failed to parse {} at line 1, column 30", roster.display())
    );
    assert!(
        err.source().is_none(),
        "the parse error must not ride as a source: {err:?}"
    );
}

/// A token string where the `expiresAt` number belongs is a type error; the
/// position names the spot without quoting the value.
#[test]
fn read_json_file_names_the_position_and_never_the_secret() {
    let _home = HomeSandbox::new();
    let cred = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("credentials.json");
    crate::profile::mkdir_700(cred.parent().expect("parent")).expect("mkdir .clauth");
    std::fs::write(
        &cred,
        "{\"claudeAiOauth\": {\"expiresAt\": \"sk-c2probe-NOTAKEY\"}}",
    )
    .expect("write credentials");
    let err = read_json_file::<ClaudeCredentials>(&cred)
        .expect_err("a token string where a number belongs fails the read");
    let rendered = format!("{err:#}");
    assert_eq!(
        rendered,
        format!("failed to parse {} at line 1, column 52", cred.display())
    );
    assert!(
        err.source().is_none(),
        "the parse error must not ride as a source: {err:?}"
    );
}

/// A json error whose column is 0 (a whole-value type mismatch) names the line
/// alone: there is no column to point at, but the file has a line to open.
#[test]
fn read_json_file_renders_line_alone_when_the_column_is_zero() {
    let _home = HomeSandbox::new();
    let cred = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("credentials.json");
    crate::profile::mkdir_700(cred.parent().expect("parent")).expect("mkdir .clauth");
    // A top-level array where a map is expected fails with line 1, column 0.
    std::fs::write(&cred, "[{\"endpoint\": \"x\"}]").expect("write credentials");
    let err = read_json_file::<std::collections::HashMap<String, u64>>(&cred)
        .expect_err("a top-level array where a map belongs fails the read");
    let rendered = format!("{err:#}");
    assert_eq!(
        rendered,
        format!("failed to parse {} at line 1", cred.display())
    );
    assert!(
        err.source().is_none(),
        "the parse error must not ride as a source: {err:?}"
    );
}

/// A file torn right after a newline is an end-of-input error at column 0 on
/// line 2: the empty-file carve-out is line 1 column 0 alone, so this names
/// line 2 rather than rendering the bare label.
#[test]
fn read_json_file_names_the_line_for_a_file_torn_after_a_newline() {
    let _home = HomeSandbox::new();
    let cred = crate::profile::clauth_dir()
        .expect("clauth dir")
        .join("credentials.json");
    crate::profile::mkdir_700(cred.parent().expect("parent")).expect("mkdir .clauth");
    std::fs::write(&cred, "{\"a\": 1,\n").expect("write credentials");
    let err = read_json_file::<serde_json::Value>(&cred)
        .expect_err("a file torn right after a newline fails the read");
    let rendered = format!("{err:#}");
    assert_eq!(
        rendered,
        format!("failed to parse {} at line 2", cred.display())
    );
    assert!(
        err.source().is_none(),
        "the parse error must not ride as a source: {err:?}"
    );
}

/// A content writer that fails inside the open temp leaves no temp behind and
/// the target as it was.
#[test]
fn a_failing_content_writer_leaves_no_temp_and_the_target_untouched() {
    let home = HomeSandbox::new();
    let dir = home.home().join(".clauth");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("f.json");
    std::fs::write(&path, b"old").unwrap();
    let err = atomic_write_600_with(&path, |f| {
        std::io::Write::write_all(f, b"partial")?;
        Err(std::io::Error::other("full"))
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "full");
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["f.json"], "a temp stayed behind");
}

/// The same for the plain writer behind [`atomic_write`]: a failing content
/// writer passes its error through, keeps the target and leaves no temp.
#[test]
fn a_failing_plain_content_writer_leaves_no_temp_and_the_target_untouched() {
    let home = HomeSandbox::new();
    let dir = home.home().join(".claude");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    std::fs::write(&path, b"old").unwrap();
    let err = atomic_write_with(&path, |f| {
        std::io::Write::write_all(f, b"partial")?;
        Err(std::io::Error::other("full"))
    })
    .unwrap_err();
    assert_eq!(err.to_string(), "full");
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    let names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["settings.json"], "a temp stayed behind");
}

/// A write through a link that fails at the target for any cause retries at
/// the link's own path: a refused permission, a read-only file system, a full
/// disk or any other error alike. A failure at the link's own path too returns
/// that error and leaves the link and its target as they were.
#[cfg(unix)]
#[test]
fn a_link_write_falls_back_for_any_target_failure() {
    use std::io::ErrorKind;
    let home = HomeSandbox::new();
    let link = home.home().join(".claude/settings.json");
    let dir = home.home().join("dotfiles");
    let linked = dir.join("settings.json");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    for kind in [
        ErrorKind::PermissionDenied,
        ErrorKind::ReadOnlyFilesystem,
        ErrorKind::StorageFull,
        ErrorKind::Other,
    ] {
        drop(std::fs::remove_file(&link));
        std::fs::write(&linked, b"old").unwrap();
        std::os::unix::fs::symlink(&linked, &link).unwrap();
        let mut first = Some(kind);
        atomic_write_with_through_link(&link, |f| {
            if let Some(kind) = first.take() {
                return Err(std::io::Error::from(kind));
            }
            std::io::Write::write_all(f, b"new")
        })
        .unwrap_or_else(|e| panic!("{kind:?}: the retry at the link path lands: {e}"));
        let meta = std::fs::symlink_metadata(&link).unwrap();
        assert!(
            !meta.is_symlink(),
            "{kind:?}: the link is replaced by a plain file"
        );
        assert!(meta.is_file(), "{kind:?}: the write lands at the link path");
        assert_eq!(std::fs::read(&link).unwrap(), b"new", "{kind:?}");
        assert_eq!(
            std::fs::read(&linked).unwrap(),
            b"old",
            "{kind:?}: the target keeps its bytes"
        );
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["settings.json"], "{kind:?}: no temp stays behind");
    }

    drop(std::fs::remove_file(&link));
    std::os::unix::fs::symlink(&linked, &link).unwrap();
    let err = atomic_write_with_through_link(&link, |_| {
        Err(std::io::Error::from(ErrorKind::StorageFull))
    })
    .expect_err("a write failing at the link path too returns its error");
    assert_eq!(err.kind(), ErrorKind::StorageFull);
    assert!(
        std::fs::symlink_metadata(&link).unwrap().is_symlink(),
        "the link stays when both writes fail"
    );
    assert_eq!(
        std::fs::read(&linked).unwrap(),
        b"old",
        "the target keeps its bytes"
    );
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["settings.json"], "no temp stays behind");
}

/// A link the user moves while a write through it runs: the live path holds
/// what was written all the same, and the file the link moved to keeps its
/// bytes. A write that reported success over that file's old content would
/// leave a switch on the outgoing account's settings.
#[cfg(unix)]
#[test]
fn a_link_moved_during_a_write_through_it_leaves_the_write_live() {
    use std::os::unix::fs::symlink;
    let home = HomeSandbox::new();
    let link = home.home().join("settings.json");
    let [old, new] = ["old.json", "new.json"].map(|name| home.home().join(name));
    std::fs::write(&old, b"old").unwrap();
    std::fs::write(&new, b"the user's other file").unwrap();
    symlink(&old, &link).unwrap();
    let mut moved = false;
    atomic_write_with_through_link(&link, |f| {
        if !std::mem::replace(&mut moved, true) {
            std::fs::remove_file(&link)?;
            symlink(&new, &link)?;
        }
        std::io::Write::write_all(f, b"written")
    })
    .unwrap();

    assert_eq!(std::fs::read(&link).unwrap(), b"written", "the live path");
    assert_eq!(
        std::fs::read(&new).unwrap(),
        b"the user's other file",
        "the file the link moved to"
    );
}

/// A write through a link opens the file to nobody new when its replacement
/// cannot take the target's group: the group's bits would then name other
/// people, and the target's own group would read by everyone's. Where it can,
/// the group and every bit stay.
#[cfg(unix)]
#[test]
fn a_replacement_in_another_group_is_open_to_nobody_new() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    // No account of a test box is in this group.
    const FOREIGN: u32 = 4_000_000_000;
    let home = HomeSandbox::new();
    if std::fs::metadata(home.home()).unwrap().uid() == 0 {
        eprintln!("SKIPPING: running as root, which may use any group");
        return;
    }
    for (mode, narrowed) in [
        (0o660, 0o600),
        (0o640, 0o600),
        (0o664, 0o644),
        // Everyone but the group: its members must not become everyone.
        (0o604, 0o600),
    ] {
        let path = home.home().join(format!("{mode:o}"));
        let f = std::fs::File::create(&path).unwrap();
        share_like(&f, mode, FOREIGN).unwrap();
        let landed = f.metadata().unwrap();
        assert_ne!(landed.gid(), FOREIGN, "the group has to refuse the file");
        assert_eq!(landed.permissions().mode() & 0o7777, narrowed, "{mode:o}");
    }

    let own = home.home().join("own");
    let f = std::fs::File::create(&own).unwrap();
    let gid = f.metadata().unwrap().gid();
    for mode in [0o660, 0o604] {
        share_like(&f, mode, gid).unwrap();
        let landed = f.metadata().unwrap();
        assert_eq!(landed.gid(), gid);
        assert_eq!(landed.permissions().mode() & 0o7777, mode, "{mode:o}");
    }
}

/// A target in a group its writer is a member of, but which a new file would
/// not get, keeps that group and its bits through a write behind a link. An
/// account in one group only has no such file to make, and the test then
/// checks nothing.
#[cfg(unix)]
#[test]
fn a_write_through_a_link_keeps_a_group_the_writer_is_in() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink};
    let home = HomeSandbox::new();
    let link = home.home().join("settings.json");
    let linked = home.home().join("linked.json");
    std::fs::write(&linked, b"old").unwrap();
    symlink(&linked, &link).unwrap();
    let default = std::fs::metadata(&linked).unwrap().gid();
    let groups = std::process::Command::new("id").arg("-G").output().unwrap();
    let Some(shared) = String::from_utf8(groups.stdout)
        .unwrap()
        .split_whitespace()
        .filter_map(|gid| gid.parse::<u32>().ok())
        .find(|gid| *gid != default && chown(&linked, None, Some(*gid)).is_ok())
    else {
        return;
    };
    std::fs::set_permissions(&linked, std::fs::Permissions::from_mode(0o660)).unwrap();

    atomic_write_with_through_link(&link, |f| std::io::Write::write_all(f, b"new")).unwrap();

    let landed = std::fs::metadata(&linked).unwrap();
    assert_eq!(std::fs::read(&linked).unwrap(), b"new");
    assert_eq!(landed.gid(), shared, "the group stays");
    assert_eq!(landed.permissions().mode() & 0o7777, 0o660);
}

/// The temp file of a write through a link is no wider than the target when
/// its content is written, and the renamed target ends with exactly the bits
/// it had. The bits the temp is CREATED with stay unseen here: the writer gets
/// the handle after they were set again.
#[cfg(unix)]
#[test]
fn a_write_through_a_link_keeps_the_targets_permission_bits() {
    use std::os::unix::fs::PermissionsExt;
    let home = HomeSandbox::new();
    let link = home.home().join(".claude/settings.json");
    let dir = home.home().join("dotfiles");
    let linked = dir.join("settings.json");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    for mode in [0o600, 0o660] {
        drop(std::fs::remove_file(&link));
        std::fs::write(&linked, b"old").unwrap();
        std::fs::set_permissions(&linked, std::fs::Permissions::from_mode(mode)).unwrap();
        std::os::unix::fs::symlink(&linked, &link).unwrap();
        let seen = std::cell::Cell::new(0u32);
        atomic_write_with_through_link(&link, |f| {
            seen.set(f.metadata()?.permissions().mode() & 0o7777);
            std::io::Write::write_all(f, b"new")
        })
        .unwrap();
        let temp = seen.get();
        assert_eq!(temp & !mode, 0, "{mode:o}: the temp was wider ({temp:o})");
        assert!(
            std::fs::symlink_metadata(&link).unwrap().is_symlink(),
            "{mode:o}: the link stays"
        );
        assert_eq!(
            std::fs::metadata(&linked).unwrap().permissions().mode() & 0o7777,
            mode,
            "{mode:o}: the target ends with the same bits"
        );
        assert_eq!(std::fs::read(&linked).unwrap(), b"new", "{mode:o}");
    }
}

/// A sync fault planted on one path fails that path's write the way a failing
/// disk's `sync_all` does: the error propagates, the destination keeps its old
/// bytes and no temp is left. The fault is per path and one-shot, so a sibling
/// file's write never sees it and the armed path's next write lands.
#[test]
fn a_planted_sync_fault_keeps_the_old_bytes_and_leaves_no_temp() {
    sync_in_tests();
    let home = HomeSandbox::new();
    let dir = home.home().join(".clauth");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let sibling = dir.join("other.json");
    std::fs::write(&path, b"old").unwrap();

    fail_next_sync(&path);
    let err = atomic_write_600(&path, b"new").expect_err("the planted sync failure propagates");
    assert_eq!(err.to_string(), "planted sync fault");
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["settings.json"], "a temp stayed behind");

    atomic_write_600(&sibling, b"sibling").expect("the fault is per path");
    atomic_write_600(&path, b"new").expect("the fault is one-shot");
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
}

/// The synced writers and the unsynced one land the same file: the new bytes
/// over the old ones, owner-only on Unix whatever the old file's mode, and no
/// temp left beside it. The syncs run for real here ([`sync_in_tests`]), but
/// whether one reached the disk is not observable; this pins only that they
/// succeed and change nothing a reader sees.
#[test]
fn the_synced_and_the_fast_writers_land_the_same_owner_only_file() {
    sync_in_tests();
    type Writer = fn(&Path, &[u8]) -> std::io::Result<()>;
    let writers: [(&str, Writer); 4] = [
        ("atomic_write_600", |p, b| atomic_write_600(p, b)),
        ("atomic_write_600_with", |p, b| {
            atomic_write_600_with(p, |f| std::io::Write::write_all(f, b))
        }),
        ("atomic_write_600_fast", |p, b| atomic_write_600_fast(p, b)),
        ("atomic_write", |p, b| atomic_write(p, b)),
    ];
    let home = HomeSandbox::new();
    let dir = home.home().join(".clauth");
    std::fs::create_dir_all(&dir).unwrap();
    for (label, write) in writers {
        let path = dir.join(format!("{label}.json"));
        std::fs::write(&path, b"old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        write(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new", "{label}");
        #[cfg(unix)]
        if label != "atomic_write" {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{label} landed {mode:o}");
        }
    }
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "atomic_write.json",
            "atomic_write_600.json",
            "atomic_write_600_fast.json",
            "atomic_write_600_with.json",
        ],
        "a temp stayed behind"
    );
}

/// A dated write synced before its temp takes the mtime still lands carrying
/// that mtime: the sync goes through the writing handle, the date through a
/// handle of its own afterwards.
#[test]
fn a_synced_dated_write_still_lands_its_mtime() {
    sync_in_tests();
    let home = HomeSandbox::new();
    let dir = home.home().join(".clauth");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cache.json");
    std::fs::write(&path, b"old").unwrap();
    let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    atomic_write_600_dated(&path, b"new", Some(at)).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), at);
}

/// The unsynced writer stays on the files a tick rewrites and the next tick
/// rebuilds (`status.json`, `tps_cache.json`). A new call anywhere else, a
/// credential store above all, has to change this list, and so has to say why
/// that file may come back empty after a power loss. The scan reads call sites
/// by name: an alias or a function pointer to the writer is invisible to it.
#[test]
fn only_the_per_tick_rebuilt_files_take_the_unsynced_writer() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let scanned = crate::testutil::rs_files(&root);
    assert!(
        scanned.len() > 10,
        "the scan found {} files under src/ — it is not reading the crate",
        scanned.len()
    );
    let mut calls: Vec<(String, usize)> = Vec::new();
    for file in scanned {
        let text = std::fs::read_to_string(&file).unwrap();
        let n = text
            .lines()
            .map(|line| line.split("//").next().unwrap_or_default())
            .filter(|code| code.contains("atomic_write_600_fast(") && !code.contains("fn "))
            .count();
        if n > 0 {
            let rel = file.strip_prefix(&root).unwrap();
            calls.push((rel.to_string_lossy().replace('\\', "/"), n));
        }
    }
    calls.sort();
    let expected: Vec<(String, usize)> = UNSYNCED_WRITERS
        .iter()
        .map(|(module, count, _)| ((*module).to_string(), *count))
        .collect();
    assert_eq!(calls, expected, "the unsynced writer's callers moved");
}

/// The documents that name the unsynced writer's files name exactly the files
/// in `UNSYNCED_WRITERS`: `SECURITY.md`'s writes bullet, the writer's own doc
/// comment, and the scan test's above. Each text is read for the backticked
/// `.json` names it holds, in any order, so a third backticked name anywhere
/// in it reds; a bare, unbackticked name is invisible to the extractor. The
/// bullet is located by its "skip both syncs" sentence, so a reword keeps the
/// check green only while that sentence stays, and the two doc blocks by the
/// functions they document; a name in prose elsewhere in `SECURITY.md` falls
/// outside the window. The expected names come from the table the scan pins,
/// so a caller added there reds here until these documents name its file too.
#[test]
fn the_documents_name_the_same_files_as_the_unsynced_writer() {
    // Controls: the extractor reads the two in either order, flags a third,
    // and ignores a backticked path that is not a store, so a scan that read
    // nothing could not keep this green.
    assert_eq!(
        json_names("files `status.json`, `tps_cache.json`"),
        ["status.json", "tps_cache.json"]
    );
    assert_eq!(
        json_names("files `tps_cache.json`, `status.json`"),
        ["tps_cache.json", "status.json"]
    );
    assert_eq!(
        json_names("files `status.json`, `tps_attribution.json`"),
        ["status.json", "tps_attribution.json"]
    );
    assert_eq!(
        json_names("`credentials.json.staged` at `0600`"),
        Vec::<&str>::new()
    );
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let security = std::fs::read_to_string(root.join("SECURITY.md")).unwrap();
    let security_bullet = security
        .lines()
        .find(|line| line.contains("skip both syncs"))
        .expect("SECURITY.md's writes bullet");
    let profile = std::fs::read_to_string(root.join("src/profile.rs")).unwrap();
    let writer_doc = doc_comment_above(&profile, "pub(crate) fn atomic_write_600_fast(");
    let this_file = std::fs::read_to_string(root.join("tests/inline/profile.rs")).unwrap();
    let scan_doc = doc_comment_above(
        &this_file,
        "fn only_the_per_tick_rebuilt_files_take_the_unsynced_writer()",
    );
    let mut expected: Vec<&str> = UNSYNCED_WRITERS.iter().map(|(_, _, file)| *file).collect();
    expected.sort_unstable();
    expected.dedup();
    for (label, text) in [
        ("SECURITY.md", security_bullet),
        ("atomic_write_600_fast's doc comment", writer_doc.as_str()),
        ("the caller scan's doc comment", scan_doc.as_str()),
    ] {
        let mut names = json_names(text);
        names.sort_unstable();
        assert_eq!(names, expected, "{label}");
    }
}

/// The backticked names ending in `.json` that `text` holds, in order.
fn json_names(text: &str) -> Vec<&str> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .filter(|token| {
            Path::new(token)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect()
}

/// The `///` block above the line holding `anchor`, its markers stripped, its
/// attributes skipped and its lines joined.
fn doc_comment_above(text: &str, anchor: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let at = lines
        .iter()
        .position(|line| line.contains(anchor))
        .expect("the anchored line");
    let mut doc: Vec<&str> = lines[..at]
        .iter()
        .rev()
        .map(|line| line.trim())
        .take_while(|line| line.starts_with("///") || line.starts_with("#["))
        .filter(|line| line.starts_with("///"))
        .map(|line| line.trim_start_matches("///").trim())
        .collect();
    doc.reverse();
    doc.join(" ")
}

/// The unsynced writer's call sites, per module and count, and the file each
/// rebuilds. Ordered by module, as the scan sorts them.
const UNSYNCED_WRITERS: &[(&str, usize, &str)] = &[
    ("daemon/mod.rs", 2, "status.json"),
    ("usage/scheduler.rs", 1, "tps_cache.json"),
];

// ── a profile's id: what a login in flight lands by ──────────────────────────

fn create_account(name: &str) {
    let mut config = load_config().expect("config");
    crate::actions::create_blank_profile(
        &mut config,
        name.to_string(),
        None,
        Some("sk-id".to_string()),
        ModelSettings::default(),
        None,
    )
    .expect("create");
}

fn claim(name: &str) -> ProfileId {
    claim_profile_id(&ProfileName::from(name)).expect("claim")
}

/// A settings edit and a whole-profile save can land while a re-login waits on
/// the browser; each keeps the id the login claimed, so the login still lands.
/// A rename carries it to the new name.
#[test]
fn a_profile_id_survives_every_config_write_and_a_rename() {
    let _home = crate::testutil::HomeSandbox::new();
    create_account("work");
    let id = claim("work");
    let name = ProfileName::from("work");

    let mut p = load_profile(&name).expect("load");
    p.auto_start = true;
    save_profile_config(&p).expect("settings edit");
    assert_eq!(claim("work"), id, "a settings edit keeps it");

    save_profile(&p).expect("whole save");
    assert_eq!(claim("work"), id, "a whole-profile save keeps it");

    let guard = crate::actions::rotation_guard_for_mutation(&name).expect("guard");
    crate::actions::rename_profile(
        &mut load_config().expect("config"),
        &name,
        &ProfileName::from("moved"),
        &guard,
    )
    .expect("rename");
    assert_eq!(claim("moved"), id, "a rename carries it");
}

/// An older clauth does not model `id`: its saves carry it below the
/// preserved-keys marker. This clauth still reads it there, and its next save
/// renders it back as its own key.
#[test]
fn a_profile_id_an_older_save_moved_is_still_the_profile_id() {
    let _home = crate::testutil::HomeSandbox::new();
    create_account("work");
    let id = claim("work");
    let name = ProfileName::from("work");
    let path = profile_config_path(&name).expect("path");
    let raw = std::fs::read_to_string(&path).expect("read");
    let id_line = raw
        .lines()
        .find(|l| l.starts_with("id = "))
        .expect("the id line")
        .to_string();
    // Where an older save leaves a carried scalar: under the marker, before the
    // first table.
    let stripped = raw.replacen(&format!("{id_line}\n\n"), "", 1);
    let carried = format!(
        "# keys preserved from the previous file; not modelled by this clauth:\n{id_line}\n"
    );
    let moved = match stripped.find("\n[") {
        Some(at) => {
            let (head, tail) = stripped.split_at(at + 1);
            format!("{head}{carried}{tail}")
        }
        None => format!("{stripped}{carried}"),
    };
    assert!(!moved.starts_with("# clauth profile configuration\n\nid = "));
    assert_eq!(moved.matches("id = ").count(), 1);
    std::fs::write(&path, moved).expect("write");
    assert_eq!(claim("work"), id, "read where the older save left it");

    save_profile_config(&load_profile(&name).expect("load")).expect("save");
    let after = std::fs::read_to_string(&path).expect("read");
    assert_eq!(
        after.matches("id = ").count(),
        1,
        "one id, not two: {after}"
    );
    assert_eq!(claim("work"), id);
}

/// A profile an older clauth created has no id until a login starts on it;
/// the claim mints one into its `config.toml` and every later claim reads it.
#[test]
fn a_claim_mints_an_id_into_a_profile_without_one() {
    let _home = crate::testutil::HomeSandbox::new();
    create_account("work");
    let name = ProfileName::from("work");
    let path = profile_config_path(&name).expect("path");
    let raw = std::fs::read_to_string(&path).expect("read");
    let id_line = raw
        .lines()
        .find(|l| l.starts_with("id = "))
        .expect("id")
        .to_string();
    std::fs::write(&path, raw.replacen(&format!("{id_line}\n"), "", 1)).expect("strip");
    let first = claim("work");
    assert!(
        std::fs::read_to_string(&path)
            .expect("read")
            .contains("id = "),
        "the claim persisted it"
    );
    assert_eq!(claim("work"), first);
}

/// A create over a directory an earlier account left behind is a new
/// account: it gets a fresh id, never the leftover's.
#[test]
fn a_create_over_a_leftover_directory_gets_a_fresh_id() {
    let _home = crate::testutil::HomeSandbox::new();
    create_account("work");
    let old = claim("work");
    save_app_state(&AppState::default()).expect("drop the record, keep the dir");
    create_account("work");
    assert_ne!(claim("work"), old);
}

/// A `~/.claude` dir clauth creates (`sessions/`, a `projects/<slug>/`) that an
/// older build left at the umask is retightened at load: never a file inside
/// it, never through a symlink, never a dir clauth does not create. Unpinned
/// here and by its siblings: the swap race itself (a link swapped in between
/// the no-follow open and the chmod, or inside the owner-read-off fallback),
/// which no seam reaches.
#[cfg(unix)]
#[test]
fn load_config_retightens_the_claude_dirs_clauth_creates() {
    use std::os::unix::fs::PermissionsExt;

    let home = HomeSandbox::new();
    let claude = claude_dir().expect("claude_dir");
    let chmod = |p: &std::path::Path, m: u32| {
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).expect("chmod");
    };
    let mode =
        |p: &std::path::Path| std::fs::metadata(p).expect("metadata").permissions().mode() & 0o777;

    let sessions = claude.join("sessions");
    let slug = claude.join("projects").join("-home-u-repo");
    let foreign = claude.join("plugins");
    for dir in [&sessions, &slug, &foreign] {
        std::fs::create_dir_all(dir).expect("mkdir");
        chmod(dir, 0o755);
    }
    let record = sessions.join("123.json");
    std::fs::write(&record, b"{}").expect("write record");
    chmod(&record, 0o644);

    // A shared-mode link points into a tree clauth does not own.
    let outside = home.home().join("outside-paste-cache");
    std::fs::create_dir_all(&outside).expect("mkdir outside");
    chmod(&outside, 0o755);
    std::os::unix::fs::symlink(&outside, claude.join("paste-cache")).expect("symlink");

    load_config().expect("load_config");

    assert_eq!(mode(&sessions), 0o700, "sessions/ retightened");
    assert_eq!(mode(&slug), 0o700, "projects/<slug>/ retightened");
    assert_eq!(mode(&record), 0o644, "a file inside is left as found");
    assert_eq!(mode(&outside), 0o755, "a symlinked dir is never followed");
    assert_eq!(
        mode(&foreign),
        0o755,
        "a dir clauth never creates is left alone"
    );
}

/// The retighten never follows a `projects/<slug>` link: the link resolves
/// into the operator's tree and chmodding through it would restyle a dir
/// clauth does not own. The sibling retighten test pins a linked `paste-cache`;
/// this one pins the `projects/` child shape.
#[cfg(unix)]
#[test]
fn load_config_does_not_follow_a_symlinked_project_slug() {
    use std::os::unix::fs::PermissionsExt;

    let home = HomeSandbox::new();
    let claude = claude_dir().expect("claude_dir");
    std::fs::create_dir_all(claude.join("projects")).expect("mkdir projects");

    let outside = home.home().join("outside-slug");
    std::fs::create_dir_all(&outside).expect("mkdir outside");
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    std::os::unix::fs::symlink(&outside, claude.join("projects").join("-home-u-repo"))
        .expect("symlink");

    load_config().expect("load_config");

    let mode = std::fs::metadata(&outside)
        .expect("outside metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o755, "a symlinked project slug is never followed");
}

/// The retighten is non-recursive: a dir one level under `sessions/` is left
/// as found. clauth's writers create `sessions/` itself, not its children —
/// those are Claude Code's, and the session-id listing is the leak this
/// closes.
#[cfg(unix)]
#[test]
fn load_config_leaves_a_dir_nested_under_sessions_as_found() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let claude = claude_dir().expect("claude_dir");
    let sessions = claude.join("sessions");
    let nested = sessions.join("some-session-id");
    std::fs::create_dir_all(&nested).expect("mkdir nested");
    std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    load_config().expect("load_config");

    let mode =
        |p: &std::path::Path| std::fs::metadata(p).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(mode(&sessions), 0o700, "sessions/ retightened");
    assert_eq!(
        mode(&nested),
        0o755,
        "a dir one level down is left as found"
    );
}

/// A real loose `paste-cache/` is retightened too: the sibling tests pin it
/// only as a symlink, so a dropped name would leave this mode at the umask.
#[cfg(unix)]
#[test]
fn load_config_retightens_a_real_loose_paste_cache() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let paste = claude_dir().expect("claude_dir").join("paste-cache");
    std::fs::create_dir_all(&paste).expect("mkdir");
    std::fs::set_permissions(&paste, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    load_config().expect("load_config");
    let mode = std::fs::metadata(&paste)
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700, "paste-cache/ retightened");
}

/// A regular file in a retightened slot (`projects/<slug>`) is never chmodded:
/// the set covers dirs only, so dropping the dir guard would restyle a file the
/// operator owns.
#[cfg(unix)]
#[test]
fn load_config_never_chmods_a_file_in_a_retightened_slot() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let claude = claude_dir().expect("claude_dir");
    std::fs::create_dir_all(claude.join("projects")).expect("mkdir");
    let file = claude.join("projects").join("stray.json");
    std::fs::write(&file, b"{}").expect("write");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    load_config().expect("load_config");
    let mode = std::fs::symlink_metadata(&file)
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o644, "a file is never chmodded");
}

/// A linked `projects/` itself lists nothing: the listing gate refuses the link
/// before iterating, so the operator's children behind it are never restyled.
#[cfg(unix)]
#[test]
fn load_config_does_not_follow_a_linked_projects() {
    use std::os::unix::fs::PermissionsExt;

    let home = HomeSandbox::new();
    let claude = claude_dir().expect("claude_dir");
    std::fs::create_dir_all(&claude).expect("mkdir");
    let outside = home.home().join("outside-projects");
    let child = outside.join("-home-u-repo");
    std::fs::create_dir_all(&child).expect("mkdir");
    std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    std::os::unix::fs::symlink(&outside, claude.join("projects")).expect("symlink");
    load_config().expect("load_config");
    let mode = std::fs::metadata(&child)
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o755, "a linked projects/ lists nothing");
}

/// The retighten clears only group and other bits: a 0500 dir keeps its owner
/// r-x and a 0755 one reads 0700, so a narrowed mode is never widened back.
#[cfg(unix)]
#[test]
fn load_config_clears_only_group_and_other_bits() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let claude = claude_dir().expect("claude_dir");
    let narrow = claude.join("plans");
    let loose = claude.join("tasks");
    for dir in [&narrow, &loose] {
        std::fs::create_dir_all(dir).expect("mkdir");
    }
    std::fs::set_permissions(&narrow, std::fs::Permissions::from_mode(0o500)).expect("chmod");
    std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    load_config().expect("load_config");

    let mode =
        |p: &std::path::Path| std::fs::metadata(p).expect("metadata").permissions().mode() & 0o777;
    assert_eq!(mode(&narrow), 0o500, "a 0500 dir keeps its owner bits");
    assert_eq!(mode(&loose), 0o700, "a 0755 dir loses only group and other");
}

/// A 0555 dir has group and other bits set, so the retighten runs its chmod
/// branch — unlike the sibling 0500 case, which has none and never does. The
/// branch must clear only group and other, never re-add owner write.
#[cfg(unix)]
#[test]
fn load_config_a_0555_dir_never_gains_owner_write() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let plans = claude_dir().expect("claude_dir").join("plans");
    std::fs::create_dir_all(&plans).expect("mkdir");
    std::fs::set_permissions(&plans, std::fs::Permissions::from_mode(0o555)).expect("chmod");

    load_config().expect("load_config");

    let mode = std::fs::metadata(&plans)
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o500, "a 0555 dir loses group and other only");
}

/// The retighten keeps setgid as found: clearing group and other bits must not
/// strip the 02000 bit (a `mode & 0o700` mask would). The fixture check fails
/// the test if the filesystem drops setgid before `load_config` runs.
#[cfg(unix)]
#[test]
fn load_config_a_setgid_dir_keeps_setgid() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let sessions = claude_dir().expect("claude_dir").join("sessions");
    std::fs::create_dir_all(&sessions).expect("mkdir");
    std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o2755)).expect("chmod");
    let before = std::fs::metadata(&sessions)
        .expect("meta")
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(before, 0o2755, "fixture took setgid");

    load_config().expect("load_config");

    let mode = std::fs::metadata(&sessions)
        .expect("meta")
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(mode, 0o2700, "setgid stays as found");
}

/// Every top-level name in the set — the rescue's `SIDECAR_TREES` plus
/// the store-link dirs in `SHARED_STORES` — is retightened. The names are
/// hand-listed, not read from the constant, so a dropped or renamed entry reds
/// here instead of hiding in a mirrored loop.
#[cfg(unix)]
#[test]
fn load_config_retightens_every_named_claude_dir() {
    use std::os::unix::fs::PermissionsExt;

    let _home = HomeSandbox::new();
    let claude = claude_dir().expect("claude_dir");
    let names = [
        "file-history",
        "paste-cache",
        "plans",
        "session-env",
        "sessions",
        "shell-snapshots",
        "tasks",
        "todos",
        "jobs",
        "projects",
    ];
    for name in names {
        let dir = claude.join(name);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    load_config().expect("load_config");

    for name in names {
        let mode = std::fs::metadata(claude.join(name))
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700, "{name}/ retightened");
    }
}

/// A dir whose owner read bit is off but whose group and other bits are set
/// (0377) fails the no-follow open with `EACCES`, yet those bits are exactly
/// what must go: the by-path fallback clears them to 0300 instead of skipping
/// the dir.
#[cfg(unix)]
#[test]
fn load_config_retightens_a_dir_whose_owner_read_is_off() {
    use std::os::unix::fs::PermissionsExt;

    /// Hands the dir back to 0o700 before the sandbox drops, a panic included,
    /// so the tempdir's own removal can read it.
    struct RestoreDir(std::path::PathBuf);
    impl Drop for RestoreDir {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }

    let _home = HomeSandbox::new();
    let sessions = claude_dir().expect("claude_dir").join("sessions");
    std::fs::create_dir_all(&sessions).expect("mkdir");
    std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(0o377)).expect("chmod");
    let _restore = RestoreDir(sessions.clone());

    load_config().expect("load_config");

    let mode = std::fs::metadata(&sessions)
        .expect("meta")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o300, "group and other bits cleared, owner bits kept");
}

// The usage probe defaults off at 90 s: both keys render commented until set,
// and a set switch and a non-default interval render live and parse back.
#[test]
fn the_usage_probe_defaults_off_and_round_trips_through_config_toml() {
    let cfg: ProfileConfig = toml::from_str("").expect("parse empty config");
    assert!(!cfg.usage_probe);
    assert_eq!(cfg.usage_probe_interval_ms, None);

    let stock = Profile::new("p".to_string(), None, None);
    assert!(!stock.usage_probe, "a new profile does not probe");
    assert_eq!(stock.usage_probe_interval_ms, 90_000);
    let rendered = render_config_toml(&stock);
    assert!(rendered.contains("\n# usage_probe = true\n"), "{rendered}");
    assert!(
        rendered.contains(
            "\n# How often the usage probe runs, in milliseconds: 60000 to\n\
             # 450000. A value outside that range is clamped into it.\n\
             # usage_probe_interval_ms = 90000\n"
        ),
        "{rendered}"
    );
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse stock toml");
    assert!(!parsed.usage_probe);
    assert_eq!(parsed.usage_probe_interval_ms, None);

    let mut probed = Profile::new("p".to_string(), None, None);
    probed.usage_probe = true;
    probed.usage_probe_interval_ms = 120_000;
    let rendered = render_config_toml(&probed);
    assert!(rendered.contains("\nusage_probe = true\n"), "{rendered}");
    assert!(
        rendered.contains("\nusage_probe_interval_ms = 120000\n"),
        "{rendered}"
    );
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert!(parsed.usage_probe);
    assert_eq!(parsed.usage_probe_interval_ms, Some(120_000));
}

// A hand-edited probe interval loads inside 1 min ..= 7.5 min, the edges
// included, and an absent one loads as the default.
#[test]
fn a_stored_probe_interval_loads_inside_its_band() {
    let _home = HomeSandbox::new();
    let name = crate::profile::ProfileName::from("probe-interval");
    save_profile(&crate::testutil::blank_profile(&name)).expect("save_profile");
    let config_path = profile_subpath(&name, "config.toml").expect("config path");
    for (stored, loaded) in [
        (0, 60_000),
        (59_999, 60_000),
        (60_000, 60_000),
        (90_000, 90_000),
        (450_000, 450_000),
        (450_001, 450_000),
        (600_000, 450_000),
        (3_600_000, 450_000),
    ] {
        std::fs::write(
            &config_path,
            format!("usage_probe = true\nusage_probe_interval_ms = {stored}\n"),
        )
        .expect("write config.toml");
        let profile = load_profile(&name).expect("load");
        assert!(profile.usage_probe);
        assert_eq!(profile.usage_probe_interval_ms, loaded, "stored {stored}");
    }
    std::fs::write(&config_path, "usage_probe = true\n").expect("write config.toml");
    assert_eq!(
        load_profile(&name).expect("load").usage_probe_interval_ms,
        90_000,
        "absent loads as the default"
    );
}

/// The loader is where a profile gets its setup token's digest, the key a
/// refused token's durable verdict is bound to: a pairless profile loaded
/// from disk whose token the probe refused is passed over by the walks and
/// `clauth start --auto`, through the verdict the loaded digest matches.
#[test]
fn a_refused_setup_token_on_a_profile_loaded_from_disk_is_passed_over() {
    let _sb = HomeSandbox::new();
    let name = ProfileName::from("refused");
    let names = vec![name.clone(), ProfileName::from("next")];
    save_app_state(&AppState {
        active_profile: Some(name.clone()),
        profiles: names.clone(),
        fallback_chain: names,
        ..AppState::default()
    })
    .expect("persist the chain");
    let mut probed = crate::testutil::blank_profile(&name);
    crate::testutil::make_probed_account(&mut probed);
    let mut next = crate::testutil::blank_profile(&ProfileName::from("next"));
    next.credentials = Some(crate::testutil::oauth_pair("next"));
    save_profile(&next).expect("save next");
    let digest = crate::claude::installed_session_token(&name)
        .and_then(|token| crate::usage::OAuthIdentity::for_setup_token(&token).setup_token)
        .expect("the installed token's digest");
    crate::profile_cache::write_auth_expired(&name, digest);

    let config = load_config().expect("load_config");
    let (rows, picked) = crate::fallback::start_walk(
        &config,
        crate::runtime::Isolation::Shared,
        &[],
        [None, None, None],
        false,
        None,
    );
    assert_eq!(picked, Some(1), "the walk passes the refused token over");
    assert_eq!(rows[0].block, Some(crate::fallback::StartBlock::AuthBroken));
    let loaded = config.find(&name).expect("the loaded profile");
    assert_eq!(loaded.setup_token_digest, Some(digest));
    assert!(
        crate::fallback::durable_key_rejected_seed([loaded]).contains_key("refused"),
        "the verdict binds to the digest the loader read"
    );
}

/// A rotating pair whose refresh token is `refresh`.
fn chain(refresh: &str, access: &str) -> ClaudeCredentials {
    ClaudeCredentials {
        claude_ai_oauth: Some(OAuthToken {
            access_token: access.to_string(),
            refresh_token: Some(refresh.to_string()),
            expires_at: None,
            scopes: None,
            subscription_type: None,
            ..OAuthToken::default_extra()
        }),
    }
}

/// The refresh token `name`'s `credentials.json` holds, read raw.
fn raw_store_refresh(name: &str) -> Option<String> {
    let path = profile_subpath(&ProfileName::from(name), "credentials.json").expect("path");
    let creds: ClaudeCredentials = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    creds.refresh_token().map(str::to_string)
}

/// The store write refuses a chain another roster profile's store holds,
/// naming that profile; the profile rewriting its own chain, and a chain no
/// store holds, still land.
#[test]
fn a_store_write_refuses_a_chain_another_profile_holds() {
    let _home = HomeSandbox::new();
    for (name, refresh) in [("a", "rt-a"), ("b", "rt-b")] {
        let mut profile = Profile::new(name.to_string(), None, None);
        profile.credentials = Some(chain(refresh, &format!("at-{name}")));
        save_profile(&profile).expect("seed");
    }
    crate::testutil::register_names(&["a", "b"]);
    let write = |name: &str, creds: &ClaudeCredentials| {
        with_state_lock(|held| {
            write_profile_credentials(&ProfileName::from(name), Some(creds), held)
        })
    };
    let err = write("b", &chain("rt-a", "at-b-copy")).expect_err("a's chain refuses");
    assert_eq!(err.to_string(), "this login is already saved in 'a'");
    assert_eq!(raw_store_refresh("a").as_deref(), Some("rt-a"), "a's store");
    assert_eq!(raw_store_refresh("b").as_deref(), Some("rt-b"), "b's store");

    write("a", &chain("rt-a", "at-a-refreshed")).expect("a rewrites its own chain");
    write("b", &chain("rt-b-new", "at-b-new")).expect("a chain no store holds");
    assert_eq!(raw_store_refresh("a").as_deref(), Some("rt-a"), "a's store");
    assert_eq!(
        raw_store_refresh("b").as_deref(),
        Some("rt-b-new"),
        "b's store"
    );
}

/// A write into a profile's `session-token.json` sidecar never counts that
/// profile's own `credentials.json` as another holder, whether the sidecar's
/// path is spelled as the roster spells it or through a link to the profile's
/// dir (unix); another profile's store still is one.
#[test]
fn a_sidecar_store_never_counts_its_own_profile_as_another_holder() {
    let _home = HomeSandbox::new();
    for (name, refresh) in [("a", "rt-a"), ("b", "rt-b")] {
        let mut profile = Profile::new(name.to_string(), None, None);
        profile.credentials = Some(chain(refresh, &format!("at-{name}")));
        save_profile(&profile).expect("seed");
    }
    crate::testutil::register_names(&["a", "b"]);
    let a_dir = profile_dir(&ProfileName::from("a")).expect("dir");
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut sidecars = vec![a_dir.join("session-token.json")];
    #[cfg(unix)]
    {
        let link = home_dir().expect("home").join("a-dir-link");
        std::os::unix::fs::symlink(&a_dir, &link).expect("link a's dir");
        sidecars.push(link.join("session-token.json"));
    }
    for sidecar in sidecars {
        assert_eq!(
            chain_holder_elsewhere(&sidecar, &chain("rt-a", "at-a-item")).expect("roster"),
            None,
            "a's own chain at {}",
            sidecar.display()
        );
        assert_eq!(
            chain_holder_elsewhere(&sidecar, &chain("rt-b", "at-b-item")).expect("roster"),
            Some(ProfileName::from("b")),
            "b's chain at {}",
            sidecar.display()
        );
    }
}

/// Two stores already holding one chain (written before the refusal
/// existed) can each still rewrite it: the rewrite adds it to no store.
#[test]
fn a_store_already_sharing_a_chain_still_rewrites_it() {
    let _home = HomeSandbox::new();
    for name in ["a", "b"] {
        let mut profile = Profile::new(name.to_string(), None, None);
        profile.credentials = Some(chain("rt-shared", &format!("at-{name}")));
        save_profile(&profile).expect("seed");
    }
    crate::testutil::register_names(&["a", "b"]);
    with_state_lock(|held| {
        write_profile_credentials(
            &ProfileName::from("a"),
            Some(&chain("rt-shared", "at-a-stamped")),
            held,
        )
    })
    .expect("a rewrites the chain it holds");
    let stored = profile_subpath(&ProfileName::from("a"), "credentials.json").expect("path");
    let creds: ClaudeCredentials =
        serde_json::from_slice(&std::fs::read(stored).expect("read")).expect("parse");
    assert_eq!(
        creds.access_token(),
        Some("at-a-stamped"),
        "the rewrite landed"
    );
    assert_eq!(
        raw_store_refresh("b").as_deref(),
        Some("rt-shared"),
        "b's store"
    );
}

#[test]
fn the_scalar_theme_key_still_reads() {
    let state: AppState =
        toml::from_str("profiles = []\ntheme = \"compatible\"\n").expect("parses");
    assert_eq!(state.theme_tier(), Some(ThemeName::Compatible));
}

#[test]
fn the_theme_table_names_the_tier() {
    for (name, want) in [
        ("full", ThemeName::Full),
        ("compatible", ThemeName::Compatible),
    ] {
        let state: AppState =
            toml::from_str(&format!("profiles = []\n[theme]\nname = \"{name}\"\n"))
                .expect("parses");
        assert_eq!(state.theme_tier(), Some(want), "{name}");
    }
}

/// A name this build does not know leaves the tier to auto-detection and is
/// kept, so a later build that knows it still finds it after any save.
#[test]
fn an_unknown_theme_name_reads_as_unset_and_survives_a_save() {
    let mut state: AppState = toml::from_str("profiles = []\n[theme]\nname = \"dracula\"\n")
        .expect("an unknown theme name parses");
    assert_eq!(state.theme_tier(), None);
    state.auto_start_queue = true;
    let written = toml::to_string(&state).expect("serializes");
    let back: toml::Value = toml::from_str(&written).expect("reparses");
    assert_eq!(
        back.get("theme")
            .and_then(|t| t.get("name"))
            .and_then(toml::Value::as_str),
        Some("dracula"),
        "the unknown name rides an unrelated save: {written}"
    );
}

/// A save that picks no theme writes the form it read: an older clauth reads
/// only the scalar, so an unrelated save never turns it into the table.
#[test]
fn a_save_without_a_theme_pick_keeps_the_scalar_form() {
    let mut state: AppState = toml::from_str("profiles = []\ntheme = \"full\"\n").expect("parses");
    state.auto_start_queue = true;
    let written = toml::to_string(&state).expect("serializes");
    let back: toml::Value = toml::from_str(&written).expect("reparses");
    assert_eq!(
        back.get("theme").and_then(toml::Value::as_str),
        Some("full"),
        "the scalar rides an unrelated save: {written}"
    );
}

/// A pick writes the table form, never the scalar.
#[test]
fn a_theme_pick_writes_the_table_form() {
    for scalar_first in [false, true] {
        let mut state: AppState = if scalar_first {
            toml::from_str("profiles = []\ntheme = \"full\"\n").expect("parses")
        } else {
            AppState::default()
        };
        state.set_theme(ThemeName::Compatible);
        let written = toml::to_string(&state).expect("serializes");
        let back: toml::Value = toml::from_str(&written).expect("reparses");
        assert_eq!(
            back.get("theme")
                .and_then(|t| t.get("name"))
                .and_then(toml::Value::as_str),
            Some("compatible"),
            "scalar first: {scalar_first}: {written}"
        );
        let reread: AppState = toml::from_str(&written).expect("reads back");
        assert_eq!(reread.theme_tier(), Some(ThemeName::Compatible));
    }
}

/// A multi-line inline table is refused the same as a one-line one: adding a
/// subkey (c62b's shape) and removing one (c63's shape) both refuse and write
/// nothing.
#[test]
fn a_save_editing_a_multiline_inline_table_is_refused() {
    let _home = HomeSandbox::new();
    let body = "env = {\n  A = \"b\" # note\n}\nlast_resort = true\n";
    let (mut profile, path) = hand_written_config("mlinlineadd", body);
    profile.env.insert("C".to_string(), "d".to_string());
    assert_save_refused(&profile, &path, body, "env");

    let body = "env = {\n  # proxy\n  A = \"b\",\n  B = \"c\",\n}\nlast_resort = true\n";
    let (mut profile, path) = hand_written_config("mlinlineremove", body);
    profile.env.remove("A");
    assert_save_refused(&profile, &path, body, "env");
}

/// A value where a table belongs (`env = "x"`) refuses the save when the
/// profile sets an env key; the value is never edited in place.
#[test]
fn a_save_over_env_written_as_a_value_is_refused() {
    let _home = HomeSandbox::new();
    let body = "# keep\nenv = \"x\"\nlast_resort = true\n";
    let path = profile_config_path(&ProfileName::from("envvalue")).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    let mut profile = Profile::new("envvalue".to_string(), None, None);
    profile.env.insert("A".to_string(), "b".to_string());
    assert_save_refused(&profile, &path, body, "env");
}

/// `kick_timer` beside `auto_start` is one serde field written twice, so the
/// typed parse fails while `key_shape` still reads `auto_start` as a plain
/// bool. A readable inline table before it in file order must not be named:
/// the refusal names `kick_timer`, never the inline table the save leaves alone.
#[test]
fn a_refusal_names_the_kick_timer_alias_not_a_readable_inline_table_before_it() {
    let _home = HomeSandbox::new();
    let body = "env = { A = \"b\" }\nkick_timer = true\nauto_start = true\n";
    let path = profile_config_path(&ProfileName::from("aliasinline")).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    let mut profile = Profile::new("aliasinline".to_string(), None, None);
    profile.env.insert("A".to_string(), "b".to_string());
    profile.disabled = true;
    assert_save_refused(&profile, &path, body, "kick_timer");
}

/// Writes `body` as profile `name`'s `config.toml` and loads it back.
fn hand_written_config(name: &str, body: &str) -> (Profile, PathBuf) {
    let name = ProfileName::from(name);
    let path = profile_config_path(&name).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    (load_profile(&name).unwrap(), path)
}

/// A save edits `config.toml` in place: a changed value keeps the comment
/// above its key and the comment trailing its value.
#[test]
fn a_save_keeps_the_keys_and_values_decor() {
    let _home = HomeSandbox::new();
    let (mut profile, path) =
        hand_written_config("decor", "# my note\nfallback_threshold = 80  # inline\n");
    profile.fallback_threshold = Some(90.0);
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# my note\nfallback_threshold = 90.0  # inline\n"
    );
}

/// A save rewrites only the key whose value changed: an unchanged key keeps
/// its spelling (`80`, not `80.0`), an unknown key stays where it sits, and a
/// key the file never named appends at the end of its section.
#[test]
fn a_save_leaves_unknown_and_unchanged_keys_where_they_sit() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config(
        "inplace",
        "fallback_threshold = 80\nsome_future_knob = true\nlast_resort = true\n",
    );
    profile.bell_threshold = Some(90.0);
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "fallback_threshold = 80\nsome_future_knob = true\nlast_resort = true\nbell_threshold = 90.0\n"
    );
}

/// A newly set scalar lands top-level, never inside a trailing table, and the
/// hand comment above that table stays.
#[test]
fn a_new_scalar_lands_top_level_and_a_tables_comment_stays() {
    let _home = HomeSandbox::new();
    let (mut profile, path) =
        hand_written_config("toplevel", "# hand note about env\n[env]\nFOO = \"bar\"\n");
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    let parsed: ProfileConfig = toml::from_str(&after).unwrap();
    assert!(parsed.disabled, "disabled is a top-level key:\n{after}");
    assert_eq!(parsed.env.len(), 1, "[env] gained nothing:\n{after}");
    assert!(
        after.contains("# hand note about env\n[env]\nFOO = \"bar\"\n"),
        "the table and its comment stay as written:\n{after}"
    );
}

/// A table the file never held is written as a `[console]` block, never an
/// inline `console = { ... }`, and the rest of the file stays byte for byte.
#[test]
fn a_new_console_table_is_a_block_and_the_rest_of_the_file_stays() {
    let _home = HomeSandbox::new();
    let (mut profile, path) =
        hand_written_config("consoleblock", "# hand note\nfallback_threshold = 80\n");
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile_config(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.starts_with("# hand note\nfallback_threshold = 80\n"),
        "{after}"
    );
    let doc: toml_edit::DocumentMut = after.parse().unwrap();
    assert!(
        doc.get("console").is_some_and(toml_edit::Item::is_table),
        "a block table, not an inline one:\n{after}"
    );
    let parsed: ProfileConfig = toml::from_str(&after).unwrap();
    assert_eq!(parsed.console.token.as_deref(), Some("t0k"), "{after}");
}

/// Writing `auto_start` deletes its pre-rename alias `kick_timer`: left
/// behind, it would bring the old value back on the next load. The alias's
/// comment stays, since clauth never deletes a comment.
#[test]
fn a_save_writing_auto_start_drops_the_kick_timer_alias_and_keeps_its_comment() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config("alias", "# my alias note\nkick_timer = true\n");
    assert!(profile.auto_start, "the alias loads as auto_start");
    profile.auto_start = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "# my alias note\n");
}

/// Removing a key from a hand-trimmed file (no template example to return
/// to) deletes the key line alone: every comment line stays, whether the key
/// sat before another key or last in the file.
#[test]
fn removing_a_key_keeps_every_comment_line() {
    let _home = HomeSandbox::new();
    let body =
        "# Threshold docs.\nfallback_threshold = 80\n# Last-resort docs.\nlast_resort = true\n";

    let (mut profile, path) = hand_written_config("trimmed", body);
    profile.fallback_threshold = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# Threshold docs.\n# Last-resort docs.\nlast_resort = true\n"
    );

    let (mut profile, path) = hand_written_config("trimmedlast", body);
    profile.last_resort = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# Threshold docs.\nfallback_threshold = 80\n# Last-resort docs.\n"
    );
}

/// On a file shaped like the new-profile template, setting a key uncomments
/// its example where it sits, under its doc, and unsetting it turns it back
/// into the example: set-then-unset gives back the exact bytes, a hand
/// comment included.
#[test]
fn a_save_toggles_a_template_example_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("toggle".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("toggle")).unwrap();
    let original = format!("# my own note\n{}", std::fs::read_to_string(&path).unwrap());
    std::fs::write(&path, &original).unwrap();

    for (set, example, real) in [
        (
            (|p: &mut Profile| p.disabled = true) as fn(&mut Profile),
            "# disabled = true\n",
            "disabled = true\n",
        ),
        (
            |p: &mut Profile| p.fallback_threshold = Some(90.0),
            "# fallback_threshold = 95.0\n",
            "fallback_threshold = 90.0\n",
        ),
    ] {
        let mut profile = load_profile(&ProfileName::from("toggle")).unwrap();
        set(&mut profile);
        save_profile_config(&profile).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            original.replacen(example, real, 1),
            "the set uncomments {example:?} in place"
        );

        let profile = Profile::new("toggle".to_string(), None, None);
        save_profile_config(&profile).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            original,
            "the unset turns {real:?} back into its example"
        );
    }
}

/// A scalar example under its doc block that sits before a later real key is
/// replaced in place: the new key lands before the key that followed it, never
/// appended after every other root key.
#[test]
fn a_save_toggles_an_example_under_its_doc_sitting_before_a_real_key() {
    let _home = HomeSandbox::new();
    let doc = scalar_doc("fallback_threshold");
    let (mut profile, path) = hand_written_config(
        "a2doc",
        &format!("{doc}# fallback_threshold = 95.0\ndisabled = true\n"),
    );
    profile.fallback_threshold = Some(90.0);
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{doc}fallback_threshold = 90.0\ndisabled = true\n")
    );
}

/// The same toggle for a table: setting `[console]` on a template-shaped file
/// replaces its commented example block where it sits, and unsetting brings
/// the example block back byte for byte.
#[test]
fn a_save_toggles_the_console_example_block_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("tabletoggle".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("tabletoggle")).unwrap();
    let original = format!("# my own note\n{}", std::fs::read_to_string(&path).unwrap());
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("tabletoggle")).unwrap();
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile_config(&profile).unwrap();
    let example = "# [console]\n# token = \"...\"\n# site = \"international\"\n# region = \"ap-southeast-1\"\n";
    let real =
        "[console]\ntoken = \"t0k\"\nsite = \"international\"\nregion = \"ap-southeast-1\"\n";
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replacen(example, real, 1)
    );

    profile.console = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A save over a file that is not TOML refuses with the load's own parse
/// error and writes nothing: the user's bytes are never replaced by the
/// template.
#[test]
fn a_save_over_a_file_that_is_not_toml_refuses_and_writes_nothing() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("garbage");
    let path = profile_config_path(&name).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let body = "# my notes\nfallback_threshold = 9 0\nsome_future_knob = true\n";
    std::fs::write(&path, body).unwrap();
    let load_err = load_profile(&name).expect_err("the load refuses the file");
    let mut profile = Profile::new("garbage".to_string(), None, None);
    profile.disabled = true;
    let save_err = save_profile_config(&profile).expect_err("the save refuses the file");
    assert_eq!(save_err.to_string(), load_err.to_string());
    assert!(
        save_err
            .to_string()
            .starts_with("failed to parse garbage/config.toml at line 2, column "),
        "{save_err}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

/// A doc block whose first line the user edited by prefixing it is no longer
/// the key's doc: the match must start a line, so `## Disable this account`
/// never reads as `# Disable this account`, and the key appends at the end.
#[test]
fn a_doc_block_with_a_prefixed_first_line_is_not_the_keys_doc() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("prefixed".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("prefixed")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    let first = "# Disable this account: it becomes invisible to the fallback chain, the\n";
    assert_eq!(template.matches(first).count(), 1);
    let original = template.replace(first, &format!("#{first}"));
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("prefixed")).unwrap();
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{original}disabled = true\n")
    );
    profile.disabled = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A key with no example site appends at the end of its section: in a file of
/// comments alone, that is after the last comment, never above the first.
#[test]
fn an_appended_root_key_goes_after_a_comment_only_file() {
    let _home = HomeSandbox::new();
    let body = "# header\n\n# my notes\n";
    let (mut profile, path) = hand_written_config("commentsonly", body);
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{body}disabled = true\n")
    );
    profile.disabled = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

/// A doc block clauth itself wrote in an earlier version is still the key's
/// own doc: the example under it toggles in place, and the unset puts it back.
#[test]
fn an_example_under_an_earlier_clauth_doc_toggles_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("olddoc".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("olddoc")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    let current = "# 5-hour utilization percentage at/above which clauth alerts: a TUI toast,\n\
                   # plus the daemon's bell_command when one is set. Range 0..=100.\n\
                   # bell_threshold = 95.0\n";
    assert_eq!(template.matches(current).count(), 1);
    let older = "# 5-hour utilization percentage at/above which clauth fires a bell\n\
                 # notification in the overview tab. Range 0..=100.\n\
                 # bell_threshold = 95.0\n";
    let original = template.replace(current, older);
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("olddoc")).unwrap();
    profile.bell_threshold = Some(90.0);
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replace(
            "notification in the overview tab. Range 0..=100.\n# bell_threshold = 95.0\n",
            "notification in the overview tab. Range 0..=100.\nbell_threshold = 90.0\n"
        )
    );
    profile.bell_threshold = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A file v0.18.0 wrote, before the no-5-hour-limit line, still toggles
/// `auto_start` in place under its own older doc block, and unsetting gives the
/// file back byte for byte.
#[test]
fn the_v0_18_0_auto_start_doc_toggles_its_example_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("oldauto".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("oldauto")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    let current = format!(
        "{}{}",
        scalar_doc("auto_start"),
        scalar_example("auto_start")
    );
    assert_eq!(template.matches(&current).count(), 1);
    let older = "# Auto-start the 5-hour usage window for this profile. clauth fires a\n\
                 # 1-token Haiku ping at launch and on every 30s refresh while there's\n\
                 # no running window. ~0.001¢ per ping. OAuth profiles only.\n\
                 # Old name `kick_timer = true` is still accepted.\n\
                 # auto_start = true\n";
    let original = template.replace(&current, older);
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("oldauto")).unwrap();
    profile.auto_start = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replace("# auto_start = true\n", "auto_start = true\n")
    );
    profile.auto_start = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A file v0.18.1 wrote, before the `advisor` row, still toggles `[models]` in
/// place under its own older doc block, and unsetting gives the file back byte
/// for byte.
#[test]
fn the_v0_18_1_models_doc_toggles_its_example_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("oldmodels".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("oldmodels")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    let current = "# forces the subagent model (CLAUDE_CODE_SUBAGENT_MODEL); `advisor` is the\n\
                   # server-side advisor model (the `advisorModel` setting).\n\
                   # [models]\n";
    assert_eq!(template.matches(current).count(), 1);
    let older = "# forces the subagent model (CLAUDE_CODE_SUBAGENT_MODEL).\n# [models]\n";
    let original = template.replace(current, older);
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("oldmodels")).unwrap();
    profile.models.default = Some("opusplan".to_string());
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replacen(
            "# [models]\n# default = \"opusplan\"\n",
            "[models]\ndefault = \"opusplan\"\n",
            1
        )
    );
    profile.models.default = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A file written before the `[env]` doc named the put-back still toggles its
/// `[env]` example in place under that older block, and unsetting gives the
/// file back byte for byte.
#[test]
fn the_pre_put_back_env_doc_toggles_its_example_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("oldenv".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("oldenv")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    let current = "# this profile is active. A switch to another profile removes each one,\n\
                   # or puts back the value ~/.claude/settings.json held before it.\n\
                   # [env]\n";
    assert_eq!(template.matches(current).count(), 1);
    let older = "# this profile is active. Cleared on switch to another profile.\n# [env]\n";
    let original = template.replace(current, older);
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("oldenv")).unwrap();
    profile.env.insert(
        "HTTP_PROXY".to_string(),
        "http://localhost:8080".to_string(),
    );
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replacen(
            "# [env]\n# HTTP_PROXY = \"http://localhost:8080\"\n",
            "[env]\nHTTP_PROXY = \"http://localhost:8080\"\n",
            1
        )
    );
    profile.env.clear();
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A file written before the `effort` doc named the per-model level still
/// toggles `effort` in place under its own older doc block, and unsetting
/// gives the file back byte for byte.
#[test]
fn the_account_wide_effort_doc_toggles_its_example_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("oldeffort".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("oldeffort")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    let current = "# Reasoning effort for this account. With one model selected, low, medium,\n\
                   # high and xhigh set that model's level unless [model_effort] sets it.\n\
                   # Account-wide effort uses CLAUDE_CODE_EFFORT_LEVEL.\n\
                   # effort = \"high\"\n";
    assert_eq!(template.matches(current).count(), 1);
    let older = "# Per-account reasoning effort: rides env CLAUDE_CODE_EFFORT_LEVEL\n\
                 # (`effortLevel` is Claude Code's own key).\n\
                 # effort = \"high\"\n";
    let original = template.replace(current, older);
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("oldeffort")).unwrap();
    profile.effort = Some("high".to_string());
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replace("# effort = \"high\"\n", "effort = \"high\"\n")
    );
    profile.effort = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// The `advisor` row saves into `[models]` in place beside the other rows and
/// loads back, and clearing it deletes its line alone.
#[test]
fn a_save_writes_and_clears_the_advisor_row_in_place() {
    let _home = HomeSandbox::new();
    let (mut profile, path) =
        hand_written_config("madvisor", "[models]\ndefault = \"x\"  # keep\n");
    profile.models.advisor = Some("opus".to_string());
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[models]\ndefault = \"x\"  # keep\nadvisor = \"opus\"\n"
    );
    assert_eq!(
        load_profile(&ProfileName::from("madvisor"))
            .unwrap()
            .models
            .advisor
            .as_deref(),
        Some("opus")
    );
    profile.models.advisor = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[models]\ndefault = \"x\"  # keep\n"
    );
}

/// The `effort` scalar saves into the template in place: a set value
/// uncomments the example where it sits, a changed value edits its own line,
/// and clearing it turns the line back into the example so the file is byte
/// for byte the template again.
#[test]
fn a_save_writes_changes_and_clears_the_effort_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("efforttoggle".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("efforttoggle")).unwrap();
    let original = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        original.matches("# effort = \"high\"\n").count(),
        1,
        "the template holds one effort example:\n{original}"
    );

    let mut profile = load_profile(&ProfileName::from("efforttoggle")).unwrap();
    profile.effort = Some("max".to_string());
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replacen("# effort = \"high\"\n", "effort = \"max\"\n", 1)
    );

    profile.effort = Some("low".to_string());
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replacen("# effort = \"high\"\n", "effort = \"low\"\n", 1)
    );

    profile.effort = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// An `effort` line in a hand-written file keeps the comments around it and
/// the unknown key beside it through a set and a clear.
#[test]
fn an_effort_line_beside_comments_and_an_unknown_key_survives_a_save() {
    let _home = HomeSandbox::new();
    let body = "# deployment note\neffort = \"high\"  # tuned by hand\ncustom_unknown = \"keep\"\n";
    let (mut profile, path) = hand_written_config("efforthand", body);
    profile.effort = Some("max".to_string());
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# deployment note\neffort = \"max\"  # tuned by hand\ncustom_unknown = \"keep\"\n"
    );

    profile.effort = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# deployment note\n# tuned by hand\ncustom_unknown = \"keep\"\n"
    );
}

/// Every `ModelSettings` field is a `[models]` row the in-place writer edits.
/// The literal names every field, so a new one stops this test compiling until
/// it is listed here and in the writer's rows.
#[test]
fn the_models_rows_cover_every_model_setting() {
    let every = ModelSettings {
        default: Some("a".to_string()),
        opus: Some("a".to_string()),
        sonnet: Some("a".to_string()),
        haiku: Some("a".to_string()),
        fable: Some("a".to_string()),
        subagent: Some("a".to_string()),
        advisor: Some("a".to_string()),
    };
    let serialized = serde_json::to_value(&every).unwrap();
    let keys: std::collections::BTreeSet<&str> = serialized
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let rows: std::collections::BTreeSet<&str> = MODELS_FIELDS.iter().copied().collect();
    assert_eq!(keys, rows);
}

/// The current doc block of every modelled key is in that key's list of doc
/// blocks clauth has written, so a reworded doc can never drop its own.
#[test]
fn every_current_doc_block_is_among_its_keys_known_doc_blocks() {
    for key in MODELLED_SCALARS
        .iter()
        .copied()
        .chain(["console", "models", "env", "model_picker"])
    {
        assert!(
            known_doc_blocks(key)
                .iter()
                .any(|d| *d == doc_block_for(key)),
            "{key}'s current doc block is not in its known list"
        );
    }
}

/// A table set beside a hand-added root key below its example block keeps
/// that block as written (a table cannot open above a root key), and the
/// unset gives the file back byte for byte.
#[test]
fn a_table_set_below_a_hand_added_root_key_keeps_its_example_block() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("tablebelow".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("tablebelow")).unwrap();
    let original = format!(
        "{}last_resort = true\n",
        std::fs::read_to_string(&path).unwrap()
    );
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("tablebelow")).unwrap();
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile_config(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    let mut rest = after.lines();
    for line in original.lines() {
        assert!(
            rest.any(|l| l == line),
            "`{line}` is gone or out of order:\n{after}"
        );
    }
    let parsed: ProfileConfig = toml::from_str(&after).unwrap();
    assert!(parsed.last_resort, "last_resort stays a root key:\n{after}");
    assert_eq!(parsed.console.token.as_deref(), Some("t0k"));

    profile.console = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A table appended beside a root key whose prefix holds a commented example
/// block with an edited doc (no site) round-trips byte for byte: removing the
/// appended table drops its default separator, never leaves a stray blank.
#[test]
fn an_appended_table_beside_a_root_key_round_trips_byte_for_byte() {
    let _home = HomeSandbox::new();
    let edited = console_doc().replacen("international.\n", "international. (edited)\n", 1);
    assert_ne!(edited, console_doc(), "the console doc is edited");
    let body = format!("{edited}{CONSOLE_EXAMPLE}last_resort = true\n");
    let (mut profile, path) = hand_written_config("t3shape", &body);
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile_config(&profile).unwrap();
    let mut profile = load_profile(&ProfileName::from("t3shape")).unwrap();
    profile.console = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

/// Unsetting a key whose value carries a comment on its own line keeps that
/// comment, on its own line where the key was.
#[test]
fn unsetting_a_key_keeps_its_inline_comment() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config(
        "inlinecomment",
        "# c\nfallback_threshold = 80  # my inline\nlast_resort = true\n",
    );
    profile.fallback_threshold = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# c\n# my inline\nlast_resort = true\n"
    );
}

/// Clearing every key of a hand-written table drops the table, never a
/// comment: the comments inside it and the one after its header stay.
#[test]
fn clearing_a_table_keeps_every_comment_in_it() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config(
        "envcomments",
        "last_resort = true\n[env]\n# proxy for work\nA = \"b\"  # trailing\n",
    );
    profile.env.clear();
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "last_resort = true\n# proxy for work\n# trailing\n"
    );

    let (mut profile, path) = hand_written_config(
        "consolecomment",
        "last_resort = true\n[console] # my console note\ntoken = \"t\"\nsite = \"international\"\nregion = \"r\"\n",
    );
    profile.console = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "last_resort = true\n# my console note\n"
    );
}

/// The error a save over a key in a shape the writer does not edit returns,
/// as the CLI prints it after `clauth: `.
fn refusal(profile: &str, key: &str) -> String {
    format!(
        "{profile}: config.toml has `{key}` in a shape clauth cannot read; fix or remove that line, then try again"
    )
}

/// Saves `profile` over `path` holding `body`, and asserts the save is
/// refused naming `key` with the file left byte for byte.
fn assert_save_refused(profile: &Profile, path: &Path, body: &str, key: &str) {
    let err = save_profile_config(profile).expect_err("the save is refused");
    assert_eq!(err.to_string(), refusal(profile.name.as_str(), key));
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        body,
        "nothing written"
    );
}

/// A save that would edit a table written inline (`env = { ... }`) is
/// refused and writes nothing: changing, adding and removing a key alike.
#[test]
fn a_save_editing_an_inline_table_is_refused() {
    let _home = HomeSandbox::new();
    let body = "env = { A = \"b\" }\n";

    let (mut profile, path) = hand_written_config("inlineenv", body);
    profile.env.insert("A".to_string(), "c".to_string());
    assert_save_refused(&profile, &path, body, "env");

    let (mut profile, path) = hand_written_config("inlineadd", body);
    profile.env.insert("C".to_string(), "d".to_string());
    assert_save_refused(&profile, &path, body, "env");

    let body = "models = { default = \"x\", opus = \"y\" }\nlast_resort = true\n";
    let (mut profile, path) = hand_written_config("inlineclear", body);
    profile.models.default = None;
    profile.models.opus = None;
    assert_save_refused(&profile, &path, body, "models");
}

/// An inline table the save does not need to change stays as written while
/// another key is set.
#[test]
fn an_inline_table_the_save_leaves_alone_stays_as_written() {
    let _home = HomeSandbox::new();
    let body = "env = { A = \"b\" }  # env note\nlast_resort = true\n";
    let (mut profile, path) = hand_written_config("inlinekeep", body);
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{body}disabled = true\n")
    );
}

/// A save that would edit a modelled key written as a multi-line string is
/// refused and writes nothing.
#[test]
fn a_save_editing_a_multiline_string_value_is_refused() {
    let _home = HomeSandbox::new();
    let body = "base_url = \"\"\"https://a.example\"\"\"\n";
    let (mut profile, path) = hand_written_config("multibase", body);
    profile.base_url = Some("https://b.example".to_string());
    assert_save_refused(&profile, &path, body, "base_url");
}

/// A save that would edit an `effort` written as a multi-line string is
/// refused and writes nothing.
#[test]
fn a_save_editing_a_multiline_effort_is_refused() {
    let _home = HomeSandbox::new();
    let body = "effort = \"\"\"high\"\"\"\n";
    let (mut profile, path) = hand_written_config("multieffort", body);
    profile.effort = Some("max".to_string());
    assert_save_refused(&profile, &path, body, "effort");
}

/// A key clauth cannot read (a wrong type, a table where a value belongs, the
/// `kick_timer` alias beside `auto_start`) refuses the save and writes
/// nothing; it is never repaired key by key.
#[test]
fn a_save_over_a_key_clauth_cannot_read_is_refused() {
    let _home = HomeSandbox::new();
    for (name, body, key) in [
        (
            "mistyped",
            "# keep me\nfallback_threshold = \"90\"\nlast_resort = true\n",
            "fallback_threshold",
        ),
        ("wrongshape", "[disabled]\nx = 1\n", "disabled"),
        (
            "aliasboth",
            "kick_timer = true\nauto_start = true\n",
            "kick_timer",
        ),
    ] {
        let path = profile_config_path(&ProfileName::from(name)).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        let mut profile = Profile::new(name.to_string(), None, None);
        profile.fallback_threshold = Some(95.0);
        profile.disabled = true;
        assert_save_refused(&profile, &path, body, key);
    }
}

/// Clearing every modelled key of `[models]` keeps a subkey clauth does not
/// model, and the table holding it.
#[test]
fn clearing_modelled_models_keys_keeps_an_unknown_subkey() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config(
        "modelsunknown",
        "[models]\ndefault = \"x\"\nfuture = \"y\"  # keep\n",
    );
    profile.models.default = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "[models]\nfuture = \"y\"  # keep\n"
    );
}

/// On a file shaped like the new-profile template, toggling one table leaves
/// the file exactly as the template renders the new profile, whatever other
/// table is already set: no table moves, no doc line lands under the wrong
/// header, and unsetting gives the original back.
#[test]
fn toggling_a_table_beside_a_set_table_matches_the_template_render() {
    let _home = HomeSandbox::new();
    let mut base = Profile::new("tpltables".to_string(), None, None);
    base.env.insert(
        "HTTP_PROXY".to_string(),
        "http://localhost:8080".to_string(),
    );
    save_profile_config(&base).unwrap();
    let path = profile_config_path(&ProfileName::from("tpltables")).unwrap();
    let original = std::fs::read_to_string(&path).unwrap();

    let mut profile = load_profile(&ProfileName::from("tpltables")).unwrap();
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        render_config_toml(&profile),
        "console set beside env"
    );
    profile.console = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    profile.models.default = Some("opusplan".to_string());
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        render_config_toml(&profile),
        "models set beside env"
    );
    profile.models.default = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A template example counts only as a whole comment line: the same text
/// inside a longer comment is the user's prose, left as written, and the key
/// appends at the end of its section.
#[test]
fn an_example_matches_only_as_a_whole_comment_line() {
    let _home = HomeSandbox::new();
    let doc = scalar_doc("disabled");
    let prefixed = doc.replacen("# Disable", "## Disable", 1);
    assert_ne!(prefixed, doc, "the first line is prefixed");
    let body = format!("{prefixed}# disabled = true\nlast_resort = true\n");
    let (mut profile, path) = hand_written_config("examplematch", &body);
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{body}disabled = true\n")
    );
}

/// A file with CRLF line endings keeps them through a save.
#[test]
fn a_save_keeps_crlf_line_endings() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config(
        "crlf",
        "# c\r\nfallback_threshold = 80\r\nlast_resort = true\r\n",
    );
    profile.fallback_threshold = Some(90.0);
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# c\r\nfallback_threshold = 90.0\r\nlast_resort = true\r\n"
    );
}

/// A CRLF file holding a multi-line string keeps that string's own line
/// endings: a save never writes a bare carriage return, and a second save
/// writes the same bytes.
#[test]
fn a_crlf_file_with_a_multiline_string_still_parses_after_a_save() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config(
        "crlfmulti",
        "note = \"\"\"l1\r\nl2\"\"\"\r\nfallback_threshold = 80\r\n",
    );
    profile.fallback_threshold = Some(90.0);
    save_profile_config(&profile).unwrap();
    let expected = "note = \"\"\"l1\r\nl2\"\"\"\r\nfallback_threshold = 90.0\r\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
}

/// A user's own comment line that reads like a template example is prose:
/// the set uncomments the example under the key's doc block, never the
/// user's line, and the unset gives the file back.
#[test]
fn a_set_uncomments_the_example_under_its_doc_not_a_users_copy() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("usercopy".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("usercopy")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    let user = "# my notes:\n# disabled = true\n";
    let original = format!("{user}{template}");
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("usercopy")).unwrap();
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!(
            "{user}{}",
            template.replacen("# disabled = true\n", "disabled = true\n", 1)
        )
    );
    profile.disabled = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A table materialized from an example block that sits above a root key
/// never takes the comments above that block with it: the file's header
/// and the root key stay before the first table header.
#[test]
fn a_materialized_table_leaves_the_root_comments_at_the_root() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config(
        "rootcomments",
        &format!(
            "# header\n\n{}{}last_resort = true\n\n[env]\nA = \"b\"\n",
            console_doc(),
            CONSOLE_EXAMPLE
        ),
    );
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile_config(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    let root = after.split("\n[").next().unwrap();
    assert!(after.starts_with("# header\n"), "{after}");
    assert!(
        root.lines().any(|l| l == "last_resort = true"),
        "the root key stays before every table header:\n{after}"
    );
    let parsed: ProfileConfig = toml::from_str(&after).unwrap();
    assert!(parsed.last_resort, "{after}");
    assert_eq!(parsed.env.len(), 1, "{after}");
    assert_eq!(parsed.console.token.as_deref(), Some("t0k"), "{after}");
}

/// `[models]` toggles the same way `[console]` does: the template example
/// block becomes the real table where it sits, and back.
#[test]
fn a_save_toggles_the_models_example_block_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("mtoggle".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("mtoggle")).unwrap();
    let original = std::fs::read_to_string(&path).unwrap();

    let mut profile = load_profile(&ProfileName::from("mtoggle")).unwrap();
    profile.models.default = Some("opusplan".to_string());
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replacen(
            "# [models]\n# default = \"opusplan\"\n",
            "[models]\ndefault = \"opusplan\"\n",
            1
        )
    );

    profile.models.default = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// `[env]` toggles the same way: the template example block becomes the real
/// table where it sits, and unsetting brings the example block back.
#[test]
fn a_save_toggles_the_env_example_block_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("etoggle".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("etoggle")).unwrap();
    let original = std::fs::read_to_string(&path).unwrap();

    let mut profile = load_profile(&ProfileName::from("etoggle")).unwrap();
    profile.env.insert(
        "HTTP_PROXY".to_string(),
        "http://localhost:8080".to_string(),
    );
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replacen(
            "# [env]\n# HTTP_PROXY = \"http://localhost:8080\"\n",
            "[env]\nHTTP_PROXY = \"http://localhost:8080\"\n",
            1
        )
    );

    profile.env.clear();
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A table materialized without a template example is removed whole when every
/// subkey goes unset, and the file's other bytes stay.
#[test]
fn a_save_removes_a_materialized_table_when_all_subkeys_go_unset() {
    let _home = HomeSandbox::new();
    let (mut profile, path) =
        hand_written_config("consoleno", "# hand note\nfallback_threshold = 80\n");
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile_config(&profile).unwrap();
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("[console]\n"),
        "{path:?}"
    );

    profile.console = None;
    save_profile_config(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    let doc: toml_edit::DocumentMut = after.parse().unwrap();
    assert!(doc.get("console").is_none(), "{after}");
    assert!(
        after.starts_with("# hand note\nfallback_threshold = 80\n"),
        "{after}"
    );
}

/// Writing a key beside an unchanged `auto_start` leaves the pre-rename alias
/// untouched: only a set/unset of `auto_start` itself drops it.
#[test]
fn a_save_leaves_kick_timer_when_auto_start_is_unchanged() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config("aliasunch", "kick_timer = true\n");
    assert!(profile.auto_start, "the alias loads as auto_start on");
    profile.disabled = true;
    save_profile_config(&profile).unwrap();

    let after = std::fs::read_to_string(&path).unwrap();
    let table: toml::Table = after.parse().unwrap();
    assert!(table.contains_key("kick_timer"), "{after}");
    assert!(
        table.get("disabled").and_then(toml::Value::as_bool) == Some(true),
        "{after}"
    );
}

/// An example line with no doc block above it is prose even when a real key
/// follows it: the set appends the key at its section's end and leaves the
/// commented line where it sits.
#[test]
fn an_example_without_its_doc_block_stays_before_a_real_key() {
    let _home = HomeSandbox::new();
    let (mut profile, path) =
        hand_written_config("a2", "# fallback_threshold = 95.0\ndisabled = true\n");
    profile.fallback_threshold = Some(90.0);
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# fallback_threshold = 95.0\ndisabled = true\nfallback_threshold = 90.0\n"
    );
}

/// Env keys that TOML requires quoted (`A:B`, `A.B`, `has space`) round-trip
/// through the writer's key encoder.
#[test]
fn an_env_key_with_special_chars_is_quoted() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config("envquote", "");
    profile.env.insert("A:B".to_string(), "v1".to_string());
    profile.env.insert("A.B".to_string(), "v2".to_string());
    profile
        .env
        .insert("has space".to_string(), "v3".to_string());
    save_profile_config(&profile).unwrap();

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.contains("\"A:B\" = \"v1\"\n"), "{after}");
    assert!(after.contains("\"A.B\" = \"v2\"\n"), "{after}");
    assert!(after.contains("\"has space\" = \"v3\"\n"), "{after}");
}

/// A save with no `config.toml` yet writes the plain template render.
#[test]
fn a_save_over_a_missing_file_writes_the_template() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("nofile");
    let path = profile_config_path(&name).unwrap();
    let mut profile = Profile::new("nofile".to_string(), None, None);
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        render_config_toml(&profile)
    );
}

/// An example line with no template doc block above it is the user's prose,
/// however many copies the file holds: the set appends the key at the end of
/// its section and leaves every copy as written.
#[test]
fn an_example_without_its_doc_block_is_never_uncommented() {
    let _home = HomeSandbox::new();
    let body = "# disabled = true\n# disabled = true\nlast_resort = true\n";
    let (mut profile, path) = hand_written_config("twice", body);
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{body}disabled = true\n")
    );
}

/// A lookalike example in another table's leading comments, with no doc block
/// above it, stays where it is, blank line included; the new key lands at the
/// root.
#[test]
fn a_lookalike_example_in_a_tables_comments_stays_prose() {
    let _home = HomeSandbox::new();
    let body = "[env]\nA = \"b\"\n\n# disabled = true\n[models]\ndefault = \"x\"\n";
    let (mut profile, path) = hand_written_config("blankline", body);
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("disabled = true\n{body}")
    );
}

/// Once the user reworded a key's template doc block, no example line
/// is the key's own any more: a lookalike line the user wrote above the
/// template is never uncommented, nor is the template's own example; the set
/// adds one live line, and the unset gives the file back byte for byte.
#[test]
fn a_reworded_doc_block_leaves_every_example_line_as_written() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("reworded".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("reworded")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    let at = template
        .find("\n# disabled = true\n")
        .expect("the template carries the disabled example");
    let doc_line_start = template[..at].rfind('\n').map_or(0, |i| i + 1);
    let reworded = format!(
        "{}{} (edited){}",
        &template[..doc_line_start],
        &template[doc_line_start..at],
        &template[at..]
    );
    let original = format!("# my notes:\n# disabled = true\n{reworded}");
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("reworded")).unwrap();
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    let live: Vec<&str> = after.lines().filter(|l| *l == "disabled = true").collect();
    assert_eq!(live.len(), 1, "one live line:\n{after}");
    let without_live: Vec<&str> = after.lines().filter(|l| *l != "disabled = true").collect();
    assert_eq!(
        without_live,
        original.lines().collect::<Vec<_>>(),
        "every other line as written:\n{after}"
    );
    assert!(
        load_profile(&ProfileName::from("reworded"))
            .unwrap()
            .disabled
    );

    profile.disabled = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A table example whose doc block was reworded has no example site either:
/// the set appends the table at the document's end and leaves the commented
/// block as prose, as it does for a scalar.
#[test]
fn a_reworded_tables_doc_block_leaves_its_example_block_as_prose() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("rewordedtable".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("rewordedtable")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    let original = template.replacen(
        "# site: domestic | international.\n",
        "# site: domestic | international. (edited)\n",
        1,
    );
    assert_ne!(original, template, "the console doc block is edited");
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("rewordedtable")).unwrap();
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile_config(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.contains("# [console]\n# token = \"...\"\n"),
        "the commented example stays prose:\n{after}"
    );
    assert!(
        after.ends_with(
            "[console]\ntoken = \"t0k\"\nsite = \"international\"\nregion = \"ap-southeast-1\"\n"
        ),
        "the table appends at the document's end:\n{after}"
    );
    let parsed: ProfileConfig = toml::from_str(&after).unwrap();
    assert_eq!(parsed.console.token.as_deref(), Some("t0k"));
}

/// Every modelled scalar key owns a non-empty doc block and example line: the
/// exhaustive lookup must never silently yield nothing for a key the model
/// knows.
#[test]
fn every_modelled_scalar_has_a_doc_and_an_example() {
    for key in MODELLED_SCALARS {
        assert!(!scalar_doc(key).is_empty(), "{key}");
        assert!(!scalar_example(key).is_empty(), "{key}");
    }
}

/// Every modelled scalar key's kind table names that key: a key in
/// `MODELLED_SCALARS` with no `modelled_scalar` arm would be invisible to the
/// shape check the writer refuses over.
#[test]
fn every_modelled_scalar_has_a_key_kind() {
    for key in MODELLED_SCALARS {
        assert_eq!(
            modelled_scalar(key).map(|(_, name)| name),
            Some(key),
            "{key}"
        );
    }
}

/// Every scalar key a fully-set `ProfileConfig` serializes is in
/// `MODELLED_SCALARS`: a scalar field added to the model without claiming a doc
/// block and example fails this test.
#[test]
fn every_profile_config_scalar_is_modelled() {
    let config = ProfileConfig {
        base_url: Some("x".to_string()),
        api_key: Some("x".to_string()),
        auto_start: true,
        usage_probe: true,
        usage_probe_interval_ms: Some(120_000),
        env: BTreeMap::new(),
        models: ModelSettings::default(),
        effort: Some("x".to_string()),
        model_effort: BTreeMap::from([("sonnet".to_string(), "xhigh".to_string())]),
        fallback_threshold: Some(0.0),
        weekly_threshold: Some(0.0),
        last_resort: true,
        rolling_token: true,
        preferred: true,
        preferred_days: vec!["sat".to_string()],
        plan_ends: Some("2026-12-31".to_string()),
        plan_renews: Some("2026-12-15".to_string()),
        max_auto_spend: Some(0.0),
        check_weekly: Some(false),
        check_scoped: Some(false),
        check_credit_cap: Some(false),
        bell_threshold: Some(0.0),
        disabled: true,
        console: ConsoleConfig::default(),
        model_picker: Some(ModelPicker {
            replace_built_in: Some(true),
            options: vec![ModelPickerOption {
                model: "m".to_string(),
                label: Some("l".to_string()),
                description: Some("d".to_string()),
                behaves_as: Some("b".to_string()),
            }],
        }),
    };
    let serialized = toml::to_string(&config).unwrap();
    let table: toml::Table = toml::from_str(&serialized).unwrap();
    let unmodelled: Vec<&str> = table
        .iter()
        .filter(|(_, v)| !v.is_table())
        .map(|(k, _)| k.as_str())
        .filter(|k| !MODELLED_SCALARS.contains(k))
        .collect();
    assert!(
        unmodelled.is_empty(),
        "unmodelled scalar keys: {unmodelled:?}"
    );
}

/// A template-shaped file saved with CRLF line endings toggles like an LF one:
/// the set uncomments the example under its doc, the unset turns it back, and
/// every line ending stays CRLF.
#[test]
fn a_crlf_template_toggles_its_example_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("crlftoggle".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("crlftoggle")).unwrap();
    let original = std::fs::read_to_string(&path)
        .unwrap()
        .replace('\n', "\r\n");
    std::fs::write(&path, &original).unwrap();

    let mut profile = load_profile(&ProfileName::from("crlftoggle")).unwrap();
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replacen("# disabled = true\r\n", "disabled = true\r\n", 1)
    );

    profile.disabled = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// A table appended to a file that ends in a root comment goes after that
/// comment: the comment stays at the root, above the new table's header.
#[test]
fn an_appended_table_goes_after_the_files_trailing_root_comment() {
    let _home = HomeSandbox::new();
    let (mut profile, path) =
        hand_written_config("trailingroot", "last_resort = true\n# my end note\n");
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile_config(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.starts_with("last_resort = true\n# my end note\n"),
        "{after}"
    );
    let note = after.find("# my end note").unwrap();
    let header = after.find("[console]").unwrap();
    assert!(
        note < header,
        "the root comment stays above [console]:\n{after}"
    );
    let parsed: ProfileConfig = toml::from_str(&after).unwrap();
    assert!(parsed.last_resort, "{after}");
    assert_eq!(parsed.console.token.as_deref(), Some("t0k"), "{after}");
}

/// A table field added to `ProfileConfig` reds here until it is listed: the
/// table key set is pinned against the model's serialized tables, and this is
/// the only pin on a new table. `a_save_writes_every_modelled_field_from_an_empty_file`
/// checks the fields its body sets, so a field left unset there passes with
/// no writer arm. `model_picker` is listed by hand with no writer arm: a save
/// never writes it, so that test leaves the profile's picker unset, and
/// `a_save_leaves_the_model_picker_block_byte_identical` pins that a save
/// keeps the table as written.
#[test]
fn every_profile_config_table_is_modelled() {
    let config = ProfileConfig {
        base_url: Some("x".to_string()),
        api_key: Some("x".to_string()),
        auto_start: true,
        usage_probe: true,
        usage_probe_interval_ms: Some(120_000),
        env: BTreeMap::from([("A".to_string(), "b".to_string())]),
        models: ModelSettings {
            default: Some("d".to_string()),
            opus: Some("o".to_string()),
            sonnet: Some("s".to_string()),
            haiku: Some("h".to_string()),
            fable: Some("f".to_string()),
            subagent: Some("g".to_string()),
            advisor: Some("v".to_string()),
        },
        effort: Some("x".to_string()),
        model_effort: BTreeMap::from([("sonnet".to_string(), "xhigh".to_string())]),
        fallback_threshold: Some(0.0),
        weekly_threshold: Some(0.0),
        last_resort: true,
        rolling_token: true,
        preferred: true,
        preferred_days: vec!["sat".to_string()],
        plan_ends: Some("2026-12-31".to_string()),
        plan_renews: Some("2026-12-15".to_string()),
        max_auto_spend: Some(0.0),
        check_weekly: Some(false),
        check_scoped: Some(false),
        check_credit_cap: Some(false),
        bell_threshold: Some(0.0),
        disabled: true,
        console: ConsoleConfig {
            token: Some("t".to_string()),
            site: Some("international".to_string()),
            region: Some("ap-southeast-1".to_string()),
        },
        model_picker: Some(ModelPicker {
            replace_built_in: Some(true),
            options: vec![ModelPickerOption {
                model: "m".to_string(),
                label: Some("l".to_string()),
                description: Some("d".to_string()),
                behaves_as: Some("b".to_string()),
            }],
        }),
    };
    let serialized = toml::to_string(&config).unwrap();
    let table: toml::Table = toml::from_str(&serialized).unwrap();
    let mut tables: Vec<&str> = table
        .iter()
        .filter(|(_, v)| v.is_table())
        .map(|(k, _)| k.as_str())
        .collect();
    tables.sort_unstable();
    assert_eq!(
        tables,
        ["console", "env", "model_effort", "model_picker", "models"]
    );
}

/// Every field the writer's edit step handles is pinned behaviourally: an empty
/// file, a profile with every field off its default, one save, and the reloaded
/// `ProfileConfig` equals the canonical one the writer builds from that profile.
/// A field `apply_config_edits` skips stays absent on disk and the equality
/// fails. `model_picker` stays unset: no save writes it
/// (`every_profile_config_table_is_modelled`).
#[test]
fn a_save_writes_every_modelled_field_from_an_empty_file() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("fullyset");
    let path = profile_config_path(&name).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "").unwrap();

    let mut profile = Profile::new(
        "fullyset".to_string(),
        Some("https://api.example.com".to_string()),
        Some("sk-ant-test".to_string()),
    );
    profile.auto_start = true;
    profile.env = BTreeMap::from([
        ("A".to_string(), "b".to_string()),
        ("C".to_string(), "d".to_string()),
    ]);
    profile.models = ModelSettings {
        default: Some("d".to_string()),
        opus: Some("o".to_string()),
        sonnet: Some("s".to_string()),
        haiku: Some("h".to_string()),
        fable: Some("f".to_string()),
        subagent: Some("g".to_string()),
        advisor: Some("v".to_string()),
    };
    profile.effort = Some("high".to_string());
    profile.model_effort = BTreeMap::from([
        ("sonnet".to_string(), "xhigh".to_string()),
        ("claude-opus-4-5-20251101".to_string(), "medium".to_string()),
    ]);
    profile.fallback_threshold = Some(50.0);
    profile.weekly_threshold = Some(70.0);
    profile.last_resort = true;
    profile.preferred = true;
    profile.preferred_days = vec![Weekday::Sat, Weekday::Sun];
    profile.rolling_token = true;
    profile.max_auto_spend = Some(5.0);
    profile.check_weekly = false;
    profile.check_scoped = false;
    profile.check_credit_cap = false;
    profile.bell_threshold = Some(90.0);
    profile.disabled = true;
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });

    save_profile_config(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    let reloaded: ProfileConfig = toml::from_str(&after).unwrap();
    assert_eq!(reloaded, canonical_profile_config(&profile), "{after}");
}

/// A file holding a key clauth cannot read names that key, never a readable
/// key before it the save leaves alone: an inline `env` the profile keeps as
/// is is not the offender.
#[test]
fn a_refusal_names_the_unreadable_key_not_an_untouched_inline_table() {
    let _home = HomeSandbox::new();
    let body = "env = { A = \"b\" }\nfallback_threshold = \"90\"\n";
    let path = profile_config_path(&ProfileName::from("unreadablenext")).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    let mut profile = Profile::new("unreadablenext".to_string(), None, None);
    profile.env.insert("A".to_string(), "b".to_string());
    profile.disabled = true;
    assert_save_refused(&profile, &path, body, "fallback_threshold");
}

/// A key clauth cannot read refuses the save even when the save leaves that
/// key alone: the file's on-disk values are unknowable, as every load of it
/// fails too.
#[test]
fn an_unreadable_key_refuses_a_save_that_leaves_it_alone() {
    let _home = HomeSandbox::new();
    let body = "# keep me\nfallback_threshold = \"90\"\nlast_resort = true\n";
    let path = profile_config_path(&ProfileName::from("unreadablekeep")).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    let mut profile = Profile::new("unreadablekeep".to_string(), None, None);
    profile.last_resort = true;
    profile.disabled = true;
    assert_save_refused(&profile, &path, body, "fallback_threshold");
}

/// An array written across several lines is not a one-line value: a save
/// that would change it is refused, so a comment inside it is never lost.
#[test]
fn a_save_editing_a_multiline_array_is_refused() {
    let _home = HomeSandbox::new();
    let body = "preferred_days = [\n  \"sat\", # weekend\n  \"sun\",\n]\n";
    let (mut profile, path) = hand_written_config("multidays", body);
    profile.preferred_days = vec![Weekday::Mon];
    assert_save_refused(&profile, &path, body, "preferred_days");
}

/// A table written as dotted keys (`models.default = "x"`) is not a block
/// table: a save that would change it is refused, and one that leaves it
/// alone keeps it as written.
#[test]
fn a_save_editing_a_dotted_key_table_is_refused() {
    let _home = HomeSandbox::new();
    let body = "models.default = \"x\"\n";
    let (mut profile, path) = hand_written_config("dottededit", body);
    profile.models.default = Some("y".to_string());
    assert_save_refused(&profile, &path, body, "models");

    let (mut profile, path) = hand_written_config("dottedkeep", body);
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{body}disabled = true\n")
    );
}

/// A mistyped `auto_start` beside the `kick_timer` alias names `auto_start`,
/// whichever comes first: removing the alias alone would not fix the file.
#[test]
fn a_mistyped_auto_start_beside_its_alias_names_auto_start() {
    let _home = HomeSandbox::new();
    for (name, body) in [
        ("aliasfirst", "kick_timer = true\nauto_start = \"x\"\n"),
        ("aliassecond", "auto_start = \"x\"\nkick_timer = true\n"),
    ] {
        let path = profile_config_path(&ProfileName::from(name)).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        let mut profile = Profile::new(name.to_string(), None, None);
        profile.disabled = true;
        assert_save_refused(&profile, &path, body, "auto_start");
    }
}

/// A mistyped `kick_timer` alias on its own names `kick_timer`, as a mistyped
/// `auto_start` names `auto_start`.
#[test]
fn a_mistyped_kick_timer_alias_names_kick_timer() {
    let _home = HomeSandbox::new();
    let body = "kick_timer = \"x\"\n";
    let path = profile_config_path(&ProfileName::from("aliasmistyped")).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    let mut profile = Profile::new("aliasmistyped".to_string(), None, None);
    profile.disabled = true;
    assert_save_refused(&profile, &path, body, "kick_timer");
}

/// A file whose last line has no newline: an appended root key starts its own
/// line instead of joining the last comment, and the reload reads it.
#[test]
fn an_appended_key_after_a_last_line_with_no_newline_starts_its_own_line() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config("nonl", "# my config");
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# my config\ndisabled = true\n"
    );
    assert!(load_profile(&ProfileName::from("nonl")).unwrap().disabled);
}

/// The same for an appended table: its header starts its own line, and the
/// reload reads the table.
#[test]
fn an_appended_table_after_a_last_line_with_no_newline_starts_its_own_line() {
    let _home = HomeSandbox::new();
    let (mut profile, path) = hand_written_config("nonltable", "# note");
    profile.console = Some(ConsoleCredential {
        token: "t0k".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    });
    save_profile_config(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.starts_with("# note\n"), "{after}");
    assert!(after.lines().any(|l| l == "[console]"), "{after}");
    let reloaded = load_profile(&ProfileName::from("nonltable")).unwrap();
    assert_eq!(reloaded.console.map(|c| c.token), Some("t0k".to_string()));
}

/// An example whose doc block sits after a table header cannot hold a root
/// key: the key appends at the root, the block stays as written, and the unset
/// gives the file back byte for byte.
#[test]
fn an_example_inside_a_tables_area_is_no_site_for_a_root_key() {
    let _home = HomeSandbox::new();
    let body = format!(
        "[env]\nA = \"b\"\n\n{}# disabled = true\n\n[models]\ndefault = \"x\"\n",
        scalar_doc("disabled")
    );
    let (mut profile, path) = hand_written_config("intable", &body);
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("disabled = true\n{body}")
    );
    profile.disabled = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

/// Pins every key's and table's current doc block by digest. The list test
/// above cannot catch a reword, since `known_doc_blocks` starts from the very
/// `doc_block_for` it checks; a reword that forgets to keep the old text
/// strands every file's example toggle, and turns this digest red.
#[test]
fn every_current_doc_block_matches_its_pinned_digest() {
    let pinned: BTreeMap<&str, &str> = [
        (
            "base_url",
            "95d4a572b6789c4aba79697e57461e564b11df50e8be7cb7fb2a4f3afca85a22",
        ),
        (
            "api_key",
            "945c16add014d73d50c4020b935205f4ba666a25287a1c29808db1861714b9d6",
        ),
        (
            "auto_start",
            "5a5fc00860ba38dbd36ed3958c1c4816ddc4f3a25c06cd2157bfce1c6108cbfb",
        ),
        (
            "usage_probe",
            "a898cf7d8afd331066cc2c206ca1cba8faad6675795a0de79303638f706a355e",
        ),
        (
            "usage_probe_interval_ms",
            "a6156cdb012c9f83e80563b0631987388fd32c7665538888c5016443055745f0",
        ),
        (
            "fallback_threshold",
            "0c070a2c69a7845aa1f46af795972817494d8a4b3a8d5a1f5438b07c876de77c",
        ),
        (
            "weekly_threshold",
            "c15467bc285c5aa05a8623a2b62205de50e3cc2e687e56cc88a9beb4f49eccae",
        ),
        (
            "last_resort",
            "9eb0d826508b3f0c62713a70b7655fa3569ab01cc1eff2cdedafc68e3933cc8d",
        ),
        (
            "preferred",
            "21ab90245e81e1ee27e2aa344084166a32ad1e81025c9f6a7e05c702bb4cd31c",
        ),
        (
            "preferred_days",
            "fd83d4867fb64b1be1e65d7fb4b2f2e2de0a84cfe84abba1a2dc7b25b78a5cfc",
        ),
        (
            "plan_ends",
            "3ab519338145b4db500fbc0f9ea8d1460e68142d1527bca829f62ed71151cd66",
        ),
        (
            "plan_renews",
            "18a64bad58623f35933c5ace3295207f9ceff9f0fe992ed2d044ca5bf7a8e151",
        ),
        (
            "rolling_token",
            "c46cddebec5c30ab676b4d85eaaa9bc8f271d6a538e6f7d2ad1d0b04d5b8b7f6",
        ),
        (
            "max_auto_spend",
            "97f6df3ff75bfcd230c82eb74ae4e47a59de928c80ddce12917ffb375546672c",
        ),
        (
            "check_weekly",
            "c8bc09f45420250ac4fae943518ae5a23c3d3255a7ece3d90bdbeab3322f669b",
        ),
        (
            "check_scoped",
            "83c495c4a4e4454eefd6aa21f2b3332af553a89b21ee1fac55793658f795425c",
        ),
        (
            "check_credit_cap",
            "2cb02778fc772da97e63225c5cbdac1e6bde2ceb02f1989ac78e154eb991a4f7",
        ),
        (
            "bell_threshold",
            "572f681c3db92cfd56a2be24ec132c722ab7262b7c27b11bb8861e35eede469e",
        ),
        (
            "disabled",
            "c7135e357c78e98ebb2da8705ee8a860c347dced15df33b4d9c331c0b7a098e6",
        ),
        (
            "effort",
            "a0ca0deab2ea9914f17cff3cd3d401b3fb44c9b5355785a5266ff29ce3c4730e",
        ),
        (
            "console",
            "5c19e4ad7198513ecb3bb72ccdf09df4c4bb876409fc8c33f8ae07d3468095f2",
        ),
        (
            "models",
            "4a6551ff138bda9ba881637c888522937789bff1b50abb8af89719aa883393d8",
        ),
        (
            "env",
            "b1ecf434ca77d914fe3ad1493532e7c46a760ea8b3f6a1d43da92d7375921257",
        ),
        (
            "model_effort",
            "fef5875d92d9db9522d714fcfb654ec75d981c22ee5e415349741bcc3d5403b4",
        ),
        (
            "model_picker",
            "81a00007755b11e59d986ee145ba8e0d9b3442d079d921aa94be80787d76eb73",
        ),
    ]
    .into_iter()
    .collect();
    for key in MODELLED_SCALARS.iter().copied().chain([
        "console",
        "models",
        "env",
        "model_effort",
        "model_picker",
    ]) {
        let Some(&digest) = pinned.get(key) else {
            panic!("`{key}` has no pinned doc digest: add its row");
        };
        let text = doc_block_for(key);
        assert_eq!(
            hex::encode(Sha256::digest(text.as_bytes())),
            digest,
            "the `{key}` doc block changed: push the previous text onto known_doc_blocks(\"{key}\"), then update this digest"
        );
    }
}

/// Sets `disabled` over `body`, asserts the file reads `expected`, then unsets
/// it and asserts the file is `body` again, byte for byte.
fn assert_disabled_round_trip(name: &str, body: &str, expected: &str) {
    let (mut profile, path) = hand_written_config(name, body);
    profile.disabled = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    profile.disabled = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

/// An example in the text after a table's last key sits in that table's
/// area: no site for a root key, which appends at the root.
#[test]
fn an_example_after_a_tables_body_is_no_site_for_a_root_key() {
    let _home = HomeSandbox::new();
    let body = format!(
        "[env]\nA = \"b\"\n\n{}# disabled = true\n",
        scalar_doc("disabled")
    );
    assert_disabled_round_trip("aftertable", &body, &format!("disabled = true\n{body}"));
}

/// An array of tables is a header too: with `[[extra]]` first, an example
/// above `[models]` sits in a table's area and the root key appends.
#[test]
fn an_array_of_tables_first_makes_the_next_tables_prefix_a_tables_area() {
    let _home = HomeSandbox::new();
    let body = format!(
        "[[extra]]\nk = 1\n\n{}# disabled = true\n[models]\ndefault = \"x\"\n",
        scalar_doc("disabled")
    );
    assert_disabled_round_trip("aotfirst", &body, &format!("disabled = true\n{body}"));
}

/// A dotted root key (`env.A = "b"`) opens no header: an example above the
/// first real header is root level and toggles in place.
#[test]
fn a_dotted_root_key_is_not_the_first_table() {
    let _home = HomeSandbox::new();
    let doc = scalar_doc("disabled");
    let body = format!("env.A = \"b\"\n\n{doc}# disabled = true\n[models]\ndefault = \"x\"\n");
    let expected = format!("env.A = \"b\"\n\n{doc}disabled = true\n[models]\ndefault = \"x\"\n");
    assert_disabled_round_trip("dottedfirst", &body, &expected);
}

/// A file whose only header is an array of tables: the comment after its body
/// stays in the array's area and the key appends above the header.
#[test]
fn an_array_of_tables_only_file_keeps_its_trailing_comment_in_place() {
    let _home = HomeSandbox::new();
    let body = "[[extra]]\nk = 1\n# note\n";
    assert_disabled_round_trip("aotonly", body, &format!("disabled = true\n{body}"));
}

/// A file whose only table is dotted keys opens no header: the key appends
/// at the end, after the trailing comment.
#[test]
fn a_dotted_only_file_appends_the_key_after_its_trailing_comment() {
    let _home = HomeSandbox::new();
    let body = "env.A = \"b\"\n# note\n";
    assert_disabled_round_trip("dottedonly", body, &format!("{body}disabled = true\n"));
}

/// Unsetting a key whose next root item is a dotted key keeps the comment
/// above the unset key: it moves onto the dotted line, which renders it.
#[test]
fn an_unset_before_a_dotted_key_keeps_the_comment_above_it() {
    let _home = HomeSandbox::new();
    for (name, body, expected) in [
        (
            "dottednext",
            "# my note\ndisabled = true\nenv.A = \"b\"\n",
            "# my note\nenv.A = \"b\"\n",
        ),
        (
            "nesteddottednext",
            "# my note\ndisabled = true\nx.y.z = 1\n",
            "# my note\nx.y.z = 1\n",
        ),
    ] {
        let (mut profile, path) = hand_written_config(name, body);
        profile.disabled = false;
        save_profile_config(&profile).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected, "{name}");
    }
}

/// Clearing a table subkey whose next subkey is dotted keeps the comment
/// above the cleared one: it moves onto the dotted line, which renders it.
#[test]
fn clearing_a_subkey_before_a_dotted_subkey_keeps_the_comment_above_it() {
    let _home = HomeSandbox::new();
    for (name, body, expected) in [
        (
            "dottedsub",
            "[models]\n# my note\ndefault = \"x\"\nextra.x = 1\n",
            "[models]\n# my note\nextra.x = 1\n",
        ),
        (
            "nesteddottedsub",
            "[models]\n# my note\ndefault = \"x\"\nextra.y.z = 1\n",
            "[models]\n# my note\nextra.y.z = 1\n",
        ),
    ] {
        let (mut profile, path) = hand_written_config(name, body);
        profile.models.default = None;
        save_profile_config(&profile).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected, "{name}");
    }
}

/// Writes `body` as `name`'s `config.toml` and returns its path, without
/// loading it (`hand_written_config` loads, which would run the normalizing
/// write before the test looks).
fn raw_config(name: &str, body: &str) -> PathBuf {
    let path = profile_config_path(&ProfileName::from(name)).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    path
}

/// Loads `name` once more and asserts the load wrote nothing: the file's
/// mtime, pushed an hour into the past first, does not move, and its bytes
/// equal `expected`.
fn assert_next_load_writes_nothing(name: &str, path: &Path, expected: &str) {
    let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    crate::testutil::set_mtime(path, past);
    let before = std::fs::metadata(path).unwrap().modified().unwrap();
    load_profile(&ProfileName::from(name)).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
    assert_eq!(
        std::fs::metadata(path).unwrap().modified().unwrap(),
        before,
        "the second load wrote the file"
    );
}

/// `check_weekly = true` is the default spelled out: the load drops the key
/// in place, and the next load finds nothing to change.
#[test]
fn a_load_normalizes_check_weekly_true_away_and_settles() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "cw",
        "base_url = \"x\"\ncheck_weekly = true\nlast_resort = true\n",
    );
    let profile = load_profile(&ProfileName::from("cw")).unwrap();
    assert!(profile.check_weekly);
    let expected = "base_url = \"x\"\nlast_resort = true\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("cw", &path, expected);
}

/// A value the load clamps is written clamped, in place, keeping the comment
/// above it and the one trailing it.
#[test]
fn a_load_writes_a_clamped_value_in_place_and_settles() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "clamp",
        "# my line\nfallback_threshold = 120  # too high\nmax_auto_spend = -5\n",
    );
    let profile = load_profile(&ProfileName::from("clamp")).unwrap();
    assert_eq!(profile.fallback_threshold, Some(100.0));
    let expected = "# my line\nfallback_threshold = 100.0  # too high\nmax_auto_spend = 0.0\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("clamp", &path, expected);
}

/// A value the load ignores outright is commented out where it sits, as
/// typed: the file stops claiming a value clauth does not use.
#[test]
fn a_load_comments_out_an_ignored_weekly_threshold_and_settles() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "wt",
        "base_url = \"x\"\nweekly_threshold = 0.98\nlast_resort = true\n",
    );
    let profile = load_profile(&ProfileName::from("wt")).unwrap();
    assert_eq!(profile.weekly_threshold, None);
    let expected = "base_url = \"x\"\n# weekly_threshold = 0.98\nlast_resort = true\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("wt", &path, expected);
}

/// The comment-out keeps what the user typed, never the template's example:
/// under the template's own doc block, `weekly_threshold = 0.98` becomes
/// `# weekly_threshold = 0.98`, not `# weekly_threshold = 98.0`.
#[test]
fn a_commented_out_value_keeps_the_typed_text_under_the_template_doc() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("wtt".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("wtt")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    assert_eq!(template.matches("# weekly_threshold = 98.0\n").count(), 1);
    std::fs::write(
        &path,
        template.replace("# weekly_threshold = 98.0\n", "weekly_threshold = 0.98\n"),
    )
    .unwrap();
    load_profile(&ProfileName::from("wtt")).unwrap();
    let expected = template.replace("# weekly_threshold = 98.0\n", "# weekly_threshold = 0.98\n");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("wtt", &path, expected.as_str());
}

/// A typo'd weekday: the whole typed line stays above as a comment and the
/// list without the typo becomes the key.
#[test]
fn a_load_keeps_a_typoed_weekday_line_commented_above_the_fixed_one() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "days",
        "preferred_days = [\"sat\", \"Saturdy\"]\nlast_resort = true\n",
    );
    load_profile(&ProfileName::from("days")).unwrap();
    let expected = "# preferred_days = [\"sat\", \"Saturdy\"]\npreferred_days = [\"sat\"]\nlast_resort = true\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("days", &path, expected);
}

/// A `plan_ends` date reads into the profile, and the load leaves a canonical
/// line alone.
#[test]
fn a_load_reads_a_plan_ends_date_and_writes_nothing() {
    let _home = HomeSandbox::new();
    let body = "plan_ends = \"2026-11-20\"  # canceled on the 3rd\nlast_resort = true\n";
    let path = raw_config("ends", body);
    let profile = load_profile(&ProfileName::from("ends")).unwrap();
    assert_eq!(
        profile.plan_ends,
        chrono::NaiveDate::from_ymd_opt(2026, 11, 20)
    );
    assert_next_load_writes_nothing("ends", &path, body);
}

/// A `plan_ends` that is no date is commented out where it sits, as typed,
/// and the plan keeps its renewal.
#[test]
fn a_load_comments_out_an_unreadable_plan_ends() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "endstypo",
        "plan_ends = \"20/11/2026\"\nlast_resort = true\n",
    );
    let profile = load_profile(&ProfileName::from("endstypo")).unwrap();
    assert_eq!(profile.plan_ends, None);
    let expected = "# plan_ends = \"20/11/2026\"\nlast_resort = true\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("endstypo", &path, expected);
}

/// A readable date spelled without its zero padding is written back in its
/// `YYYY-MM-DD` form, in place.
#[test]
fn a_load_writes_an_unpadded_plan_ends_in_its_canonical_form() {
    let _home = HomeSandbox::new();
    let path = raw_config("endspad", "plan_ends = \"2026-12-1\"\n");
    let profile = load_profile(&ProfileName::from("endspad")).unwrap();
    assert_eq!(
        profile.plan_ends,
        chrono::NaiveDate::from_ymd_opt(2026, 12, 1)
    );
    let expected = "plan_ends = \"2026-12-01\"\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("endspad", &path, expected);
}

/// Both plan keys read a date typed unquoted (a TOML date) the same as a
/// quoted one, the load leaves either spelling as written, and a save beside
/// a bare date edits the file instead of refusing it.
#[test]
fn a_load_reads_a_plan_date_typed_bare_or_quoted() {
    let _home = HomeSandbox::new();
    for (name, body) in [
        ("bare", "plan_ends = 2026-11-20\nplan_renews = 2026-12-15\n"),
        (
            "quoted",
            "plan_ends = \"2026-11-20\"\nplan_renews = \"2026-12-15\"\n",
        ),
    ] {
        let path = raw_config(name, body);
        let profile = load_profile(&ProfileName::from(name)).unwrap();
        assert_eq!(
            (profile.plan_ends, profile.plan_renews),
            (
                chrono::NaiveDate::from_ymd_opt(2026, 11, 20),
                chrono::NaiveDate::from_ymd_opt(2026, 12, 15),
            ),
            "{name}: (plan_ends, plan_renews)"
        );
        assert_next_load_writes_nothing(name, &path, body);
    }

    let mut profile = load_profile(&ProfileName::from("bare")).unwrap();
    profile.last_resort = true;
    profile.plan_renews = chrono::NaiveDate::from_ymd_opt(2027, 1, 31);
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(profile_config_path(&ProfileName::from("bare")).unwrap()).unwrap(),
        "plan_ends = 2026-11-20\nplan_renews = \"2027-01-31\"\nlast_resort = true\n"
    );
}

/// A TOML date-time or time where a plan date belongs is no date: the load
/// comments it out where it sits, as typed, and keeps the account.
#[test]
fn a_load_comments_out_a_plan_date_typed_as_a_date_time() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "endsat",
        "plan_ends = 2026-11-20T10:00:00\nplan_renews = 07:32:00\nlast_resort = true\n",
    );
    let profile = load_profile(&ProfileName::from("endsat")).unwrap();
    assert_eq!((profile.plan_ends, profile.plan_renews), (None, None));
    let expected =
        "# plan_ends = 2026-11-20T10:00:00\n# plan_renews = 07:32:00\nlast_resort = true\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("endsat", &path, expected);
}

/// A plan date whose year is not four digits is no date: `26-12-15` is
/// commented out as typed, never read as the year 26 and written back as
/// `0026-12-15`.
#[test]
fn a_load_comments_out_a_plan_date_without_a_four_digit_year() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "shortyear",
        "plan_ends = \"26-12-15\"\nplan_renews = \"202-01-05\"\n",
    );
    let profile = load_profile(&ProfileName::from("shortyear")).unwrap();
    assert_eq!((profile.plan_ends, profile.plan_renews), (None, None));
    let expected = "# plan_ends = \"26-12-15\"\n# plan_renews = \"202-01-05\"\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("shortyear", &path, expected);
}

/// The `plan_ends` scalar saves into the template in place: a set date
/// uncomments the example where it sits, and clearing it turns the line back
/// into the example, so the file is byte for byte the template again.
#[test]
fn a_save_writes_and_clears_the_plan_ends_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("endstoggle".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("endstoggle")).unwrap();
    let original = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        original.matches("# plan_ends = \"2026-12-31\"\n").count(),
        1,
        "the template holds one plan_ends example:\n{original}"
    );

    let mut profile = load_profile(&ProfileName::from("endstoggle")).unwrap();
    profile.plan_ends = chrono::NaiveDate::from_ymd_opt(2026, 11, 20);
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replacen(
            "# plan_ends = \"2026-12-31\"\n",
            "plan_ends = \"2026-11-20\"\n",
            1
        )
    );
    assert_eq!(
        load_profile(&ProfileName::from("endstoggle"))
            .unwrap()
            .plan_ends,
        chrono::NaiveDate::from_ymd_opt(2026, 11, 20),
        "the saved date reads back"
    );

    profile.plan_ends = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// `plan_renews` reads like `plan_ends`: a canonical date stays as written, a
/// typo is commented out where it sits, and both keys save into the template
/// in place and clear back to it.
#[test]
fn plan_renews_reads_saves_and_clears_like_plan_ends() {
    let _home = HomeSandbox::new();
    let body = "plan_renews = \"2026-12-15\"  # from the billing page\n";
    let path = raw_config("renews", body);
    assert_eq!(
        load_profile(&ProfileName::from("renews"))
            .unwrap()
            .plan_renews,
        chrono::NaiveDate::from_ymd_opt(2026, 12, 15)
    );
    assert_next_load_writes_nothing("renews", &path, body);

    let path = raw_config("renewstypo", "plan_renews = \"8 dec\"\n");
    assert_eq!(
        load_profile(&ProfileName::from("renewstypo"))
            .unwrap()
            .plan_renews,
        None
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# plan_renews = \"8 dec\"\n"
    );

    save_profile_config(&Profile::new("renewstoggle".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("renewstoggle")).unwrap();
    let original = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        original.matches("# plan_renews = \"2026-12-15\"\n").count(),
        1,
        "the template holds one plan_renews example:\n{original}"
    );
    let mut profile = load_profile(&ProfileName::from("renewstoggle")).unwrap();
    profile.plan_renews = chrono::NaiveDate::from_ymd_opt(2027, 1, 31);
    profile.plan_ends = chrono::NaiveDate::from_ymd_opt(2026, 11, 20);
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original
            .replacen(
                "# plan_ends = \"2026-12-31\"\n",
                "plan_ends = \"2026-11-20\"\n",
                1
            )
            .replacen(
                "# plan_renews = \"2026-12-15\"\n",
                "plan_renews = \"2027-01-31\"\n",
                1
            )
    );
    profile.plan_renews = None;
    profile.plan_ends = None;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
}

/// Every weekday a typo: the line is just commented out, no empty list.
#[test]
fn a_load_comments_out_a_weekday_line_with_no_valid_entry() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "nodays",
        "preferred_days = [\"Saturdy\"]\nlast_resort = true\n",
    );
    load_profile(&ProfileName::from("nodays")).unwrap();
    let expected = "# preferred_days = [\"Saturdy\"]\nlast_resort = true\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("nodays", &path, expected);
}

/// A canonical hand edit stays byte for byte and the load writes nothing,
/// comments, blank lines, an unknown key and the `kick_timer` alias included.
#[test]
fn a_canonical_hand_edit_is_never_written() {
    let _home = HomeSandbox::new();
    let body = "# mine\n\nkick_timer = true\nsome_future_knob = 3\n\n[env]\nA = \"b\"  # note\n";
    let path = raw_config("canon", body);
    assert_next_load_writes_nothing("canon", &path, body);
}

/// A file the load cannot parse fails the load and is never written.
#[test]
fn an_unparseable_config_load_fails_and_writes_nothing() {
    let _home = HomeSandbox::new();
    let body = "base_url = \"x\"\nbroken [ =\n";
    let path = raw_config("unparseable", body);
    assert!(load_profile(&ProfileName::from("unparseable")).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

/// A value to normalize in a shape the writer refuses to edit (a multi-line
/// array) loads with the normalized value and leaves the file as written: the
/// load never fails over a value it can read.
#[test]
fn a_load_over_a_refused_shape_keeps_the_value_and_writes_nothing() {
    let _home = HomeSandbox::new();
    let body = "preferred_days = [\n  \"sat\",\n  \"Saturdy\",\n]\nlast_resort = true\n";
    let path = raw_config("multiline", body);
    let profile = load_profile(&ProfileName::from("multiline")).unwrap();
    assert!(profile.last_resort);
    assert_next_load_writes_nothing("multiline", &path, body);
}

/// A CRLF `config.toml` that drifts is normalized in place and stays CRLF, and
/// the next load settles.
#[test]
fn a_load_normalizes_a_crlf_file_in_place_and_keeps_crlf() {
    let _home = HomeSandbox::new();
    let path = raw_config("crlf", "base_url = \"x\"\r\nweekly_threshold = 0.98\r\n");
    let profile = load_profile(&ProfileName::from("crlf")).unwrap();
    assert_eq!(profile.weekly_threshold, None);
    let expected = "base_url = \"x\"\r\n# weekly_threshold = 0.98\r\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("crlf", &path, expected);
}

/// A non-finite threshold is ignored outright: the load comments the typed
/// value out in place and settles.
#[test]
fn a_load_comments_out_a_non_finite_threshold_in_place() {
    let _home = HomeSandbox::new();
    let path = raw_config("nan", "fallback_threshold = nan\nlast_resort = true\n");
    let profile = load_profile(&ProfileName::from("nan")).unwrap();
    assert_eq!(profile.fallback_threshold, None);
    let expected = "# fallback_threshold = nan\nlast_resort = true\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("nan", &path, expected);
}

/// The normalizing write re-reads `config.toml` under the state flock: a peer
/// write landing after the pre-flock read but before the flock is never
/// overwritten by a stale edit. Driven through the seam the load already has —
/// `maybe_rewrite_config_toml`'s `raw_config`/`profile` arguments ARE the
/// pre-flock read's products, so the test feeds them while the file has since
/// moved on.
#[test]
fn the_rmw_re_read_never_overwrites_a_peer_write() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("rmw");
    let path = raw_config("rmw", "fallback_threshold = 120\nlast_resort = true\n");
    // The pre-flock read: the load parsed `120` and clamped it to 100 in memory.
    let source = read_profile_source(&name).unwrap();
    let (stale_profile, config_path, stale_raw) = build_profile(&name, source);
    assert_eq!(stale_profile.fallback_threshold, Some(100.0));
    // A peer write lands between the pre-flock read and the flock: the operator
    // sets a canonical in-range value.
    let peer = "fallback_threshold = 85\nlast_resort = true\n";
    std::fs::write(&config_path, peer).unwrap();
    maybe_rewrite_config_toml(&config_path, &stale_raw, &stale_profile);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        peer,
        "the stale edit must not overwrite the peer's write"
    );
}

/// A peer write that still needs normalizing is edited from its own fresh
/// bytes and the profile rebuilt from them, never from the pre-flock copy:
/// the peer's comment and `last_resort = false` survive, its out-of-range
/// threshold is clamped.
#[test]
fn the_rmw_edit_uses_the_fresh_bytes_and_profile() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("rmw2");
    let path = raw_config("rmw2", "fallback_threshold = 120\nlast_resort = true\n");
    let source = read_profile_source(&name).unwrap();
    let (stale_profile, config_path, stale_raw) = build_profile(&name, source);
    let peer = "# peer note\nfallback_threshold = 130\nlast_resort = false\n";
    std::fs::write(&config_path, peer).unwrap();
    maybe_rewrite_config_toml(&config_path, &stale_raw, &stale_profile);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# peer note\nfallback_threshold = 100.0\nlast_resort = false\n"
    );
}

/// A peer write that is already canonical is never rewritten: its mtime does
/// not move.
#[test]
fn the_rmw_never_rewrites_a_canonical_peer_write() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("rmw3");
    let path = raw_config("rmw3", "fallback_threshold = 120\nlast_resort = true\n");
    let source = read_profile_source(&name).unwrap();
    let (stale_profile, config_path, stale_raw) = build_profile(&name, source);
    let peer = "fallback_threshold = 85\nlast_resort = true\n";
    std::fs::write(&config_path, peer).unwrap();
    let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    crate::testutil::set_mtime(&path, past);
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    maybe_rewrite_config_toml(&config_path, &stale_raw, &stale_profile);
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        before
    );
}

/// Commenting out an ignored value never loses it when the next root item is
/// an implicit table (`[foo.bar]` opens no `foo` header): the doc line and the
/// commented-out line stay above that header.
#[test]
fn a_comment_out_before_an_implicit_table_keeps_the_lines() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "implicitnext",
        "last_resort = true\n# my doc\nweekly_threshold = 0.98\n\n[foo.bar]\nx = 1\n",
    );
    load_profile(&ProfileName::from("implicitnext")).unwrap();
    let expected = "last_resort = true\n# my doc\n# weekly_threshold = 0.98\n\n[foo.bar]\nx = 1\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("implicitnext", &path, expected);
}

/// The save's unset keeps the comment above the unset key when the next root
/// item is an implicit table, in a table or an array of tables.
#[test]
fn an_unset_before_an_implicit_table_keeps_the_comment_above_it() {
    let _home = HomeSandbox::new();
    for (name, body, expected) in [
        (
            "implicittable",
            "# my note\ndisabled = true\n\n[foo.bar]\nx = 1\n",
            "# my note\n\n[foo.bar]\nx = 1\n",
        ),
        (
            "implicitaot",
            "# my note\ndisabled = true\n\n[[foo.bar]]\nx = 1\n",
            "# my note\n\n[[foo.bar]]\nx = 1\n",
        ),
    ] {
        let (mut profile, path) = hand_written_config(name, body);
        profile.disabled = false;
        save_profile_config(&profile).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected, "{name}");
    }
}

/// The load never edits an endpoint key it ignores for a reason outside
/// `config.toml`: a `base_url` beside a `credentials.json` holding no usable
/// key (with or without a blank `api_key`), and a `[console]` table whose
/// token is blank, stay exactly as typed, and the next load writes nothing.
#[test]
fn a_load_never_edits_an_ignored_endpoint_key() {
    let _home = HomeSandbox::new();
    for (name, body, with_store) in [
        (
            "ignoredurl",
            "base_url = \"https://x.example\"  # mine\nlast_resort = true\n",
            true,
        ),
        (
            "ignoredkey",
            "base_url = \"https://x.example\"  # mine\napi_key = \"\"\nlast_resort = true\n",
            true,
        ),
        (
            "ignoredconsole",
            "last_resort = true\n\n[console]\ntoken = \"\"\nsite = \"cn\"\nregion = \"r1\"\n",
            false,
        ),
    ] {
        let path = raw_config(name, body);
        if with_store {
            std::fs::write(path.with_file_name("credentials.json"), "{}").unwrap();
        }
        let profile = load_profile(&ProfileName::from(name)).unwrap();
        assert!(profile.last_resort, "{name}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body, "{name}");
        assert_next_load_writes_nothing(name, &path, body);
    }
}

/// An ignored endpoint key beside a value the load does normalize: only the
/// normalized value moves.
#[test]
fn a_load_normalizes_beside_an_ignored_endpoint_key() {
    let _home = HomeSandbox::new();
    let body = "base_url = \"https://x.example\"  # mine\nweekly_threshold = 0.98\n";
    let path = raw_config("ignoredbeside", body);
    std::fs::write(path.with_file_name("credentials.json"), "{}").unwrap();
    load_profile(&ProfileName::from("ignoredbeside")).unwrap();
    let expected = "base_url = \"https://x.example\"  # mine\n# weekly_threshold = 0.98\n";
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    assert_next_load_writes_nothing("ignoredbeside", &path, expected);
}

/// A save edits an endpoint key only when the profile's value differs from
/// what the on-disk file loads as: a save changing another key keeps an
/// ignored `base_url` and an ignored `[console]` table as typed.
#[test]
fn a_save_keeps_an_ignored_endpoint_key() {
    let _home = HomeSandbox::new();
    for (name, body, with_store, expected) in [
        (
            "savedurl",
            "base_url = \"https://x.example\"  # mine\nfallback_threshold = 50.0\n",
            true,
            "base_url = \"https://x.example\"  # mine\nfallback_threshold = 60.0\n",
        ),
        (
            "savedconsole",
            "fallback_threshold = 50.0\n\n[console]\ntoken = \"\"\nsite = \"cn\"\nregion = \"r1\"\n",
            false,
            "fallback_threshold = 60.0\n\n[console]\ntoken = \"\"\nsite = \"cn\"\nregion = \"r1\"\n",
        ),
    ] {
        let path = raw_config(name, body);
        if with_store {
            std::fs::write(path.with_file_name("credentials.json"), "{}").unwrap();
        }
        let mut profile = load_profile(&ProfileName::from(name)).unwrap();
        assert_eq!(profile.fallback_threshold, Some(50.0), "{name}");
        profile.fallback_threshold = Some(60.0);
        save_profile_config(&profile).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected, "{name}");
    }
}

/// A `base_url` the profile sets to a new value is still written over an
/// ignored one: the save compares against the loaded view, so a real change
/// is never mistaken for the ignored value.
#[test]
fn a_save_writes_a_new_base_url_over_an_ignored_one() {
    let _home = HomeSandbox::new();
    let path = raw_config("savednewurl", "base_url = \"https://x.example\"  # mine\n");
    std::fs::write(path.with_file_name("credentials.json"), "{}").unwrap();
    let mut profile = load_profile(&ProfileName::from("savednewurl")).unwrap();
    profile.base_url = Some("https://y.example".to_owned());
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "base_url = \"https://y.example\"  # mine\n"
    );
}

/// A logout's save judges an ignored `base_url` against the login state the
/// file had before the save, so the typed line stays and the next load,
/// with no store left, reads it.
#[test]
fn a_logout_keeps_an_ignored_base_url() {
    let _home = HomeSandbox::new();
    let body = "base_url = \"https://x.example\"  # mine\nlast_resort = true\n";
    let path = raw_config("logoutkeep", body);
    std::fs::write(path.with_file_name("credentials.json"), "{}").unwrap();
    let mut profile = load_profile(&ProfileName::from("logoutkeep")).unwrap();
    assert_eq!(profile.base_url, None);
    profile.credentials = None;
    save_profile(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
    assert_eq!(
        load_profile(&ProfileName::from("logoutkeep"))
            .unwrap()
            .base_url
            .as_deref(),
        Some("https://x.example")
    );
}

/// A logout through the real action, then an unrelated toggle on the same
/// in-memory profile, keeps the typed `base_url`: the profile follows the disk
/// after the logout, so the toggle never reads the old ignore as a cleared URL.
#[test]
fn a_logout_then_a_toggle_keeps_an_ignored_base_url() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "lt",
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\n",
    );
    std::fs::write(path.with_file_name("credentials.json"), "{}").unwrap();
    crate::testutil::register_names(&["lt"]);
    let name = ProfileName::from("lt");
    let mut config = load_config().unwrap();
    crate::actions::clear_profile_credentials(
        &mut config,
        &name,
        crate::actions::UnsavedLoginAnswer::Unasked,
    )
    .unwrap();
    let p = config.find_mut(&name).unwrap();
    p.check_weekly = false;
    save_profile_config(p).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\ncheck_weekly = false\n"
    );
    assert_eq!(
        load_profile(&name).unwrap().base_url.as_deref(),
        Some("https://x.example")
    );
}

/// A login over a live keyless `base_url` keeps the typed line: ignored while
/// the login exists, live again once the store is gone.
#[test]
fn a_login_keeps_a_live_keyless_base_url() {
    let _home = HomeSandbox::new();
    let body = "base_url = \"http://127.0.0.1:1234\"\nlast_resort = true\n";
    let path = raw_config("loginkeep", body);
    let name = ProfileName::from("loginkeep");
    let mut profile = load_profile(&name).unwrap();
    assert_eq!(profile.base_url.as_deref(), Some("http://127.0.0.1:1234"));
    crate::lock::with_state_lock(|held| {
        profile.set_credentials(Some(serde_json::from_str("{}").unwrap()), held);
        Ok(())
    })
    .unwrap();
    save_profile(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
    assert_eq!(load_profile(&name).unwrap().base_url, None);
    std::fs::remove_file(path.with_file_name("credentials.json")).unwrap();
    assert_eq!(
        load_profile(&name).unwrap().base_url.as_deref(),
        Some("http://127.0.0.1:1234")
    );
}

/// A login adopted in-process over a keyless live `base_url` routes the
/// account to Anthropic for the rest of that process: switching away and back
/// writes no `ANTHROPIC_BASE_URL`, as a fresh process would not.
#[test]
fn an_adopted_login_over_a_keyless_url_never_routes_to_it() {
    let _home = HomeSandbox::new();
    raw_config(
        "e",
        "base_url = 'http://127.0.0.1:1234'  # mine\nlast_resort = true\n",
    );
    let mut o = Profile::new("o".to_string(), None, None);
    o.credentials = Some(
        serde_json::from_str(
            "{\"claudeAiOauth\":{\"accessToken\":\"oa\",\"refreshToken\":\"or\",\"expiresAt\":4102444800000}}",
        )
        .unwrap(),
    );
    save_profile(&o).unwrap();
    crate::testutil::register_names(&["e", "o"]);
    let mut state = load_app_state().unwrap();
    state.active_profile = Some("e".into());
    save_app_state(&state).unwrap();
    let mut cfg = load_config().unwrap();
    let e = ProfileName::from("e");
    crate::testutil::write_live_creds(
        &serde_json::from_str(
            "{\"claudeAiOauth\":{\"accessToken\":\"ea\",\"refreshToken\":\"er\",\"expiresAt\":4102444800000}}",
        )
        .unwrap(),
    );
    crate::claude::adopt_first_login(&mut cfg, &e).unwrap();
    assert_eq!(cfg.find(&e).unwrap().base_url, None);
    crate::actions::switch_profile_locked(&mut cfg, &ProfileName::from("o")).unwrap();
    crate::actions::switch_profile_locked(&mut cfg, &e).unwrap();
    // A switch with nothing to apply creates no `settings.json`: absent reads
    // as no `ANTHROPIC_BASE_URL`.
    let settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(crate::claude::claude_settings_path().unwrap())
            .unwrap_or_else(|_| "{}".to_owned()),
    )
    .unwrap();
    assert_eq!(
        settings["env"].get("ANTHROPIC_BASE_URL"),
        None,
        "{settings}"
    );
}

/// A peer process logging out between this process's load and its next
/// config save never turns the toggle into a cleared URL: the typed line stays.
#[test]
fn a_toggle_after_a_peer_logout_keeps_the_typed_base_url() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "peerout",
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\n",
    );
    let cred = path.with_file_name("credentials.json");
    std::fs::write(&cred, "{}").unwrap();
    let mut profile = load_profile(&ProfileName::from("peerout")).unwrap();
    assert_eq!(profile.base_url, None);
    std::fs::remove_file(&cred).unwrap();
    profile.check_weekly = false;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\ncheck_weekly = false\n"
    );
}

/// A fresh login profile created over a leftover dir resets the typed
/// `base_url` like every other key: nothing of the orphan's endpoint survives.
#[test]
fn a_fresh_profile_over_a_leftover_dir_drops_its_base_url() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "orphan",
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\n",
    );
    let mut fresh = Profile::new("orphan".into(), None, None);
    fresh.credentials = Some(serde_json::from_str("{}").unwrap());
    save_profile(&fresh).unwrap();
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains("base_url ="),
        "{}",
        std::fs::read_to_string(&path).unwrap()
    );
    std::fs::remove_file(path.with_file_name("credentials.json")).unwrap();
    assert_eq!(
        load_profile(&ProfileName::from("orphan")).unwrap().base_url,
        None
    );
}

/// A reauth through the real capture action over a keyless live URL keeps
/// the typed line, and the in-memory profile reads it as hidden.
#[test]
fn a_reauth_keeps_a_live_keyless_base_url() {
    let _home = HomeSandbox::new();
    let body = "base_url = \"http://127.0.0.1:1234\"\nlast_resort = true\n";
    let path = raw_config("rk", body);
    crate::testutil::register_names(&["rk"]);
    let name = ProfileName::from("rk");
    let mut config = load_config().unwrap();
    let account = crate::testutil::profile_id("rk");
    let after_claim = std::fs::read_to_string(&path).unwrap();
    crate::actions::overwrite_captured_profile(
        &mut config,
        &name,
        &account,
        crate::actions::CaptureSnapshot {
            credentials: Some(
                serde_json::from_str(
                    "{\"claudeAiOauth\":{\"accessToken\":\"a\",\"refreshToken\":\"r\",\"expiresAt\":1}}",
                )
                .unwrap(),
            ),
            base_url: None,
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), after_claim);
    assert_eq!(config.find(&name).unwrap().base_url, None);
}

fn oauth_pair(tag: &str) -> ClaudeCredentials {
    serde_json::from_str(&format!(
        "{{\"claudeAiOauth\":{{\"accessToken\":\"{tag}a\",\"refreshToken\":\"{tag}r\",\"expiresAt\":4102444800000}}}}"
    ))
    .unwrap()
}

/// `settings.json`'s `env.ANTHROPIC_BASE_URL`, `None` when the file or key is
/// absent.
fn settings_base_url() -> Option<String> {
    let raw = std::fs::read_to_string(crate::claude::claude_settings_path().unwrap())
        .unwrap_or_else(|_| "{}".to_owned());
    let settings: serde_json::Value = serde_json::from_str(&raw).unwrap();
    settings["env"]
        .get("ANTHROPIC_BASE_URL")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
}

/// Registers `names`, makes `active` the active profile, and loads the config.
fn active_config(names: &[&str], active: &str) -> AppConfig {
    crate::testutil::register_names(names);
    let mut state = load_app_state().unwrap();
    state.active_profile = Some(active.into());
    save_app_state(&state).unwrap();
    load_config().unwrap()
}

/// A second account `o` on its own OAuth pair, to switch away to and back.
fn save_other_account() {
    let mut o = Profile::new("o".to_string(), None, None);
    crate::lock::with_state_lock(|held| {
        o.set_credentials(Some(oauth_pair("o")), held);
        Ok(())
    })
    .unwrap();
    save_profile(&o).unwrap();
}

/// A capture whose snapshot carries a key and no URL replaces the stored
/// endpoint as a pair: the hidden typed URL goes, and the key never reaches it.
#[test]
fn a_key_capture_replaces_a_hidden_base_url() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "h",
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\n",
    );
    std::fs::write(
        path.with_file_name("credentials.json"),
        serde_json::to_string(&oauth_pair("h")).unwrap(),
    )
    .unwrap();
    let mut config = active_config(&["h"], "h");
    let name = ProfileName::from("h");
    let account = crate::testutil::profile_id("h");
    crate::actions::overwrite_captured_profile(
        &mut config,
        &name,
        &account,
        crate::actions::CaptureSnapshot {
            credentials: Some(oauth_pair("n")),
            base_url: None,
            api_key: Some("sk-ant-api03-livekey".into()),
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .unwrap();
    let body = std::fs::read_to_string(&path).unwrap();
    assert!(!body.lines().any(|l| l.starts_with("base_url")), "{body}");
    assert!(
        body.lines()
            .any(|l| l == "api_key = \"sk-ant-api03-livekey\""),
        "{body}"
    );
    assert_eq!(config.find(&name).unwrap().base_url, None);
    assert_eq!(settings_base_url(), None);
    assert_eq!(load_profile(&name).unwrap().base_url, None);
}

/// Clearing the api key of a hybrid account (OAuth pair + key + URL) hides
/// the URL in this process at once: a switch away and back routes the OAuth
/// login to Anthropic, as a fresh process does.
#[test]
fn clearing_a_hybrids_key_hides_its_url_in_process() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "y",
        "base_url = \"https://x.example\"  # mine\napi_key = \"sk-third-party\"\nlast_resort = true\n",
    );
    std::fs::write(
        path.with_file_name("credentials.json"),
        serde_json::to_string(&oauth_pair("y")).unwrap(),
    )
    .unwrap();
    save_other_account();
    let mut config = active_config(&["y", "o"], "y");
    let name = ProfileName::from("y");
    crate::actions::clear_profile_api_key(&mut config, &name).unwrap();
    assert_eq!(config.find(&name).unwrap().base_url, None);
    crate::actions::switch_profile_locked(&mut config, &ProfileName::from("o")).unwrap();
    crate::actions::switch_profile_locked(&mut config, &name).unwrap();
    assert_eq!(settings_base_url(), None);
}

/// An env inference token added beside a hidden URL makes it live in this
/// process at once, as the next load reads it.
#[test]
fn an_env_token_beside_a_hidden_url_makes_it_live_in_process() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "h",
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\n",
    );
    std::fs::write(
        path.with_file_name("credentials.json"),
        serde_json::to_string(&oauth_pair("h")).unwrap(),
    )
    .unwrap();
    let mut config = active_config(&["h"], "h");
    let name = ProfileName::from("h");
    let mut env = config.find(&name).unwrap().env.clone();
    env.insert("ANTHROPIC_API_KEY".into(), "sk-env-key".into());
    crate::actions::edit_profile_env(&mut config, &name, |e| *e = env).unwrap();
    assert_eq!(
        config.find(&name).unwrap().base_url.as_deref(),
        Some("https://x.example")
    );
    assert_eq!(
        load_profile(&name).unwrap().base_url.as_deref(),
        Some("https://x.example")
    );
}

/// An env edit mirrors the console pair beside the url the fresh read holds: a
/// peer's console move on disk reaches memory whole, as a fresh load reads it.
#[test]
fn an_env_edit_mirrors_the_console_a_peer_moved() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("al");
    let console_old = ConsoleCredential {
        token: "console-old".to_string(),
        site: ConsoleSite::International,
        region: "ap-southeast-1".to_string(),
    };
    let mut target = Profile::new(
        "al".to_string(),
        Some("https://coding-intl.dashscope.aliyuncs.com".to_string()),
        None,
    );
    target.set_console(Some(console_old.clone()));
    crate::testutil::register_names(&["al"]);
    save_profile(&target).expect("save target");
    let mut config = load_config().expect("load");
    assert_eq!(
        config.find(&name).expect("al in memory").console,
        Some(console_old),
        "control: memory holds the console disk holds"
    );

    // The peer moves the console between this process's load and its env edit.
    let console_peer = ConsoleCredential {
        token: "console-peer".to_string(),
        site: ConsoleSite::Domestic,
        region: "cn-beijing".to_string(),
    };
    update_profile_config(&name, |p| {
        p.set_console(Some(console_peer));
        Ok(())
    })
    .expect("peer edit")
    .expect("al stays on the roster");

    crate::actions::edit_profile_env(&mut config, &name, |env| {
        env.insert("FOO".to_string(), "bar".to_string());
    })
    .expect("env edit");

    let memory = config.find(&name).expect("al in memory");
    let fresh = load_profile(&name).expect("fresh load");
    assert_eq!(
        memory.console, fresh.console,
        "memory holds the console a fresh load holds"
    );
    assert_eq!(
        memory.saved_console(),
        fresh.saved_console(),
        "memory saves the console a fresh load saves"
    );
}

/// A capture into a new profile of an OAuth login pointed at a keyless URL
/// writes the typed URL, as a capture over a leftover `config.toml` does: it
/// is hidden under the login and live once the store is gone.
#[test]
fn a_capture_into_a_new_profile_keeps_its_keyless_url() {
    let _home = HomeSandbox::new();
    let mut config = load_config().unwrap();
    crate::actions::capture_into_profile(
        &mut config,
        "cn".into(),
        ModelSettings::default(),
        None,
        crate::actions::CaptureSnapshot {
            credentials: Some(oauth_pair("c")),
            base_url: Some("http://127.0.0.1:1234".into()),
            api_key: None,
            anchor: crate::actions::AnchorAction::Unproven,
            plan: None,
        },
    )
    .unwrap();
    let name = ProfileName::from("cn");
    let body = std::fs::read_to_string(profile_config_path(&name).unwrap()).unwrap();
    assert!(
        body.lines()
            .any(|l| l == "base_url = \"http://127.0.0.1:1234\""),
        "{body}"
    );
    std::fs::remove_file(profile_credentials_path(&name).unwrap()).unwrap();
    assert_eq!(
        load_profile(&name).unwrap().base_url.as_deref(),
        Some("http://127.0.0.1:1234")
    );
}

/// A preset that repoints an account, then one that clears its `base_url`,
/// leaves no `base_url` line: the clear is the caller's edit, never a cue to
/// write back the URL the login was hiding.
#[test]
fn a_preset_clear_after_a_repoint_never_restores_a_hidden_base_url() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "pr",
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\n",
    );
    std::fs::write(path.with_file_name("credentials.json"), "{}").unwrap();
    crate::testutil::register_names(&["pr"]);
    let name = ProfileName::from("pr");
    let mut config = load_config().unwrap();
    crate::actions::edit_profile_preset(&mut config, &name, |url, models, _| {
        *url = Some("https://y.example".to_owned());
        *models = ModelSettings::default();
        Ok(())
    })
    .unwrap();
    crate::actions::edit_profile_preset(&mut config, &name, |url, models, _| {
        *url = None;
        *models = ModelSettings::default();
        Ok(())
    })
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# mine\nlast_resort = true\n"
    );
}

/// A console login over an ignored `[console]` table, then an endpoint move
/// off Alibaba, drops the table: the move clears the session the login stored
/// and never restores the table the load ignored.
#[test]
fn an_endpoint_move_after_a_console_login_drops_the_console_table() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "al",
        "base_url = \"https://token-plan.cn-beijing.maas.aliyuncs.com/apps/anthropic\"\napi_key = \"sk-sp-k\"\n\n[console]\ntoken = \"\"\nsite = \"domestic\"\n",
    );
    crate::testutil::register_names(&["al"]);
    let name = ProfileName::from("al");
    let mut config = load_config().unwrap();
    let account = crate::testutil::profile_id("al");
    crate::actions::store_console_login(
        &mut config,
        &name,
        &account,
        ConsoleCredential {
            token: "t".to_owned(),
            site: ConsoleSite::default(),
            region: "cn-beijing".to_owned(),
        },
    )
    .unwrap();
    crate::actions::edit_profile_endpoint(&mut config, &name, |url, key| {
        *url = Some("https://api.deepseek.com/anthropic".to_owned());
        *key = Some("sk-k".to_owned());
    })
    .unwrap();
    let body = std::fs::read_to_string(&path).unwrap();
    assert!(!body.contains("[console]"), "{body}");
    assert!(
        body.lines()
            .any(|l| l == "base_url = \"https://api.deepseek.com/anthropic\""),
        "{body}"
    );
    assert!(body.lines().any(|l| l == "api_key = \"sk-k\""), "{body}");
}

/// A store torn after the load still counts as a login: a toggle keeps the
/// ignored `base_url` instead of reading it as live and the in-memory `None`
/// as a cleared URL.
#[test]
fn a_toggle_over_a_torn_store_keeps_an_ignored_base_url() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "torn",
        "base_url = \"https://x.example\"  # mine\ncheck_weekly = false\n",
    );
    let cred = path.with_file_name("credentials.json");
    std::fs::write(&cred, "{}").unwrap();
    let mut profile = load_profile(&ProfileName::from("torn")).unwrap();
    assert_eq!(profile.base_url, None);
    std::fs::write(&cred, "{\"claudeAiOauth\":").unwrap();
    profile.check_weekly = true;
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "base_url = \"https://x.example\"  # mine\n"
    );
}

/// A save adding an api key beside an ignored `base_url` keeps the line, and
/// the next load reads the URL as live: the key decides.
#[test]
fn a_save_adding_a_key_keeps_an_ignored_base_url_live() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "addkeylive",
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\n",
    );
    std::fs::write(path.with_file_name("credentials.json"), "{}").unwrap();
    let mut profile = load_profile(&ProfileName::from("addkeylive")).unwrap();
    assert_eq!(profile.base_url, None);
    profile.api_key = Some("sk-ant-k".to_owned());
    save_profile_config(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\napi_key = \"sk-ant-k\"\n"
    );
    assert_eq!(
        load_profile(&ProfileName::from("addkeylive"))
            .unwrap()
            .base_url
            .as_deref(),
        Some("https://x.example")
    );
}

/// A load whose only drift is an ignored endpoint key returns before the
/// state flock.
#[test]
fn a_load_over_an_ignored_endpoint_key_takes_no_flock() {
    let _home = HomeSandbox::new();
    let path = raw_config(
        "noflock",
        "base_url = \"https://x.example\"  # mine\nlast_resort = true\n",
    );
    std::fs::write(path.with_file_name("credentials.json"), "{}").unwrap();
    let flocks = || crate::lock::OUTERMOST_ACQUISITIONS.with(std::cell::Cell::get);
    let before = flocks();
    load_profile(&ProfileName::from("noflock")).unwrap();
    assert_eq!(flocks() - before, 0, "the load took the state flock");
}

/// A torn `credentials.json` counts as a login for the load's endpoint
/// compare, as it does for the loaded profile: an ignored `base_url` beside it
/// is no drift, so the load takes no flock and writes nothing.
#[test]
fn a_load_over_an_ignored_endpoint_key_beside_a_torn_store_takes_no_flock() {
    let _home = HomeSandbox::new();
    let body = "base_url = \"https://x.example\"  # mine\nlast_resort = true\n";
    let path = raw_config("tornflock", body);
    std::fs::write(path.with_file_name("credentials.json"), "{").unwrap();
    let flocks = || crate::lock::OUTERMOST_ACQUISITIONS.with(std::cell::Cell::get);
    let before = flocks();
    let profile = load_profile(&ProfileName::from("tornflock")).unwrap();
    assert!(profile.unreadable_credentials_store.is_some());
    assert_eq!(profile.base_url, None);
    assert_eq!(flocks() - before, 0, "the load took the state flock");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

/// A negative probe interval is a value clauth cannot read: a save names the
/// key and writes nothing.
#[test]
fn a_negative_probe_interval_refuses_a_save_by_name() {
    let _home = HomeSandbox::new();
    let body = "usage_probe_interval_ms = -5\n";
    let path = raw_config("neg", body);
    let mut profile = Profile::new("neg".to_string(), None, None);
    profile.auto_start = true;
    let err = save_profile_config(&profile).expect_err("the save refuses");
    assert_eq!(
        format!("{err:#}"),
        "neg: config.toml has `usage_probe_interval_ms` in a shape clauth cannot read; fix or remove that line, then try again"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

/// An out-of-band probe interval is written clamped in place, keeping the
/// comment above it and the one trailing it, at both ends of the band.
#[test]
fn a_load_writes_a_clamped_probe_interval_in_place_and_settles() {
    let _home = HomeSandbox::new();
    for (name, typed, clamped) in [
        ("probelow", "5000", 60_000),
        ("probehigh", "999999", 450_000),
    ] {
        let path = raw_config(
            name,
            &format!("# mine\nusage_probe_interval_ms = {typed}  # cadence\nusage_probe = true\n"),
        );
        let profile = load_profile(&ProfileName::from(name)).unwrap();
        assert_eq!(profile.usage_probe_interval_ms, clamped, "{name}");
        let expected =
            format!("# mine\nusage_probe_interval_ms = {clamped}  # cadence\nusage_probe = true\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected, "{name}");
        assert_next_load_writes_nothing(name, &path, &expected);
    }
}

/// The probe switch and interval toggle their template example lines in
/// place, and unsetting both gives the template back byte for byte.
#[test]
fn the_probe_keys_toggle_their_template_examples_in_place() {
    let _home = HomeSandbox::new();
    save_profile_config(&Profile::new("probetoggle".to_string(), None, None)).unwrap();
    let path = profile_config_path(&ProfileName::from("probetoggle")).unwrap();
    let template = std::fs::read_to_string(&path).unwrap();
    assert_eq!(template.matches("# usage_probe = true\n").count(), 1);
    assert_eq!(
        template
            .matches("# usage_probe_interval_ms = 90000\n")
            .count(),
        1
    );

    let mut profile = load_profile(&ProfileName::from("probetoggle")).unwrap();
    profile.usage_probe = true;
    profile.usage_probe_interval_ms = 120_000;
    save_profile_config(&profile).unwrap();
    let expected = template
        .replace("# usage_probe = true\n", "usage_probe = true\n")
        .replace(
            "# usage_probe_interval_ms = 90000\n",
            "usage_probe_interval_ms = 120000\n",
        );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);

    profile.usage_probe = false;
    profile.usage_probe_interval_ms = 90_000;
    save_profile_config(&profile).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), template);
}

// `sync_mcp_logins` defaults ON with the same serde contract as
// `preserve_non_login_keys`: absent reads on, an explicit off round-trips.
#[test]
fn sync_mcp_logins_defaults_true_and_an_explicit_off_survives_a_round_trip() {
    let state: AppState = toml::from_str("profiles = []\n").expect("parse state");
    assert!(state.sync_mcp_logins);
    assert!(AppState::default().sync_mcp_logins);
    let off = AppState {
        sync_mcp_logins: false,
        ..AppState::default()
    };
    let rendered = toml::to_string_pretty(&off).expect("render");
    assert!(rendered.contains("sync_mcp_logins = false"), "{rendered}");
    assert!(
        !toml::from_str::<AppState>(&rendered)
            .expect("reparse")
            .sync_mcp_logins
    );
    let rendered_on = toml::to_string_pretty(&AppState::default()).expect("render");
    assert!(!rendered_on.contains("sync_mcp_logins"), "{rendered_on}");
}

/// The fail-closed claim of a profile whose `config.toml` is each of `lines`
/// over a `broken =` line, so the text fails to parse.
fn claims_of_unparsed_configs(lines: &[&str]) -> Vec<(String, ProxyClaim)> {
    lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let text = format!("{line}\nbroken =\n");
            assert!(
                text.parse::<toml::Table>().is_err(),
                "fixture control: {line:?}'s config fails to parse"
            );
            let name = ProfileName::from(format!("unparsed-{i}").as_str());
            let path = profile_subpath(&name, "config.toml").expect("config path");
            std::fs::create_dir_all(path.parent().expect("profile dir")).expect("mkdir");
            std::fs::write(&path, text).expect("write config.toml");
            (
                (*line).to_string(),
                stored_proxy_claim_failing_closed(&name),
            )
        })
        .collect()
}

/// A `config.toml` that fails to parse is unclassifiable whenever its text
/// holds `proxy` or a backslash, the only two ways a TOML key can name
/// `proxy`, wherever they stand: no reading of a text that does not parse can
/// vouch that a comment or a string value stays one once the text is repaired.
#[test]
fn a_config_that_fails_to_parse_and_may_name_the_proxy_key_is_unclassifiable() {
    let _home = HomeSandbox::new();
    let backslash = char::from(0x5c_u8);
    let escaped = format!("\"prox{backslash}u0079\" = 1");
    let lines = [
        "\"proxy\" = 1",
        "'proxy' = 1",
        escaped.as_str(),
        "proxy.service = \"stub\"",
        "a.\"proxy\" = 1",
        "proxy = { service = \"stub\", account = \"acct-1\" }",
        "a = { proxy = 1 }",
        "a = { b = [1, 2], proxy = 1 }",
        "[ proxy ]",
        "[proxy] # note",
        "[[proxy]]",
        "note = \"\"\"\nproxy = \"stub\"\n\"\"\"",
        "x = { a = 1 } proxy = 2",
        "x = { a = 1, b = 2 } proxy = 3",
        "x = 1 proxy = 2",
        "x = \"a\" proxy = 1",
        "x = 'a' proxy = 1",
        "x = \"a=b\" proxy = 1",
        "x = [1] proxy = 2",
        "x = [1, 2], proxy = 3",
        "x = [{ a = 1 }, proxy = 2]",
        "a{b=1}.proxy = 2",
        "x = { } proxy = 2",
        "a = { b = 1,\n c = 2, proxy = 3 }",
        "x = \"unterminated\nb = 1, proxy = 2",
        "a = \"proxy\" = 1",
        "a = \"proxy\".b = 1",
        "x = \"a\" \"proxy\" = 1",
        "x = { a = 1 } \"proxy\" = 2",
        "x = 1, \"proxy\" = 2",
        "x = 1 [\"proxy\"]",
        "x = [\"a\" \"proxy\"]",
        "x = [{ a = 1 }, \"proxy\" = 2]",
        "x = \"\"\"a\"\"\" proxy = 1",
        "x = \"a, proxy = 1",
        "[a = \"proxy\"]",
        "x = [1, { a = 1 }, proxy]",
        "x = [a = 1, \"proxy\"]",
        "x = [a = 1, 'proxy']",
        "x = \"proxy\"\u{feff}= 1",
        "x = 'proxy'\u{200b}= 1",
        "# proxy note",
        "note = \"proxy\"",
        "path = \"C:\\\\Users\\\\x\"",
        "# C:\\path",
        "tags = [\"a\", \"proxy\"]",
        "a = { note = \"proxy\" }",
        "note = 'proxy'",
        "x = { a = 1 } # proxy",
        "\u{e9} = \"proxy\"",
        "x = [1, { a = 1 }, \"proxy\"]",
        "a = { b = 1, # proxy",
        "k = \"C:\\foo\"",
        "k = 'C:\\path'",
        "x = 1\r# proxy",
        "note = \"\"\"proxy\"\"\"",
        "note = '''C:\\path'''",
        "note = \"\"\"proxy",
        "x = \"a\\\"proxy\"",
        "x = { a = [\"proxy\"], b = 'proxy' }",
        "[a] x = \"proxy\"",
        "x = 1 y = \"proxy\"",
    ];
    let claims = claims_of_unparsed_configs(&lines);
    assert_eq!(
        claims,
        lines
            .iter()
            .map(|line| ((*line).to_string(), ProxyClaim::Unclassifiable))
            .collect::<Vec<_>>(),
        "(config line, fail-closed claim) per shape"
    );
}

/// A `config.toml` that fails to parse with neither `proxy` nor a backslash in
/// its text claims no proxy account, a differently cased or split key
/// included: a TOML key compares byte for byte.
#[test]
fn a_config_that_fails_to_parse_naming_no_proxy_claims_none() {
    let _home = HomeSandbox::new();
    let lines = [
        "Proxy = 1",
        "PROXY = 1",
        "a.pro.xy = 1",
        "\u{440}r\u{43e}\u{445}\u{443} = 1",
        "note = \"C:/Users\"",
        "=",
        "",
        "#",
        "x = [\n  1,\n]",
        "rolling_token = [unterminated",
    ];
    let claims = claims_of_unparsed_configs(&lines);
    assert_eq!(
        claims,
        lines
            .iter()
            .map(|line| ((*line).to_string(), ProxyClaim::None))
            .collect::<Vec<_>>(),
        "(config line, fail-closed claim) per shape"
    );
}

#[test]
fn a_crlf_state_file_stays_crlf_through_an_append() {
    let _home = HomeSandbox::new();
    let path = write_state_file("# note\r\nprofiles = [\r\n  \"a\",\r\n]\r\n");
    let mut state = load_app_state().expect("load");
    state.profiles.push(ProfileName::from("b"));
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "# note\r\nprofiles = [\r\n  \"a\",\r\n  \"b\",\r\n]\r\n"
    );
}

#[test]
fn a_dotted_serve_key_is_edited_without_changing_its_form() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = []\nserve.session_creation = false # mine\n");
    let mut state = load_app_state().expect("load");
    state.serve.session_creation = true;
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = []\nserve.session_creation = true # mine\n"
    );
}

#[test]
fn an_inline_serve_table_is_edited_without_changing_its_form() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = []\nserve = { session_creation = false }\n");
    let mut state = load_app_state().expect("load");
    state.serve.session_creation = true;
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = []\nserve = { session_creation = true }\n"
    );
}

#[test]
fn an_aliased_home_tab_stays_as_written_while_another_key_changes() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = []\nhome_tab = \"plugin\"\n");
    let mut state = load_app_state().expect("load");
    state.show_pace = true;
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = []\nhome_tab = \"plugin\"\nshow_pace = true\n"
    );
}

#[test]
fn a_theme_pick_turns_the_legacy_scalar_into_a_table_keeping_its_comment() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = []\n# my theme\ntheme = \"full\"\n");
    let mut state = load_app_state().expect("load");
    state.set_theme(crate::profile::ThemeName::Compatible);
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = []\n# my theme\n[theme]\nname = \"compatible\"\n"
    );
}

#[test]
fn deleting_the_first_name_of_a_one_line_list_keeps_its_layout() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\"a\", \"b\", \"c\"]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["b", "c"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\"b\", \"c\"]\n"
    );
}

#[test]
fn moving_the_first_name_of_a_one_line_list_to_the_end_keeps_its_layout() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\"a\", \"b\", \"c\"]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["b", "c", "a"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\"b\", \"c\", \"a\"]\n"
    );
}

#[test]
fn an_append_to_a_multi_line_list_without_a_trailing_comma_keeps_the_close_on_its_own_line() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\n  \"a\",\n  \"b\"\n]\n");
    let mut state = load_app_state().expect("load");
    state.profiles.push(ProfileName::from("c"));
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\n  \"a\",\n  \"b\",\n  \"c\"\n]\n"
    );
}

#[test]
fn an_empty_state_file_is_edited_in_place() {
    let _home = HomeSandbox::new();
    let path = write_state_file("# only a comment\n");
    save_app_state(&AppState {
        profiles: ["a", "b"].map(ProfileName::from).to_vec(),
        ..AppState::default()
    })
    .expect("save");
    let after = std::fs::read_to_string(&path).expect("read");
    assert!(after.starts_with("# only a comment\n"), "{after}");
    assert!(
        after
            .lines()
            .any(|line| line == "profiles = [\"a\", \"b\"]"),
        "a list the writer creates fresh is one line:\n{after}"
    );
    let back = load_app_state().expect("reload");
    assert_eq!(back.profiles, ["a", "b"].map(ProfileName::from).to_vec());
}

#[test]
fn a_dotted_serve_key_back_at_its_default_leaves_its_comment() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = []\n# mine\nserve.session_creation = true\n");
    let mut state = load_app_state().expect("load");
    state.serve.session_creation = false;
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = []\n# mine\n"
    );
}

#[test]
fn an_inline_serve_table_back_at_its_default_leaves_its_comment() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = []\n# mine\nserve = { session_creation = true }\n");
    let mut state = load_app_state().expect("load");
    state.serve.session_creation = false;
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = []\n# mine\n"
    );
}

#[test]
fn an_inline_table_keeps_its_spacing_when_a_modelled_key_leaves_beside_an_unknown_one() {
    let _home = HomeSandbox::new();
    let first = write_state_file("profiles = []\nserve = { session_creation = true, stray = 1 }\n");
    let mut state = load_app_state().expect("load");
    state.serve.session_creation = false;
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&first).expect("read"),
        "profiles = []\nserve = { stray = 1 }\n"
    );

    let last = write_state_file(
        "profiles = []\nserve = { stray = 1, session_creation = true }\nwrap_off = true\n",
    );
    let mut state = load_app_state().expect("load");
    state.serve.session_creation = false;
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&last).expect("read"),
        "profiles = []\nserve = { stray = 1 }\nwrap_off = true\n"
    );
}

#[test]
fn a_multi_line_inline_table_keeps_the_comment_above_a_removed_key() {
    let _home = HomeSandbox::new();
    for (fixture, stray_stays) in [
        (
            "profiles = []\nserve = {\n  # mine\n  session_creation = true,\n  stray = 1\n}\n",
            true,
        ),
        (
            "profiles = []\nserve = {\n  session_creation = true, # mine\n  stray = 1\n}\n",
            true,
        ),
        (
            "profiles = []\nserve = {\n  stray = 1,\n  session_creation = true # mine\n}\n",
            true,
        ),
        (
            "profiles = []\nserve = {\n  stray = 1,\n  # mine\n  session_creation = true\n}\n",
            true,
        ),
        (
            "profiles = []\nserve = {\n  stray = 1,\n  session_creation = true,\n  # mine\n}\n",
            true,
        ),
        (
            "profiles = []\nserve = {\n  # mine\n  session_creation = true\n}\n",
            false,
        ),
        (
            "profiles = []\nserve = {\n  session_creation = true # mine\n}\nwrap_off = true\n",
            false,
        ),
    ] {
        let path = write_state_file(fixture);
        let mut state = load_app_state().expect("load");
        state.serve.session_creation = false;
        save_app_state(&state).expect("save");
        let after = std::fs::read_to_string(&path).expect("read");
        assert!(after.contains("# mine"), "the comment survives:\n{after}");
        assert_eq!(after.contains("stray = 1"), stray_stays, "{after}");
        assert!(
            !after.contains("session_creation"),
            "the key is gone:\n{after}"
        );
        after
            .parse::<toml::Table>()
            .unwrap_or_else(|e| panic!("the edit keeps the file valid: {e}\n{after}"));
    }
}

#[test]
fn a_list_leaving_the_file_keeps_the_comments_inside_its_brackets() {
    let _home = HomeSandbox::new();
    for (fixture, expected) in [
        (
            "profiles = []\nauth_broken = [\n  # why\n  \"b\",\n]\nwrap_off = true\n",
            "profiles = []\n# why\nwrap_off = true\n",
        ),
        (
            "profiles = []\nauth_broken = [ # open\n  \"b\", # same\n  # end\n]\n",
            "profiles = []\n# open\n# same\n# end\n",
        ),
        (
            "profiles = []\nauth_broken = [\n  \"b\" # s\n]\n",
            "profiles = []\n# s\n",
        ),
        (
            "profiles = []\r\nauth_broken = [\r\n  # why\r\n  \"b\",\r\n]\r\n",
            "profiles = []\r\n# why\r\n",
        ),
    ] {
        let path = write_state_file(fixture);
        let mut state = load_app_state().expect("load");
        state.auth_broken.clear();
        save_app_state(&state).expect("save");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), expected);
    }
}

#[test]
fn an_emptied_multi_line_inline_table_keeps_the_comments_after_its_last_comma() {
    let _home = HomeSandbox::new();
    for (fixture, expected) in [
        (
            "profiles = []\nserve = {\n  session_creation = true,\n  # mine\n}\n",
            "profiles = []\n# mine\n",
        ),
        (
            "profiles = []\nserve = {\n  session_creation = true, # mine\n}\nwrap_off = true\n",
            "profiles = []\n# mine\nwrap_off = true\n",
        ),
        (
            "profiles = []\nserve = {\n  session_creation = true, # one\n  # two\n}\n",
            "profiles = []\n# one\n# two\n",
        ),
    ] {
        let path = write_state_file(fixture);
        let mut state = load_app_state().expect("load");
        state.serve.session_creation = false;
        save_app_state(&state).expect("save");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), expected);
    }
}

#[test]
fn removing_the_last_name_of_a_list_with_no_trailing_comma_keeps_its_comments() {
    let _home = HomeSandbox::new();
    for (fixture, expected) in [
        (
            "profiles = [\n  \"a\",\n  \"b\"\n]\n",
            "profiles = [\n  \"a\"\n]\n",
        ),
        (
            "profiles = [\n  \"a\",\n  \"b\" # the work account\n]\n",
            "profiles = [\n  \"a\"\n  # the work account\n]\n",
        ),
        (
            "profiles = [\n  \"a\",\n  \"b\"\n  # below\n]\n",
            "profiles = [\n  \"a\"\n  # below\n]\n",
        ),
        (
            "profiles = [\n  \"a\",\n  # above\n  \"b\" # same\n]\n",
            "profiles = [\n  \"a\"\n  # above\n  # same\n]\n",
        ),
    ] {
        let path = write_state_file(fixture);
        let mut state = load_app_state().expect("load");
        state.profiles = vec![ProfileName::from("a")];
        save_app_state(&state).expect("save");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), expected);
    }
}

#[test]
fn an_append_after_a_commented_last_name_keeps_the_comma_on_that_line() {
    let _home = HomeSandbox::new();
    for (fixture, expected) in [
        (
            "profiles = [\n  \"a\",\n  \"b\" # note\n]\n",
            "profiles = [\n  \"a\",\n  \"b\", # note\n  \"c\"\n]\n",
        ),
        (
            "profiles = [\"a\", \"b\" # note\n]\n",
            "profiles = [\"a\", \"b\", # note\n \"c\"\n]\n",
        ),
    ] {
        let path = write_state_file(fixture);
        let mut state = load_app_state().expect("load");
        state.profiles.push(ProfileName::from("c"));
        save_app_state(&state).expect("save");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), expected);
        let back = load_app_state().expect("reload");
        assert_eq!(back.profiles, ["a", "b", "c"].map(ProfileName::from));
    }
}

#[test]
fn removing_a_middle_name_keeps_the_comment_after_its_value() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\n  \"a\",\n  \"b\" # note\n  ,\n  \"c\",\n]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["a", "c"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\n  \"a\",\n  # note\n  \"c\",\n]\n"
    );
}

/// A note written after an element's comma (`"work", # day job`) belongs to
/// that element, though toml_edit parses it into the NEXT element's prefix (or
/// the list's trailing after the last comma): every list edit keeps each note
/// on its own name's line, and a removed name's note stays as a line of its
/// own where the name sat.
#[test]
fn a_note_after_an_elements_comma_stays_with_that_name_through_every_list_edit() {
    let _home = HomeSandbox::new();
    let noted = "profiles = [\n  \"a\", # first\n  \"b\", # second\n]\n";
    let cases: [(&str, &str, &[&str], &str); 9] = [
        (
            "append",
            noted,
            &["a", "b", "c"],
            "profiles = [\n  \"a\", # first\n  \"b\", # second\n  \"c\",\n]\n",
        ),
        (
            "swap",
            noted,
            &["b", "a"],
            "profiles = [\n  \"b\", # second\n  \"a\", # first\n]\n",
        ),
        (
            "middle insert",
            noted,
            &["a", "x", "b"],
            "profiles = [\n  \"a\", # first\n  \"x\",\n  \"b\", # second\n]\n",
        ),
        (
            "rename in place",
            noted,
            &["a", "z"],
            "profiles = [\n  \"a\", # first\n  \"z\", # second\n]\n",
        ),
        (
            "remove a noted middle name",
            "profiles = [\n  \"a\", # first\n  \"b\", # second\n  \"c\",\n]\n",
            &["a", "c"],
            "profiles = [\n  \"a\", # first\n  # second\n  \"c\",\n]\n",
        ),
        (
            "swap with no trailing comma",
            "profiles = [\n  \"a\", # first\n  \"b\" # second\n]\n",
            &["b", "a"],
            "profiles = [\n  \"b\", # second\n  \"a\" # first\n]\n",
        ),
        (
            "swap under an own-line comment",
            "profiles = [\n  # group\n  \"a\", # first\n  \"b\",\n]\n",
            &["b", "a"],
            "profiles = [\n  \"b\",\n  # group\n  \"a\", # first\n]\n",
        ),
        (
            "append, CRLF",
            "profiles = [\r\n  \"a\", # first\r\n  \"b\", # second\r\n]\r\n",
            &["a", "b", "c"],
            "profiles = [\r\n  \"a\", # first\r\n  \"b\", # second\r\n  \"c\",\r\n]\r\n",
        ),
        (
            "append to a list ending in a note line",
            "profiles = [\n  \"a\", # first\n  \"b\", # second\n  # end\n]\n",
            &["a", "b", "c"],
            "profiles = [\n  \"a\", # first\n  \"b\", # second\n  \"c\",\n  # end\n]\n",
        ),
    ];
    let mut wrong = Vec::new();
    for (name, fixture, target, expected) in cases {
        let path = write_state_file(fixture);
        let mut state = load_app_state().expect("load");
        state.profiles = target.iter().copied().map(ProfileName::from).collect();
        save_app_state(&state).expect("save");
        let after = std::fs::read_to_string(&path).expect("read");
        if after != expected {
            wrong.push(format!("{name}:\n  got  {after:?}\n  want {expected:?}"));
        }
        let back = load_app_state().expect("reload");
        assert_eq!(
            back.profiles, state.profiles,
            "{name}: the edit keeps the names"
        );
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The chain the TUI reorders, beside a one-line roster: each account's note
/// rides its own name.
#[test]
fn a_chain_reorder_keeps_each_accounts_note_on_its_own_line() {
    let _home = HomeSandbox::new();
    let path = write_state_file(
        "profiles = [\"work\", \"home\"]\n\
         fallback_chain = [\n  \"work\", # day job\n  \"home\", # weekend\n]\n",
    );

    let mut state = load_app_state().expect("load");
    state.fallback_chain = ["home", "work"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\"work\", \"home\"]\n\
         fallback_chain = [\n  \"home\", # weekend\n  \"work\", # day job\n]\n"
    );
}

/// A list with no notes goes through the lift byte-identically: the same
/// bytes come back from an append and from a reorder.
#[test]
fn a_one_line_list_with_no_notes_survives_every_edit_byte_identical() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\"a\", \"b\"]\n");

    let mut state = load_app_state().expect("load");
    state.profiles.push(ProfileName::from("c"));
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read after append"),
        "profiles = [\"a\", \"b\", \"c\"]\n"
    );

    state.profiles = ["c", "a", "b"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read after reorder"),
        "profiles = [\"c\", \"a\", \"b\"]\n"
    );
}

/// Two equal names never lend each other a note: each copy keeps its own
/// through a reorder.
#[test]
fn two_equal_names_keep_each_their_own_note_through_a_reorder() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\n  \"a\", # one\n  \"a\", # two\n  \"b\",\n]\n");

    let mut state = load_app_state().expect("load");
    assert_eq!(state.profiles.len(), 3, "the load keeps duplicates");
    state.profiles = ["b", "a", "a"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\n  \"b\",\n  \"a\", # one\n  \"a\", # two\n]\n"
    );
}

/// A name leaving the list keeps its notes in file order: the note on its own
/// value's line before the after-comma one.
#[test]
fn a_leaving_name_keeps_its_own_line_notes_in_file_order() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\n  \"a\",\n  \"b\" # s\n  , # t\n  \"c\",\n]\n");

    let mut state = load_app_state().expect("load");
    state.profiles = ["a", "c"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\n  \"a\",\n  # s\n  # t\n  \"c\",\n]\n"
    );
}

/// The list's end shapes a person writes: the close on the last name's line
/// (`"b"]`, `"b",]`) and a comment line after the last name with no trailing
/// comma. A note re-attached there still ends its own line, so the close and
/// the next value stay outside it, the end comment stays at the end, and a
/// duplicate name's note survives a rename of its twin.
#[test]
fn a_note_reattached_at_the_lists_end_keeps_the_file_valid_and_every_comment() {
    let _home = HomeSandbox::new();
    let cases: [(&str, &str, &[&str], &str); 6] = [
        (
            "reorder past an earlier copy of a name keeps equal names in file order",
            "profiles = [\n  \"a\", # one\n  \"x\",\n  \"a\", # two\n]\n",
            &["x", "a", "a"],
            "profiles = [\n  \"x\",\n  \"a\", # one\n  \"a\", # two\n]\n",
        ),
        (
            "two moving pairs of equal names keep their notes in file order",
            "profiles = [\n  \"a\", # a1\n  \"a\", # a2\n  \"b\", # b1\n  \"b\", # b2\n]\n",
            &["b", "b", "a", "a"],
            "profiles = [\n  \"b\", # b1\n  \"b\", # b2\n  \"a\", # a1\n  \"a\", # a2\n]\n",
        ),
        (
            "removal leaves a noted name last, close on the removed name's line",
            "profiles = [\n  \"a\", # first\n  \"b\"]\n",
            &["a"],
            "profiles = [\n  \"a\" # first\n]\n",
        ),
        (
            "reorder lands a noted name last, close after a trailing comma",
            "profiles = [\n  \"work\", # day job\n  \"home\",]\n",
            &["home", "work"],
            "profiles = [\n  \"home\",\n  \"work\", # day job\n]\n",
        ),
        (
            "reorder with an end comment and no trailing comma",
            "profiles = [\n  \"work\", # day job\n  \"home\" # weekend\n  # end\n]\n",
            &["home", "work"],
            "profiles = [\n  \"home\", # weekend\n  \"work\" # day job\n  # end\n]\n",
        ),
        (
            "rename of the first of two equal names",
            "profiles = [\n  \"a\", # one\n  \"a\", # two\n  \"b\",\n]\n",
            &["x", "a", "b"],
            "profiles = [\n  \"x\", # one\n  \"a\", # two\n  \"b\",\n]\n",
        ),
    ];
    let mut wrong = Vec::new();
    for (name, fixture, target, expected) in cases {
        let path = write_state_file(fixture);
        let mut state = load_app_state().expect("load");
        state.profiles = target.iter().copied().map(ProfileName::from).collect();
        save_app_state(&state).expect("save");
        let after = std::fs::read_to_string(&path).expect("read");
        if after != expected {
            wrong.push(format!("{name}:\n  got  {after:?}\n  want {expected:?}"));
        }
        if let Err(e) = load_app_state() {
            wrong.push(format!("{name}: the saved file no longer loads: {e:#}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A CRLF file stays CRLF when a removal carries a note: the writer
/// normalizes before the edit and re-expands every line on the way out.
#[test]
fn a_crlf_removal_that_carries_a_note_keeps_crlf_on_every_line() {
    let _home = HomeSandbox::new();
    let path = write_state_file(
        "profiles = [\r\n  \"a\", # first\r\n  \"b\", # second\r\n  \"c\",\r\n]\r\n",
    );
    let mut state = load_app_state().expect("load");
    state.profiles = ["a", "c"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\r\n  \"a\", # first\r\n  # second\r\n  \"c\",\r\n]\r\n"
    );
}

/// A reorder that lands a noted name last in a compact list mints the line
/// break the close no longer provides, so the `]` stays outside the comment.
#[test]
fn a_reorder_landing_a_noted_name_last_in_a_compact_list_keeps_the_close() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\"a\", # one\n  \"b\"]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["b", "a"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\"b\",\n  \"a\" # one\n]\n"
    );
    let back = load_app_state().expect("reload");
    assert_eq!(back.profiles, ["b", "a"].map(ProfileName::from));
}

/// One sweep row: the fixture, its names, and each after-comma note's owner
/// and trimmed text.
type SweepCase<'a> = (&'a str, &'a [&'a str], &'a [(&'a str, &'a str)]);

/// Every edit of every list shape keeps the file loadable, every comment
/// line, every after-comma note on its owner's line while that owner's
/// copies all survive, and a bracket-line comment on the bracket's line.
#[test]
fn list_edits_keep_every_comment_and_every_note_on_its_owner() {
    let _home = HomeSandbox::new();
    let corpus: &[SweepCase] = &[
        (
            "profiles = [\n  \"a\", # one\n  \"b\", # two\n  \"c\",\n]\n",
            &["a", "b", "c"],
            &[("a", "# one"), ("b", "# two")],
        ),
        ("profiles = [\"a\", \"b\"]\n", &["a", "b"], &[]),
        (
            "profiles = [\"a\", # one\n  \"b\"]\n",
            &["a", "b"],
            &[("a", "# one")],
        ),
        (
            "profiles = [\n  \"a\", # one\n  \"b\" # two\n]\n",
            &["a", "b"],
            &[("a", "# one"), ("b", "# two")],
        ),
        (
            "profiles = [\n  \"a\", # one\n  \"b\", # two\n  # end\n]\n",
            &["a", "b"],
            &[("a", "# one"), ("b", "# two")],
        ),
        (
            "profiles = [\n  \"a\", # one\n  \"a\", # two\n  \"b\",\n]\n",
            &["a", "a", "b"],
            &[("a", "# one"), ("a", "# two")],
        ),
        (
            "profiles = [\n  # group\n  \"a\", # one\n  \"b\",\n]\n",
            &["a", "b"],
            &[("a", "# one")],
        ),
        (
            "profiles = [\n  \"a\",\n  \"b\" # pre\n  ,\n]\n",
            &["a", "b"],
            &[],
        ),
        (
            "profiles = [\n  \"a\", # one\n  \"b\" # two\n  # end\n]\n",
            &["a", "b"],
            &[("a", "# one"), ("b", "# two")],
        ),
        (
            "profiles = [\n  \"work\", # day job\n  \"home\",]\n",
            &["work", "home"],
            &[("work", "# day job")],
        ),
        (
            "profiles = [ # open\n  \"a\", # one\n  \"b\",\n]\n",
            &["a", "b"],
            &[("a", "# one")],
        ),
        (
            "profiles = [\"solo\" # only\n]\n",
            &["solo"],
            &[("solo", "# only")],
        ),
        ("profiles = [ # open\n  \"a\"]\n", &["a"], &[]),
    ];
    let mut wrong = Vec::new();
    for &(fixture, names, notes) in corpus {
        let edits: [(&str, Vec<&str>); 6] = [
            ("append", [names, &["z"]].concat()),
            ("remove first", names[1..].to_vec()),
            (
                "remove middle",
                [&names[..names.len() / 2], &names[names.len() / 2 + 1..]].concat(),
            ),
            ("remove last", names[..names.len() - 1].to_vec()),
            ("reverse", names.iter().rev().copied().collect()),
            (
                "rename first",
                std::iter::once("z")
                    .chain(names[1..].iter().copied())
                    .collect(),
            ),
        ];
        for (edit, target) in edits {
            let path = write_state_file(fixture);
            let mut state = load_app_state().expect("load");
            state.profiles = target.iter().copied().map(ProfileName::from).collect();
            save_app_state(&state).expect("save");
            let after = std::fs::read_to_string(&path).expect("read");
            match load_app_state() {
                Ok(back) if back.profiles == state.profiles => {}
                Ok(back) => wrong.push(format!("{edit} of {fixture:?}: names moved to {back:?}")),
                Err(e) => wrong.push(format!(
                    "{edit} of {fixture:?}: the saved file no longer loads: {e:#}"
                )),
            }
            let comment_texts = |text: &str| {
                let mut lines: Vec<String> = text
                    .lines()
                    .filter_map(|l| l.find('#').map(|i| l[i..].trim().to_string()))
                    .collect();
                lines.sort_unstable();
                lines
            };
            if comment_texts(fixture) != comment_texts(&after) {
                wrong.push(format!(
                    "{edit} of {fixture:?}: a comment line was lost or gained\n  got  {after:?}"
                ));
            }
            // A comment on the open bracket's line is the list's: it stays
            // on that line, never on a name's.
            let bracket_note = |text: &str| -> Option<String> {
                let line = text.lines().find(|l| l.contains('['))?;
                let head = &line[line.find('[')? + 1..];
                match (head.find('#'), head.find('"')) {
                    (Some(hash), Some(quote)) if hash < quote => Some(head[hash..].trim().into()),
                    (Some(hash), None) => Some(head[hash..].trim().into()),
                    _ => None,
                }
            };
            if let Some(note) = bracket_note(fixture)
                && bracket_note(&after).as_deref() != Some(note.as_str())
            {
                wrong.push(format!(
                    "{edit} of {fixture:?}: the bracket comment {note:?} left \
                     the bracket's line\n  got  {after:?}"
                ));
            }
            for &(owner, note) in notes {
                let all_copies_survive = names.iter().filter(|n| **n == owner).count()
                    == target.iter().filter(|n| **n == owner).count();
                if all_copies_survive
                    && !after
                        .lines()
                        .any(|l| l.contains(&format!("\"{owner}\"")) && l.contains(note))
                {
                    wrong.push(format!(
                        "{edit} of {fixture:?}: note {note:?} left its owner {owner:?}\n  got  {after:?}"
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_refusal_skips_a_readable_key_above_the_wrong_typed_one() {
    let _home = HomeSandbox::new();
    let before = "wrap_off = true\nprofiles = \"oops\"\n";
    let path = write_state_file(before);
    let err = save_app_state(&AppState::default()).expect_err("refuses");
    assert!(
        err.chain().any(|c| c.to_string()
            == "profiles.toml has `profiles` in a shape clauth cannot read; \
                fix or remove that line, then try again"),
        "{err:#}"
    );
    assert_eq!(std::fs::read_to_string(&path).expect("read"), before);
}

#[test]
fn a_refusal_names_the_first_unreadable_key_in_file_order() {
    let _home = HomeSandbox::new();
    let before = "wrap_off = \"no\"\nprofiles = \"oops\"\n";
    let path = write_state_file(before);
    let err = save_app_state(&AppState::default()).expect_err("refuses");
    assert!(
        err.chain().any(|c| c.to_string()
            == "profiles.toml has `wrap_off` in a shape clauth cannot read; \
                fix or remove that line, then try again"),
        "{err:#}"
    );
    assert_eq!(std::fs::read_to_string(&path).expect("read"), before);
}

#[test]
fn a_gap_holding_a_moved_and_a_renamed_name_keeps_each_comment_on_its_own() {
    let _home = HomeSandbox::new();
    let path = write_state_file(
        "profiles = [\n  \"a\",\n  # moves\n  \"x\",\n  # renamed\n  \"y\",\n  \"b\",\n  \"c\",\n]\n",
    );
    let mut state = load_app_state().expect("load");
    state.profiles = ["a", "z", "b", "c", "x"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\n  \"a\",\n  # renamed\n  \"z\",\n  \"b\",\n  \"c\",\n  # moves\n  \"x\",\n]\n"
    );
}

#[test]
fn a_wrongly_typed_nested_key_refuses_naming_its_table() {
    let _home = HomeSandbox::new();
    let before = "profiles = []\n[herdr]\npane_tag = \"yes\"\n";
    let path = write_state_file(before);
    let err = save_app_state(&AppState::default()).expect_err("refuses");
    assert!(
        err.chain().any(|c| c.to_string()
            == "profiles.toml has `herdr` in a shape clauth cannot read; \
                fix or remove that line, then try again"),
        "{err:#}"
    );
    assert_eq!(std::fs::read_to_string(&path).expect("read"), before);
}

#[test]
fn a_renamed_name_keeps_the_comment_above_it() {
    let _home = HomeSandbox::new();
    let path = write_state_file(
        "profiles = [\n  # work account\n  \"a\",\n  \"b\",\n  # spare\n  \"c\",\n]\n",
    );
    let mut state = load_app_state().expect("load");
    state.profiles = ["a", "b", "z"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\n  # work account\n  \"a\",\n  \"b\",\n  # spare\n  \"z\",\n]\n"
    );
}

#[test]
fn a_renamed_first_name_keeps_its_comment() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\n  # work account\n  \"a\",\n  \"b\",\n]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["c", "b"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\n  # work account\n  \"c\",\n  \"b\",\n]\n"
    );
}

#[test]
fn a_rename_in_a_one_line_list_keeps_its_layout() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [\"a\", \"b\", \"c\"]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["a", "z", "c"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\"a\", \"z\", \"c\"]\n"
    );
}

#[test]
fn a_gap_with_more_removals_than_new_names_pairs_the_first_removal() {
    let _home = HomeSandbox::new();
    let path =
        write_state_file("profiles = [\n  # one\n  \"a\",\n  # two\n  \"b\",\n  \"c\",\n]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["z", "c"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\n  # one\n  \"z\",\n  # two\n  \"c\",\n]\n"
    );
}

#[test]
fn a_no_op_save_over_a_file_with_no_final_newline_writes_nothing() {
    let _home = HomeSandbox::new();
    let before = "# hand note\nprofiles = []";
    let path = write_state_file(before);
    let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    crate::testutil::set_mtime(&path, stamp);

    let state = load_app_state().expect("load");
    save_app_state(&state).expect("save");

    assert_eq!(std::fs::read_to_string(&path).expect("read after"), before);
    assert_eq!(
        std::fs::metadata(&path)
            .expect("stat")
            .modified()
            .expect("mtime"),
        stamp,
    );
}

#[test]
fn a_no_op_save_over_mixed_line_endings_writes_nothing() {
    let _home = HomeSandbox::new();
    let before = "# hand note\r\nprofiles = []\nwrap_off = false\r\n";
    let path = write_state_file(before);
    let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    crate::testutil::set_mtime(&path, stamp);

    let state = load_app_state().expect("load");
    save_app_state(&state).expect("save");

    assert_eq!(std::fs::read_to_string(&path).expect("read after"), before);
    assert_eq!(
        std::fs::metadata(&path)
            .expect("stat")
            .modified()
            .expect("mtime"),
        stamp,
    );
}

fn proxy_account(service: &str, account: &str) -> ProxyAccount {
    ProxyAccount {
        service: crate::proxy::Service::parse(service).expect("service"),
        account: account.to_string(),
    }
}

/// `name`'s `config.toml` path, its directory created and `body` written.
fn seed_config_toml(name: &ProfileName, body: &str) -> PathBuf {
    let path = profile_config_path(name).expect("config path");
    std::fs::create_dir_all(path.parent().expect("profile dir")).expect("mkdir");
    std::fs::write(&path, body).expect("seed config.toml");
    path
}

/// A first proxy record lands in `config.toml` in place: every byte already
/// in the file stays where it was, comments included, and no preserved-keys
/// marker is written.
#[test]
fn a_first_proxy_record_keeps_every_byte_already_in_config_toml() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("px-first");
    let body =
        "# my notes\nfallback_threshold = 90.0 # hand note\n\n[env]\n# keep me\nFOO = \"bar\"\n";
    let path = seed_config_toml(&name, body);

    write_proxy_record(&name, &proxy_account("stub", "acct-1")).expect("write the record");

    let written = std::fs::read_to_string(&path).expect("read after");
    assert!(written.starts_with(body), "{written}");
    assert!(!written.contains("keys preserved"), "{written}");
    assert_eq!(
        stored_proxy_record(&name),
        Some(proxy_account("stub", "acct-1"))
    );
}

/// A re-bind's record replaces the values of the table already there, in
/// place: the comments above and inside `[proxy]`, its position before
/// `[env]`, and every other line stay byte for byte.
#[test]
fn a_rewritten_proxy_record_replaces_its_values_in_place() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("px-rebind");
    let body = "# my notes\nfallback_threshold = 90.0\n\n# bound by the proxy login\n[proxy]\n# the service\nservice = \"stub\"\naccount = \"acct-1\"\n\n[env]\nFOO = \"bar\"\n";
    let path = seed_config_toml(&name, body);

    write_proxy_record(&name, &proxy_account("stub-two", "acct-2")).expect("rewrite the record");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read after"),
        "# my notes\nfallback_threshold = 90.0\n\n# bound by the proxy login\n[proxy]\n# the service\nservice = \"stub-two\"\naccount = \"acct-2\"\n\n[env]\nFOO = \"bar\"\n"
    );
}

/// A `config.toml` that is not TOML is never written over: the record write
/// refuses with the load's own parse error and the user's bytes stay.
#[test]
fn a_proxy_record_over_a_config_that_is_not_toml_refuses_and_writes_nothing() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("px-garbage");
    let body = "# my notes\nfallback_threshold = 9 0\n";
    let path = seed_config_toml(&name, body);
    let load_err = load_profile(&name).expect_err("the load refuses the file");

    let write_err = write_proxy_record(&name, &proxy_account("stub", "acct-1"))
        .expect_err("the record write refuses the file");

    assert_eq!(write_err.to_string(), load_err.to_string());
    assert_eq!(std::fs::read_to_string(&path).expect("read after"), body);
}

/// A CRLF `config.toml` stays CRLF: the record's lines take the file's own
/// line ending, and the lines already there keep theirs.
#[test]
fn a_proxy_record_in_a_crlf_config_stays_crlf() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("px-crlf");
    let body = "# my notes\r\nfallback_threshold = 90.0\r\n";
    let path = seed_config_toml(&name, body);

    write_proxy_record(&name, &proxy_account("stub", "acct-1")).expect("write the record");

    let written = std::fs::read_to_string(&path).expect("read after");
    assert!(written.starts_with(body), "{written:?}");
    assert_eq!(
        written.matches('\n').count(),
        written.matches("\r\n").count(),
        "every line ends CRLF: {written:?}"
    );
    assert_eq!(
        stored_proxy_record(&name),
        Some(proxy_account("stub", "acct-1"))
    );
}

/// A profile with no `config.toml` yet gets one holding the record (the
/// behaviour before the in-place writer, kept).
#[test]
fn a_proxy_record_for_a_profile_with_no_config_toml_creates_it() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("px-none");
    let path = profile_config_path(&name).expect("config path");
    std::fs::create_dir_all(path.parent().expect("profile dir")).expect("mkdir");

    write_proxy_record(&name, &proxy_account("stub", "acct-1")).expect("write the record");

    assert_eq!(
        stored_proxy_record(&name),
        Some(proxy_account("stub", "acct-1"))
    );
}

/// A record over an inline `proxy = { … }` table keeps the inline shape and
/// its position between the keys around it, the values replaced in place.
#[test]
fn an_inline_proxy_record_keeps_the_inline_shape_in_place() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("px-inline");
    let body = "name = \"px-inline\"\nproxy = { service = \"stub\", account = \"acct-1\" }\nid = \"p-1\"\n";
    let path = seed_config_toml(&name, body);

    write_proxy_record(&name, &proxy_account("stub-two", "acct-2")).expect("rewrite the record");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read after"),
        "name = \"px-inline\"\nproxy = { service = \"stub-two\", account = \"acct-2\" }\nid = \"p-1\"\n"
    );
}

/// A CRLF config holding a multi-line basic string elsewhere survives a
/// record write byte for byte: the string's own CRLF stays inside the string,
/// the file stays CRLF, and it still parses.
#[test]
fn a_crlf_config_holding_a_multiline_string_survives_a_record_write() {
    let _home = HomeSandbox::new();
    let name = ProfileName::from("px-crlf-ml");
    let body = "# my notes\r\nml = \"\"\"\r\nline one\r\nline two\r\n\"\"\"\r\nid = \"p-1\"\r\n";
    let path = seed_config_toml(&name, body);

    write_proxy_record(&name, &proxy_account("stub", "acct-1")).expect("write the record");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read after"),
        "# my notes\r\nml = \"\"\"\r\nline one\r\nline two\r\n\"\"\"\r\nid = \"p-1\"\r\n\r\n[proxy]\r\nservice = \"stub\"\r\naccount = \"acct-1\"\r\n"
    );
    assert_eq!(
        stored_proxy_record(&name),
        Some(proxy_account("stub", "acct-1")),
        "the file still parses"
    );
}

/// A comment after a list's `[` labels the whole list: whichever name ends
/// up first, the comment stays on the bracket's line and never becomes that
/// name's note.
#[test]
fn a_comment_on_a_lists_open_bracket_line_stays_on_that_line_through_every_edit() {
    let _home = HomeSandbox::new();
    let cases: &[(&str, &[&str], &str)] = &[
        (
            "profiles = [ # tried in order\n  \"work\",\n  \"home\",\n]\n",
            &["home", "work"],
            "profiles = [ # tried in order\n  \"home\",\n  \"work\",\n]\n",
        ),
        (
            "profiles = [ # accounts\n  \"a\",\n  \"b\",\n  \"c\",\n]\n",
            &["c", "a", "b"],
            "profiles = [ # accounts\n  \"c\",\n  \"a\",\n  \"b\",\n]\n",
        ),
        (
            "profiles = [ # accounts\n  \"a\",\n  \"b\",\n  \"c\",\n]\n",
            &["b", "a", "c"],
            "profiles = [ # accounts\n  \"b\",\n  \"a\",\n  \"c\",\n]\n",
        ),
        (
            "profiles = [ # accounts\n  \"a\", # A\n  \"b\", # B\n]\n",
            &["b", "a"],
            "profiles = [ # accounts\n  \"b\", # B\n  \"a\", # A\n]\n",
        ),
        (
            "profiles = [ # accounts\n  \"a\",\n  \"b\",\n]\n",
            &["a", "b", "c"],
            "profiles = [ # accounts\n  \"a\",\n  \"b\",\n  \"c\",\n]\n",
        ),
        (
            "profiles = [ # accounts\n  \"a\", # A\n  \"b\",\n]\n",
            &["b"],
            "profiles = [ # accounts\n  # A\n  \"b\",\n]\n",
        ),
        (
            "profiles = [ # accounts\n  \"a\",\n]\n",
            &[],
            "profiles = [ # accounts\n]\n",
        ),
        (
            "profiles = [ # accounts\n  \"a\",\n  \"b\",\n]\n",
            &["z", "b"],
            "profiles = [ # accounts\n  \"z\",\n  \"b\",\n]\n",
        ),
        (
            "profiles = [ # open\r\n  \"a\", # A\r\n  \"b\",\r\n]\r\n",
            &["b", "a"],
            "profiles = [ # open\r\n  \"b\",\r\n  \"a\", # A\r\n]\r\n",
        ),
        (
            "profiles = [ \"a\", # A\n  \"b\", # B\n]\n",
            &["b", "a"],
            "profiles = [ \"b\", # B\n  \"a\", # A\n]\n",
        ),
        (
            "profiles = [ # accounts\n  \"a\", # A\n]\n",
            &[],
            "profiles = [ # accounts\n  # A\n]\n",
        ),
        (
            "profiles = [ # accounts\n  \"a\"]\n",
            &["b", "a"],
            "profiles = [ # accounts\n  \"b\",\n  \"a\"]\n",
        ),
    ];
    let mut wrong = Vec::new();
    for &(fixture, target, expected) in cases {
        let path = write_state_file(fixture);
        let mut state = load_app_state().expect("load");
        state.profiles = target.iter().copied().map(ProfileName::from).collect();
        save_app_state(&state).expect("save");
        let after = std::fs::read_to_string(&path).expect("read");
        if after != expected {
            wrong.push(format!(
                "{fixture:?} -> {target:?}\n  got  {after:?}\n  want {expected:?}"
            ));
        }
        if load_app_state()
            .map(|s| s.profiles != state.profiles)
            .unwrap_or(true)
        {
            wrong.push(format!("{fixture:?}: reload failed or names moved"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The Fallback tab's swap reaches the same editor through the chain: the
/// bracket comment stays put there too.
#[test]
fn a_chain_swap_keeps_the_open_bracket_comment_on_the_bracket_line() {
    let _home = HomeSandbox::new();
    let path = write_state_file(
        "profiles = [\"work\", \"home\"]\n\
         fallback_chain = [ # tried in order\n  \"work\", # day job\n  \"home\",\n]\n",
    );

    let mut state = load_app_state().expect("load");
    state.fallback_chain = ["home", "work"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");

    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [\"work\", \"home\"]\n\
         fallback_chain = [ # tried in order\n  \"home\",\n  \"work\", # day job\n]\n"
    );
}

/// An unpaired removal of the first name under a bracket comment: the
/// comment stays on the bracket's line and the comment block above the
/// removed name carries onto the next one.
#[test]
fn a_bracket_comment_rides_out_an_unpaired_removal_of_the_first_name() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [ # open\n  # above\n  \"a\",\n  \"b\",\n]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["b"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [ # open\n  # above\n  \"b\",\n]\n"
    );
    let back = load_app_state().expect("reload");
    assert_eq!(back.profiles, ["b"].map(ProfileName::from).to_vec());
}

/// The list emptied by a save while `auth_broken` still names the removed
/// account: the bracket comment stays on the bracket's line and the
/// quarantine key beside it keeps its bytes.
#[test]
fn an_auth_broken_save_keeps_the_bracket_comment_when_the_list_empties() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [ # open\n  \"a\",\n]\n");
    crate::profile::set_auth_broken_persisted(&ProfileName::from("a"), true)
        .expect("flag the quarantine");
    crate::profile::update_app_state(|state, _held| {
        state.profiles.clear();
    })
    .expect("empty the list");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [ # open\n]\nauth_broken = [\"a\"]\n"
    );
    let back = load_app_state().expect("reload");
    assert_eq!(back.profiles, Vec::<ProfileName>::new(), "the list emptied");
    assert_eq!(
        back.auth_broken,
        ["a"].map(ProfileName::from).to_vec(),
        "the quarantine stayed"
    );
}

/// The first name moving down: the next name takes the first slot with its
/// own comment block, and the bracket comment stays on the bracket's line.
#[test]
fn a_moved_name_with_its_own_comment_keeps_the_bracket_comment_on_the_bracket_line() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [ # open\n  \"a\",\n  # moves\n  \"b\",\n]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["b", "a"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [ # open\n  # moves\n  \"b\",\n  \"a\",\n]\n"
    );
    let back = load_app_state().expect("reload");
    assert_eq!(back.profiles, ["b", "a"].map(ProfileName::from).to_vec());
}

/// A name moved to the top of a longer list takes its own comment block
/// into the first slot, below the bracket comment, which stays on the
/// bracket's line.
#[test]
fn a_name_moved_to_the_top_with_its_own_comment_leaves_the_bracket_comment_in_place() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [ # open\n  \"a\",\n  \"b\",\n  # top\n  \"c\",\n]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["c", "a", "b"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [ # open\n  # top\n  \"c\",\n  \"a\",\n  \"b\",\n]\n"
    );
    let back = load_app_state().expect("reload");
    assert_eq!(
        back.profiles,
        ["c", "a", "b"].map(ProfileName::from).to_vec()
    );
}

/// Appending the first name to an empty bracket-comment list: the comment
/// stays right after `[` and never reads as the name's note.
#[test]
fn appending_to_an_empty_bracket_comment_list_keeps_the_comment_on_the_bracket_line() {
    let _home = HomeSandbox::new();
    let path = write_state_file("profiles = [ # open\n]\n");
    let mut state = load_app_state().expect("load");
    state.profiles = ["a"].map(ProfileName::from).to_vec();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [ # open\n\"a\"\n]\n"
    );
    let back = load_app_state().expect("reload");
    assert_eq!(back.profiles, ["a"].map(ProfileName::from).to_vec());
}

/// The codex roster's own save reaches the same editor: a removal there
/// keeps the bracket comment on the bracket's line.
#[test]
fn a_codex_roster_edit_keeps_the_open_bracket_comment_on_the_bracket_line() {
    let _home = HomeSandbox::new();
    crate::testutil::write_codex_state("profiles = [ # open\n  \"work\",\n  \"home\",\n]\n");
    let path = clauth_dir()
        .expect("clauth dir")
        .join("codex-profiles.toml");
    crate::codex_profiles::CodexState::update(|state| {
        state.remove_profile("work");
        Ok(())
    })
    .expect("update");
    assert_eq!(
        std::fs::read_to_string(&path).expect("read"),
        "profiles = [ # open\n  \"home\",\n]\n"
    );
    let back = crate::codex_profiles::CodexState::load().expect("reload");
    assert_eq!(back.profiles(), [ProfileName::from("home")].as_slice());
}

// ---- [model_picker] in the profile config ----

const PICKER_ROWS: &str = "[[model_picker.options]]\n\
model = \"kimi-k3.1-pro-uncensored\"\n\
label = \"Kimi K3.1 Pro\"\n\
\n\
[[model_picker.options]]\n\
model = \"glm-5.3-uncensored\"\n\
description = \"fast\"\n\
behaves_as = \"claude-opus-4-8\"\n";

/// The user's picker as written by hand, comment line first.
fn picker_block() -> String {
    format!("# my picker\n[model_picker]\nreplace_built_in = true\n\n{PICKER_ROWS}")
}

fn picker_option(
    model: &str,
    label: Option<&str>,
    description: Option<&str>,
    behaves_as: Option<&str>,
) -> ModelPickerOption {
    ModelPickerOption {
        model: model.to_string(),
        label: label.map(str::to_string),
        description: description.map(str::to_string),
        behaves_as: behaves_as.map(str::to_string),
    }
}

fn expected_picker() -> ModelPicker {
    ModelPicker {
        replace_built_in: Some(true),
        options: vec![
            picker_option(
                "kimi-k3.1-pro-uncensored",
                Some("Kimi K3.1 Pro"),
                None,
                None,
            ),
            picker_option(
                "glm-5.3-uncensored",
                None,
                Some("fast"),
                Some("claude-opus-4-8"),
            ),
        ],
    }
}

/// The span from the user's `# my picker` line through the last row.
fn picker_span(body: &str) -> &str {
    let last_row = "behaves_as = \"claude-opus-4-8\"\n";
    let start = body
        .find("# my picker\n")
        .unwrap_or_else(|| panic!("the `# my picker` comment is gone:\n{body}"));
    let end = body
        .rfind(last_row)
        .unwrap_or_else(|| panic!("the last picker row is gone:\n{body}"))
        + last_row.len();
    &body[start..end]
}

// A [model_picker] table with two rows loads into Profile::model_picker.
#[test]
fn a_model_picker_table_loads_into_the_profile() {
    let _home = HomeSandbox::new();
    raw_config("mp11", &picker_block());
    let profile = load_profile(&ProfileName::from("mp11")).unwrap();
    assert_eq!(profile.model_picker, Some(expected_picker()));
}

// A save that changes an unrelated scalar leaves the [model_picker] block,
// comment above it included, byte-identical.
#[test]
fn a_save_leaves_the_model_picker_block_byte_identical() {
    let _home = HomeSandbox::new();
    let body = format!("effort = \"low\"\nlast_resort = true\n\n{}", picker_block());
    let path = raw_config("mp12", &body);
    let name = ProfileName::from("mp12");
    let mut profile = load_profile(&name).unwrap();
    profile.effort = Some("high".to_string());
    save_profile(&profile).unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.contains("effort = \"high\"\n"), "{after}");
    assert!(
        after.contains(&picker_block()),
        "the picker block, byte for byte, is kept:\n{after}"
    );
    assert_eq!(
        load_profile(&name).unwrap().model_picker,
        Some(expected_picker())
    );
}

// A row with no `model` loads as a blank model; live_options drops blank rows
// and trims the rest.
#[test]
fn a_row_without_model_loads_blank_and_live_options_drops_it() {
    let _home = HomeSandbox::new();
    raw_config(
        "mp13",
        "[model_picker]\n\n[[model_picker.options]]\nlabel = \"x\"\n",
    );
    let profile = load_profile(&ProfileName::from("mp13")).expect("a row missing `model` loads");
    let picker = profile.model_picker.expect("the picker is read");
    assert_eq!(picker.options.len(), 1);
    assert_eq!(picker.options[0].model, "");
    assert_eq!(picker.options[0].label.as_deref(), Some("x"));

    let picker = ModelPicker {
        replace_built_in: None,
        options: vec![
            picker_option("", None, None, None),
            picker_option("   ", None, None, None),
            picker_option("  glm-5.3  ", None, None, None),
        ],
    };
    let live: Vec<&str> = picker.live_options().map(|(model, _)| model).collect();
    assert_eq!(live, ["glm-5.3"]);
}

/// Saves `profile` twice around `clear`/`restore` edits and asserts each save
/// changed the file while the picker span of the file stays `span`.
fn assert_picker_span_survives(
    name: &str,
    body: &str,
    clear: impl Fn(&mut Profile),
    restore: impl Fn(&mut Profile),
) {
    let path = raw_config(name, body);
    let span = picker_span(body).to_string();
    let mut profile = load_profile(&ProfileName::from(name)).unwrap();
    clear(&mut profile);
    save_profile(&profile).unwrap();
    let after_clear = std::fs::read_to_string(&path).unwrap();
    assert_ne!(after_clear, body, "the clear reached the file");
    assert_eq!(
        picker_span(&after_clear),
        span,
        "after the clear:\n{after_clear}"
    );
    restore(&mut profile);
    save_profile(&profile).unwrap();
    let after_restore = std::fs::read_to_string(&path).unwrap();
    assert_ne!(after_restore, after_clear, "the restore reached the file");
    assert_eq!(
        picker_span(&after_restore),
        span,
        "after the restore:\n{after_restore}"
    );
    assert_eq!(
        load_profile(&ProfileName::from(name)).unwrap().model_picker,
        Some(expected_picker())
    );
}

// Clearing and re-setting [models] or [env] around the user's picker leaves
// the picker span byte-identical after each save.
#[test]
fn clearing_and_resetting_a_table_keeps_the_picker_span() {
    let _home = HomeSandbox::new();
    let models_first = format!(
        "[models]\nopus = \"kimi-k3.1-pro-uncensored\"\n\n{}",
        picker_block()
    );
    assert_picker_span_survives(
        "mp14a",
        &models_first,
        |p| p.models = ModelSettings::default(),
        |p| p.models.opus = Some("kimi-k3.1-pro-uncensored".to_string()),
    );

    let env_first = format!("[env]\nFOO = \"bar\"\n\n{}", picker_block());
    assert_picker_span_survives(
        "mp14b",
        &env_first,
        |p| p.env.clear(),
        |p| {
            p.env.insert("FOO".to_string(), "bar".to_string());
        },
    );

    let three = format!(
        "[models]\nopus = \"kimi-k3.1-pro-uncensored\"\n\n[env]\nFOO = \"bar\"\n\n{}",
        picker_block()
    );
    assert_picker_span_survives(
        "mp14c",
        &three,
        |p| p.models = ModelSettings::default(),
        |p| p.models.opus = Some("kimi-k3.1-pro-uncensored".to_string()),
    );
    assert_picker_span_survives(
        "mp14d",
        &three,
        |p| p.env.clear(),
        |p| {
            p.env.insert("FOO".to_string(), "bar".to_string());
        },
    );
}

// Claude Code's camelCase key names load through the serde aliases.
#[test]
fn camel_case_picker_keys_load_through_the_aliases() {
    let _home = HomeSandbox::new();
    raw_config(
        "mp15",
        "[model_picker]\nreplaceBuiltInOptions = true\n\n[[model_picker.options]]\nmodel = \"m\"\nbehavesAs = \"claude-opus-4-8\"\n",
    );
    let picker = load_profile(&ProfileName::from("mp15"))
        .unwrap()
        .model_picker
        .expect("the picker is read");
    assert_eq!(picker.replace_built_in, Some(true));
    assert_eq!(picker.options.len(), 1);
    assert_eq!(
        picker.options[0].behaves_as.as_deref(),
        Some("claude-opus-4-8")
    );
}

// A field written in both spellings is one serde field written twice, so the
// file does not parse; a save names the table and the doubled field, as it
// names `kick_timer` beside `auto_start`, and writes nothing.
#[test]
fn a_save_over_a_picker_field_in_both_spellings_names_it() {
    let _home = HomeSandbox::new();
    for (name, body, key) in [
        (
            "mpflag",
            "[model_picker]\nreplace_built_in = true\nreplaceBuiltInOptions = true\n",
            "model_picker.replaceBuiltInOptions",
        ),
        (
            "mprow",
            "[model_picker]\n\n[[model_picker.options]]\nmodel = \"m\"\nbehaves_as = \"a\"\nbehavesAs = \"b\"\n",
            "model_picker.options.behavesAs",
        ),
        (
            "mpinline",
            "[model_picker]\noptions = [{ model = \"x\", behaves_as = \"a\", behavesAs = \"b\" }]\n",
            "model_picker.options.behavesAs",
        ),
    ] {
        let path = raw_config(name, body);
        assert!(
            load_profile(&ProfileName::from(name)).is_err(),
            "control: {key} beside its other spelling does not load"
        );
        let mut profile = Profile::new(name.to_string(), None, None);
        profile.disabled = true;
        assert_save_refused(&profile, &path, body, key);
    }
}

const PICKER_DOC: &str = "# Per-account /model picker, written as Claude Code's `modelPicker` setting\n\
# in this profile's settings.json. Each [[model_picker.options]] row is one\n\
# entry (`model`, optional `label`, `description`, `behaves_as`), and the\n\
# table is written only while one row has a `model`. With\n\
# `replace_built_in = true` the picker shows only the Default row and these\n\
# entries; false or unset adds them after the built-in lineup. A switch to an\n\
# account without a picker removes only the picker clauth wrote. A save\n\
# never edits this table; creating an account over a leftover config.toml\n\
# replaces it.\n";

const PICKER_EXAMPLE: &str = "# [model_picker]\n\
# replace_built_in = true\n\
#\n\
# [[model_picker.options]]\n\
# model = \"<model id>\"\n\
# label = \"My model\"\n";

// A fresh render with no picker ends with a blank line, the doc block, then
// the commented example, after the [env] doc block and its example.
#[test]
fn a_fresh_render_ends_with_the_picker_doc_and_example() {
    let profile = Profile::new("p".to_string(), None, None);
    assert!(profile.model_picker.is_none());
    let rendered = render_config_toml(&profile);
    let env_block = format!("{}{}", env_doc(), ENV_EXAMPLE);
    let tail = format!("{env_block}\n{PICKER_DOC}{PICKER_EXAMPLE}");
    assert!(
        rendered.ends_with(&tail),
        "the file ends with the env block, one blank line, the picker doc and example:\n{rendered}"
    );
}

// A render for a two-row picker holds a live table that parses back to the
// same picker.
#[test]
fn a_render_with_a_picker_holds_the_live_table() {
    let mut profile = Profile::new("p".to_string(), None, None);
    profile.model_picker = Some(expected_picker());
    let rendered = render_config_toml(&profile);
    assert!(
        rendered.lines().any(|l| l == "[model_picker]"),
        "a live [model_picker] header: {rendered}"
    );
    assert_eq!(
        rendered.matches("[[model_picker.options]]\n").count(),
        2,
        "{rendered}"
    );
    let parsed: ProfileConfig = toml::from_str(&rendered).expect("parse rendered toml");
    assert_eq!(parsed.model_picker, Some(expected_picker()));
}

// A save into a file with no [model_picker] and no example adds neither.
#[test]
fn a_save_adds_no_picker_table_or_example_to_an_older_file() {
    let _home = HomeSandbox::new();
    let body = "# mine\neffort = \"low\"\nlast_resort = true\n\n[models]\nopus = \"x\"\n";
    let path = raw_config("mp73", body);
    let mut profile = load_profile(&ProfileName::from("mp73")).unwrap();
    assert!(profile.model_picker.is_none());
    profile.effort = Some("high".to_string());
    save_profile(&profile).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# mine\neffort = \"high\"\nlast_resort = true\n\n[models]\nopus = \"x\"\n"
    );
}

// ---- the wiki Configuration page documents [model_picker] ----

/// The first ```toml fenced block of `md` whose first line is `[model_picker]`.
fn first_model_picker_toml_block(md: &str) -> Option<String> {
    let mut lines = md.lines();
    while let Some(line) = lines.next() {
        if line.trim_end() != "```toml" {
            continue;
        }
        let body: Vec<&str> = lines
            .by_ref()
            .take_while(|l| l.trim_end() != "```")
            .collect();
        if body.first().map(|l| l.trim_end()) == Some("[model_picker]") {
            return Some(body.join("\n"));
        }
    }
    None
}

// The wiki silk example parses, and the prose, field table and key-table row
// are present.
#[test]
fn the_wiki_silk_example_parses_and_its_rules_are_written() {
    #[derive(serde::Deserialize)]
    struct WikiBlock {
        model_picker: ModelPicker,
    }
    let wiki = include_str!("../../wiki/Configuration.md");
    let block = first_model_picker_toml_block(wiki)
        .expect("wiki/Configuration.md has a ```toml block whose first line is `[model_picker]`");
    let parsed: WikiBlock = toml::from_str(&block).expect("the wiki silk example parses");
    assert_eq!(parsed.model_picker.replace_built_in, Some(true));
    let pairs: Vec<(String, Option<String>)> = parsed
        .model_picker
        .options
        .iter()
        .map(|o| (o.model.clone(), o.label.clone()))
        .collect();
    let want = [
        ("kimi-k3.1-pro-uncensored", "Kimi K3.1 Pro"),
        (
            "deepseek-v4.1-flash-1017-uncensored",
            "DeepSeek V4.1 Flash 1017",
        ),
        (
            "deepseek-v4.1-flash-1017-fast-uncensored",
            "DeepSeek V4.1 Flash 1017 Fast",
        ),
        ("glm-5.3-uncensored", "GLM-5.3"),
        ("glm-5.3-flash-uncensored", "GLM-5.3 Flash"),
        ("hy4-uncensored", "Hy4"),
    ];
    let want: Vec<(String, Option<String>)> = want
        .iter()
        .map(|(m, l)| (m.to_string(), Some(l.to_string())))
        .collect();
    assert_eq!(pairs, want);

    for sentence in [
        "A switch onto an account with no picker removes only the `modelPicker` clauth wrote into `~/.claude/settings.json`: one you set by hand, or edited after clauth wrote it, stays.",
        "An account with a picker writes its own over whatever the file held.",
        "A `clauth start` session's copy of `settings.json` is clauth's own, so an account with no picker starts with none in it.",
        "Claude Code honors `modelPicker` only from managed settings, `--settings` or the SDK, and user settings, and the highest-precedence of those that defines it wins outright, with no merging.",
        "Write each field in one spelling only: a table holding both `replace_built_in` and `replaceBuiltInOptions`, or a row holding both `behaves_as` and `behavesAs`, does not load, and clauth refuses to write that `config.toml`, naming the field written twice.",
        "A save never edits the table; creating an account over a leftover `config.toml` replaces the leftover's table with the new account's, or removes it when the new account has none.",
    ] {
        assert!(
            wiki.contains(sentence),
            "wiki lacks the sentence: {sentence}"
        );
    }

    for row in [
        "| `config.toml` | Claude Code `modelPicker` |",
        "|---|---|",
        "| `replace_built_in` | `replaceBuiltInOptions` |",
        "| `model` | `options[].model` |",
        "| `label` | `options[].label` |",
        "| `description` | `options[].description` |",
        "| `behaves_as` | `options[].behavesAs` |",
    ] {
        assert!(
            wiki.lines().any(|l| l == row),
            "wiki lacks the field-table line: {row}"
        );
    }

    let key_row = "| `[model_picker]` | table | `{}` | `replace_built_in`, `[[model_picker.options]]` (`model`, `label`, `description`, `behaves_as`) |";
    assert!(
        wiki.lines().any(|l| l == key_row),
        "wiki lacks the key-table line: {key_row}"
    );
}

fn with_chains(chains: &[(&str, &[&str], &[&str])]) -> AppConfig {
    let names = |list: &[&str]| list.iter().map(|n| ProfileName::from(*n)).collect();
    let mut cfg = config_of(vec![
        Profile::new("work".to_string(), None, None),
        Profile::new("personal".to_string(), None, None),
    ]);
    for (name, dirs, members) in chains {
        cfg.state.chains.insert(
            (*name).to_string(),
            DirChain {
                directories: dirs.iter().map(ToString::to_string).collect(),
                members: names(members),
            },
        );
    }
    cfg
}

fn mkdirs(home: &Path, rel: &str) -> PathBuf {
    let dir = home.join(rel);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// The deepest directory wins, `~` alone catches the rest of the home, and
// directories match by whole components: `~/work` does not claim `~/workspace`.
#[test]
fn the_deepest_chain_directory_wins() {
    let home = HomeSandbox::new();
    let repo = mkdirs(home.home(), "work/client/repo");
    let other = mkdirs(home.home(), "work/other");
    let workspace = mkdirs(home.home(), "workspace");
    let narrow = with_chains(&[
        ("client", &["~/work/client"], &["work"]),
        ("company", &["~/work"], &["work", "personal"]),
    ]);
    let pick = |cfg: &AppConfig, dir: &Path| cfg.chain_for_dir(dir).unwrap();
    assert_eq!(pick(&narrow, &repo).as_deref(), Some("client"));
    assert_eq!(pick(&narrow, &other).as_deref(), Some("company"));
    assert_eq!(pick(&narrow, &workspace), None);

    let home_wide = with_chains(&[
        ("company", &["~/work"], &["work"]),
        ("rest", &["~"], &["personal"]),
    ]);
    assert_eq!(pick(&home_wide, &repo).as_deref(), Some("company"));
    assert_eq!(pick(&home_wide, &workspace).as_deref(), Some("rest"));
}

// macOS reports `/tmp` as `/private/tmp`, so both sides resolve first.
#[cfg(unix)]
#[test]
fn a_chain_directory_matches_through_a_symlink() {
    let home = HomeSandbox::new();
    let real = mkdirs(home.home(), "real/repo");
    let link = home.home().join("link");
    std::os::unix::fs::symlink(home.home().join("real"), &link).unwrap();
    let cfg = with_chains(&[("linked", &[link.to_str().unwrap()], &["work"])]);
    assert_eq!(cfg.chain_for_dir(&real).unwrap().as_deref(), Some("linked"));
}

// Two chains on one directory is refused naming both and the directory; one
// chain listing it twice is no conflict.
#[test]
fn a_directory_two_chains_claim_is_refused() {
    let home = HomeSandbox::new();
    let repo = mkdirs(home.home(), "work/repo");
    let tied = with_chains(&[
        ("a", &["~/work"], &["work"]),
        ("b", &["~/work/"], &["personal"]),
    ]);
    let err = tied.chain_for_dir(&repo).unwrap_err().to_string();
    let tree = crate::canonical::identity(home.home().join("work")).unwrap();
    assert_eq!(
        err,
        format!(
            "chains 'a' and 'b' both claim {}; keep it in the `directories` of one of them",
            tree.display()
        )
    );

    let twice = with_chains(&[("a", &["~/work", "~/work/"], &["work"])]);
    assert_eq!(twice.chain_for_dir(&repo).unwrap().as_deref(), Some("a"));
}

// A relative entry is refused wherever the start runs: skipping it would hand
// the directory it was meant for to the active account.
#[test]
fn a_relative_chain_directory_is_refused() {
    let home = HomeSandbox::new();
    let notes = mkdirs(home.home(), "notes");
    let cfg = with_chains(&[("private", &["src/private"], &["personal"])]);
    assert_eq!(
        cfg.chain_for_dir(&notes).unwrap_err().to_string(),
        "chain 'private' lists the directory \"src/private\"; write it as an absolute path or under `~/` in profiles.toml"
    );
}

// A chain runs in its written order: its first member is home on every day,
// and the weekday lists and `walk_order` stay with `fallback_chain`.
#[test]
fn a_directory_chain_ignores_the_weekday_lists_and_walk_order() {
    let _home = HomeSandbox::new();
    let mut cfg = with_chains(&[("company", &["~/work"], &["work", "personal"])]);
    cfg.state.walk_order = Some(WalkOrder::MostWeeklyHeadroom);
    cfg.find_mut(&ProfileName::from("personal"))
        .unwrap()
        .preferred_days = vec![Weekday::Sat];
    let (work, personal) = (ProfileName::from("work"), ProfileName::from("personal"));
    let none = HashSet::new();
    assert!(cfg.is_home_on(&personal, Weekday::Sat, &none));

    let scoped = cfg.on_chain("company").unwrap();
    assert!(scoped.is_home_on(&work, Weekday::Sat, &none));
    assert!(!scoped.is_home_on(&personal, Weekday::Sat, &none));
    assert_eq!(scoped.state.walk_order(), WalkOrder::Chain);
    assert!(cfg.on_chain("gone").is_none());
}

// A rename and a delete reach the chains' members, and the save edits the
// block where it stands: comments, layout and unknown keys stay.
#[test]
fn a_chain_follows_a_rename_and_a_delete_in_place() {
    let _home = HomeSandbox::new();
    let before = "profiles = [\"work\", \"personal\"]\n\n\
                  # client repositories\n\
                  [chains.company]\n\
                  directories = [\"~/work\"] # all of them\n\
                  members = [\"work\", \"personal\"]\n\
                  from_the_future = 7\n";
    let path = write_state_file(before);
    let mut state = load_app_state().expect("load");
    with_state_lock(|held| {
        state.rename_all_occurrences(&ProfileName::from("work"), &ProfileName::from("job"), held);
        state.remove(&ProfileName::from("personal"), held);
        Ok::<_, anyhow::Error>(())
    })
    .unwrap();
    save_app_state(&state).expect("save");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        before.replace("[\"work\", \"personal\"]", "[\"job\"]"),
    );
}
