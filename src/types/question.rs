use super::{
    action::ActionId,
    common::{
        FileChange, FileRef, Form, Id, Json, Kind, Ref, Right, Secret, Sender, Time, Verb, actions,
        id, open_union, shapes, tables,
    },
    item::ItemId,
    session::SessionId,
    setting::settings,
};
use schemars::JsonSchema;

id!(QuestionId);

shapes! {
    /// Every question anybody has for a person: a harness, an action of clauth's, the engine by itself.
    Question {
        #[serde(flatten)]
        #[schemars(with = "TypeAndWants")]
        asks: Asks,
        id: QuestionId,
        rev: u64,
        /// Grows when `wants`, `ref` or `answerable` changes, and with nothing else. An answer gives it back. It goes on over a restart.
        basis: u64,
        /// Set after a restart until its way in has reported it again; `answerable` is false so long.
        as_of?: Option<Time>,
        /// What a device needs to answer it.
        right: Right,
        by: QuestionBy,
        /// The action that waits for it.
        action?: Option<ActionId>,
        /// Null for a question that belongs to no session.
        session: Option<SessionId>,
        /// What it is about, for one without a session.
        about?: Option<QuestionAbout>,
        /// The session's title or what is asked, so that a notification needs no second object.
        title?: String,
        at: Time,
        until?: Option<Time>,
        /// The item it belongs to.
        step?: Option<ItemId>,
        /// The helper that asks.
        from?: Option<QuestionFrom>,
        /// True while a device may answer; false: only the desk can.
        answerable: bool,
        /// `wants`, as JSON.
        r#ref?: Option<Ref>,
        short?: Option<QuestionShort>,
        /// Written by a model, only with the setting `question.explain`. May arrive later or never; answers nothing.
        risk?: Option<QuestionRisk>,
        closed: Option<QuestionClosed>,
    }

    enum QuestionBy { Harness = "harness", Action = "action", Engine = "engine" }

    QuestionAbout {
        kind: Kind,
        id: Id,
    }

    QuestionFrom {
        session: SessionId,
        title: String,
    }

    QuestionShort {
        text: String,
        /// True when `text` is everything the question would allow. It says nothing about who may answer: Allow stands beside it in a row or a notification only where the question is `answerable` too. Missing: false.
        whole?: bool,
    }

    QuestionRisk {
        level: QuestionRiskLevel,
        say: String,
    }

    enum QuestionRiskLevel { Safe = "safe", Care = "care", Danger = "danger" }

    QuestionClosed {
        how: QuestionClosedHow,
        by?: Option<Sender>,
        at: Time,
        answer?: Option<AnswerBody>,
    }

    enum QuestionClosedHow {
        Allowed = "allowed", Denied = "denied", Answered = "answered", Withdrawn = "withdrawn",
        Cancelled = "cancelled", TimedOut = "timed_out", Snoozed = "snoozed",
    }

    WantsPermission {
        verb: Verb,
        tool: String,
        why?: Option<String>,
        because?: Option<WantsPermissionBecause>,
        /// The exact text, hidden signs written out.
        command?: Option<String>,
        change?: Option<FileChange>,
        more_changes?: Vec<FileChange>,
        /// Every field of the call as text, so that nothing it would do is left unsaid.
        input: Json,
        /// Fields that change what it does: a timeout, the background, another folder.
        facts?: Vec<PermissionFact>,
        /// What `always` would write, word for word.
        rules?: Vec<PermissionRule>,
    }

    enum WantsPermissionBecause {
        Rule = "rule", Mode = "mode", PickedMode = "picked_mode", Hook = "hook",
    }

    PermissionFact {
        name: String,
        value: String,
    }

    PermissionRule {
        id: Id,
        rule: String,
        holds: PermissionRuleHolds,
    }

    enum PermissionRuleHolds { Session = "session", Folder = "folder", Always = "always" }

    WantsChoice {
        #[schemars(length(min = 1))]
        questions: Vec<Choice>,
    }

    Choice {
        id: Id,
        head?: Option<String>,
        text: String,
        multiple: bool,
        free_text?: bool,
        can_note?: bool,
        options: Vec<ChoiceOption>,
        /// The id of the option the session goes on with when nobody answers. Null: it named none.
        default?: Option<Id>,
    }

    ChoiceOption {
        id: Id,
        label: String,
        says?: Option<String>,
        preview?: Option<String>,
        preview_format?: Option<PreviewFormat>,
        /// GET /blobs/{id}. A client that cannot draw it shows `label` and `says`.
        picture?: Option<FileRef>,
    }

    enum PreviewFormat { Text = "text", Markdown = "markdown", Html = "html" }

    /// One question of an agent's `question.add`. The ids are the agent's own; the answer names them.
    NewChoice {
        id: Id,
        head?: Option<String>,
        text: String,
        multiple?: bool,
        free_text?: bool,
        can_note?: bool,
        #[schemars(length(min = 2, max = 20))]
        options: Vec<NewChoiceOption>,
        default?: Option<Id>,
    }

    NewChoiceOption {
        id: Id,
        label: String,
        says?: Option<String>,
        preview?: Option<String>,
        preview_format?: Option<PreviewFormat>,
        /// Path of a PNG, JPEG, WebP or GIF, or the id of an uploaded file. clauth keeps a copy of its own.
        picture?: Option<String>,
    }

    WantsPlan {
        /// Markdown.
        text: String,
        /// Modes to go on with.
        modes: Vec<String>,
    }

    WantsForm {
        title: String,
        from?: Option<String>,
        /// JSON Schema of the answer.
        fields: Json,
    }

    WantsSignIn {
        url: String,
        /// Who wants it: a profile's provider, an MCP server.
        from?: Option<String>,
        /// The page ends in a code that has to come back here.
        code_wanted: bool,
        /// A code to type into the page.
        show_code?: Option<Secret>,
        expires_at?: Option<Time>,
        /// Its place among the sign-ins of one `profile.login_all`.
        series?: Option<WantsSignInSeries>,
    }

    WantsSignInSeries {
        n: u64,
        of: u64,
    }

    WantsConfirm {
        body?: Option<String>,
        /// Reason id, any of the action's `asks`, such as still_used.
        why?: String,
        /// A client shows `name` and `says`, marks `danger`, and reads no meaning out of an `id`.
        #[schemars(length(min = 1))]
        options: Vec<ConfirmOption>,
    }

    ConfirmOption {
        id: Id,
        name: String,
        says?: Option<String>,
        danger?: bool,
        /// JSON Schema of what this option needs.
        with?: Option<Json>,
    }

    WantsKeepMode {
        old: String,
        new: String,
        call: WantsPermission,
    }

    AnswerBody {
        decision?: Decision,
        /// Id out of `rules`.
        rule?: Option<Id>,
        mode?: Option<String>,
        /// Words that go with a refusal or a snooze, or what to change in a plan.
        say?: Option<String>,
        answers?: Vec<ChoiceAnswer>,
        fields?: Option<Json>,
        /// Id out of `options`.
        option?: Option<Id>,
        /// What the option needs.
        with?: Option<Json>,
        /// What a sign-in page ended in: the code, or the whole address of its last page.
        code?: Option<Secret>,
    }

    enum Decision { Allow = "allow", Deny = "deny", Keep = "keep" }

    ChoiceAnswer {
        /// Id out of `questions`.
        of: Id,
        options?: Vec<Id>,
        words?: Option<String>,
        note?: Option<String>,
    }

    enum QuestionType {
        Permission = "permission", Choice = "choice", Plan = "plan", Form = "form",
        SignIn = "sign_in", KeepMode = "keep_mode", Confirm = "confirm",
    }
}

open_union! {
    /// What a question wants to know: its `type` and its `wants`, which belong together. `None`
    /// when `wants` lies behind `ref`.
    Asks by "type" in "wants" {
        Permission(Option<WantsPermission>) = "permission",
        Choice(Option<WantsChoice>) = "choice",
        Plan(Option<WantsPlan>) = "plan",
        Form(Option<WantsForm>) = "form",
        SignIn(Option<WantsSignIn>) = "sign_in",
        KeepMode(Option<WantsKeepMode>) = "keep_mode",
        Confirm(Option<WantsConfirm>) = "confirm",
    }
}

// How `Asks` looks where it is flattened into a question.
#[derive(JsonSchema)]
#[expect(dead_code, reason = "only its schema is used")]
struct TypeAndWants {
    r#type: QuestionType,
    /// By `type`. Null when it lies behind `ref`. Every text in it has hidden and bidirectional signs written as <U+XXXX>.
    wants: Option<Wants>,
}

#[derive(JsonSchema)]
#[serde(untagged)]
#[schemars(inline)]
#[expect(dead_code, reason = "only its schema is used")]
enum Wants {
    Permission(WantsPermission),
    Choice(WantsChoice),
    Plan(WantsPlan),
    Form(WantsForm),
    SignIn(WantsSignIn),
    KeepMode(WantsKeepMode),
    Confirm(WantsConfirm),
}

actions! {
    /// For every question, whoever raised it. `basis` is the question's `basis` that was on the screen. The device needs the question's `right`.
    action QuestionAnswer = "question.answer" (on Question, right Control) {
        now: true, form: Some(Form::Apply),
    }
    with QuestionAnswerInput {
        answer: AnswerBody,
        basis: u64,
    }
    refuses QuestionAnswerRefusal {
        Closed = "closed", Moved = "moved", NotKept = "not_kept", WrongAnswer = "wrong_answer",
    }

    /// A session asks the person, with pictures where they help. The action stays `running` with `waiting_for: question`; then `answer` is the AnswerBody. Withdrawn when the session ends.
    action QuestionAdd = "question.add" (on -, right Control) { agents: true, own: true }
    with QuestionAddInput {
        #[schemars(length(max = 80))]
        title?: Option<String>,
        #[schemars(length(min = 1, max = 4))]
        questions: Vec<NewChoice>,
    }
    gives QuestionAddResult { question: QuestionId, answer: AnswerBody }
    refuses QuestionAddRefusal {
        NotASession = "not_a_session", FileMissing = "file_missing", NoPicture = "no_picture",
        TooLarge = "too_large",
    }

    /// Closes every open question of type `choice` with `say` in `closed.answer.say`, holds the others, and tells each of these sessions at `back_at` to ask again. `back_at` is the `until` of the held ones and of the closed ones; `sessions` has the session of each, once. Pressed again it moves the time.
    action QuestionSnooze = "question.snooze" (on -, right Control) { now: true }
    with QuestionSnoozeInput {
        #[schemars(with = "String")]
        back_at: Time,
        say?: Option<String>,
    }
    gives QuestionSnoozeResult { sessions: Vec<SessionId> }
    refuses QuestionSnoozeRefusal { NothingOpen = "nothing_open" }
}

settings! {
    /// Keep questions for a device even when no device is connected.
    "question.keep" (Host, Switch, "Keep questions for my devices") {
        default(false),
        risk("A question stays open for whichever device connects next, even after the phone that was asked has gone."),
    }

    /// What to do when Claude Code's live login differs from the active profile's stored login.
    "question.new_login" (Host, Choice, "Diverged login") {
        choice("ask", "Ask", None),
        choice("overwrite", "Overwrite", Some("Keep the live login as the active profile's.")),
        choice("discard", "Discard", Some("Put the active profile's login back.")),
        choice("new", "New profile", Some("Save the live login as a new profile.")),
        choice("follow", "Follow", Some("Switch to the profile that owns the live login.")),
        default("ask"),
        risk("A saved answer resolves a later divergence with no question; overwrite or discard can drop the login Claude Code signed in with."),
        was("default_divergence"),
    }

    /// Adds one sentence on what a waiting command does, and how risky it is.
    "question.explain" (Host, Choice, "Explain commands") { // PLACEHOLDER(copy)
        choice("off", "Off", None), // PLACEHOLDER(copy)
        choice("session", "Session's profile", Some("Uses the smallest model that profile offers.")), // PLACEHOLDER(copy)
        choice("profile", "Chosen profile", None), // PLACEHOLDER(copy)
        default("off"),
        risk("The command's text goes to a model on that profile."), // PLACEHOLDER(copy)
    }

    /// Counts only with a chosen profile. If it is deleted or disabled, nothing is explained.
    "question.explain_profile" (Host, Text, "Profile for explaining") { // PLACEHOLDER(copy)
        needs("question.explain"),
    }

    /// Counts only with a chosen profile; empty takes that profile's default.
    "question.explain_model" (Host, Text, "Model for explaining") { // PLACEHOLDER(copy)
        needs("question.explain"),
    }
}

tables!(actions, settings);
