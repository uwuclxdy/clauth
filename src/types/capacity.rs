use super::{
    common::{
        Can, Id, Number, SaysUnknown, Sender, Time, Unknown, actions, events, id, shapes, tables,
    },
    setting::settings,
};

id!(CapacityId);

shapes! {
    /// Marked `preview`. One object: how much this computer can still take.
    Capacity {
        id: CapacityId,
        rev: u64,
        measures: Vec<Measure>,
        slots: Vec<BuildSlots>,
        /// Set: a person keeps this computer for themselves, and every new start and slot waits.
        reserved: Option<CapacityReserved>,
        /// In the order they start.
        #[schemars(length(max = 100))]
        waiting: Vec<CapacityWaiting>,
        can: Can,
        unknown: Unknown,
    }

    Measure {
        #[schemars(extend("examples" = ["memory_pressure", "memory", "processor", "disk"]))]
        id: String,
        name: String,
        used: Option<Number>,
        of?: Option<Number>,
        unit: String,
        /// Where new starts begin to wait. Null: none.
        limit?: Option<Number>,
        crossed: bool,
    }

    BuildSlots {
        name: String,
        of: u64,
        used: u64,
    }

    CapacityReserved {
        by: Sender,
        since: Time,
        until?: Option<Time>,
    }

    CapacityWaiting {
        id: Id,
        r#type: CapacityWaitingType,
        name?: String,
        why: String,
        since: Time,
    }

    enum CapacityWaitingType {
        Session = "session", Delegate = "delegate", Job = "job", Slot = "slot",
    }
}

impl SaysUnknown for Capacity {
    fn unknown_mut(&mut self) -> &mut Unknown {
        &mut self.unknown
    }
}

actions! {
    /// Keeps this computer for the person: what is new waits. false gives it back.
    action CapacityReserve = "capacity.reserve" (on -, right Control) {}
    with CapacityReserveInput {
        on: bool,
        #[schemars(with = "Option<String>")]
        until?: Option<Time>,
    }

    /// Starts now what waits for capacity.
    action CapacityAdmit = "capacity.admit" (on -, right Control) {}
    with CapacityAdmitInput {
        #[schemars(with = "String")]
        id: Id,
    }
    refuses CapacityAdmitRefusal { NotWaiting = "not_waiting" }
}

settings! {
    /// New starts wait while memory pressure stays over this for a minute; unset never waits.
    "capacity.memory_at" (Host, Number, "Memory pressure") {
        unit("percent"), min(5), max(95), default(40),
    }

    /// New starts wait while less than this is free.
    "capacity.disk_left_gb" (Host, Number, "Disk to keep free") {
        unit("GB"), min(0), max(1_000), default(10),
    }

    /// How many builds may run at once; unset works it out from the memory.
    "capacity.build_slots" (Host, Number, "Build slots") {
        min(1), max(64),
    }
}

events! {
    "capacity.low" (Capacity) { measure: Text }
    "capacity.restored" (Capacity) { measure: Text }
}

tables!(actions, settings, events);
