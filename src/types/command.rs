use super::{
    common::{Can, Ref, Time, actions, id, shapes, tables},
    session::SessionId,
};

id!(CommandId);

shapes! {
    Command {
        id: CommandId,
        rev: u64,
        session: SessionId,
        command: String,
        why?: Option<String>,
        state: CommandState,
        exit_code?: Option<i64>,
        started: Time,
        ended?: Option<Time>,
        last_line?: Option<String>,
        output?: Option<Ref>,
        can?: Can,
    }

    enum CommandState {
        Running = "running", Done = "done", Failed = "failed", Stopped = "stopped",
        Unknown = "unknown",
    }
}

actions! {
    action CommandStop = "command.stop" (on Command, right Control) { now: true, agents: true }
    refuses CommandStopRefusal { Ended = "ended" }
}

tables!(actions);
