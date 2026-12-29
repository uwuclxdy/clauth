use super::{
    chain::ChainId,
    common::{
        Can, FileChange, Json, SaysUnknown, Time, Unknown, actions, events, id, reads, shapes,
        tables,
    },
    profile::ProfileId,
    terminal::TerminalFrom,
};

id!(ProjectId);

shapes! {
    Project {
        id: ProjectId,
        rev: u64,
        name: String,
        folder: String,
        r#type: ProjectType,
        /// The repository a worktree belongs to.
        parent?: Option<ProjectId>,
        pinned?: bool,
        from: Vec<ProjectFrom>,
        git?: Option<ProjectGit>,
        pull_request?: Option<PullRequest>,
        counts: ProjectCounts,
        defaults?: Option<ProjectDefaults>,
        last_active?: Option<Time>,
        can: Can,
        unknown: Unknown,
    }

    enum ProjectType { Repo = "repo", Worktree = "worktree", Folder = "folder" }

    enum ProjectFrom { Sessions = "sessions", Herdr = "herdr", Rex = "rex", Pinned = "pinned" }

    ProjectGit {
        /// Null on a detached head.
        branch: Option<String>,
        head?: Option<String>,
        upstream?: Option<String>,
        ahead?: Option<u64>,
        behind?: Option<u64>,
        files: u64,
        added?: Option<u64>,
        removed?: Option<u64>,
        doing?: Option<ProjectGitDoing>,
        read_at?: Time,
    }

    enum ProjectGitDoing {
        Merge = "merge", Rebase = "rebase", CherryPick = "cherry_pick", Bisect = "bisect",
    }

    ProjectCounts {
        working: u64,
        waiting: u64,
        stopped: u64,
        idle: u64,
        unread?: u64,
        terminals?: u64,
    }

    ProjectDefaults {
        harness?: Option<String>,
        profile?: Option<ProfileId>,
        chain?: Option<ChainId>,
        model?: Option<String>,
        effort?: Option<String>,
        mode?: Option<String>,
    }

    PullRequest {
        number: u64,
        title: String,
        url: String,
        state: PullRequestState,
        branch?: Option<String>,
        into?: Option<String>,
        review?: Option<PullRequestReview>,
        mergeable?: Option<bool>,
        checks?: Option<PullRequestChecks>,
        read_at?: Time,
    }

    enum PullRequestState { Draft = "draft", Open = "open", Merged = "merged", Closed = "closed" }

    enum PullRequestReview {
        Needed = "needed", Approved = "approved", ChangesWanted = "changes_wanted",
    }

    PullRequestChecks {
        passed: u64,
        failed: u64,
        running: u64,
        rows?: Vec<PullRequestCheck>,
    }

    PullRequestCheck {
        name: String,
        is: PullRequestCheckIs,
        url?: Option<String>,
    }

    enum PullRequestCheckIs {
        Passed = "passed", Failed = "failed", Running = "running", Skipped = "skipped",
    }

    ProjectPage {
        projects: Vec<Project>,
        next: Option<String>,
    }

    FolderPage {
        path: String,
        entries: Vec<FolderEntry>,
        next: Option<String>,
    }

    FolderEntry {
        name: String,
        r#type: FolderEntryType,
        bytes?: Option<u64>,
        changed?: Option<Time>,
        git?: Option<FolderEntryGit>,
        repo?: bool,
    }

    enum FolderEntryType { Folder = "folder", File = "file", Link = "link" }

    enum FolderEntryGit {
        Created = "created", Changed = "changed", Deleted = "deleted", Moved = "moved",
        Ignored = "ignored",
    }

    ChangesPage {
        files: Vec<FileChange>,
        commits?: Vec<Commit>,
        read_at: Time,
    }

    Commit {
        id: String,
        title: String,
        by?: Option<String>,
        at: Time,
        pushed?: bool,
    }
}

impl SaysUnknown for Project {
    fn unknown_mut(&mut self) -> &mut Unknown {
        &mut self.unknown
    }
}

actions! {
    /// wrong_state: the folder is a project already.
    action ProjectAdd = "project.add" (on -, right Control) {}
    with ProjectAddInput {
        folder: String,
        name?: Option<String>,
        pinned?: bool,
    }
    gives ProjectAddResult { project: ProjectId }
    refuses ProjectAddRefusal { TooMany = "too_many", FolderMissing = "folder_missing" }

    action ProjectEdit = "project.edit" (on Project, right Control) {}
    with ProjectEditInput {
        name?: Option<String>,
        pinned?: bool,
        #[schemars(with = "Json")]
        defaults?: ProjectDefaults,
    }
    expect ["name", "pinned", "defaults"]

    action ProjectRemove = "project.remove" (on Project, right Control) {}

    /// service_down: no service of that type runs.
    action ProjectOpen = "project.open" (on Project, right Control) {}
    with ProjectOpenInput {
        r#in?: TerminalFrom,
    }
    refuses ProjectOpenRefusal { ServiceDown = "service_down" }

    action ProjectAddWorktree = "project.add_worktree" (on Project, right Git) {}
    with ProjectAddWorktreeInput {
        branch: String,
        from?: Option<String>,
        folder?: Option<String>,
    }
    gives ProjectAddWorktreeResult { project: ProjectId }
    refuses ProjectAddWorktreeRefusal {
        TooMany = "too_many", BranchExists = "branch_exists", NoRepo = "no_repo",
    }

    action ProjectRemoveWorktree = "project.remove_worktree" (on Project, right Git) {}
    asks ProjectRemoveWorktreeAsk { UnsavedChanges = "unsaved_changes", StillUsed = "still_used" }
    refuses ProjectRemoveWorktreeRefusal { NotAWorktree = "not_a_worktree" }

    /// Reads git and the pull request again.
    action ProjectRefresh = "project.refresh" (on Project, right Read) { kept: false }
}

events! {
    "project.pull_request_changed" (Project) { checks: Text, review: Text }
}

reads! {
    /// Every project, the last used first, those too that the topic leaves out.
    "GET /projects" (Read) query { before: "string", limit: "integer" } gives ProjectPage
    "GET /projects/{id}/changes" (Files)
    query { of: "worktree (default), staged, branch, commit:<id>" }
    gives ChangesPage
    /// A path without a change: `how: changed`, `added` and `removed` 0, `hunks` empty. One that exists neither now nor in what `of` compares with: 404 `no_object`.
    "GET /projects/{id}/diff" (Files) query { path: "string", of: "as above" } gives FileChange
    /// Only what the session itself changed. An unknown turn: 404 `no_object`.
    "GET /sessions/{id}/turns/{turn}/diff" (Read) gives ChangesPage
    "GET /folder" (Files)
    query { path: "string", after: "string", limit: "integer" }
    gives FolderPage
    "GET /file" (Files) query { path: "string" } gives "the file, with ranges"
}

tables!(actions, events, reads);
