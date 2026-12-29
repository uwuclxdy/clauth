use super::{
    common::{
        Can, Caps, FileChange, Id, Json, Launch, LaunchWhere, Money, Number, PlanItem, SaysUnknown,
        Sender, Time, Unknown, YesNoUnknown, actions, events, id, reads, shape, shapes, tables,
    },
    profile::ProfileId,
    project::ProjectId,
    question::QuestionId,
    run::RunId,
    session::SessionId,
    setting::settings,
};

id!(JobId);

shapes! {
    /// A person's own words, never shortened, handed on as they are.
    Words {
        id: Id,
        #[schemars(length(max = 8000))]
        text: String,
        by: Sender,
        at: Time,
    }

    /// Marked `preview`. A line of work that belongs to no session. Its tasks and notes are in the brief, a file; what stands here of them was read from it.
    Job {
        id: JobId,
        rev: u64,
        #[schemars(length(max = 80))]
        name: String,
        project: Option<ProjectId>,
        brief: JobBrief,
        goal?: Option<Words>,
        /// Those given through clauth. The brief may hold more.
        #[schemars(length(max = 200))]
        decisions?: Vec<Words>,
        state: JobState,
        holder: Option<JobHolder>,
        /// What the next session starts with.
        launch?: Option<Launch>,
        policy: JobPolicy,
        /// Newest first.
        #[schemars(length(max = 50))]
        sessions: Vec<JobSession>,
        usage?: Option<JobUsage>,
        can: Can,
        unknown: Unknown,
    }

    JobBrief {
        /// Absolute.
        path: String,
        state: JobBriefState,
        read_at?: Option<Time>,
        bytes?: Option<u64>,
        /// Its own save stamp, as written.
        saved_at?: Option<String>,
        /// Its launch line, as written.
        launch?: Option<String>,
        counts?: Option<JobBriefCounts>,
        /// Not empty: nothing starts alone.
        #[schemars(length(max = 20))]
        #[schemars(inner(length(max = 400)))]
        waits_for_person?: Vec<String>,
        /// Only on GET /jobs/{id}.
        #[schemars(length(max = 200))]
        tasks?: Vec<PlanItem>,
    }

    enum JobBriefState {
        Read = "read", Missing = "missing", Unreadable = "unreadable", TooLarge = "too_large",
    }

    JobBriefCounts {
        open: u64,
        waiting?: u64,
        done: u64,
    }

    JobState {
        is: JobStateIs,
        since: Time,
        why?: Option<JobStateWhy>,
        say?: Option<String>,
        /// The open question it waits for.
        question?: Option<QuestionId>,
    }

    enum JobStateIs {
        Free = "free", Starting = "starting", Held = "held", WrappingUp = "wrapping_up",
        Waiting = "waiting", Stopped = "stopped", Done = "done", Unknown = "unknown",
    }

    enum JobStateWhy {
        Question = "question", BriefWaits = "brief_waits", NoCapacity = "no_capacity", Cap = "cap",
        NoProgress = "no_progress", CheckFailed = "check_failed", HolderUnknown = "holder_unknown",
        DiedUnsaved = "died_unsaved",
    }

    JobHolder {
        session: SessionId,
        run?: Option<RunId>,
        since: Time,
        lives: YesNoUnknown,
    }

    JobPolicy {
        /// How the next session starts: after a question, by itself, or only by hand.
        #[schemars(extend("default" = "ask"))]
        next: JobPolicyNext,
        /// Percent of the context. Null: the setting `job.wrap_up_at`.
        wrap_up_at?: Option<Number>,
        caps?: Option<Caps>,
        /// Stop after so many in a row that changed neither the brief nor a commit.
        #[schemars(extend("default" = 2))]
        unchanged?: u64,
        /// A program that says whether the brief can be handed on: 0 for yes. `{brief}` stands for its path. Setting it needs the right `programs`.
        check?: Option<String>,
    }

    enum JobPolicyNext { Ask = "ask", Alone = "alone", Never = "never" }

    JobSession {
        session: SessionId,
        profile?: Option<ProfileId>,
        from: Time,
        to?: Option<Time>,
        how: Option<JobSessionHow>,
        usage?: Option<JobUsage>,
        changed?: Option<JobSessionChanged>,
    }

    enum JobSessionHow { Released = "released", Died = "died", Stopped = "stopped" }

    JobSessionChanged {
        brief?: bool,
        commits?: u64,
    }

    /// Helpers and delegates counted in.
    JobUsage {
        tokens: u64,
        cost?: Option<Money>,
    }

    /// The older briefs of a job.
    JobVersions {
        versions: Vec<JobVersion>,
    }

    JobVersion {
        n: u64,
        at: Time,
        session?: Option<SessionId>,
        bytes: u64,
        /// False for one over 40 KB.
        kept: bool,
        decisions_changed?: bool,
    }
}

impl SaysUnknown for Job {
    fn unknown_mut(&mut self) -> &mut Unknown {
        &mut self.unknown
    }
}

// What an action changes in a `JobPolicy`: only the fields it names.
shape! {
    input JobPolicyChange {
        next?: JobPolicyNext,
        wrap_up_at?: Option<Number>,
        caps?: Option<Caps>,
        unchanged?: u64,
        check?: Option<String>,
    }
}

actions! {
    /// Takes a file as it is and changes no byte of it.
    action JobImport = "job.import" (on -, right Sessions) {}
    with JobImportInput {
        brief: String,
        name?: Option<String>,
        project?: Option<ProjectId>,
        launch?: Launch,
        #[schemars(with = "Json")]
        policy?: JobPolicyChange,
    }
    gives JobImportResult { job: JobId }
    refuses JobImportRefusal {
        TooMany = "too_many", FileMissing = "file_missing", NotText = "not_text",
        AlreadyAJob = "already_a_job", NameTaken = "name_taken", NoCap = "no_cap",
    }

    /// Writes a new brief at `brief`, else under clauth's own `jobs/`.
    action JobAdd = "job.add" (on -, right Sessions) {}
    with JobAddInput {
        name: String,
        project?: Option<ProjectId>,
        goal?: Option<String>,
        brief?: Option<String>,
        launch?: Launch,
        #[schemars(with = "Json")]
        policy?: JobPolicyChange,
    }
    gives JobAddResult { job: JobId }
    refuses JobAddRefusal {
        TooMany = "too_many", FileExists = "file_exists", FolderMissing = "folder_missing",
        NameTaken = "name_taken", NoCap = "no_cap",
    }

    /// A `check` in `policy` needs the right `programs`.
    action JobEdit = "job.edit" (on Job, right Sessions) {}
    with JobEditInput {
        name?: String,
        launch?: Launch,
        #[schemars(with = "Json")]
        policy?: JobPolicyChange,
    }
    refuses JobEditRefusal {
        NameTaken = "name_taken", NoCap = "no_cap", RightNotHeld = "right_not_held",
    }
    expect ["name", "launch", "policy"]

    /// Keeps a person's words; with `goal` they are the job's goal. null as `text` takes back what `replaces` names.
    action JobAddDecision = "job.add_decision" (on Job, right Control) {}
    with JobAddDecisionInput {
        text: Option<String>,
        goal?: bool,
        replaces?: Option<Id>,
    }
    gives JobAddDecisionResult { words: Option<Words> }

    /// `text` is the first message to the session it starts.
    action JobStart = "job.start" (on Job, right Sessions) {}
    with JobStartInput {
        text?: Option<String>,
        r#where?: LaunchWhere,
    }
    gives JobStartResult { session: SessionId }
    asks JobStartAsk {
        HolderUnknown = "holder_unknown", BriefWaits = "brief_waits", NoCapacity = "no_capacity",
        ModeSkipsAllQuestions = "mode_skips_all_questions",
    }
    refuses JobStartRefusal {
        Held = "held", FileMissing = "file_missing", ProfileUnusable = "profile_unusable",
    }

    /// The calling session takes it. The plugin's start hook sends it.
    action JobTake = "job.take" (on Job, right Control) { agents: true, own: true }
    refuses JobTakeRefusal { Held = "held", NotASession = "not_a_session" }

    /// Tells the holder to finish, save and release.
    action JobWrapUp = "job.wrap_up" (on Job, right Control) { now: true }
    with JobWrapUpInput {
        say?: Option<String>,
    }
    refuses JobWrapUpRefusal { NotHeld = "not_held" }

    action JobRelease = "job.release" (on Job, right Control) { agents: true, own: true }
    with JobReleaseInput {
        say?: Option<String>,
    }
    refuses JobReleaseRefusal {
        NotTheHolder = "not_the_holder", StillWorking = "still_working",
        CheckFailed = "check_failed",
    }

    /// Takes it from its holder, whose run goes on.
    action JobUnassign = "job.unassign" (on Job, right Control) {}
    asks JobUnassignAsk { StillWorking = "still_working" }
    refuses JobUnassignRefusal { NotHeld = "not_held" }

    /// Puts an older brief back. The file as it is now is kept first.
    action JobRestore = "job.restore" (on Job, right Control) {}
    with JobRestoreInput {
        version: u64,
    }
    asks JobRestoreAsk { ReplacesNewer = "replaces_newer" }
    refuses JobRestoreRefusal { Held = "held", VersionMissing = "version_missing" }

    action JobFinish = "job.finish" (on Job, right Control) {}
    asks JobFinishAsk { StillWorking = "still_working" }

    /// The file stays.
    action JobRemove = "job.remove" (on Job, right Sessions) {}
    asks JobRemoveAsk { StillWorking = "still_working" }
}

settings! {
    /// Share of its context at which a session that holds a job is told to finish.
    "job.wrap_up_at" (Host, Number, "Wrap up at") {
        unit("percent"), min(40), max(95), default(85),
    }
}

events! {
    "job.taken" (Job) { session: id Session }
    /// why: context, person.
    "job.wrapping_up" (Job) { session: id Session, why: Text }
    "job.released" (Job) { session: id Session }
    /// Its holder ended without a release.
    "job.died" (Job) { session: id Session, why: Text }
    "job.waiting" (Job) { why: Text }
    "job.finished" (Job) {}
}

reads! {
    /// With the brief's tasks. Marked `preview`, like the two below.
    "GET /jobs/{id}" (Read) gives Job
    "GET /jobs/{id}/versions" (Read) gives JobVersions
    "GET /jobs/{id}/diff" (Files)
    query { from: "a version", to: "a version, or `now`" }
    gives FileChange
}

tables!(actions, settings, events, reads);
