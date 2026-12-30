//! `core`: the state and every decision. It may use `types`, and of std only what holds data: it
//! reads no clock, file, socket or environment.

pub mod action;
pub mod agent;
pub mod away;
pub mod capacity;
pub mod chain;
pub mod claim;
pub mod command;
pub mod device;
pub mod gateway;
pub mod git;
pub mod herdr;
pub mod host;
pub mod incident;
pub mod item;
pub mod job;
pub mod job_kind;
pub mod look;
pub mod message;
pub mod model;
pub mod notification;
pub mod path;
pub mod plugin;
pub mod preset;
pub mod price;
pub mod profile;
pub mod project;
pub mod proxy;
pub mod question;
pub mod remote_control;
pub mod rule;
pub mod run;
pub mod serve;
pub mod service;
pub mod session;
pub mod setting;
pub mod slot;
pub mod speed;
pub mod terminal;
pub mod token;
pub mod update;
pub mod uploads;
pub mod usage;
pub mod view;

use std::time::Duration;

use crate::types::{
    action::Action,
    common::{Id, Json, Kind, Object, Time},
    private::Row,
};

/// Something that entered the core, with the time of its own entry. The engine stamps both times:
/// an action that carries `until` is judged by them, not by the last tick's.
#[derive(Debug, Clone)]
pub struct Entered<E> {
    pub wall: Time,
    /// How long the computer had been up.
    pub boot: Duration,
    pub event: E,
}

/// An object that changed.
#[derive(Debug)]
pub enum Change {
    /// A field that is recorded: nobody hears of it before it is written.
    Saved(Object),
    /// Only fields that are sampled: they are written and told in groups, once a second at most.
    Sampled(Object),
    /// Only fields that are live or rebuilt: they are told at once and never written.
    Shown(Object),
    Deleted {
        kind: Kind,
        id: Id,
    },
}

/// What one event led to. The engine writes the changes and rows as one, tells the changes and the
/// answers, then runs the effects.
#[derive(Debug, Default)]
pub struct Step {
    pub changes: Vec<Change>,
    /// What is written beside the objects.
    pub rows: Vec<Row>,
    pub answers: Vec<Answer>,
    pub effects: Vec<Effect>,
    /// The events of the contract that this step brought about. A domain sees those of the ones
    /// before it.
    pub events: Vec<Happened>,
}

/// Something that an automation can wait for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Happened {
    /// Its id in the contract: `usage.reset`.
    pub event: &'static str,
    /// The object that it is about.
    pub on: Id,
    pub fields: Json,
}

/// What an action is now, for the caller who holds this ticket.
#[derive(Debug)]
pub struct Answer {
    pub ticket: u64,
    pub action: Action,
    /// Whether this step wrote it down first. When that cannot be written, it never was.
    pub is_new: bool,
}

/// Makes the frame out of one list: the domains in the order in which they see an event.
macro_rules! frame {
    ($($domain:ident: $variant:ident,)+) => {
        /// One domain of the core.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Domain {
            $($variant,)+
        }

        /// The order in which the domains see an event. A domain comes after the ones it reads.
        pub const ORDER: &[Domain] = &[$(Domain::$variant),+];

        impl Domain {
            /// The first part of its ids.
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($domain),)+
                }
            }

            fn step(self, world: &mut World, event: &Event, step: &mut Step) {
                match self {
                    $(Self::$variant => $domain::step(world, event, step),)+
                }
            }
        }

        /// The state of the engine, one part for each domain.
        #[derive(Debug, Default)]
        pub struct World {
            $(pub $domain: $domain::Part,)+
        }

        /// Something that happened, for the domain that knows what it means.
        #[derive(Debug, Clone)]
        pub enum Event {
            $($variant(Entered<$domain::Event>),)+
        }

        impl Event {
            /// When it entered: the time of the clock, and how long the computer had been up.
            pub fn entered(&self) -> (Time, Duration) {
                match self {
                    $(Self::$variant(entered) => (entered.wall, entered.boot),)+
                }
            }
        }

        /// Something to do outside the core. What came of it enters as an event.
        #[derive(Debug)]
        pub enum Effect {
            $($variant($domain::Effect),)+
        }
    };
}

frame! {
    host: Host,
    notification: Notification,
    setting: Setting,
    device: Device,
    preset: Preset,
    price: Price,
    incident: Incident,
    service: Service,
    view: View,
    slot: Slot,
    usage: Usage,
    profile: Profile,
    model: Model,
    chain: Chain,
    capacity: Capacity,
    claim: Claim,
    project: Project,
    terminal: Terminal,
    session: Session,
    run: Run,
    item: Item,
    command: Command,
    message: Message,
    question: Question,
    job: Job,
    job_kind: JobKind,
    agent: Agent,
    action: Action,
    rule: Rule,
    git: Git,
    away: Away,
    speed: Speed,
    token: Token,
    uploads: Uploads,
    look: Look,
    path: Path,
    plugin: Plugin,
    herdr: Herdr,
    gateway: Gateway,
    proxy: Proxy,
    remote_control: RemoteControl,
    serve: Serve,
    update: Update,
}

/// A domain that holds, hears and does nothing yet. The task that builds it writes these four
/// items out in its file.
macro_rules! nothing_yet {
    () => {
        /// The state of this domain.
        #[derive(Debug, Default)]
        pub struct Part;

        /// What this domain hears.
        #[derive(Debug, Clone)]
        pub enum Event {}

        /// What this domain asks for.
        #[derive(Debug)]
        pub enum Effect {}

        pub(super) fn step(
            _: &mut $crate::core::World,
            _: &$crate::core::Event,
            _: &mut $crate::core::Step,
        ) {
        }
    };
}

use nothing_yet;

/// The next moment at which time alone changes something: the engine wakes then with a
/// [`host::Event::Tick`]. A domain with a deadline adds a line.
pub fn next_deadline(world: &World) -> Option<Time> {
    [
        usage::next_deadline(world),
        profile::next_deadline(world),
        action::next_deadline(world),
    ]
    .into_iter()
    .flatten()
    .min()
}

/// Lets `world` see `event`. A change never enters `step` again within the same step.
#[expect(clippy::needless_pass_by_value, reason = "an event enters once")]
pub fn step(world: &mut World, event: Event) -> Step {
    let mut step = Step::default();
    for domain in ORDER {
        domain.step(world, &event, &mut step);
    }
    step
}
