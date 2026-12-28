use super::{
    common::{Can, Sender, Time, actions, events, id, shapes, tables},
    project::ProjectId,
    run::RunId,
    setting::settings,
};

id!(ClaimId);

shapes! {
    /// Marked `preview`. What a session or a program holds.
    Claim {
        id: ClaimId,
        rev: u64,
        r#type: ClaimType,
        #[schemars(length(max = 200))]
        name: String,
        project?: Option<ProjectId>,
        how: ClaimHow,
        by: Sender,
        run?: Option<RunId>,
        state: ClaimState,
        since: Time,
        idle_since?: Option<Time>,
        waiting?: Vec<Sender>,
        can: Can,
    }

    enum ClaimType {
        Checkout = "checkout", Branch = "branch", Task = "task", Job = "job", Deploy = "deploy",
        Slot = "slot", Other = "other",
    }

    enum ClaimHow { Seen = "seen", Structure = "structure", Said = "said" }

    enum ClaimState { Held = "held", LeftBehind = "left_behind" }

    enum ClaimTakeType {
        Branch = "branch", Task = "task", Deploy = "deploy", Slot = "slot", Other = "other",
    }
}

actions! {
    /// With `wait` the action stays `running` with `waiting_for: claim` until it is free. It ends with the process that took it.
    action ClaimTake = "claim.take" (on -, right Control) { agents: true, own: true }
    with ClaimTakeInput {
        r#type: ClaimTakeType,
        name: String,
        project?: Option<ProjectId>,
        wait?: bool,
    }
    gives ClaimTakeResult { claim: ClaimId }
    refuses ClaimTakeRefusal {
        TooMany = "too_many", Taken = "taken", NoSlotOfThatName = "no_slot_of_that_name",
    }

    action ClaimRelease = "claim.release" (on Claim, right Control) { agents: true, own: true }
    refuses ClaimReleaseRefusal { NotTheHolder = "not_the_holder" }

    /// Ends somebody else's claim, or one left behind. The holder is told.
    action ClaimBreak = "claim.break" (on Claim, right Control) {}
    asks ClaimBreakAsk { StillWorking = "still_working" }
}

settings! {
    /// What happens when a session edits where another one works.
    "claim.on_edit" (Host, Choice, "Edit in a held checkout") {
        choice("warn", "Warn", None), choice("refuse", "Refuse", None), default("warn"),
    }
}

events! {
    "claim.taken" (Claim) { type: Text, name: Text, project: id Project }
    "claim.released" (Claim) { type: Text, name: Text, project: id Project }
    "claim.left_behind" (Claim) { type: Text, name: Text, project: id Project }
}

tables!(actions, settings, events);
