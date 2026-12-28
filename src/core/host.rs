//! What the core decides about this computer and clauth on it.

use super::{Step, World};

/// The state of this domain.
#[derive(Debug, Default)]
pub struct Part;

/// What this domain hears.
#[derive(Debug)]
pub enum Event {
    /// Time has passed. Its times stand in the [`Entered`](super::Entered) around it, as for every event.
    Tick,
}

/// What this domain asks for.
#[derive(Debug)]
pub enum Effect {}

/// Lets this domain see an event.
pub(super) fn step(_: &mut World, _: &super::Event, _: &mut Step) {}
