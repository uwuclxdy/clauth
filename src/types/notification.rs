use serde_json::Value;

use super::{
    common::{Can, Time, actions, id, reads, shapes, tables},
    host::HostId,
    incident::Incident,
    profile::ProfileId,
    project::ProjectId,
    question::QuestionId,
    service::ServiceId,
    session::SessionId,
};

id!(NotificationId);

shapes! {
    /// access_changed: there is a new device, or a rule, that was not made in the TUI or in a terminal of the person's; `title` names who made it.
    enum NotificationType {
        Questions = "questions", Stopped = "stopped", Done = "done", LimitNear = "limit_near",
        LimitSpent = "limit_spent", MovedProfile = "moved_profile", LoginFailing = "login_failing",
        PlanEnding = "plan_ending", CheckFailed = "check_failed",
        ServiceFailing = "service_failing", UpdateReady = "update_ready", Incident = "incident",
        RuleRan = "rule_ran", CapacityLow = "capacity_low", AwayEnded = "away_ended",
        AccessChanged = "access_changed",
    }

    Notification {
        id: NotificationId,
        rev: u64,
        r#type: NotificationType,
        at: Time,
        say: String,
        /// Without one `say` stands alone.
        title?: Option<String>,
        session?: Option<SessionId>,
        profile?: Option<ProfileId>,
        project?: Option<ProjectId>,
        service?: Option<ServiceId>,
        url?: Option<String>,
        incident?: Option<Incident>,
        weight?: NotificationWeight,
        can?: Can,
    }

    enum NotificationWeight { Now = "now", Soon = "soon", Fyi = "fyi" }

    /// What a push carries, encrypted for the device (RFC 8291). At most 3 KB.
    Push {
        #[schemars(with = "Value")]
        #[schemars(extend("const" = 1))]
        v: u64,
        host: HostId,
        r#type: PushType,
        at: Time,
        question?: Option<QuestionId>,
        /// The `basis` for an answer out of the notification.
        basis?: Option<u64>,
        session?: Option<SessionId>,
        title?: Option<String>,
        text?: Option<String>,
        /// As `Question.short.whole`: whether Allow may stand in the notification.
        whole?: bool,
        notification?: Option<NotificationId>,
        notification_type?: Option<NotificationType>,
    }

    enum PushType {
        Question = "question", QuestionClosed = "question_closed", Notification = "notification",
    }
}

actions! {
    /// Out of this device's `inbox` alone.
    action NotificationDismiss = "notification.dismiss" (on Notification, right Read) { kept: false }
}

reads! {
    /// Every push body is a Push.
    "GET /push/key" (Read) gives { key: "string" } also [Push]
}

tables!(actions, reads);
