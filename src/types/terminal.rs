use super::{
    common::{Can, Sender, actions, id, reads, shapes, tables},
    project::ProjectId,
    session::SessionId,
};

id!(TerminalId);

shapes! {
    Terminal {
        id: TerminalId,
        rev: u64,
        title: String,
        program?: Option<String>,
        project: Option<ProjectId>,
        session: Option<SessionId>,
        from?: TerminalFrom,
        state: TerminalState,
        size?: Option<TerminalSize>,
        held_by?: Option<Sender>,
        can?: Can,
    }

    enum TerminalFrom { Herdr = "herdr", Rex = "rex" }

    enum TerminalState {
        Working = "working", Waiting = "waiting", Idle = "idle", Done = "done", Unknown = "unknown",
    }

    TerminalSize {
        columns: u64,
        rows: u64,
    }
}

actions! {
    action TerminalOpen = "terminal.open" (on -, right Terminal) {}
    with TerminalOpenInput {
        project?: Option<ProjectId>,
        folder?: Option<String>,
        session?: Option<SessionId>,
        command?: Option<String>,
    }
    gives TerminalOpenResult { terminal: TerminalId }
    refuses TerminalOpenRefusal {
        TooMany = "too_many", NoTerminal = "no_terminal", FolderMissing = "folder_missing",
    }

    action TerminalSendKeys = "terminal.send_keys" (on Terminal, right Terminal) { now: true }
    with TerminalSendKeysInput {
        #[schemars(length(min = 1, max = 32))]
        keys: Vec<String>,
    }
    refuses TerminalSendKeysRefusal {
        KeyUnknown = "key_unknown", HeldByAnother = "held_by_another",
    }

    action TerminalSendText = "terminal.send_text" (on Terminal, right Terminal) { now: true }
    with TerminalSendTextInput {
        text: String,
    }
    refuses TerminalSendTextRefusal { HeldByAnother = "held_by_another" }

    action TerminalClose = "terminal.close" (on Terminal, right Terminal) {}
    asks TerminalCloseAsk { StillWorking = "still_working" }
}

reads! {
    "GET /terminals/{id}/stream" (Terminal) gives "WebSocket: herdr's frames, verbatim"
    /// For a browser, whose WebSocket cannot carry a token: it opens the socket with the subprotocols `clauth.v1` and `clauth.ticket.<ticket>`. One use.
    "POST /terminals/{id}/ticket" (Terminal) gives { ticket: "string", expires_in: "integer" }
}

tables!(actions, reads);
