//! clauth: one engine knows and decides, every window, command and program is a client of it.
//!
//! Each module below is a layer. What a layer may use stands in its first line and, as data, in
//! `tests/layers/`, which reads every import and refuses any other.

pub mod api;
pub mod app;
pub mod cli;
pub mod client;
pub mod core;
pub mod engine;
pub mod harness;
pub mod login;
pub mod mcp;
pub mod migrate;
pub mod platform;
pub mod runner;
pub mod services;
pub mod store;
pub mod tui;
pub mod types;
pub mod wire;
