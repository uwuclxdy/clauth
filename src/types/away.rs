use super::{
    common::{
        Can, Caps, ClockTime, Day, Money, Named, Sender, Time, actions, events, id, shapes, tables,
    },
    question::QuestionId,
    session::SessionId,
    setting::settings,
};

id!(AwayId);

shapes! {
    /// Marked `preview`. One object: whether the person is there.
    Away {
        id: AwayId,
        rev: u64,
        state: AwayState,
        /// desk: the phone is on. quiet: nothing rings.
        level: Option<AwayLevel>,
        by?: Option<Sender>,
        /// When away begins, for one set with `in_s`, also while `asking`; while `on`, when it began. Null while `off` with nothing planned.
        from?: Option<Time>,
        until?: Option<Time>,
        /// The sessions that were asked first what they need.
        asked?: Vec<AwayAsked>,
        caps?: Option<Caps>,
        /// Of the last time, until the next one starts.
        digest?: Option<AwayDigest>,
        can: Can,
    }

    enum AwayState { Off = "off", Asking = "asking", On = "on" }

    enum AwayLevel { Desk = "desk", Quiet = "quiet" }

    AwayAsked {
        session: SessionId,
        answered: bool,
    }

    /// Built from objects, without a model.
    AwayDigest {
        from: Time,
        to: Time,
        finished: Vec<Named>,
        died: Vec<Named>,
        /// Open questions.
        waits: Vec<QuestionId>,
        /// How many questions were closed because nobody was there.
        snoozed: u64,
        started?: u64,
        spent?: Option<Money>,
    }

    /// The next time that one of these days has this hour, also over a change of the clock. The object has the resolved time beside it (`Away.until`), so no client needs a table of time zones.
    NextTime {
        #[schemars(length(min = 1))]
        days: Vec<Day>,
        at: ClockTime,
        /// IANA name.
        zone: String,
    }

    enum AwayAskFirst { None = "none", Working = "working", All = "all" }
}

actions! {
    /// Away begins at once, or `in_s` from now. With `ask_first` the `state` is `asking` before that, from now until each asked session has its answer, 15 minutes at the most; with `in_s` as well until that time, whoever has answered by then. Sent again without `ask_first` it begins at once. It lasts until `until` or `until_next`, both together are `invalid`; neither: until away.end. `ask_first`: `working` are sessions that work or hold a job, `none` is as if left out. A rule may use it.
    action AwayStart = "away.start" (on -, right Control) {}
    with AwayStartInput {
        in_s?: u64,
        #[schemars(with = "Option<String>")]
        until?: Option<Time>,
        until_next?: NextTime,
        level: AwayLevel,
        ask_first?: AwayAskFirst,
        caps?: Option<Caps>,
    }
    asks AwayStartAsk { CostsMuch = "costs_much" }
    refuses AwayStartRefusal { UntilPassed = "until_passed" }

    action AwayEnd = "away.end" (on -, right Control) {}
    gives AwayEndResult { digest: AwayDigest }
    refuses AwayEndRefusal { NotAway = "not_away" }

    /// What asking first would read and cost.
    action AwayTry = "away.try" (on -, right Read) { kept: false }
    with AwayTryInput {
        ask_first: AwayAskFirst,
    }
    gives AwayTryResult {
        sessions: Vec<SessionId>,
        cold_tokens: u64,
        cost: Option<Money>,
        left_out: Vec<SessionId>,
    }
}

settings! {
    /// What a session is told when it asks and nobody is there.
    "away.say" (Host, Text, "While away") {
        default("Nobody is there. Decide what can be undone, park the rest."),
    }

    /// Share of each window that stays unused while nobody is there.
    "away.least_left" (Host, Number, "Keep back while away") {
        unit("percent"), min(0), max(90), default(20),
    }
}

events! {
    "away.started" (Away) { level: Text }
    "away.ended" (Away) {}
}

tables!(actions, settings, events);
