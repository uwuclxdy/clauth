//! Who calls: worked out from the process at the other end and those above it, never from what the
//! caller says.
//!
//! It names honest callers. A program with the user's rights that leaves its harness and builds
//! itself a terminal passes as the person; such a program can read the files as well, so nothing
//! here claims to stop it.

use crate::{
    harness,
    platform::{Chain, Peer, chain, seam},
    types::{
        common::{Extra, Harness, OpenEnum, Right, Sender, SenderType},
        device::DeviceId,
    },
};

/// How far up a caller stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rung {
    /// The person at the computer: a terminal stands above it, and no harness.
    Desk,
    /// A program that a harness started. It may read.
    Session(Harness),
    /// Nobody can be named. `elsewhere`: it lives in another user or pid namespace, or is gone.
    Nobody { elsewhere: bool },
}

/// Who is at the other end of a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub rung: Rung,
    pub uid: Option<u32>,
    pub pid: Option<u32>,
    pub program: String,
}

impl Caller {
    /// Looks the peer up. It reads files of the system, so it blocks for a moment.
    pub fn of(peer: Peer) -> Self {
        let chain = peer.pid.map_or_else(
            || Chain {
                links: Vec::new(),
                elsewhere: true,
            },
            chain,
        );
        Self {
            rung: if seam::is_everybody_the_desk() {
                Rung::Desk
            } else {
                rung(&chain)
            },
            uid: peer.uid,
            pid: peer.pid,
            program: chain
                .links
                .first()
                .map_or_else(String::new, |link| link.process.program.clone()),
        }
    }

    /// One about whom nothing could be found out.
    pub(super) fn unknown(peer: Peer) -> Self {
        Self {
            rung: Rung::Nobody { elsewhere: true },
            uid: peer.uid,
            pid: peer.pid,
            program: String::new(),
        }
    }

    /// The device that this caller is.
    pub(super) fn device(&self) -> DeviceId {
        let id = match self.rung {
            Rung::Desk => DESK,
            Rung::Session(_) | Rung::Nobody { .. } => "nobody",
        };
        DeviceId::new(id).expect("the literals are ids")
    }

    /// What it may do. Nobody but the person at the computer has a right that changes anything.
    pub(super) fn rights(&self) -> Vec<Right> {
        match self.rung {
            Rung::Desk => Right::WORDS.iter().map(|word| Right::read(word)).collect(),
            Rung::Session(_) => vec![Right::Read],
            Rung::Nobody { .. } => Vec::new(),
        }
    }

    /// The caller as the sender of what it asks for. Only the desk may ask for anything so far.
    pub(super) fn sender(&self) -> Sender {
        let r#type = match self.rung {
            Rung::Session(_) => SenderType::Session,
            Rung::Desk | Rung::Nobody { .. } => SenderType::Desk,
        };
        Sender {
            r#type,
            id: None,
            name: None,
            this: Some(true),
            extra: Extra::default(),
        }
    }
}

/// The device of the person at the computer.
pub(super) const DESK: &str = "desk";

/// The device whose action this is: nobody else may see it.
pub(super) fn device_of(sender: &Sender) -> String {
    match (&sender.r#type, &sender.id) {
        (SenderType::Desk, _) => DESK.to_owned(),
        (_, Some(id)) => id.as_str().to_owned(),
        (_, None) => String::new(),
    }
}

/// A harness anywhere above the caller says who calls, whatever terminals stand between: any program
/// can open one. The server of a multiplexer leaves the harness that started it, so what runs in
/// there is the person's.
pub(crate) fn rung(chain: &Chain) -> Rung {
    if chain.elsewhere {
        return Rung::Nobody { elsewhere: true };
    }
    let links = &chain.links;
    if let Some(harness) = links.iter().find_map(|link| harness::of(&link.process)) {
        Rung::Session(harness)
    } else if links.iter().any(|link| link.terminal) {
        Rung::Desk
    } else {
        Rung::Nobody { elsewhere: false }
    }
}

#[cfg(test)]
mod tests;
