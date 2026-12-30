//! `clauth api`: where the API is, and the public files of the contract.

use std::{fs, path::Path};

use crate::{
    platform::{Home, out, outln},
    types::common::{document, pretty},
};

/// Where the public files lie in a checkout.
const FOLDER: &str = "api/v1";

#[derive(Debug, clap::Args)]
#[group(required = true, multiple = false)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a flag, and one of them is given"
)]
pub(super) struct Args {
    /// Print where the local socket is
    // PLACEHOLDER(copy): the sentence above
    #[arg(long = "where")]
    place: bool,
    #[arg(long, hide = true)]
    schema: bool,
    #[arg(long, hide = true)]
    write_schema: bool,
    #[arg(long, hide = true)]
    open: bool,
}

pub(super) fn run(args: &Args) -> std::io::Result<()> {
    if args.place {
        outln!("{}", Home::of_user()?.socket()?.display());
        return Ok(());
    }
    let document = document();
    if args.write_schema {
        return write_files(Path::new(FOLDER), &document.files());
    }
    if args.schema {
        out!("{}", pretty(&document.whole()));
    } else {
        for line in document.open() {
            outln!("{line}");
        }
    }
    Ok(())
}

/// Writes each file into `folder`, which has to exist: the command belongs into a checkout.
#[expect(
    clippy::disallowed_methods,
    reason = "the schema writer is cli's one file writer"
)]
fn write_files(
    folder: &Path,
    files: &std::collections::BTreeMap<String, String>,
) -> std::io::Result<()> {
    for (name, text) in files {
        let path = folder.join(name);
        fs::write(&path, text).map_err(|error| {
            std::io::Error::new(error.kind(), format!("{}: {error}", path.display()))
        })?;
    }
    Ok(())
}
