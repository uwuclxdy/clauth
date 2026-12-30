//! `migrate`: the reader of a 0.x home, the observer mode and the upgrade. It may use `store`, `login`, `platform` and `types`.

mod command;
mod home;
mod rules;

#[cfg(test)]
mod tests;

pub use command::observe;
pub use home::{CapBlock, OldHome, OldProfile, OldWindow, Unreadable, read_home};
