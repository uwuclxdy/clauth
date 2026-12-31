use super::{
    common::{
        Can, Json, Kind, Number, Right, Time, UpdateState, actions, events, id, reads, shapes,
        tables,
    },
    device::DeviceId,
    rule::RuleId,
};

id!(HostId);

shapes! {
    Hello {
        id: HostId,
        name: String,
        version: String,
        /// Grows only when an old client could no longer work at all.
        #[schemars(extend("const" = 1))]
        contract: u64,
        /// What clauth's engine lives in now.
        engine_in: HelloEngineIn,
        /// False when it ends with a window or a command.
        stays: bool,
        /// SHA-256 of the certificate's public key (SPKI), lower-case hex. It stays when the certificate is renewed. Null on the local socket alone; over TLS it is always there.
        fingerprint: Option<String>,
        /// What this build and system can do. A client asks for a feature, never for a version.
        features: Vec<String>,
        /// Who asks. On the local socket: `desk` with every right, each one listed, for the person at the computer; `nobody` with `read` for a program that cannot be traced to one.
        device: HelloDevice,
        limits: HelloLimits,
        off: Vec<HelloOff>,
        /// The kinds marked `preview`: they may still change within 1.x.
        provisional?: Vec<Kind>,
        now: Time,
    }

    enum HelloEngineIn { Daemon = "daemon", Tui = "tui", Command = "command" }

    HelloDevice {
        id: DeviceId,
        name: String,
        rights: Vec<Right>,
    }

    HelloLimits {
        file_bytes: u64,
        files_per_message: u64,
        message_bytes: u64,
        page: u64,
    }

    HelloOff {
        feature: String,
        /// Key of the setting that switches it on.
        setting: String,
    }

    /// One object, on `sessions` and `profiles`.
    Host {
        id: HostId,
        rev: u64,
        name: String,
        version: String,
        state: HostState,
        update?: Option<HostUpdateInfo>,
        awake: HostAwake,
        /// The actions that are on no object, but for those of `capacity` and `away`.
        can?: Can,
        counts: HostCounts,
        up_since?: Option<Time>,
        /// How far the reading of the chats is. Null once everything is read. It changes at most once a second; a client loads a page with `whole: false` again then.
        #[schemars(extend("x-lives" = "live"))]
        reading?: Option<HostReading>,
    }

    /// Counted in chat files.
    HostReading {
        done: u64,
        of: u64,
    }

    enum HostState { Running = "running", Stopping = "stopping", Updating = "updating" }

    HostUpdateInfo {
        version: String,
        state: UpdateState,
        notes?: Option<String>,
    }

    HostAwake {
        kept: bool,
        why: Option<HostAwakeWhy>,
        until?: Option<Time>,
        /// The rule that keeps it.
        rule?: Option<RuleId>,
    }

    enum HostAwakeWhy { Working = "working", Waiting = "waiting", Asked = "asked" }

    HostCounts {
        working: u64,
        waiting: u64,
        stopped: u64,
        unread?: u64,
    }

    SchemaPage {
        rights: Vec<SchemaRight>,
        actions: Vec<SchemaAction>,
        /// Those this build has.
        routes: Vec<SchemaRoute>,
        settings: Vec<SchemaSetting>,
        events: Vec<SchemaEvent>,
    }

    SchemaRight {
        right: Right,
        says: String,
        risk?: Option<String>,
    }

    SchemaAction {
        action: String,
        refuses: Vec<String>,
        agents: bool,
        own?: bool,
        desk?: bool,
        on: Option<String>,
        right: Right,
        kept: bool,
        now?: bool,
        says?: Option<String>,
        needs?: Vec<String>,
        with?: Json,
        gives?: Json,
        expect?: Vec<String>,
        asks?: Vec<String>,
    }

    SchemaRoute {
        /// Method and path, with its placeholders: `GET /sessions/{id}`.
        route: String,
        right: String,
    }

    SchemaSetting {
        key: String,
    }

    SchemaEvent {
        event: String,
        /// Null: it has no sentence yet.
        says: Option<String>,
        fields: Vec<SchemaEventField>,
    }

    SchemaEventField {
        name: String,
        r#type: String,
        /// For an id: of what.
        kind?: Option<Kind>,
    }
}

actions! {
    action HostRename = "host.rename" (on -, right Settings) {}
    with HostRenameInput {
        name: String,
    }
    expect ["name"]

    /// A short way to the ready-made rule.
    action HostKeepAwake = "host.keep_awake" (on -, right Control) {}
    with HostKeepAwakeInput {
        hours: Option<Number>,
    }
    gives HostKeepAwakeResult { rule: RuleId }

    action HostRestart = "host.restart" (on -, right Services) {}
    asks HostRestartAsk { StillWorking = "still_working" }

    action HostUpdate = "host.update" (on -, right Services) {}
    asks HostUpdateAsk { StillWorking = "still_working" }
    refuses HostUpdateRefusal { NoUpdate = "no_update" }

    action HostCheckUpdate = "host.check_update" (on -, right Read) { kept: false }
}

events! {
    "host.woke" (Host) { slept_s: Number }
    "host.update_found" (Host) { version: Text, major: Switch }
}

reads! {
    "GET /hello" (Read) gives Hello
    /// The actions, settings and events of this build.
    "GET /schema" (Read) gives SchemaPage
}

tables!(actions, events, reads);
