use super::{
    common::{
        Can, Cause, Error, FileRef, Id, Launch, Outcome, Ref, Sender, Time, WaitingFor, actions,
        events, id, shapes, tables,
    },
    item::ItemId,
    profile::ProfileId,
    session::SessionId,
    setting::settings,
};

id!(MessageId);

shapes! {
    /// One prompt on its way: from a device, the desk, a session, an automation or an extension.
    Message {
        /// The id the sender made up, so the sender knows it before the answer comes.
        id: MessageId,
        rev: u64,
        by: Sender,
        /// More than one for a word to several sessions.
        #[schemars(length(min = 1))]
        to: Vec<MessageTo>,
        cause?: Option<Cause>,
        /// clauth only saw it pass between two sessions: nobody can edit it or take it back.
        observed: bool,
        #[schemars(length(max = 65536))]
        text: String,
        rest?: Option<Ref>,
        files?: Vec<FileRef>,
        when: When,
        /// Of all of `to` together: `running` until each has its own.
        outcome: Outcome,
        waiting_for?: Option<WaitingFor>,
        due?: Option<Time>,
        /// Words of the person that a session passes on. The engine finds them in that item of the sender's chat, or refuses.
        quotes?: Option<MessageQuotes>,
        error?: Option<Error>,
        made_at: Time,
        can?: Can,
    }

    MessageQuotes {
        item: ItemId,
        text: String,
    }

    /// A session, or the start of one.
    MessageTo {
        session?: Option<SessionId>,
        start?: Option<Launch>,
        /// The chat item it became there. From then on the item is shown and the message is not.
        item?: Option<ItemId>,
        outcome?: Option<Outcome>,
        waiting_for?: Option<WaitingFor>,
        error?: Option<Error>,
    }

    union When by "is" {
        Now(WhenNow) = "now",
        TurnEnd(WhenTurnEnd) = "turn_end",
        At(WhenAt) = "at",
        Reset(WhenReset) = "reset",
    }

    /// Joins the running turn at its next step.
    WhenNow {}

    WhenTurnEnd {}

    WhenAt {
        at: Time,
    }

    WhenReset {
        profile: ProfileId,
        usage_id?: Option<Id>,
    }
}

actions! {
    action MessageEdit = "message.edit" (on Message, right Control) { agents: true }
    with MessageEditInput {
        text?: String,
        #[schemars(with = "Vec<String>")]
        files?: Vec<Id>,
        when?: When,
    }
    refuses MessageEditRefusal { HandedOver = "handed_over", Observed = "observed" }
    expect ["text", "files[].id", "when"]

    /// Every topic drops the message.
    action MessageCancel = "message.cancel" (on Message, right Control) { agents: true }
    refuses MessageCancelRefusal { HandedOver = "handed_over", Observed = "observed" }

    action MessageSendNow = "message.send_now" (on Message, right Control) { now: true }
    refuses MessageSendNowRefusal {
        HandedOver = "handed_over", Observed = "observed", Ended = "ended",
    }
}

settings! {
    /// Tell a running conversation once when its context passes this many tokens.
    "message.context_nudge" (Host, Number, "Context nudge") {
        unit("tokens"), min(50_000), max(2_000_000), was("context_nudge_threshold_tokens"),
    }

    /// What a message without a when does: join the running turn now, or wait for its end.
    "message.when" (Host, Choice, "New message waits") {
        choice("now", "Now", Some("Join the running turn at its next step.")),
        choice("turn_end", "Turn end", None), default("now"),
    }
}

events! {
    "message.failed" (Message) { why: Text }
}

tables!(actions, settings, events);
