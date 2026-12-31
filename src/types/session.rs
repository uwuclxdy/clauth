use serde_json::json;

use super::{
    chain::ChainId,
    common::{
        Can, Cause, Form, GoalLimit, Harness, Id, Launch, LaunchWhere, Money, Next, PlanItem,
        Reach, Ref, Right, SaysUnknown, Sender, Taken, Time, Unknown, Verb, actions, events, id,
        reads, shapes, tables,
    },
    item::ItemId,
    job::JobId,
    message::{MessageId, When},
    profile::ProfileId,
    project::ProjectId,
    question::QuestionId,
    rule::RuleId,
    run::RunId,
    setting::{Applies, EntryType, settings},
};

id!(SessionId);

shapes! {
    /// One conversation. What carries it now is a `run`; the live run's profile, model, state and reach stand here too, so that a card needs no second object.
    Session {
        id: SessionId,
        rev: u64,
        /// Set while the state comes from a file and its way in has not reported since.
        as_of?: Option<Time>,
        harness: Harness,
        /// The harness's own id of the conversation.
        harness_id?: Option<String>,
        role: SessionRole,
        /// The session that started it.
        parent?: Option<SessionId>,
        /// The step of the parent that started it.
        parent_call?: Option<ItemId>,
        /// The session its run carries now. What was waiting here went there.
        went_on?: Option<SessionWentOn>,
        /// Who started it.
        by?: Option<Sender>,
        cause?: Option<Cause>,
        came_from?: Option<SessionCameFrom>,
        /// False for a run nobody sits at (a script, a schedule).
        attended?: bool,
        title: String,
        /// first_words: `title` holds the person's own words. A client that keeps cards outside a protected store leaves it out.
        named_by?: SessionNamedBy,
        project: Option<ProjectId>,
        /// The line of work it carries or helps with.
        job?: Option<JobId>,
        folder: String,
        /// Where it works now, when that is not `folder` (a codex session with its own working folder or worktree).
        live_folder?: Option<String>,
        branch?: Option<String>,
        profile: Option<SessionProfile>,
        /// Set when it was started by a kind of work: who that was and why.
        taken?: Option<Taken>,
        /// While `state.is` is `starting` and this computer has no capacity for it.
        waits_for_capacity?: Option<SessionWaitsForCapacity>,
        state: SessionState,
        now?: Option<SessionNow>,
        retry?: Option<SessionRetry>,
        stopped?: Option<SessionStopped>,
        on_limit?: SessionOnLimit,
        /// The harness's own task list, where the session has one. `items` only on `chat:`.
        plan?: Option<SessionPlan>,
        context?: Option<SessionContext>,
        model: Option<Pick>,
        effort?: Option<Pick>,
        mode?: Option<Pick>,
        /// Only on `chat:`.
        modes?: Vec<Mode>,
        usage: Option<SessionUsage>,
        /// Messages for it that were not handed over.
        waiting_messages?: u64,
        helpers?: SessionHelpers,
        commands?: SessionCommands,
        /// What this session itself changed.
        changes?: Option<SessionChanges>,
        goal?: Option<SessionGoal>,
        /// The harness's own name of the kind of helper (Explore, code-reviewer).
        agent_type?: Option<String>,
        /// The person's first words.
        first?: Option<Said>,
        last?: Option<Said>,
        marks: SessionMarks,
        unread?: SessionUnread,
        started?: Option<Time>,
        ended?: Option<Time>,
        last_active?: Time,
        /// The live one first. More than one live: `more_live` is true and an action on the session names the run.
        #[schemars(length(max = 20))]
        runs: Vec<RunId>,
        more_live?: bool,
        /// Only for role `delegate`.
        delegate?: Option<DelegateInfo>,
        /// What it was started with. A resume, a restore and a rule start from the same. Only on `chat:`.
        launch?: Option<Launch>,
        reach: Reach,
        /// What it left behind. Set when it ended.
        #[schemars(length(max = 100))]
        left?: Vec<Left>,
        /// What a person at the computer gave it on top.
        rights?: Option<SessionRights>,
        /// Whether there is a transcript to show.
        readable?: bool,
        can: Can,
        unknown: Unknown,
    }

    enum SessionRole {
        Main = "main", Subagent = "subagent", Delegate = "delegate", Teammate = "teammate",
    }

    SessionWentOn {
        session: SessionId,
        how: SessionWentOnHow,
    }

    enum SessionWentOnHow { Clear = "clear", Rewind = "rewind" }

    SessionCameFrom {
        session: SessionId,
        how: SessionCameFromHow,
        item?: Option<ItemId>,
    }

    enum SessionCameFromHow { Clear = "clear", Fork = "fork", Rewind = "rewind" }

    enum SessionNamedBy { Person = "person", Harness = "harness", FirstWords = "first_words" }

    SessionProfile {
        id: ProfileId,
        name: String,
        why: SessionProfileWhy,
        /// The chain it follows by itself, null when it stays.
        chain?: Option<ChainId>,
        next?: Option<Next>,
    }

    enum SessionProfileWhy {
        Chosen = "chosen", Slot = "slot", Chain = "chain", Project = "project", Moved = "moved",
    }

    SessionWaitsForCapacity {
        why: String,
        since: Time,
        place?: u64,
    }

    SessionState {
        /// unknown: it was killed or its way in is gone, and nobody can say how it ended.
        is: SessionStateIs,
        since: Time,
        /// Open questions, oldest first.
        questions?: Vec<QuestionId>,
        /// What only the computer can answer, in words.
        only_desk?: Option<String>,
    }

    enum SessionStateIs {
        Starting = "starting", Working = "working", Waiting = "waiting", Idle = "idle",
        Stopped = "stopped", Ended = "ended", Unknown = "unknown",
    }

    SessionNow {
        verb: Verb,
        text: String,
        since: Time,
        step?: Option<ItemId>,
    }

    SessionRetry {
        n: u64,
        of?: Option<u64>,
        why: StopWhy,
        next_at?: Option<Time>,
    }

    SessionStopped {
        why: StopWhy,
        say: String,
        until?: Option<Time>,
        /// Which of the profile's `usage` ran out.
        usage_id?: Option<Id>,
        /// For `model_refused`: the model that refused or was stopped.
        model?: Option<String>,
    }

    SessionOnLimit {
        is: SessionOnLimitIs,
        /// The rule that carries it out; its `log` says when it ran.
        rule: Option<RuleId>,
    }

    enum SessionOnLimitIs { Stay = "stay", AtReset = "at_reset", NextProfile = "next_profile" }

    SessionPlan {
        done: u64,
        of: u64,
        items?: Vec<PlanItem>,
    }

    SessionContext {
        used: u64,
        window: Option<u64>,
        /// The 30 largest. GET /sessions/{id}/context has every one.
        parts?: Vec<ContextPart>,
        compacting?: bool,
    }

    Mode {
        id: String,
        name: String,
        says: String,
        looser_than?: Vec<String>,
        needs_yes?: bool,
    }

    SessionUsage {
        tokens: u64,
        cost?: Option<Money>,
        turns?: Option<u64>,
    }

    SessionHelpers {
        running: u64,
        of: u64,
    }

    SessionCommands {
        running: u64,
    }

    SessionChanges {
        files: u64,
        added: u64,
        removed: u64,
    }

    SessionGoal {
        text: String,
        state: SessionGoalState,
        limit?: Option<GoalLimit>,
        used?: Option<GoalLimit>,
        /// Null only once the goal ended.
        rule?: Option<RuleId>,
    }

    enum SessionGoalState { On = "on", Met = "met", Spent = "spent", GivenUp = "given_up" }

    SessionMarks {
        pinned: bool,
        archived: bool,
    }

    SessionUnread {
        replies: u64,
        /// The first item this device has not seen.
        from?: Option<ItemId>,
    }

    DelegateInfo {
        isolated: bool,
        /// Null: all of them.
        tools?: Option<Vec<String>>,
        until?: Option<Time>,
        result?: Option<Ref>,
        /// The result is what it had when it broke off.
        partial?: bool,
        /// The session that asked has taken the result.
        collected?: bool,
        /// When its result wakes the session that asked, as `session.delegate` said.
        wake?: Wake,
    }

    enum Wake { Batch = "batch", Each = "each", All = "all" }

    SessionRights {
        granted: Vec<Right>,
        until?: Option<Time>,
    }

    Said {
        who: SaidWho,
        #[schemars(length(max = 200))]
        text: String,
        at: Time,
        item?: Option<ItemId>,
    }

    enum SaidWho { Person = "person", Agent = "agent" }

    /// What runs now, and what somebody chose that is not live yet.
    Pick {
        live: Option<String>,
        /// The name to show for `live`.
        live_name?: Option<String>,
        picked: Option<String>,
        picked_name?: Option<String>,
        by?: Option<Sender>,
        /// When `picked` becomes live.
        from?: Option<PickFrom>,
    }

    enum PickFrom { NextTurn = "next_turn", NextCheck = "next_check", NextMessage = "next_message" }

    /// model_refused: the model refused, or its maker's safeguards stopped it. Another model may go on.
    enum StopWhy {
        UsageLimit = "usage_limit", RateLimit = "rate_limit", Overloaded = "overloaded",
        SignedOut = "signed_out", Billing = "billing", BadRequest = "bad_request",
        Connection = "connection", Crash = "crash", ModelRefused = "model_refused", Other = "other",
    }

    FirstMessage {
        id?: MessageId,
        text: String,
        #[schemars(with = "Vec<String>")]
        files?: Vec<Id>,
    }

    /// One thing a session left behind.
    Left {
        id: Id,
        r#type: LeftType,
        name: String,
        path?: Option<String>,
        bytes?: Option<u64>,
        /// What taking it away would do.
        effect: LeftEffect,
        kept: bool,
    }

    enum LeftType {
        Edits = "edits", Commits = "commits", Worktree = "worktree", Folder = "folder",
        Process = "process",
    }

    enum LeftEffect { Safe = "safe", LosesWork = "loses_work", Unknown = "unknown" }

    ContextPart {
        what: String,
        tokens: u64,
        r#type?: ContextPartType,
        /// A path, a server, a tool.
        from?: Option<String>,
        /// How often it was loaded. 2 is one too many for a file.
        times?: u64,
        price_per_turn?: Option<Money>,
    }

    enum ContextPartType {
        Instructions = "instructions", Skill = "skill", Hook = "hook", Tools = "tools",
        Reply = "reply", Chat = "chat", NotExplained = "not_explained",
    }

    ContextPage {
        parts: Vec<ContextPart>,
        /// True when `parts` has every part.
        whole: bool,
        read_at?: Option<Time>,
    }

    SessionPage {
        sessions: Vec<Session>,
        next: Option<String>,
        /// False while chats that this rests on have not been read yet.
        whole: bool,
    }

    SlashCommandPage {
        slash_commands: Vec<SlashCommand>,
    }

    SlashCommand {
        name: String,
        says: String,
        hint?: Option<String>,
        from: SlashCommandFrom,
        plugin?: Option<String>,
        /// The action that does the same, for one that would open a dialog at the desk.
        use_instead?: Option<String>,
        closed?: Option<String>,
    }

    enum SlashCommandFrom {
        Harness = "harness", Project = "project", Person = "person", Plugin = "plugin",
        Skill = "skill",
    }

    SearchPage {
        #[schemars(extend("x-lives" = "rebuilt"))]
        hits: Vec<SearchHit>,
        next: Option<String>,
        /// False while the index is still being built.
        whole: bool,
    }

    SearchHit {
        session: SessionId,
        title: String,
        project?: Option<ProjectId>,
        item?: Option<ItemId>,
        who?: Option<SearchHitWho>,
        at: Time,
        words: String,
        /// Start and end of each hit in `words`.
        spans?: Vec<[u64; 2]>,
    }

    enum SearchHitWho { Person = "person", Agent = "agent", Step = "step", Title = "title" }

    Summary {
        since: Time,
        /// Written by a model; null when none is set up.
        say: Option<String>,
        facts: SummaryFacts,
        cost?: Option<Money>,
    }

    SummaryFacts {
        finished?: u64,
        asked?: u64,
        stopped?: u64,
        files?: u64,
    }

    SessionSendQuotes {
        #[schemars(with = "String")]
        item: ItemId,
        text: String,
    }

    enum SessionCancelPickOf { Model = "model", Effort = "effort", Mode = "mode" }
}

impl SaysUnknown for Session {
    fn unknown_mut(&mut self) -> &mut Unknown {
        &mut self.unknown
    }
}

actions! {
    /// With `role: delegate` in `spec` it starts a delegate that no session asked for.
    action SessionStart = "session.start" (on -, right Sessions) {}
    with SessionStartInput {
        spec: Launch,
        message?: Option<FirstMessage>,
    }
    gives SessionStartResult {
        session: SessionId,
        message: Option<MessageId>,
        project: Option<ProjectId>,
    }
    asks SessionStartAsk {
        FolderNotTrusted = "folder_not_trusted", ProfileSpent = "profile_spent",
        ModeSkipsAllQuestions = "mode_skips_all_questions", NoCapacity = "no_capacity",
    }
    refuses SessionStartRefusal {
        FolderMissing = "folder_missing", ProfileUnusable = "profile_unusable",
        LoginDead = "login_dead", ModelNotOffered = "model_not_offered",
        HarnessMissing = "harness_missing", OptionUnknown = "option_unknown",
        CannotFollowChain = "cannot_follow_chain", JobKindMissing = "job_kind_missing",
        NothingFits = "nothing_fits", Held = "held",
    }

    /// Which profile a start with this `spec` would take now, and why. Starts and reserves nothing. The other fields say what the start would take and, in `would_ask`, which of its `asks` it would open now; null: nobody can know before. It promises nothing: the start looks again.
    action SessionTry = "session.try" (on -, right Read) { kept: false, form: Some(Form::Read) }
    with SessionTryInput {
        spec: Launch,
    }
    gives SessionTryResult {
        taken: Taken,
        modes: Option<Vec<Mode>>,
        model: Option<String>,
        effort: Option<String>,
        mode: Option<String>,
        would_ask: Option<Vec<String>>,
    }
    refuses SessionTryRefusal {
        FolderMissing = "folder_missing", ProfileUnusable = "profile_unusable",
        LoginDead = "login_dead", ModelNotOffered = "model_not_offered",
        HarnessMissing = "harness_missing", OptionUnknown = "option_unknown",
        CannotFollowChain = "cannot_follow_chain", JobKindMissing = "job_kind_missing",
        NothingFits = "nothing_fits",
    }

    /// The action's id is the message's id. `to` names more sessions. `files` are ids of `/uploads`; files_unsupported: the harness takes none. `quotes`: the person's own words that a session passes on. Where `can` closes it, it is refused with that `why`, before `ended`.
    action SessionSend = "session.send" (on Session, right Control) { agents: true }
    with SessionSendInput {
        #[schemars(with = "Vec<String>")]
        to?: Vec<SessionId>,
        text: String,
        #[schemars(with = "Vec<String>")]
        files?: Vec<Id>,
        when?: When,
        quotes?: Option<SessionSendQuotes>,
    }
    gives SessionSendResult { message: MessageId }
    refuses SessionSendRefusal {
        Ended = "ended", WentOn = "went_on", FilesUnsupported = "files_unsupported",
        TooLarge = "too_large", NotSaid = "not_said",
    }

    /// Makes a `Message` whose id is the action's. `name` is as `SlashCommandPage` gives it; opens_dialog: one that has `closed` there.
    action SessionSlashCommand = "session.slash_command" (on Session, right Control) {}
    with SessionSlashCommandInput {
        name: String,
        args?: Option<String>,
        when?: When,
    }
    gives SessionSlashCommandResult { message: MessageId }
    refuses SessionSlashCommandRefusal {
        Ended = "ended", WentOn = "went_on", NoCommand = "no_command", OpensDialog = "opens_dialog",
    }

    /// The same as run.interrupt when there is one live run. With `turn` it stops that turn and no later one. The turn gets an `ItemTurnEnd` with `how: interrupted`, its running steps are `stopped`.
    action SessionInterrupt = "session.interrupt" (on Session, right Control) { now: true, agents: true }
    with SessionInterruptInput {
        turn?: Option<String>,
    }
    refuses SessionInterruptRefusal { NoTurn = "no_turn" }

    /// The models and their levels are those of `GET /profiles/{id}/offers`; `model` is a `model_id`, never an alias.
    action SessionSetModel = "session.set_model" (on Session, right Control) {}
    with SessionSetModelInput {
        model: String,
        effort?: Option<String>,
    }
    refuses SessionSetModelRefusal {
        ModelNotOffered = "model_not_offered", NotLiveHere = "not_live_here",
    }
    expect ["model.live", "model.picked", "effort.live", "effort.picked"]

    /// A level of its model, as for session.set_model.
    action SessionSetEffort = "session.set_effort" (on Session, right Control) {}
    with SessionSetEffortInput {
        effort: String,
    }
    refuses SessionSetEffortRefusal {
        LevelUnknown = "level_unknown", NotLiveHere = "not_live_here",
    }
    expect ["effort.live", "effort.picked"]

    action SessionSetMode = "session.set_mode" (on Session, right Control) {}
    with SessionSetModeInput {
        mode: String,
    }
    asks SessionSetModeAsk { ModeSkipsAllQuestions = "mode_skips_all_questions" }
    refuses SessionSetModeRefusal { ModeUnknown = "mode_unknown" }
    expect ["mode.live", "mode.picked"]

    /// Takes back a pick that is not live yet.
    action SessionCancelPick = "session.cancel_pick" (on Session, right Control) {}
    with SessionCancelPickInput {
        of: SessionCancelPickOf,
    }
    refuses SessionCancelPickRefusal { NoPick = "no_pick" }
    expect ["model.picked", "effort.picked", "mode.picked"]

    /// Runs as a ready-made rule.
    action SessionSetOnLimit = "session.set_on_limit" (on Session, right Control) {}
    with SessionSetOnLimitInput {
        on_limit: SessionOnLimitIs,
    }
    expect ["on_limit.is"]

    /// null as `text` makes `goal` null.
    action SessionSetGoal = "session.set_goal" (on Session, right Control) {}
    with SessionSetGoalInput {
        text: Option<String>,
        limit?: Option<GoalLimit>,
    }
    expect ["goal.text", "goal.limit"]

    /// null gives the name back to the harness.
    action SessionRename = "session.rename" (on Session, right Control) {}
    with SessionRenameInput {
        #[schemars(length(max = 200))]
        title: Option<String>,
    }
    expect ["title"]

    action SessionPin = "session.pin" (on Session, right Control) {}

    action SessionUnpin = "session.unpin" (on Session, right Control) {}

    action SessionArchive = "session.archive" (on Session, right Control) {}

    action SessionUnarchive = "session.unarchive" (on Session, right Control) {}

    /// The end of this item was in sight on this device.
    action SessionMarkRead = "session.mark_read" (on Session, right Read) { kept: false }
    with SessionMarkReadInput {
        #[schemars(with = "String")]
        item: ItemId,
    }

    action SessionFork = "session.fork" (on Session, right Sessions) {}
    with SessionForkInput {
        item?: Option<ItemId>,
        title?: Option<String>,
        message?: Option<FirstMessage>,
    }
    gives SessionForkResult { session: SessionId }
    asks SessionForkAsk { ModeSkipsAllQuestions = "mode_skips_all_questions" }
    refuses SessionForkRefusal { NoTranscript = "no_transcript", ItemMissing = "item_missing" }

    /// `item` is the last one kept. The old chat stays. Files are not touched.
    action SessionRewind = "session.rewind" (on Session, right Control) {}
    with SessionRewindInput {
        #[schemars(with = "String")]
        item: ItemId,
    }
    gives SessionRewindResult { session: SessionId }
    refuses SessionRewindRefusal { Busy = "busy", ItemMissing = "item_missing" }

    action SessionResume = "session.resume" (on Session, right Sessions) {}
    with SessionResumeInput {
        profile?: Option<ProfileId>,
        chain?: Option<ChainId>,
        model?: Option<String>,
        r#where?: LaunchWhere,
        message?: Option<FirstMessage>,
    }
    gives SessionResumeResult { session: SessionId }
    asks SessionResumeAsk { ModeSkipsAllQuestions = "mode_skips_all_questions" }
    refuses SessionResumeRefusal {
        Live = "live", NoTranscript = "no_transcript", FolderMissing = "folder_missing",
        ProfileUnusable = "profile_unusable", LoginDead = "login_dead",
        CannotFollowChain = "cannot_follow_chain",
    }

    action SessionCompact = "session.compact" (on Session, right Control) {}
    with SessionCompactInput {
        keep?: Option<String>,
    }
    refuses SessionCompactRefusal { Busy = "busy" }

    action SessionClear = "session.clear" (on Session, right Control) {}
    gives SessionClearResult { session: SessionId }
    refuses SessionClearRefusal { Busy = "busy" }

    /// Ends its live run. The same as run.end when there is one.
    action SessionEnd = "session.end" (on Session, right Control) { now: true, agents: true }
    asks SessionEndAsk { StillWorking = "still_working" }
    refuses SessionEndRefusal { Ended = "ended" }

    action SessionDelete = "session.delete" (on Session, right Sessions) {}
    asks SessionDeleteAsk { DeleteForGood = "delete_for_good" }
    refuses SessionDeleteRefusal { Live = "live" }

    /// A run of its own on another profile, whose answer goes back to this session. `wake`, for one in the background: `batch` holds its result for at most `agent.batch_wait` so that several come together, `each` sends it at once, `all` waits for the last delegate still running.
    action SessionDelegate = "session.delegate" (on Session, right Sessions) { agents: true }
    with SessionDelegateInput {
        spec: Launch,
        text: String,
        background?: bool,
        #[schemars(extend("default" = "batch"))]
        wake?: Wake,
    }
    gives SessionDelegateResult { session: SessionId }
    asks SessionDelegateAsk { ModeSkipsAllQuestions = "mode_skips_all_questions" }
    refuses SessionDelegateRefusal {
        TooDeep = "too_deep", ProfileUnusable = "profile_unusable", LoginDead = "login_dead",
        ModelNotOffered = "model_not_offered", OptionUnknown = "option_unknown",
        CannotFollowChain = "cannot_follow_chain", JobKindMissing = "job_kind_missing",
        NothingFits = "nothing_fits", Held = "held",
    }

    /// Only out of read, control, sessions, files and git. An empty list takes all back.
    action SessionSetRights = "session.set_rights" (on Session, right Programs) { desk: true }
    with SessionSetRightsInput {
        rights: Vec<Right>,
        #[schemars(with = "Option<String>")]
        until?: Option<Time>,
    }
    refuses SessionSetRightsRefusal {
        AtTheDeskOnly = "at_the_desk_only", RightNotGrantable = "right_not_grantable",
        Ended = "ended",
    }

    /// Keeps these things it left behind; clauth names them no more.
    action SessionKeepLeft = "session.keep_left" (on Session, right Control) {}
    with SessionKeepLeftInput {
        #[schemars(with = "Vec<String>")]
        left: Vec<Id>,
    }

    /// Takes away what the session left. Asks for each whose `effect` is not `safe`.
    action SessionCleanUp = "session.clean_up" (on Session, right Git) {}
    with SessionCleanUpInput {
        #[schemars(with = "Vec<String>")]
        left: Vec<Id>,
    }
    asks SessionCleanUpAsk { LosesWork = "loses_work" }
    refuses SessionCleanUpRefusal { UsedByAnother = "used_by_another", Live = "live" }
}

settings! {
    /// Days Claude Code keeps a transcript before it deletes it.
    "session.keep_transcripts" (Host, Number, "Keep transcripts") {
        unit("days"), min(1), default(30), risk("A lower number deletes older chats for good."),
        was("cleanupPeriodDays"),
    }

    /// Effort every session starts with where its profile says none, which /effort can still change; unset leaves it to the harness.
    "session.start_effort" (Host, Text, "Start effort") {
        applies(Applies::NextSession),
    }

    /// Arguments every Claude Code start gets where its profile names none, before the caller's own.
    "session.claude_args" (Host, List, "Claude Code arguments") {
        entries(EntryType::Text), default(json!([])), right(Right::Programs),
        risk("An argument can name a program or a settings file that runs with your rights."),
        applies(Applies::NextSession),
    }

    /// Text that clauth's tools tell every session, word for word.
    "session.context_text" (Host, Text, "Your words to the model") {
        applies(Applies::NextSession),
    }

    /// How much clauth tells a session about profiles and usage; with a kind of work in use it sees kinds and no profile.
    "session.context_detail" (Host, Choice, "What the model is told") {
        choice("full", "All", None), choice("names_and_usage", "Names and usage", None),
        default("full"), applies(Applies::NextSession),
    }
}

events! {
    "session.started" (Session) { role: Text, harness: Text, profile: id Profile, project: id Project }
    "session.turn_ended" (Session) { tokens: Number, cost: Money }
    "session.waiting" (Session) { type: Text }
    "session.idle" (Session) { for_s: Number }
    /// why: a StopWhy; for model_refused `model` is the one that refused.
    "session.stopped" (Session) { why: Text, model: Text }
    "session.context_high" (Session) { share: Number }
    /// outcome: finished, stopped, crashed.
    "session.ended" (Session) { outcome: Text, role: Text, parent: id Session }
    "session.left_something" (Session) { edits: Number, commits: Number, processes: Number }
}

reads! {
    "GET /sessions" (Read)
    query {
        before: "string", project: "Id", profile: "Id", harness: "string",
        role: "main (default), all", archived: "boolean", parent: "Id", limit: "integer",
    }
    gives SessionPage
    "GET /sessions/{id}" (Read) gives Session
    /// `before` is a `place`: the rows below it, that one left out.
    "GET /sessions/{id}/raw" (Read)
    query { before: "integer", limit: "integer" }
    gives "an array of the harness's own rows, verbatim"
    "GET /sessions/{id}/slash_commands" (Read) gives SlashCommandPage
    /// Costs a model call. Without `since` it begins at the session's start.
    "GET /sessions/{id}/summary" (Control) query { since: "Time" } gives Summary
    /// Every part. The object has the 30 largest.
    "GET /sessions/{id}/context" (Read) gives ContextPage
    "GET /search" (Read)
    query {
        q: "string", in: "session or project id", before: "string", limit: "integer",
    }
    gives SearchPage
}

tables!(actions, settings, events, reads);
