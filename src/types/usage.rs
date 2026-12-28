use super::{
    common::{Id, Number, Right, Time, events, shapes, tables},
    setting::settings,
};

shapes! {
    Usage {
        id: Id,
        r#type: UsageType,
        name: String,
        /// percent, tokens, requests, resets, or a currency code.
        unit: Option<String>,
        used?: Option<Number>,
        left?: Option<Number>,
        of?: Option<Number>,
        length_s?: Option<u64>,
        resets_at?: Option<Time>,
        expires_at?: Option<Time>,
        model?: Option<String>,
        read_at: Option<Time>,
        /// Where it was read; `usage` and `profile` are the vendor's routes of that name.
        from?: Option<UsageFrom>,
        state: UsageState,
        guessed?: bool,
        /// An estimate.
        #[schemars(extend("x-lives" = "sampled"))]
        pace?: Option<UsagePace>,
        text?: Option<String>,
    }

    enum UsageType {
        Window = "window", Balance = "balance", Tokens = "tokens", Meter = "meter", Count = "count",
        Raw = "raw",
    }

    enum UsageFrom {
        Usage = "usage", Profile = "profile", Headers = "headers", Statusline = "statusline",
        Provider = "provider", Proxy = "proxy", Pool = "pool",
    }

    enum UsageState { Live = "live", Refilled = "refilled", Stale = "stale" }

    UsagePace {
        per_hour?: Option<Number>,
        runs_out_at?: Option<Time>,
    }
}

settings! {
    /// How often clauth reads every profile's usage.
    "usage.refresh_every" (Host, Number, "Refresh every") {
        unit("seconds"), min(10), max(3_600), step(10), default(90), was("refresh_interval_ms"),
    }

    /// Keep reading a profile whose window is at 100% until it resets.
    "usage.refresh_spent" (Host, Switch, "Keep refreshing spent profiles") {
        default(true), was("refresh_spent_accounts"),
    }

    /// Refresh an OAuth token before it expires, not after a request is refused.
    "usage.rotate_early" (Host, Switch, "Rotate tokens early") {
        default(true), was("preemptive_rotation"),
    }

    /// Open profiles' 5h windows one at a time instead of all at once.
    "usage.auto_start_queue" (Host, Switch, "Space out auto-start") {
        default(false), was("auto_start_queue"),
    }

    /// Show the burn-rate estimate and time left on usage windows.
    "usage.show_estimates" (Host, Switch, "Show estimates") {
        default(true), was("show_estimates"),
    }

    /// Draw an ideal-pace mark on each usage bar.
    "usage.show_pace" (Host, Switch, "Show pace") {
        default(false), was("show_pace"),
    }

    /// Program to run when a profile crosses its alert threshold, with %s replaced by the message.
    "usage.alert_command" (Host, Text, "Alert program") {
        right(Right::Programs),
        risk("This program runs on the computer with your rights each time the alert fires."),
        was("bell_command"),
    }
}

events! {
    /// direction: over, back.
    "usage.threshold_crossed" (Profile) { usage_id: Text, used: Number, left: Number, direction: Text }
    "usage.reset" (Profile) { usage_id: Text }
    "usage.expiring" (Profile) { usage_id: Text, in_s: Number }
}

tables!(settings, events);
