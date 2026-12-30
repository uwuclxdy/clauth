//! `platform`: everything an operating system does differently. It may use `types`.

#![allow(
    unsafe_code,
    clippy::disallowed_methods,
    clippy::allow_attributes,
    reason = "the one layer that touches the operating system: its clock, files, environment and processes"
)]

mod clock;
mod files;
mod home;
mod lock;
mod out;
mod process;
pub mod seam;
mod signal;
mod socket;
mod worker;

pub use clock::Clock;
pub(crate) use clock::{nap, within};
pub use files::Durable;
pub(crate) use files::{
    Replaced, append_line, contents_if_any, contents_settled, exists, follow, head, is_folder,
    is_kept_by_another, is_plain_file, make_folder, names_in, open_to_read, remove, rename,
    replace, replace_if_still, resolve, resolve_missing, sweep_staged, tail,
};
#[cfg(test)]
pub(crate) use home::TempHome;
pub use home::{Home, home_of_user};
pub use lock::EngineLock;
pub(crate) use out::{emit, emit_err, errln, out, outln, say};
#[cfg(test)]
pub(crate) use process::Link;
pub(crate) use process::{Chain, Process, chain, my_pid, process, start_of};
pub(crate) use signal::Stops;
pub use socket::{Listener, Peer, Stream, connect};
pub(crate) use worker::{Worker, caught, relay};

/// Random bytes of the system, written as hex: `bytes` of them, so twice as many signs.
///
/// # Panics
///
/// When the system has none to give. Nothing that needs an id nobody else has can go on then.
pub(crate) fn random_hex(bytes: usize) -> String {
    let mut random = vec![0_u8; bytes];
    getrandom::fill(&mut random).expect("the system gives random bytes");
    hex::encode(random)
}

/// Whether this system tells one process what another one runs as: Windows does not in full.
pub(crate) const CAN_NAME_PROCESSES: bool = cfg!(unix);

/// What this computer calls itself.
pub(crate) fn host_name() -> String {
    #[cfg(unix)]
    let name = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned();
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    if name.is_empty() {
        "localhost".to_owned()
    } else {
        name
    }
}
