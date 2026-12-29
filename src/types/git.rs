use super::{
    common::{actions, shapes, tables},
    project::PullRequest,
};

shapes! {
    enum GitMergePullRequestHow { Merge = "merge", Squash = "squash", Rebase = "rebase" }
}

actions! {
    action GitStage = "git.stage" (on Project, right Git) {}
    with GitStageInput {
        paths: Vec<String>,
        staged: bool,
    }
    refuses GitStageRefusal { NoRepo = "no_repo" }
    expect ["git.branch"]

    action GitDiscard = "git.discard" (on Project, right Git) {}
    with GitDiscardInput {
        paths: Vec<String>,
    }
    asks GitDiscardAsk { DiscardForGood = "discard_for_good" }
    refuses GitDiscardRefusal { NoRepo = "no_repo" }
    expect ["git.branch"]

    action GitCommit = "git.commit" (on Project, right Git) {}
    with GitCommitInput {
        message: String,
        paths?: Option<Vec<String>>,
        amend?: bool,
    }
    gives GitCommitResult { commit: String }
    refuses GitCommitRefusal {
        NoRepo = "no_repo", NothingToCommit = "nothing_to_commit", HookRefused = "hook_refused",
    }
    expect ["git.branch", "git.head"]

    /// no_upstream: there is a remote, the branch has no upstream. rejected: the branch is behind its upstream, without `force_with_lease`. Where both hold, no_upstream comes first.
    action GitPush = "git.push" (on Project, right Git) {}
    with GitPushInput {
        force_with_lease?: bool,
    }
    asks GitPushAsk { NoUpstream = "no_upstream", RewritesRemote = "rewrites_remote" }
    refuses GitPushRefusal { NoRepo = "no_repo", Rejected = "rejected", NoRemote = "no_remote" }
    expect ["git.branch", "git.head"]

    /// no_upstream as in git.push, but refused.
    action GitPull = "git.pull" (on Project, right Git) {}
    asks GitPullAsk { WouldMerge = "would_merge" }
    refuses GitPullRefusal {
        NoRepo = "no_repo", Conflict = "conflict", NoRemote = "no_remote",
        NoUpstream = "no_upstream",
    }
    expect ["git.branch"]

    action GitSwitchBranch = "git.switch_branch" (on Project, right Git) {}
    with GitSwitchBranchInput {
        branch: String,
        create?: bool,
    }
    asks GitSwitchBranchAsk { UnsavedChanges = "unsaved_changes", StillUsed = "still_used" }
    refuses GitSwitchBranchRefusal { NoRepo = "no_repo", BranchMissing = "branch_missing" }
    expect ["git.branch"]

    action GitCreatePullRequest = "git.create_pull_request" (on Project, right Git) {}
    with GitCreatePullRequestInput {
        title: String,
        body: String,
        into?: Option<String>,
        draft?: bool,
    }
    gives GitCreatePullRequestResult { pull_request: PullRequest }
    refuses GitCreatePullRequestRefusal {
        NoRepo = "no_repo", NoForge = "no_forge", PullRequestExists = "pull_request_exists",
    }
    expect ["git.branch", "git.head"]

    action GitMergePullRequest = "git.merge_pull_request" (on Project, right Git) {}
    with GitMergePullRequestInput {
        how: GitMergePullRequestHow,
        delete_branch?: bool,
    }
    asks GitMergePullRequestAsk { ChecksNotGreen = "checks_not_green" }
    refuses GitMergePullRequestRefusal { NotMergeable = "not_mergeable", NoForge = "no_forge" }
    expect ["pull_request.number", "git.head"]
}

tables!(actions);
