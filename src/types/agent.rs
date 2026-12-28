use serde_json::json;

use super::{
    common::tables,
    setting::{Applies, EntryType, settings},
};

settings! {
    /// Refuse writes of a delegate outside its folder and the listed ones.
    "agent.sandbox" (Host, Switch, "Delegates write only in their folder") {
        default(false), applies(Applies::NextSession),
    }

    /// Folders a delegate may write to besides its own.
    "agent.sandbox_paths" (Host, List, "More folders") {
        entries(EntryType::Path), default(json!([])), applies(Applies::NextSession),
        needs("agent.sandbox"),
    }

    /// How long a finished delegate's result waits for others, so that they wake an idle session together; 0 sends each at once.
    "agent.batch_wait" (Host, Number, "Hold finished results") {
        unit("seconds"), min(0), max(3_600), default(180),
    }
}

tables!(settings);
