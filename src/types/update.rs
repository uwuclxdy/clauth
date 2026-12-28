use super::{common::tables, setting::settings};

settings! {
    /// Look once an hour whether a newer release is out.
    "update.check" (Host, Switch, "Look for updates") {
        default(true),
    }

    /// Check for and install a newer release in the background.
    "update.auto" (Host, Switch, "Update in the background") {
        default(true), risk("A new release replaces the running binary and restarts the daemon."),
        needs("update.check"), was("update.auto_update"),
    }
}

tables!(settings);
