use super::{
    common::{
        FileChange, FileRef, Id, Money, Number, Ref, Sender, Time, Verb, id, reads, shapes, tables,
    },
    question::{Question, QuestionId},
    session::SessionId,
};

id!(ItemId);

shapes! {
    union Item by "type" {
        Message(ItemMessage) = "message",
        Answer(ItemAnswer) = "answer",
        Step(ItemStep) = "step",
        Change(ItemChange) = "change",
        Question(ItemQuestion) = "question",
        TurnEnd(ItemTurnEnd) = "turn_end",
        Mark(ItemMark) = "mark",
        Note(ItemNote) = "note",
    }

    #[schemars(extend("x-lives" = "rebuilt"))]
    ItemMessage {
        id: ItemId,
        rev: u64,
        session: SessionId,
        /// Order in the chat. Two items never share one; it never changes.
        place: u64,
        turn: Option<String>,
        at: Time,
        #[schemars(length(max = 65536))]
        text: String,
        /// The whole text, when `text` was cut.
        rest?: Option<Ref>,
        files?: Vec<FileRef>,
        by: Sender,
        /// Id of the message object it was, when it came through clauth.
        message?: Option<String>,
        slash_command?: Option<ItemMessageSlashCommand>,
    }

    ItemMessageSlashCommand {
        name: String,
        args?: Option<String>,
    }

    #[schemars(extend("x-lives" = "rebuilt"))]
    ItemAnswer {
        id: ItemId,
        rev: u64,
        session: SessionId,
        /// Order in the chat. Two items never share one; it never changes.
        place: u64,
        turn: Option<String>,
        at: Time,
        /// Markdown.
        #[schemars(length(max = 65536))]
        text: String,
        rest?: Option<Ref>,
        thinking?: Option<ItemAnswerThinking>,
        writing: bool,
        /// It broke off.
        cut?: bool,
        last_of_turn?: bool,
    }

    ItemAnswerThinking {
        text: Option<String>,
        seconds?: Option<Number>,
    }

    #[schemars(extend("x-lives" = "rebuilt"))]
    ItemStep {
        id: ItemId,
        rev: u64,
        session: SessionId,
        /// Order in the chat. Two items never share one; it never changes.
        place: u64,
        turn: Option<String>,
        at: Time,
        verb: Verb,
        /// The harness's own name of the tool.
        tool?: String,
        /// What it acts on, one line, whole up to 400 characters.
        subject: String,
        /// The agent's own words for it.
        why?: Option<String>,
        state: StepState,
        duration_ms?: Option<u64>,
        #[schemars(length(max = 400))]
        preview?: Option<String>,
        input?: Option<Ref>,
        output?: Option<Ref>,
        exit_code?: Option<i64>,
        /// Session it started (a subagent, a delegate).
        child?: Option<SessionId>,
        pictures?: Vec<FileRef>,
        /// The question that held it.
        question?: Option<QuestionId>,
    }

    enum StepState {
        Running = "running", Done = "done", Failed = "failed", Denied = "denied",
        Stopped = "stopped", Unknown = "unknown",
    }

    /// A step that changes files.
    #[schemars(extend("x-lives" = "rebuilt"))]
    ItemChange {
        id: ItemId,
        rev: u64,
        session: SessionId,
        /// Order in the chat. Two items never share one; it never changes.
        place: u64,
        turn: Option<String>,
        at: Time,
        state: StepState,
        files: Vec<FileChange>,
        why?: Option<String>,
        question?: Option<QuestionId>,
    }

    #[schemars(extend("x-lives" = "rebuilt"))]
    ItemQuestion {
        id: ItemId,
        rev: u64,
        session: SessionId,
        /// Order in the chat. Two items never share one; it never changes.
        place: u64,
        turn: Option<String>,
        at: Time,
        question: QuestionId,
    }

    #[schemars(extend("x-lives" = "rebuilt"))]
    ItemTurnEnd {
        id: ItemId,
        rev: u64,
        session: SessionId,
        /// Order in the chat. Two items never share one; it never changes.
        place: u64,
        turn: Option<String>,
        at: Time,
        how: ItemTurnEndHow,
        tokens?: Option<u64>,
        cost?: Option<Money>,
        duration_ms?: Option<u64>,
        changes?: Option<ItemTurnEndChanges>,
    }

    enum ItemTurnEndHow { Done = "done", Interrupted = "interrupted", Stopped = "stopped" }

    ItemTurnEndChanges {
        files: u64,
        added: u64,
        removed: u64,
        r#ref?: Option<Id>,
    }

    #[schemars(extend("x-lives" = "rebuilt"))]
    ItemMark {
        id: ItemId,
        rev: u64,
        session: SessionId,
        /// Order in the chat. Two items never share one; it never changes.
        place: u64,
        turn: Option<String>,
        at: Time,
        what: ItemMarkWhat,
        say?: Option<String>,
        from?: Option<String>,
        to?: Option<String>,
        /// Context in tokens before a compaction.
        before?: Option<u64>,
        after?: Option<u64>,
    }

    enum ItemMarkWhat {
        Started = "started", Resumed = "resumed", Cleared = "cleared", Compacted = "compacted",
        Stopped = "stopped", Retried = "retried", MovedProfile = "moved_profile", Model = "model",
        Effort = "effort", Mode = "mode", Rewound = "rewound", Goal = "goal", Ended = "ended",
    }

    /// What the daemon does not know, or what the harness said about itself.
    #[schemars(extend("x-lives" = "rebuilt"))]
    ItemNote {
        id: ItemId,
        rev: u64,
        session: SessionId,
        /// Order in the chat. Two items never share one; it never changes.
        place: u64,
        turn: Option<String>,
        at: Time,
        say: String,
        raw?: Option<Ref>,
    }

    ItemPage {
        items: Vec<Item>,
        /// Those the items name.
        questions: Vec<Question>,
        /// False while the chat has not been read to its end.
        whole: bool,
        /// For `before=`; null at the chat's first item. While `whole` is false, null says only that nothing older has been read yet.
        older?: Option<String>,
        /// For `from=`; null at its last.
        newer?: Option<String>,
        /// `after` or its epoch is void: drop what you hold and read the newest page.
        reset?: bool,
    }

    ItemBase {
        id: ItemId,
        rev: u64,
        session: SessionId,
        /// Order in the chat. Two items never share one; it never changes.
        place: u64,
        turn: Option<String>,
        at: Time,
        r#type: String,
    }
}

reads! {
    "GET /sessions/{id}/items" (Read)
    query {
        before: "`older` of a page", from: "`newer` of a page", around: "Id",
        after: "a number of the stream", epoch: "the stream's, with `after`", limit: "integer",
    }
    gives ItemPage
    also [ItemBase]
}

tables!(reads);
