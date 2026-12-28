use super::{
    common::{Right, tables},
    setting::settings,
};

settings! {
    /// Key that opens the clauth dashboard in herdr.
    "herdr.key" (Host, Text, "Dashboard key") {
        pattern(r#"^[^"\\]{1,64}$"#), default("prefix+a"), right(Right::Programs),
        risk("Changes the herdr config on the computer."), was("keys.command[key].key"),
    }

    /// How the clauth dashboard opens in herdr: a popup or a split pane.
    "herdr.popup_width" (Host, Choice, "Popup width") {
        choice("fit", "Fit", None), choice("half", "Half", None),
        choice("split-right", "Split right", None), choice("split-top", "Split top", None),
        default("fit"), right(Right::Services), was("herdr.popup_width"),
    }

    /// Publish each herdr pane's profile as a tag.
    "herdr.pane_tag" (Host, Switch, "Pane tag") {
        default(true), right(Right::Services), was("herdr.pane_tag"),
    }

    /// How often herdr pane tags refresh, in seconds.
    "herdr.tag_refresh" (Host, Number, "Tag refresh") {
        unit("seconds"), min(1), default(5), right(Right::Services), needs("herdr.pane_tag"),
        was("herdr.tag_watch_secs"),
    }

    /// Name the profile in herdr split-pane borders.
    "herdr.border_label" (Host, Switch, "Border label") {
        default(false), right(Right::Services), was("herdr.border_label"),
    }

    /// Mark herdr panes that run a delegate.
    "herdr.delegate_dot" (Host, Switch, "Delegate dot") {
        default(true), right(Right::Services), was("herdr.delegate_dot"),
    }

    /// Show delegate state as text in herdr's sidebar rows.
    "herdr.delegate_row_text" (Host, Switch, "Delegate row text") {
        default(false), right(Right::Services), was("herdr.delegate_row_text"),
    }

    /// Tell a restored conversation when its launch options were dropped.
    "herdr.restore_notice" (Host, Switch, "Restore notice") {
        default(true), right(Right::Services), was("herdr.restore_notice"),
    }

    /// Show a herdr pane as blocked while its question waits for an answer.
    "herdr.held_question_dot" (Host, Switch, "Held question dot") {
        default(false), right(Right::Services), was("herdr.held_question_dot"),
    }
}

tables!(settings);
