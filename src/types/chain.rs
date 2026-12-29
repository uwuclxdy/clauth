use serde_json::Value;

use super::{
    common::{
        Can, Harness, Id, Json, Money, Next, Number, Time, actions, events, id, shapes, tables,
    },
    profile::ProfileId,
    setting::settings,
    slot::SlotId,
};

id!(ChainId);

shapes! {
    Chain {
        id: ChainId,
        rev: u64,
        name: String,
        harness?: Option<Harness>,
        members: Vec<ChainMember>,
        order: ChainOrder,
        next?: Option<Next>,
        when_out: ChainWhenOut,
        /// Leave ahead of time by the pace.
        early?: Option<ChainEarly>,
        /// Rest of one session between two moves. Null: 300.
        rest_s?: Option<u64>,
        /// Why nothing can take over, when nothing can.
        say?: Option<String>,
        used_by?: ChainUsedBy,
        can: Can,
    }

    ChainMember {
        /// The profile's id.
        id: ProfileId,
        state: ChainMemberState,
        /// The threshold that was crossed or the profile's own reason.
        why_out?: Option<String>,
        back_at?: Option<Time>,
        /// Models it cannot serve now although its state is `ready` or `in_use`: one model's window is spent, the rest is not.
        cannot_serve?: Vec<String>,
        /// Where the chain leaves this profile. A window's is a used share, a stock's an amount left, a meter's an amount used. They belong to this membership: a profile in two chains has two sets.
        thresholds: Vec<Threshold>,
        may_spend?: Option<Money>,
        /// The walk ends here.
        stop_here?: bool,
        /// With `early`: how far under its own window thresholds the pace may already move it on, in percent. Null: 2.
        #[schemars(range(min = 0))]
        early_margin?: Option<Number>,
    }

    enum ChainMemberState {
        InUse = "in_use", Ready = "ready", Spent = "spent", Skipped = "skipped",
        Disabled = "disabled", Unknown = "unknown",
    }

    Threshold {
        id: Id,
        /// One of the profile's `usage`. Null: every one of this `type` and `length_s`.
        usage_id: Option<Id>,
        r#type: ThresholdType,
        length_s?: Option<u64>,
        at: Number,
        /// False when it follows the chain's.
        own?: bool,
        on?: bool,
        crossed?: bool,
    }

    enum ThresholdType {
        Window = "window", Balance = "balance", Tokens = "tokens", Meter = "meter",
    }

    enum ChainOrder {
        AsListed = "as_listed", SoonestReset = "soonest_reset", MostLeft = "most_left",
    }

    enum ChainWhenOut { StayOnLast = "stay_on_last", SignOut = "sign_out" }

    ChainEarly {
        on: bool,
        /// One floor in percent for all members: under it nobody leaves early. Null: each member's `early_margin` alone.
        above?: Option<Number>,
        #[schemars(range(min = 10, max = 3600))]
        look_ahead_s?: Option<u64>,
    }

    ChainUsedBy {
        slots: Vec<SlotId>,
        sessions: u64,
    }
}

actions! {
    action ChainSave = "chain.save" (on -, right Control) {}
    with ChainSaveInput {
        #[schemars(with = "String")]
        id: ChainId,
        name: String,
        harness?: Option<String>,
    }
    gives ChainSaveResult { chain: ChainId }
    refuses ChainSaveRefusal { TooMany = "too_many" }
    expect ["name", "harness"]

    action ChainDelete = "chain.delete" (on Chain, right Control) {}
    asks ChainDeleteAsk { StillUsed = "still_used" }

    /// The whole order at once.
    action ChainSetMembers = "chain.set_members" (on Chain, right Control) {}
    with ChainSetMembersInput {
        #[schemars(with = "Vec<String>")]
        members: Vec<ProfileId>,
    }
    refuses ChainSetMembersRefusal {
        ProfileMissing = "profile_missing", WrongHarness = "wrong_harness",
    }
    expect ["members[].id"]

    /// not_a_member: without `expect`; with it a profile that is no member is `moved`.
    action ChainEditMember = "chain.edit_member" (on Chain, right Control) {}
    with ChainEditMemberInput {
        #[schemars(with = "String")]
        profile: ProfileId,
        #[schemars(with = "Vec<Value>")]
        thresholds?: Vec<Threshold>,
        #[schemars(with = "Option<Value>")]
        may_spend?: Option<Money>,
        stop_here?: bool,
        #[schemars(range(min = 0))]
        early_margin?: Option<Number>,
    }
    refuses ChainEditMemberRefusal { NotAMember = "not_a_member" }
    expect [
        "members[$profile].thresholds", "members[$profile].may_spend",
        "members[$profile].stop_here", "members[$profile].early_margin",
    ]

    action ChainEdit = "chain.edit" (on Chain, right Control) {}
    with ChainEditInput {
        name?: String,
        order?: ChainOrder,
        when_out?: ChainWhenOut,
        #[schemars(with = "Json")]
        early?: ChainEarly,
        rest_s?: Option<u64>,
    }
    expect ["name", "order", "when_out", "early", "rest_s"]
}

settings! {
    /// The weekly usage percent past which a profile counts as exhausted for the chain.
    "chain.weekly_at" (Chain, Number, "Weekly threshold") {
        unit("percent"), min(50), max(100), default(98), was("weekly_switch_threshold"),
    }

    /// Let auto-switch spend a profile's pay-as-you-go budget once its subscription is spent.
    "chain.spend_budget" (Chain, Switch, "Spend budget") {
        default(false), risk("Auto-switch may spend real money up to each member's own limit."),
        was("spend_budget_switching"),
    }

    /// When a profile has spent its budget limit: sign every profile out, or stay on the last one.
    "chain.when_budget_out" (Chain, Choice, "When the budget is spent") {
        choice("sign_out", "Sign out", None), choice("stay_on_last", "Stay on last", None),
        default("sign_out"), needs("chain.spend_budget"), was("switch_off_when_budget_spent"),
    }
}

events! {
    "chain.exhausted" (Chain) { next_reset_at: Time }
    "chain.available" (Chain) { next_reset_at: Time }
}

tables!(actions, settings, events);
