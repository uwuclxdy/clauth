use super::common::{Time, events, shapes, tables};

shapes! {
    Incident {
        vendor: String,
        impact: IncidentImpact,
        phase: IncidentPhase,
        started_at: Time,
        parts?: Vec<IncidentPart>,
        #[schemars(length(max = 20))]
        updates?: Vec<IncidentUpdate>,
    }

    enum IncidentImpact {
        None = "none", Minor = "minor", Major = "major", Critical = "critical",
        Maintenance = "maintenance",
    }

    enum IncidentPhase {
        Investigating = "investigating", Identified = "identified", Monitoring = "monitoring",
        Resolved = "resolved", Scheduled = "scheduled",
    }

    IncidentPart {
        name: String,
        is: String,
    }

    IncidentUpdate {
        at: Time,
        phase?: Option<String>,
        say: String,
    }
}

events! {
    "incident.opened" (Notification) { vendor: Text, title: Text }
    "incident.resolved" (Notification) { vendor: Text, title: Text }
}

tables!(events);
