//! `types`: the contract of the API, one file per domain. It may use nothing of clauth, and of std
//! and other crates only what holds data.
//!
//! A domain is the first part of an id: `chain.save`, `chain.exhausted` and `chain.spend_budget`
//! belong to [`chain`], whatever they act on. Its file holds, in this order, its shapes, actions,
//! settings, events and reads. A shape that several domains hold is in [`common`].

pub mod action;
pub mod agent;
pub mod away;
pub mod capacity;
pub mod chain;
pub mod claim;
pub mod command;
pub mod common;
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
pub mod private;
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
pub mod stream;
pub mod terminal;
pub mod token;
pub mod update;
pub mod uploads;
pub mod usage;
pub mod view;

/// Takes the list of domains. `common` and `stream` are no domains, they only have files of their
/// own.
macro_rules! every_domain {
    ($($domain:ident,)+) => {
        /// What every domain declares, by the domain's name.
        pub fn tables() -> Vec<(&'static str, common::Tables)> {
            vec![
                $((stringify!($domain), $domain::tables()),)+
                ("common", common::Tables::default()),
                ("stream", stream::tables()),
            ]
        }
    };
}

every_domain! {
    action,
    agent,
    away,
    capacity,
    chain,
    claim,
    command,
    device,
    gateway,
    git,
    herdr,
    host,
    incident,
    item,
    job,
    job_kind,
    look,
    message,
    model,
    notification,
    path,
    plugin,
    preset,
    price,
    profile,
    project,
    proxy,
    question,
    remote_control,
    rule,
    run,
    serve,
    service,
    session,
    setting,
    slot,
    speed,
    terminal,
    token,
    update,
    uploads,
    usage,
    view,
}
