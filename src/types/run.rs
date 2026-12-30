use super::{
    chain::ChainId,
    common::{
        Can, Form, GoalLimit, Harness, Launch, Reach, SaysUnknown, Time, Unknown, actions, id,
        shapes, tables,
    },
    profile::ProfileId,
    session::SessionId,
};

id!(RunId);

shapes! {
    /// One process of a harness. `/clear` changes its session and keeps the run; a resume and a restart make a new run of the same session.
    Run {
        id: RunId,
        rev: u64,
        session: SessionId,
        harness: Harness,
        /// The harness's version.
        version?: Option<String>,
        state: RunState,
        outcome?: Option<RunOutcome>,
        profile: Option<ProfileId>,
        /// The chain it follows.
        follows?: Option<ChainId>,
        launch?: Option<Launch>,
        limits?: Option<GoalLimit>,
        reach: Reach,
        /// Where it could move, per profile.
        moves?: Vec<PossibleMove>,
        /// In bytes, its helpers' processes counted in.
        memory?: Option<RunMemory>,
        started: Time,
        ended?: Option<Time>,
        /// own_memory: it met its own bound. host_memory: this computer had none left.
        died_of?: Option<RunDiedOf>,
        can: Can,
        unknown: Unknown,
    }

    enum RunState {
        Starting = "starting", Running = "running", Ended = "ended", Unknown = "unknown",
    }

    enum RunOutcome { Finished = "finished", Stopped = "stopped", Crashed = "crashed" }

    PossibleMove {
        profile: ProfileId,
        /// restart: after the turn, as a new run of the same session.
        how: PossibleMoveHow,
        why?: Option<String>,
    }

    enum PossibleMoveHow { InPlace = "in_place", Restart = "restart", No = "no" }

    RunMemory {
        used: u64,
        peak?: Option<u64>,
        /// The bound of its own group.
        of?: Option<u64>,
    }

    enum RunDiedOf {
        OwnMemory = "own_memory", HostMemory = "host_memory", Signal = "signal", Crash = "crash",
    }
}

impl SaysUnknown for Run {
    fn unknown_mut(&mut self) -> &mut Unknown {
        &mut self.unknown
    }
}

actions! {
    action RunInterrupt = "run.interrupt" (on Run, right Control) {
        now: true, agents: true, form: Some(Form::Apply),
    }
    with RunInterruptInput {
        turn?: Option<String>,
    }
    refuses RunInterruptRefusal { NoTurn = "no_turn" }

    action RunEnd = "run.end" (on Run, right Control) {
        now: true, agents: true, form: Some(Form::Flow),
    }
    asks RunEndAsk { StillWorking = "still_working" }
    refuses RunEndRefusal { Ended = "ended" }

    /// How it moves stands in the run's `moves`. One that needs a restart is `accepted` with `waiting_for: turn_end` until the turn is over. model_not_offered: refused where the model asked for is not there, asked where none was asked for and the live one is not there.
    action RunMove = "run.move" (on Run, right Control) {}
    with RunMoveInput {
        #[schemars(with = "String")]
        profile: ProfileId,
        model?: Option<String>,
    }
    asks RunMoveAsk {
        LosesCache = "loses_cache", ModelNotOffered = "model_not_offered",
        NeedsRestart = "needs_restart",
    }
    refuses RunMoveRefusal {
        CannotMove = "cannot_move", ProfileUnusable = "profile_unusable",
        ModelNotOffered = "model_not_offered",
    }
    expect ["profile"]

    action RunSetChain = "run.set_chain" (on Run, right Control) {}
    with RunSetChainInput {
        chain: Option<ChainId>,
    }
    refuses RunSetChainRefusal { CannotMove = "cannot_move" }
    expect ["follows"]

    action RunSetLimits = "run.set_limits" (on Run, right Control) {}
    with RunSetLimitsInput {
        limits: Option<GoalLimit>,
    }
    expect ["limits"]

    /// The keys of terminal.send_keys.
    action RunSendKeys = "run.send_keys" (on Run, right Terminal) { now: true }
    with RunSendKeysInput {
        #[schemars(length(min = 1, max = 32))]
        keys: Vec<String>,
    }
    refuses RunSendKeysRefusal { NoTerminal = "no_terminal", KeyUnknown = "key_unknown" }
}

tables!(actions);
