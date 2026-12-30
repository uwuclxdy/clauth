use std::collections::BTreeMap;

use serde_json::Value;

use super::{
    common::{
        Can, ClockTime, Day, Id, Json, Kind, Money, Number, Outcome, Raw, Sender, Time, actions,
        id, shapes, tables,
    },
    slot::SlotId,
};

id!(RuleId);

shapes! {
    union RuleWhen by "is" {
        Event(RuleWhenEvent) = "event",
        At(RuleWhenAt) = "at",
        Repeat(RuleWhenRepeat) = "repeat",
    }

    RuleWhenEvent {
        /// An event of GET /schema.
        event: String,
        /// Values its fields must have.
        filter?: Option<Json>,
        /// It has to stay so for this long.
        for_s?: Option<u64>,
    }

    RuleWhenAt {
        at: Time,
    }

    RuleWhenRepeat {
        #[schemars(length(min = 1))]
        days: Vec<Day>,
        at: ClockTime,
        /// IANA name.
        zone: String,
    }

    /// An automation: either `when` something happens `do` these actions, once per change; or `while` these things are so `keep` something. A recurring prompt is a rule.
    #[schemars(extend("oneOf" = [{"required": ["when", "do"]}, {"required": ["while", "keep"]}]))]
    Rule {
        when?: RuleWhen,
        id: RuleId,
        rev: u64,
        name: String,
        /// Id of the ready-made rule it is, null for one somebody wrote.
        built_in: Option<String>,
        on: bool,
        /// Who wrote it.
        by: Sender,
        #[schemars(length(max = 16))]
        r#if?: Vec<Condition>,
        #[schemars(length(min = 1, max = 8))]
        r#do?: Vec<RuleAction>,
        /// Empty: always.
        #[schemars(length(max = 16))]
        r#while?: Vec<Condition>,
        /// The computer awake, questions kept for a device, a slot on its profile.
        keep?: RuleKeep,
        until?: Option<Time>,
        /// For `while`: whether it keeps now.
        active?: bool,
        /// Parameters with their defaults. `$param.<name>` in a text of `do` takes one; rule.run may give others.
        params?: Option<BTreeMap<String, String>>,
        limits?: Option<RuleLimits>,
        /// Rest before it runs again for the same object.
        cooldown_s?: Option<u64>,
        /// What a time that passed while the computer slept does.
        missed?: RuleMissed,
        next_at: Option<Time>,
        /// Newest first.
        #[schemars(length(max = 20))]
        log: Vec<RuleLogEntry>,
        can: Can,
    }

    RuleKeep {
        what: RuleKeepWhat,
        /// Id of the slot.
        of?: Option<SlotId>,
    }

    enum RuleKeepWhat { Awake = "awake", Questions = "questions", Slot = "slot" }

    RuleLimits {
        runs_per_day?: Option<u64>,
        /// Money a day. A rule that starts or writes to a session needs one.
        spend?: Option<Money>,
        /// Percent a profile must have left.
        least_left?: Option<Number>,
        quiet?: Option<RuleLimitsQuiet>,
    }

    RuleLimitsQuiet {
        from: String,
        to: String,
        zone: String,
    }

    enum RuleMissed { RunOnce = "run_once", LeaveOut = "leave_out" }

    RuleLogEntry {
        at: Time,
        outcome: Outcome,
        /// Why it did not run, a code of an open list: `off`, `needs_event`, `if`, `while`, `cooldown`, `own_cause`, `cap`; or the code of the action in `do` that was refused.
        why?: Option<String>,
        /// What it made.
        gave?: Option<RuleLogGave>,
    }

    RuleLogGave {
        kind: Kind,
        id: Id,
    }

    Condition {
        of: ConditionOf,
        /// Path into the object, `state.is`.
        field: String,
        is: ConditionIs,
        value: Raw,
    }

    ConditionOf {
        kind: Kind,
        /// Null: the one the event is about.
        id?: Option<Id>,
    }

    enum ConditionIs {
        Equal = "equal", NotEqual = "not_equal", Above = "above", Below = "below", OneOf = "one_of",
        Known = "known",
    }

    /// An action as in POST /actions, without an id. `$event.<field>` in `on` and in texts takes a value of the event, `$param.<name>` in texts one of the rule's `params`.
    RuleAction {
        action: String,
        on?: Option<String>,
        with?: Json,
    }
}

actions! {
    /// With `when` and `do`, or with `while` and `keep`. The device needs the right of every action in `do`, and `settings` to keep questions. no_cap: its `do` starts or writes to a session and `limits.spend` is empty.
    action RuleSave = "rule.save" (on -, right Sessions) {}
    with RuleSaveInput {
        #[schemars(with = "String")]
        id: RuleId,
        name: String,
        on?: bool,
        #[schemars(with = "Json")]
        when?: RuleWhen,
        #[schemars(with = "Vec<Value>")]
        r#if?: Vec<Condition>,
        r#do?: Vec<RuleAction>,
        #[schemars(with = "Vec<Value>")]
        r#while?: Vec<Condition>,
        #[schemars(with = "Json")]
        keep?: RuleKeep,
        #[schemars(with = "Option<String>")]
        until?: Option<Time>,
        #[schemars(with = "Option<Json>")]
        limits?: Option<RuleLimits>,
        cooldown_s?: Option<u64>,
        missed?: RuleMissed,
        params?: Option<BTreeMap<String, String>>,
    }
    gives RuleSaveResult { rule: RuleId }
    asks RuleSaveAsk { ModeSkipsAllQuestions = "mode_skips_all_questions" }
    refuses RuleSaveRefusal {
        TooMany = "too_many", EventUnknown = "event_unknown",
        ActionNotAllowed = "action_not_allowed", NoCap = "no_cap",
    }
    expect [
        "name", "on", "when", "if", "do", "while", "keep", "until", "limits", "cooldown_s",
        "missed", "params",
    ]

    action RuleEnable = "rule.enable" (on Rule, right Sessions) {}

    action RuleDisable = "rule.disable" (on Rule, right Sessions) {}

    action RuleRun = "rule.run" (on Rule, right Sessions) {}
    with RuleRunInput {
        params?: Option<BTreeMap<String, String>>,
    }
    refuses RuleRunRefusal { NeedsEvent = "needs_event" }

    /// Says what it would do now and does nothing. `would` is empty when it would do nothing, and `why` says why, by a code of `Rule.log[].why`.
    action RuleTry = "rule.try" (on Rule, right Read) { kept: false }
    gives RuleTryResult { would: Vec<RuleAction>, why: Option<String> }

    action RuleDelete = "rule.delete" (on Rule, right Sessions) {}
}

tables!(actions);
