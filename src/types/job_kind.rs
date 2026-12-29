use serde_json::Value;

use super::{
    chain::ChainId,
    common::{Can, Caps, Json, Taken, actions, id, shapes, tables},
    profile::ProfileId,
};

id!(JobKindId);

shapes! {
    /// Marked `preview`. A kind of work and who does it. A model sees `name` and `says` of at most 12, and no profile.
    JobKind {
        id: JobKindId,
        rev: u64,
        #[schemars(length(max = 40))]
        name: String,
        #[schemars(length(max = 160))]
        says: String,
        needs?: Option<JobKindNeeds>,
        /// In order. Each has one of `profile` and `chain`.
        #[schemars(length(min = 1, max = 20))]
        picks: Vec<JobKindPick>,
        #[schemars(extend("default" = "next"))]
        when_full?: JobKindWhenFull,
        at_once?: Option<u64>,
        caps?: Option<Caps>,
        running?: u64,
        /// Who it would be now.
        now?: Option<Taken>,
        can: Can,
    }

    JobKindNeeds {
        sees_pictures?: bool,
        /// Tokens.
        window?: Option<u64>,
    }

    JobKindPick {
        profile?: Option<ProfileId>,
        chain?: Option<ChainId>,
        /// As this profile or chain spells it. Null: its default.
        model?: Option<String>,
        effort?: Option<String>,
    }

    enum JobKindWhenFull { Next = "next", Wait = "wait" }
}

actions! {
    action JobKindSave = "job_kind.save" (on -, right Control) {}
    with JobKindSaveInput {
        #[schemars(with = "String")]
        id: JobKindId,
        name: String,
        says: String,
        #[schemars(with = "Option<Json>")]
        needs?: Option<JobKindNeeds>,
        #[schemars(with = "Vec<Value>")]
        #[schemars(length(min = 1))]
        picks: Vec<JobKindPick>,
        when_full?: JobKindWhenFull,
        at_once?: Option<u64>,
        caps?: Option<Caps>,
    }
    gives JobKindSaveResult { job_kind: JobKindId }
    refuses JobKindSaveRefusal {
        TooMany = "too_many", NameTaken = "name_taken", ProfileMissing = "profile_missing",
        ModelNotOffered = "model_not_offered",
    }
    expect ["name", "says", "needs", "picks", "when_full", "at_once", "caps"]

    action JobKindDelete = "job_kind.delete" (on JobKind, right Control) {}
    asks JobKindDeleteAsk { StillUsed = "still_used" }

    /// Who would it be now. Reserves nothing.
    action JobKindTry = "job_kind.try" (on JobKind, right Read) { kept: false }
    gives JobKindTryResult { taken: Taken }
}

tables!(actions);
