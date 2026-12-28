//! `clauth api`: the public files of the contract.

use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use crate::types::common::{document, pretty};

/// Where the public files lie in a checkout.
const FOLDER: &str = "api/v1";

#[derive(Debug, clap::Args)]
#[group(required = true, multiple = false)]
pub(super) struct Args {
    #[arg(long, hide = true)]
    schema: bool,
    #[arg(long, hide = true)]
    write_schema: bool,
    #[arg(long, hide = true)]
    open: bool,
}

pub(super) fn run(args: &Args) -> io::Result<()> {
    let document = document();
    if args.write_schema {
        return write_files(Path::new(FOLDER), &document.files());
    }
    let mut out = io::stdout().lock();
    if args.schema {
        out.write_all(pretty(&document.whole()).as_bytes())?;
    } else {
        for line in document.open() {
            writeln!(out, "{line}")?;
        }
    }
    out.flush()
}

/// Writes each file into `folder`, which has to exist: the command belongs into a checkout.
fn write_files(
    folder: &Path,
    files: &std::collections::BTreeMap<String, String>,
) -> io::Result<()> {
    for (name, text) in files {
        let path = folder.join(name);
        fs::write(&path, text).map_err(|error| {
            io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
    }
    Ok(())
}
