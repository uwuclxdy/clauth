use serde_json::{Value, json};

use super::{
    chain::ChainId,
    common::{
        Can, Date, Day, Form, Harness, Id, Money, Named, Right, SaysUnknown, Secret, Time, Unknown,
        YesNoUnknown, actions, events, id, shapes, tables,
    },
    preset::PresetId,
    service::ServiceId,
    setting::{Applies, EntryType, settings},
    slot::SlotId,
    usage::Usage,
};

id!(ProfileId);

shapes! {
    Profile {
        id: ProfileId,
        rev: u64,
        name: String,
        /// Null for a profile of a pool that serves every harness.
        harness: Option<Harness>,
        provider: Named,
        /// The service that owns it (shunt, a proxy). Null when clauth does.
        service?: Option<ServiceId>,
        /// The service's own id of it.
        service_id?: Option<String>,
        /// pool_member: inside shunt or a proxy, clauth holds no login of it. gateway_client: spends through shunt.
        r#type: ProfileType,
        endpoint?: Option<String>,
        login: ProfileLoginStatus,
        /// What stands behind the login at the vendor. Two profiles with the same `account.id` spend one: their usage is the same and is shown once.
        account?: Option<ProfileAccount>,
        preset?: Option<ProfilePreset>,
        /// Every slot that names it in `profiles` or `resting`.
        in_slots: Vec<SlotId>,
        /// Every chain that has it as a member.
        in_chains?: Vec<ChainId>,
        usage: Vec<Usage>,
        /// For a narrow row, each an id out of `usage`: the short window, the long one, and what is there as an amount (a balance, tokens).
        headline: ProfileHeadline,
        buys?: Option<PlanValue>,
        available: ProfileAvailable,
        /// Banked limit resets.
        resets?: Vec<LimitReset>,
        reading?: ProfileReading,
        /// Live sessions that spend it.
        sessions?: u64,
        /// Sessions, delegates and seen subagents that run on it now, and those a kind of work picked it for that have not started.
        seats?: ProfileSeats,
        /// Kinds of work take it first until then.
        free_until?: Option<Time>,
        note?: Option<String>,
        disabled: bool,
        preferred_days?: Vec<Day>,
        preferred?: bool,
        models?: Option<ProfileModels>,
        can: Can,
        unknown: Unknown,
    }

    enum ProfileType {
        Login = "login", ApiKey = "api_key", Token = "token", Proxy = "proxy",
        PoolMember = "pool_member", GatewayClient = "gateway_client",
    }

    ProfileLoginStatus {
        state: ProfileLoginState,
        say?: Option<String>,
        since?: Option<Time>,
        expires_at?: Option<Time>,
        fix?: Option<String>,
    }

    enum ProfileLoginState {
        Good = "good", Expiring = "expiring", Dead = "dead", Missing = "missing",
        Refused = "refused", Unknown = "unknown",
    }

    ProfileAccount {
        /// Null: nobody knows the account, and this profile shares its usage with no other.
        id: Option<String>,
        /// The email or the name the vendor gives it.
        name: Option<String>,
        /// True when a person said with `profile.set_account` whose it is.
        by_hand?: bool,
        plan?: Option<ProfileAccountPlan>,
    }

    ProfileAccountPlan {
        name: Option<String>,
        state?: Option<ProfileAccountPlanState>,
        ends_at?: Option<Date>,
        bills_at?: Option<Date>,
        before_weekly_reset?: Option<bool>, // PLACEHOLDER(copy)
    }

    enum ProfileAccountPlanState { Active = "active", Canceled = "canceled", Unknown = "unknown" }

    ProfilePreset {
        id: PresetId,
        /// Model names that still hold the preset's old ones.
        behind: Vec<String>,
    }

    ProfileHeadline {
        short: Option<Id>,
        long: Option<Id>,
        stock: Option<Id>,
    }

    ProfileAvailable {
        is: YesNoUnknown,
        /// The one that weighs most first.
        why?: Vec<ProfileAvailableWhy>,
        say?: Option<String>,
        until?: Option<Time>,
    }

    enum ProfileAvailableWhy {
        Spent = "spent", Disabled = "disabled", SignedOut = "signed_out", Refused = "refused",
        CreditCap = "credit_cap", CoolingDown = "cooling_down", NotPolled = "not_polled",
    }

    LimitReset {
        id: Id,
        name: String,
        #[schemars(with = "Vec<String>")]
        resets_what?: Vec<Id>,
        state: LimitResetState,
        until?: Option<Time>,
        left?: Option<u64>, // PLACEHOLDER(copy)
    }

    enum LimitResetState { Usable = "usable", NotNow = "not_now", Spent = "spent" }

    ProfileReading {
        state: ProfileReadingState,
        read_at?: Option<Time>,
        next_read_at?: Option<Time>,
        say?: Option<String>,
    }

    enum ProfileReadingState { Live = "live", Stale = "stale", Failed = "failed", Off = "off" }

    ProfileSeats {
        used: u64,
        /// The setting `profile.at_once`. Null: no bound.
        of?: Option<u64>,
    }

    ProfileModels {
        count: Option<u64>,
        default?: Option<String>,
    }

    /// What the plan buys, worked out from the person's own use between `from` and `to`. No vendor says it, so every client marks it as an estimate. Null until there was enough use to say.
    PlanValue {
        #[schemars(with = "Value")]
        #[schemars(extend("const" = true))]
        estimate: bool,
        from: Time,
        to: Time,
        windows: Vec<PlanWindow>,
        /// A month, out of the setting `profile.plan_price`.
        plan_price?: Option<Money>,
        /// Per million tokens. Null while `plan_price` is.
        price_per_million: Option<Money>,
    }

    PlanWindow {
        /// A window out of `usage`.
        #[schemars(with = "String")]
        usage_id: Id,
        /// What one whole window gives, with the models and the cache this person uses.
        tokens: u64,
    }

    enum ProfileAddHow {
        Browser = "browser", Code = "code", ApiKey = "api_key", Token = "token",
        TakeCurrent = "take_current", Preset = "preset", Proxy = "proxy", Pool = "pool",
        Console = "console",
    }

    enum ProfileLoginHow {
        Browser = "browser", Code = "code", Token = "token", ApiKey = "api_key",
        TakeCurrent = "take_current", Console = "console", Proxy = "proxy",
    }

    enum ProfileLoginAllHow { Browser = "browser", Code = "code" }
}

impl SaysUnknown for Profile {
    fn unknown_mut(&mut self) -> &mut Unknown {
        &mut self.unknown
    }
}

actions! {
    /// browser and code open a question of type `sign_in`. name_taken: asked where the profile of that name has the same harness and provider, to sign in to that one instead (only its login is replaced, its settings and history stay, and `result.profile` is that profile); refused where it has another, because the login cannot go there.
    action ProfileAdd = "profile.add" (on -, right Profiles) {}
    with ProfileAddInput {
        name: String,
        how: ProfileAddHow,
        harness?: Option<String>,
        provider?: Option<String>,
        service?: Option<ServiceId>,
        preset?: Option<PresetId>,
        endpoint?: Option<String>,
        secret?: Option<Secret>,
        model?: Option<String>,
    }
    gives ProfileAddResult { profile: ProfileId }
    asks ProfileAddAsk {
        NameTaken = "name_taken", LoginBelongsToAnother = "login_belongs_to_another",
    }
    refuses ProfileAddRefusal {
        TooMany = "too_many", NameTaken = "name_taken", NameInvalid = "name_invalid",
        KeyRefused = "key_refused", HarnessMissing = "harness_missing",
    }

    /// console: Alibaba's console login. proxy: signs in again through the proxy that owns it.
    action ProfileLogin = "profile.login" (on Profile, right Profiles) {}
    with ProfileLoginInput {
        how: ProfileLoginHow,
        secret?: Option<Secret>,
    }
    asks ProfileLoginAsk {
        ReplacesALogin = "replaces_a_login", StillUsed = "still_used",
        LoginBelongsToAnother = "login_belongs_to_another",
    }
    refuses ProfileLoginRefusal {
        PoolMember = "pool_member", HarnessMissing = "harness_missing", KeyRefused = "key_refused",
    }

    /// Signs in again to `profiles`, else to every one whose `login.state` is dead, missing or refused, bar those of type `pool_member`, which no sign-in can mend. One question of type `sign_in` at a time: the next opens when the one before closed, and deny skips that profile. A login lands on the one of them whose account it is. `result` holds their ids and grows with each.
    action ProfileLoginAll = "profile.login_all" (on -, right Profiles) {}
    with ProfileLoginAllInput {
        #[schemars(with = "Option<Vec<String>>")]
        profiles?: Option<Vec<ProfileId>>,
        #[schemars(extend("default" = "browser"))]
        how?: ProfileLoginAllHow,
    }
    gives ProfileLoginAllResult {
        done: Vec<ProfileId>,
        skipped: Vec<ProfileId>,
        left: Vec<ProfileId>,
    }
    asks ProfileLoginAllAsk { LoginBelongsToAnother = "login_belongs_to_another" }
    refuses ProfileLoginAllRefusal {
        NothingBroken = "nothing_broken", HarnessMissing = "harness_missing",
    }

    /// This profile and that one share one account. null goes back to what the vendor says.
    action ProfileSetAccount = "profile.set_account" (on Profile, right Profiles) {}
    with ProfileSetAccountInput {
        same_as: Option<ProfileId>,
    }
    refuses ProfileSetAccountRefusal { VendorSaysOtherwise = "vendor_says_otherwise" }
    expect ["account.id"]

    action ProfileLogout = "profile.logout" (on Profile, right Profiles) {}
    asks ProfileLogoutAsk { StillUsed = "still_used" }

    action ProfileRename = "profile.rename" (on Profile, right Profiles) {
        form: Some(Form::Apply),
    }
    with ProfileRenameInput {
        name: String,
    }
    refuses ProfileRenameRefusal { NameTaken = "name_taken", NameInvalid = "name_invalid" }
    expect ["name"]

    action ProfileCopy = "profile.copy" (on Profile, right Profiles) {}
    with ProfileCopyInput {
        name: String,
    }
    gives ProfileCopyResult { profile: ProfileId }
    refuses ProfileCopyRefusal {
        TooMany = "too_many", NameTaken = "name_taken", NameInvalid = "name_invalid",
    }

    action ProfileSetNote = "profile.set_note" (on Profile, right Control) {
        form: Some(Form::Apply),
    }
    with ProfileSetNoteInput {
        note: Option<String>,
    }
    expect ["note"]

    /// The profile a chain returns to, always or on these days. day_taken: refused where the other profile is preferred every day, asked where it gives up that day.
    action ProfileSetPreferred = "profile.set_preferred" (on Profile, right Control) {}
    with ProfileSetPreferredInput {
        preferred?: bool,
        days?: Vec<Day>,
    }
    asks ProfileSetPreferredAsk { DayTaken = "day_taken" }
    refuses ProfileSetPreferredRefusal { DayTaken = "day_taken" }
    expect ["preferred", "preferred_days"]

    action ProfileEnable = "profile.enable" (on Profile, right Control) {}

    action ProfileDisable = "profile.disable" (on Profile, right Control) {}
    asks ProfileDisableAsk { StillUsed = "still_used" }

    /// Reads its usage now.
    action ProfileRefreshUsage = "profile.refresh_usage" (on Profile, right Read) { kept: false }
    refuses ProfileRefreshUsageRefusal { CoolingDown = "cooling_down", PoolMember = "pool_member" }

    action ProfileRefreshAllUsage = "profile.refresh_all_usage" (on -, right Read) { kept: false }

    action ProfileUseReset = "profile.use_reset" (on Profile, right Profiles) {}
    with ProfileUseResetInput {
        #[schemars(with = "String")]
        reset: Id,
    }
    asks ProfileUseResetAsk { SpendsAReset = "spends_a_reset" }
    refuses ProfileUseResetRefusal { NotUsableNow = "not_usable_now" }

    /// Rotates its token now.
    action ProfileRenewLogin = "profile.renew_login" (on Profile, right Profiles) {}
    refuses ProfileRenewLoginRefusal { NoLogin = "no_login", CoolingDown = "cooling_down" }

    /// Deletes a stored long-lived token and keeps the login.
    action ProfileDeleteToken = "profile.delete_token" (on Profile, right Profiles) {}
    asks ProfileDeleteTokenAsk { StillUsed = "still_used" }

    action ProfileDelete = "profile.delete" (on Profile, right Profiles) {
        form: Some(Form::Flow),
    }
    asks ProfileDeleteAsk { DeleteForGood = "delete_for_good", StillUsed = "still_used" }
    refuses ProfileDeleteRefusal { PoolMember = "pool_member" }

    /// `only`: these model names (Profile.preset.behind); a person's own names stay.
    action ProfileApplyPreset = "profile.apply_preset" (on Profile, right Profiles) {}
    with ProfileApplyPresetInput {
        #[schemars(with = "String")]
        preset: PresetId,
        only?: Vec<String>,
    }
}

settings! {
    /// Keep this profile out of auto-switch while its usage-credit cap is spent.
    "profile.check_credit_cap" (Profile, Switch, "Credit gate") {
        default(true), was("check_credit_cap"),
    }

    /// Keep a profile's other saved logins and keys with it across switches.
    "profile.keep_other_keys" (Host, Switch, "Keep other keys") {
        default(true), was("preserve_non_login_keys"),
    }

    /// Keep MCP server logins the same across every profile.
    "profile.sync_mcp_logins" (Host, Switch, "Sync MCP logins") {
        default(true), was("sync_mcp_logins"),
    }

    "profile.own_mcp_logins" (Profile, Switch, "Own MCP logins") { // PLACEHOLDER(copy)
        default(false),
    }

    /// API base URL this profile calls instead of claude.ai; unset means an OAuth profile.
    "profile.endpoint" (Profile, Text, "Endpoint") {
        right(Right::Profiles), risk("This address receives the profile's key."), was("base_url"),
    }

    /// API key for this profile's endpoint.
    "profile.api_key" (Profile, Secret, "API key") {
        right(Right::Profiles),
        risk("Replaces the key this profile sends; the old key stops working for it."),
        was("api_key"),
    }

    /// Send a one-token message each tick while the profile has no 5h window, so one opens.
    "profile.auto_start" (Profile, Switch, "Auto-start") {
        default(false), was("auto_start"),
    }

    /// Read usage by sending a one-token message when /usage cannot be read.
    "profile.usage_probe" (Profile, Switch, "Usage probe") {
        default(false), was("usage_probe"),
    }

    /// How often the usage probe runs for this profile.
    "profile.usage_probe_every" (Profile, Number, "Probe every") {
        unit("seconds"), min(60), max(450), step(30), default(90), needs("profile.usage_probe"),
        was("usage_probe_interval_ms"),
    }

    /// Extra environment variables for this profile's sessions. Names that another setting owns are refused.
    "profile.env" (Profile, Map, "Environment") {
        entries(EntryType::Text), default(json!({})), right(Right::Programs),
        risk("Every session on this profile starts with these; an address here receives the profile's key."),
        applies(Applies::NextSession), was("env"),
    }

    /// Default model for this profile's sessions.
    "profile.model" (Profile, Text, "Model") {
        applies(Applies::NextSession), was("models.default"),
    }

    /// Model the opus tier alias resolves to for this profile.
    "profile.model_opus" (Profile, Text, "Opus model") {
        applies(Applies::NextSession), was("models.opus"),
    }

    /// Model the sonnet tier alias resolves to for this profile.
    "profile.model_sonnet" (Profile, Text, "Sonnet model") {
        applies(Applies::NextSession), was("models.sonnet"),
    }

    /// Model the haiku tier alias resolves to for this profile.
    "profile.model_haiku" (Profile, Text, "Haiku model") {
        applies(Applies::NextSession), was("models.haiku"),
    }

    /// Model the fable tier alias resolves to for this profile.
    "profile.model_fable" (Profile, Text, "Fable model") {
        applies(Applies::NextSession), was("models.fable"),
    }

    /// Model subagents run on for this profile.
    "profile.model_subagent" (Profile, Text, "Subagent model") {
        applies(Applies::NextSession), was("models.subagent"),
    }

    /// Model Claude Code's server-side advisor runs on for this profile.
    "profile.model_advisor" (Profile, Text, "Advisor model") {
        applies(Applies::NextSession), was("models.advisor"),
    }

    /// Extra models shown in Claude Code's /model picker for this profile.
    "profile.model_picker" (Profile, List, "Model picker entries") {
        entries(EntryType::Text), default(json!([])), applies(Applies::NextSession),
        was("model_picker.options"),
    }

    /// Show only the configured models in Claude Code's /model picker.
    "profile.model_picker_only" (Profile, Switch, "Picker entries only") {
        default(false), applies(Applies::NextSession), needs("profile.model_picker"),
        was("model_picker.replace_built_in"),
    }

    /// Reasoning effort for this profile's sessions.
    "profile.effort" (Profile, Text, "Effort") {
        applies(Applies::NextSession), was("effort"),
    }

    /// Reasoning effort for one model on this profile.
    "profile.model_effort" (Profile, Map, "Effort per model") {
        entries(EntryType::Text), default(json!({})), applies(Applies::NextSession),
        was("model_effort"),
    }

    /// Give this profile's sessions a token the daemon re-stamps from the usage chain.
    "profile.renewed_token" (Profile, Switch, "Renewed token") {
        default(false), was("rolling_token"),
    }

    /// Day the profile's canceled plan ends, as YYYY-MM-DD.
    "profile.plan_ends" (Profile, Text, "Plan ends") {
        pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}$"), was("plan_ends"),
    }

    /// Billing day of the profile's renewing plan, as YYYY-MM-DD.
    "profile.plan_renews" (Profile, Text, "Plan renews") {
        pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}$"), was("plan_renews"),
    }

    "profile.plan_period" (Profile, Choice, "Plan period") { // PLACEHOLDER(copy)
        choice("month", "Month", None), choice("year", "Year", None), default("month"),
        needs("profile.plan_renews"),
    }

    /// Usage percent at which this profile's alert fires; unset turns the alert off.
    "profile.alert_at" (Profile, Number, "Alert at") {
        unit("percent"), min(0), max(100), was("bell_threshold"),
    }

    /// Session token of an Alibaba Model Studio console login.
    "profile.console_token" (Profile, Secret, "Console token") {
        right(Right::Profiles), risk("Replaces the console session this profile reads usage with."),
        was("console.token"),
    }

    /// Which Alibaba Model Studio console the token belongs to.
    "profile.console_site" (Profile, Choice, "Console site") {
        choice("domestic", "Domestic", None), choice("international", "International", None),
        default("domestic"), right(Right::Profiles), was("console.site"),
    }

    /// Region id this profile's Alibaba console token sends.
    "profile.console_region" (Profile, Text, "Console region") {
        default("cn-beijing"), right(Right::Profiles), was("console.region"),
    }

    /// Keeps stored logins and keys encrypted with a key this computer holds; a reinstall or another computer needs new sign-ins.
    "profile.encrypt_logins" (Host, Switch, "Encrypt stored logins") { // PLACEHOLDER(copy)
        default(false),
    }

    /// Put a stored login in the place of one that the vendor has ended.
    "profile.rescue_dead_login" (Host, Switch, "Rescue a dead login") {
        default(false),
    }

    /// How many agents may run on this profile at the same time; unset is no bound.
    "profile.at_once" (Profile, Number, "At most at once") {
        min(1), max(1_000),
    }

    /// Kinds of work take this profile first until then, as YYYY-MM-DDTHH:MMZ.
    "profile.free_until" (Profile, Text, "Free until") {
        pattern("^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}Z$"),
    }

    /// What the profile's plan costs a month, as 200 USD; clauth works out from it what a million tokens cost.
    "profile.plan_price" (Profile, Text, "Plan price") {
        pattern(r"^[0-9]+(\.[0-9]{1,2})? [A-Z]{3}$"),
    }

    /// Effort this profile's sessions start with, which /effort can still change; unset follows session.start_effort, "default" is the harness's own.
    "profile.start_effort" (Profile, Text, "Start effort") {
        applies(Applies::NextSession),
    }

    /// Arguments every Claude Code start on this profile gets, before the caller's own; unset follows session.claude_args.
    "profile.claude_args" (Profile, List, "Claude Code arguments") {
        entries(EntryType::Text), right(Right::Programs),
        risk("An argument can name a program or a settings file that runs with your rights."),
        applies(Applies::NextSession),
    }

    /// Write what a codex session changed in its config to your own; an edit you made meanwhile wins.
    "profile.codex_write_back" (Profile, Switch, "Write codex's config back") {
        default(false),
        risk("A session on this profile can change the config that a plain codex starts with."),
        applies(Applies::NextSession),
    }

    /// Give codex sessions on this profile your own hooks, with the trust you gave them.
    "profile.codex_carry_hooks" (Profile, Switch, "Carry codex hooks") {
        default(false), right(Right::Programs),
        risk("The programs your hooks name run in every codex session on this profile."),
        applies(Applies::NextSession),
    }
}

events! {
    "profile.login_failing" (Profile) { why: Text }
    "profile.signed_out" (Profile) { why: Text }
    "profile.plan_changed" (Profile) { from: Text, to: Text }
}

tables!(actions, settings, events);
