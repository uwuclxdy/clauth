use super::{
    common::{Right, tables},
    setting::{Applies, settings},
};

settings! {
    /// Where Claude Code keeps its settings and chats; taken from CLAUDE_CONFIG_DIR at the first start.
    "path.claude_dir" (Host, Path, "Claude Code's folder") {
        right(Right::Programs),
        risk("Every session starts with the settings and hooks in this folder."),
        applies(Applies::Restart), was("CLAUDE_CONFIG_DIR"),
    }

    /// Where clauth builds the folder each session runs from; unset is runs/ in clauth's own.
    "path.runs_dir" (Host, Path, "Folder of the running sessions") {
        right(Right::Programs), risk("The logins of running sessions lie in this folder."),
        applies(Applies::NextSession),
    }
}

tables!(settings);
