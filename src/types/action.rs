use super::{
    common::{
        Cause, Error, Form, Json, Outcome, Sender, Time, WaitingFor, actions, id, reads, shapes,
        tables,
    },
    question::QuestionId,
    run::RunId,
};

id!(ActionId);

shapes! {
    Action {
        id: ActionId,
        rev: u64,
        action: String,
        on?: Option<String>,
        by?: Sender,
        outcome: Outcome,
        cause?: Option<Cause>,
        waiting_for?: Option<WaitingFor>,
        /// The open question it waits for.
        question?: Option<QuestionId>,
        made_at: Time,
        /// The fields that the action's `gives` names, a secret shown once.
        result?: Option<Json>,
        error?: Option<Error>,
    }

    NewAction {
        id: ActionId,
        action: String,
        /// Id of the object. `$<action id>` names what an earlier action of the same list made.
        on?: Option<String>,
        /// Which run, for an action on a session with more than one live.
        run?: Option<RunId>,
        with?: Json,
        /// What the object showed when the person decided, keyed by path into it (`model.live`). Another value refuses with `moved`.
        expect?: Option<Json>,
        /// Not begun by then: refused with `too_late`.
        until?: Option<Time>,
    }

    ActionList {
        #[schemars(length(min = 1, max = 200))]
        actions: Vec<NewAction>,
        #[schemars(extend("default" = true))]
        stop_on_refusal?: bool,
    }

    ActionAnswers {
        actions: Vec<Action>,
    }
}

actions! {
    /// Only what has not begun. Of a `profile.login_all` it calls off the sign-ins that are left.
    action ActionCancel = "action.cancel" (on Action, right Control) { form: Some(Form::Apply) }
    refuses ActionCancelRefusal { Begun = "begun" }
}

reads! {
    /// 200 with ActionAnswers whenever the body could be read; refusals stand in the actions. Over the WebSocket: ClientFrame `actions`, answered by FrameActions.
    "POST /actions" (by_action) takes ActionList gives ActionAnswers
    /// Only for the device that sent it.
    "GET /actions/{id}" (Read) gives Action
}

tables!(actions, reads);
