use super::{common::tables, setting::settings};

settings! {
    /// Wake an idle session when the delegate it started finishes.
    "plugin.idle_wake" (Host, Switch, "Idle wake") {
        default(true), was("plugin.idle_wake"),
    }
}

tables!(settings);
