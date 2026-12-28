//! The kinds of objects.

use schemars::SchemaGenerator;

use super::{Json, open_enum, open_union, shape};
use crate::types::{
    action, away, capacity, chain, claim, command, device, host, item, job, job_kind, message,
    notification, preset, profile, project, question, rule, run, service, session, setting, slot,
    speed, terminal, view,
};

/// Declares every kind with its shape: `Kind`, and `Object`, which holds an object of any of them.
macro_rules! kinds {
    ($($variant:ident($type:ty) = $word:literal),+ $(,)?) => {
        open_enum! {
            Kind { $($variant = $word),+ }
        }

        open_union! {
            /// An object of any kind. One of a kind this build does not know is kept as it came.
            Object by "kind" in "is" { $($variant($type) = $word),+ }
        }

        impl Object {
            /// Its kind.
            pub fn kind(&self) -> Kind {
                $crate::types::common::OpenEnum::read(self.word())
            }

            /// Defines the shape of every kind.
            pub(super) fn define(generator: &mut SchemaGenerator) {
                $(generator.subschema_for::<$type>();)+
            }
        }

        impl Kind {
            /// The name of the kind's shape, `None` for a kind this build does not know.
            pub fn shape(&self) -> Option<String> {
                match self {
                    $(Self::$variant => {
                        Some(<$type as schemars::JsonSchema>::schema_name().into_owned())
                    })+
                    Self::Unlisted(_) => None,
                }
            }
        }
    };
}

kinds! {
    Host(host::Host) = "host",
    Session(session::Session) = "session",
    Run(run::Run) = "run",
    Item(item::Item) = "item",
    Question(question::Question) = "question",
    Message(message::Message) = "message",
    Command(command::Command) = "command",
    Terminal(terminal::Terminal) = "terminal",
    Project(project::Project) = "project",
    Profile(profile::Profile) = "profile",
    Slot(slot::Slot) = "slot",
    Chain(chain::Chain) = "chain",
    Preset(preset::Preset) = "preset",
    Rule(rule::Rule) = "rule",
    View(view::View) = "view",
    Service(service::Service) = "service",
    Device(device::Device) = "device",
    Setting(setting::Setting) = "setting",
    Notification(notification::Notification) = "notification",
    Speed(speed::Speed) = "speed",
    Action(action::Action) = "action",
    Job(job::Job) = "job",
    JobKind(job_kind::JobKind) = "job_kind",
    Claim(claim::Claim) = "claim",
    Capacity(capacity::Capacity) = "capacity",
    Away(away::Away) = "away",
}

// How `Object` looks where it is flattened into a frame.
shape! {
    KindAndObject {
        kind: Kind,
        /// The whole object of that kind.
        is: Json,
    }
}
