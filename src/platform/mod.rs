//! `platform`: everything an operating system does differently. It may use `types`.

#![allow(
    unsafe_code,
    clippy::disallowed_methods,
    clippy::allow_attributes,
    reason = "the one layer that touches the operating system: its clock, files, environment and processes"
)]

mod child;
mod clock;
mod files;
mod home;
mod lock;
mod out;
mod process;
mod reference;
pub mod seam;
mod signal;
mod socket;
mod watch;
mod worker;

pub(crate) use child::{
    Child, END_WITHIN, Ended, Held, Stdio, Tell, be_held, end_as, find_program, has_terminal,
    start_apart, variable,
};
#[cfg(feature = "seams")]
pub(crate) use child::{become_own, current_folder, own_program};
pub use clock::Clock;
pub(crate) use clock::within;
pub use files::Durable;
#[cfg(test)]
pub(crate) use files::{CANNOT, Cannot};
pub(crate) use files::{
    Found, Replaced, Stands, append_line, contents_if_any, contents_settled, exchange_names,
    exists, files_below, follow, head, is_folder, is_kept_by_another, is_plain_file, look_at,
    make_folder, make_link, names_in, open_to_read, place_new, read_record, record_text, remove,
    remove_folder, rename, replace, replace_if_still, replace_proved, resolve, resolve_missing,
    sweep_staged, tail, what_stands_at, write_record, written_at,
};
pub(crate) use home::PENDING;
#[cfg(test)]
pub(crate) use home::TempHome;
pub use home::{Home, home_of_user};
pub use lock::EngineLock;
pub(crate) use lock::LoginLock;
pub(crate) use out::{emit, emit_err, errln, out, outln, say};
#[cfg(test)]
pub(crate) use process::Link;
pub(crate) use process::{Chain, Process, chain, my_pid, process, start_of};
pub(crate) use reference::{Life, end_of, life_of, reference};
pub(crate) use signal::Stops;
pub use socket::{Listener, Peer, Stream, connect};
pub(crate) use watch::Watch;
pub(crate) use worker::{Worker, caught, relay, run_beside};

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
