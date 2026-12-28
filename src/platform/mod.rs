//! `platform`: everything an operating system does differently. It may use `types`.

#![allow(
    unsafe_code,
    clippy::disallowed_methods,
    clippy::allow_attributes,
    reason = "the one layer that touches the operating system: its clock, files, environment and processes"
)]

mod out;

pub(crate) use out::{emit, emit_err, errln, out, outln};
