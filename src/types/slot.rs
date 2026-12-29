use super::{
    chain::ChainId,
    common::{Can, Harness, Named, Next, Time, actions, events, id, shapes, tables},
    profile::ProfileId,
    service::ServiceId,
};

id!(SlotId);

shapes! {
    Slot {
        id: SlotId,
        rev: u64,
        r#type: SlotType,
        /// Claude Code, Codex, Antigravity, or the provider of a pool.
        name: String,
        harness?: Option<Harness>,
        provider?: Option<Named>,
        service?: Option<ServiceId>,
        /// In use now. A home has one or none, a pool any number.
        profiles: Vec<ProfileId>,
        /// Members of a pool that serve nothing now; each profile says why.
        resting?: Vec<ProfileId>,
        chain: Option<ChainId>,
        next?: Option<Next>,
        /// Signed out on purpose.
        off?: Option<SlotOff>,
        pending?: Option<SlotPending>,
        sessions?: u64,
        can: Can,
    }

    enum SlotType { Home = "home", Pool = "pool" }

    SlotOff {
        by: SlotOffBy,
        since: Time,
    }

    enum SlotOffBy { Person = "person", Chain = "chain" }

    SlotPending {
        to: Option<ProfileId>,
        why: String,
        /// Why the change waits, in words. Null: it goes as soon as it can.
        held?: Option<String>,
    }
}

actions! {
    /// null signs a home out. A pool takes pool actions instead. The question of unsaved_login has the options `save`, `go_on` and `cancel`.
    action SlotSet = "slot.set" (on Slot, right Control) {}
    with SlotSetInput {
        profile: Option<ProfileId>,
    }
    asks SlotSetAsk { UnsavedLogin = "unsaved_login", LiveSessionsFollow = "live_sessions_follow" }
    refuses SlotSetRefusal {
        IsAPool = "is_a_pool", ProfileUnusable = "profile_unusable", WrongHarness = "wrong_harness",
    }
    expect ["profiles"]

    action SlotSetChain = "slot.set_chain" (on Slot, right Control) {}
    with SlotSetChainInput {
        chain: Option<ChainId>,
    }
    refuses SlotSetChainRefusal { WrongHarness = "wrong_harness" }
    expect ["chain"]

    /// Keeps the login a home holds now.
    action SlotSaveAsProfile = "slot.save_as_profile" (on Slot, right Profiles) {}
    with SlotSaveAsProfileInput {
        into?: Option<ProfileId>,
        name?: Option<String>,
    }
    gives SlotSaveAsProfileResult { profile: ProfileId }
    asks SlotSaveAsProfileAsk { LoginBelongsToAnother = "login_belongs_to_another" }
    refuses SlotSaveAsProfileRefusal { TooMany = "too_many", NothingToSave = "nothing_to_save" }
}

events! {
    "slot.changed" (Slot) { from: id Profile, to: id Profile, why: Text }
}

tables!(actions, events);
