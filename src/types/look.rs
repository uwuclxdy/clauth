use serde_json::json;

use super::{
    common::tables,
    setting::{Applies, EntryType, settings},
};

settings! {
    /// Colour depth for terminal screens.
    "look.theme" (Host, Choice, "Theme") {
        choice("auto", "Auto", Some("Follow the terminal.")), choice("full", "Full colour", None),
        choice("compatible", "Compatible", Some("256 colours.")), default("auto"), was("theme"),
    }

    /// How a window's reset time shows: a countdown, a clock time, or both.
    "look.reset_time" (Host, Choice, "Reset time") {
        choice("relative", "Relative", Some("A countdown.")),
        choice("clock", "Clock", Some("The time of day.")), choice("both", "Both", None),
        default("relative"), was("reset_display"),
    }

    /// Keep mascots, gauges and fades still.
    "look.reduce_motion" (Host, Switch, "Reduce motion") {
        default(false), was("reduce_motion"),
    }

    /// How the terminal dashboard writes a time of day.
    "look.clock" (Host, Choice, "Clock") {
        choice("24h", "24 hours", None), choice("12h", "12 hours", None), default("24h"),
        was("clock_format"),
    }

    /// The tab the terminal dashboard opens on; one that is gone opens the first.
    "look.home_tab" (Host, Text, "Home tab") {
        default("overview"), applies(Applies::Restart), was("home_tab"),
    }

    /// Which tabs the terminal dashboard shows, and in which order; empty shows all.
    "look.tabs" (Host, List, "Tabs") {
        entries(EntryType::Text), default(json!([])),
    }

    /// Which chips the dashboard's header shows, and in which order; empty shows all.
    "look.header_chips" (Host, List, "Header chips") {
        entries(EntryType::Text), default(json!([])),
    }
}

tables!(settings);
