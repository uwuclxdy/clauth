use super::{
    common::{Right, tables},
    setting::{Applies, settings},
};

settings! {
    /// The one profile this remote-control server runs on.
    "remote_control.profile" (Service, Text, "Profile") {
        right(Right::Sessions), applies(Applies::Restart),
    }

    /// The folder this remote-control server works in.
    "remote_control.folder" (Service, Path, "Folder") {
        right(Right::Sessions), applies(Applies::Restart),
    }

    /// The permission mode its sessions start in; unset leaves it to Claude Code.
    "remote_control.mode" (Service, Text, "Permission mode") {
        right(Right::Sessions), applies(Applies::Restart),
    }
}

tables!(settings);
