//! clauth: one engine knows and decides, every window, command and program is a client of it.
//!
//! Each module below is a layer: its first line says what it holds and what it may use.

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
