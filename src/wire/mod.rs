//! `wire`: requests to vendors and one adapter for each provider. It may use `platform` and `types`.
//!
//! An adapter is one file: a pure function for each source, from what a vendor replied to what it
//! means, and one row for each in [`SOURCES`]. It reads no clock and no file and knows no login.

pub mod agy;
pub mod alibaba;
pub mod anthropic;
pub mod deepseek;
mod figure;
pub mod guess;
pub mod minimax;
pub mod openai;
pub mod openrouter;
pub mod proxy;
pub mod token_harbor;
pub mod zai;

use std::time::Duration;

use crate::types::{
    common::Time,
    private::{Read, Source},
};

/// What a vendor replied to one request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    /// A good one with this body and nothing in its headers.
    pub fn good(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    /// The first header of this name, in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        let mut headers = self.headers.iter();
        headers
            .find(|(other, _)| other.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    }
}

/// How figures of one kind are had, and what turns the replies into them.
#[derive(Debug, Clone, Copy)]
pub struct Row {
    pub source: Source,
    pub login: Login,
    pub asks: Asks,
    /// It is asked no more often than this, however short the person's interval is.
    pub at_most_every: Duration,
    /// It gets the replies to every request of `asks`, in its order.
    pub read: ReadFn,
}

/// An adapter: the replies, and when the first request left.
pub type ReadFn = fn(&[Reply], Time) -> Read;

/// Which of a profile's credentials a request carries, as `authorization: Bearer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Login {
    /// The login of the harness itself.
    Harness,
    /// A long-lived token, on a profile that has nothing else.
    LongLived,
    /// The key of the profile's own endpoint.
    Key,
}

/// The requests of a source.
#[derive(Debug, Clone, Copy)]
pub enum Asks {
    /// All of them, for one [`Read`].
    Every(&'static [Ask]),
    /// One after the other, until one is read well. The next time that one goes first.
    FirstGood(&'static [Ask]),
    /// None: the replies are those of sessions, or of a request that somebody else builds.
    None,
}

/// One request.
#[derive(Debug, Clone, Copy)]
pub struct Ask {
    pub method: &'static str,
    pub host: Host,
    pub path: &'static str,
    /// Beside `authorization`. `{version}` stands for the version of the installed Claude Code.
    pub headers: &'static [(&'static str, &'static str)],
}

/// Where a request goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Fixed(&'static str),
    /// The scheme, host and port of the profile's endpoint: the one that its key is for already.
    OfEndpoint,
}

/// Every source. A new provider is one file beside this one, and its rows here.
pub const SOURCES: &[Row] = &[
    anthropic::USAGE,
    anthropic::PROFILE,
    anthropic::PROBE,
    anthropic::HEADERS,
    anthropic::STATUS_LINE,
    openai::USAGE,
    openai::REPORT,
    agy::USAGE,
    deepseek::USAGE,
    openrouter::USAGE,
    token_harbor::HEADERS,
    zai::USAGE,
    minimax::USAGE,
    alibaba::USAGE,
    proxy::USAGE,
    proxy::POOL,
    guess::GUESS,
];
