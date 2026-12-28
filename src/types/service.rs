use super::{
    common::{Can, Id, Json, Right, Time, UpdateState, actions, events, id, reads, shapes, tables},
    view::ViewId,
};

id!(ServiceId);

shapes! {
    Service {
        id: ServiceId,
        rev: u64,
        /// acp: an agent that speaks the Agent Client Protocol. remote_control: one entry for `claude remote-control`, or the row that makes them.
        r#type: ServiceType,
        name: String,
        state: ServiceState,
        /// Why it is not running, or what to know.
        say?: Option<String>,
        since?: Option<Time>,
        version?: Option<String>,
        update?: Option<ServiceUpdateInfo>,
        address?: Option<String>,
        stats?: Vec<ServiceStat>,
        #[schemars(length(max = 20))]
        errors?: Vec<ServiceError>,
        /// What it shows: a gateway's routes and models, a proxy's numbers, an extension's pages.
        views?: Vec<ViewId>,
        /// Its own actions, called through service.run_action.
        actions?: Vec<ServiceAction>,
        /// What starts clauth's own service by itself. Null: nothing does.
        unit?: Option<ServiceUnit>,
        can: Can,
    }

    enum ServiceType {
        Daemon = "daemon", Gateway = "gateway", Proxy = "proxy", Extension = "extension",
        Herdr = "herdr", Rex = "rex", Plugin = "plugin", Speech = "speech", Acp = "acp",
        RemoteControl = "remote_control",
    }

    enum ServiceState {
        Running = "running", Starting = "starting", Stopping = "stopping", Stopped = "stopped",
        Failing = "failing", Blocked = "blocked", Missing = "missing", Off = "off",
    }

    ServiceUpdateInfo {
        version: String,
        state?: UpdateState,
    }

    ServiceStat {
        name: String,
        value: String,
    }

    ServiceError {
        at: Time,
        say: String,
    }

    ServiceAction {
        id: Id,
        name: String,
        says?: Option<String>,
        with?: Option<Json>,
        right?: Right,
        asks_first?: bool,
    }

    ServiceUnit {
        manager: ServiceUnitManager,
        path?: Option<String>,
        /// False for one a person wrote: service.install asks before it replaces it.
        by_clauth: bool,
    }

    enum ServiceUnitManager { Systemd = "systemd", Launchd = "launchd", Windows = "windows" }

    /// One line of service.check.
    CheckLine {
        name: String,
        is: CheckLineIs,
        say?: Option<String>,
    }

    enum CheckLineIs { Passed = "passed", Failed = "failed", LeftOut = "left_out" }

    LogPage {
        lines: Vec<LogLine>,
        next: Option<String>,
    }

    LogLine {
        at: Time,
        level?: LogLineLevel,
        part?: Option<String>,
        say: String,
    }

    enum LogLineLevel { Error = "error", Warn = "warn", Info = "info" }
}

actions! {
    action ServiceStart = "service.start" (on Service, right Services) {}
    refuses ServiceStartRefusal { ProgramMissing = "program_missing", PortInUse = "port_in_use" }

    action ServiceStop = "service.stop" (on Service, right Services) {}
    asks ServiceStopAsk { StillUsed = "still_used" }

    action ServiceRestart = "service.restart" (on Service, right Services) {}
    asks ServiceRestartAsk { StillUsed = "still_used" }

    action ServiceEnable = "service.enable" (on Service, right Services) {}
    refuses ServiceEnableRefusal { ProgramMissing = "program_missing" }

    action ServiceDisable = "service.disable" (on Service, right Services) {}

    /// clauth's own service (type `daemon`) becomes a systemd user service on Linux, a launch agent on macOS, its like on Windows, and starts.
    action ServiceInstall = "service.install" (on Service, right Programs) {}
    asks ServiceInstallAsk {
        ChangesOtherConfig = "changes_other_config", ReplacesAService = "replaces_a_service",
    }
    refuses ServiceInstallRefusal {
        ProgramMissing = "program_missing", NoServiceManager = "no_service_manager",
    }

    /// clauth's own service: only one that clauth made, whose `unit.by_clauth` is true.
    action ServiceUninstall = "service.uninstall" (on Service, right Programs) {}
    asks ServiceUninstallAsk {
        ChangesOtherConfig = "changes_other_config", StillWorking = "still_working",
    }
    refuses ServiceUninstallRefusal { NotByClauth = "not_by_clauth" }

    action ServiceUpdate = "service.update" (on Service, right Services) {}
    refuses ServiceUpdateRefusal { NoUpdate = "no_update" }

    action ServiceCheck = "service.check" (on Service, right Services) {}
    with ServiceCheckInput {
        destructive?: bool,
    }
    gives ServiceCheckResult { report: Vec<CheckLine> }
    asks ServiceCheckAsk { WritesToTheService = "writes_to_the_service" }

    /// An action the service names in `actions`; that entry says which right it takes.
    action ServiceRunAction = "service.run_action" (on Service, right Services) {}
    with ServiceRunActionInput {
        action: String,
        row?: Option<String>,
        with?: Json,
    }
    refuses ServiceRunActionRefusal { ActionUnknown = "action_unknown" }

    action ServiceRescan = "service.rescan" (on -, right Services) {}
}

events! {
    "service.down" (Service) { why: Text }
    "service.up" (Service) { why: Text }
}

reads! {
    "GET /log" (Services)
    query {
        service: "Id; clauth itself when left out", level: "error, warn, info", before: "string",
        limit: "integer",
    }
    gives LogPage
    "POST /speech" (Control) takes "a recording" gives { text: "string" }
}

tables!(actions, events, reads);
