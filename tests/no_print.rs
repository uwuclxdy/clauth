//! No file under `src/` prints with the standard macros or writes to stdout or stderr itself:
//! `platform::out` is the one writer.
#![allow(
    clippy::disallowed_methods,
    clippy::allow_attributes,
    reason = "the test reads the source files"
)]

use std::path::{Path, PathBuf};

fn rs_files(folder: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|end| end == "rs") {
            out.push(path);
        }
    }
}

/// Whether `code` invokes `name` rather than merely ending with it.
fn calls(code: &str, name: &str) -> bool {
    code.match_indices(name).any(|(at, _)| {
        at == 0
            || !code[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

/// Protects a pipeline that stops reading, and every caller of the command: the one writer under
/// `src/` answers a leaving reader as the spec says, and no other file writes the streams.
#[test]
fn no_bare_print_or_stream_write_under_src() {
    const BANNED: [&str; 8] = [
        "println!",
        "print!",
        "eprintln!",
        "eprint!",
        "stdout(",
        "stderr(",
        "Stdout",
        "Stderr",
    ];
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rs_files(&root.join("src"), &mut files);
    assert!(
        files.len() > 10,
        "the scan found {} files under src/",
        files.len()
    );
    let mut offenders = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "src/platform/out.rs" {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for (n, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            for name in BANNED {
                if calls(code, name) {
                    offenders.push(format!("{rel}:{}: {name}", n + 1));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "print through `platform::outln!` / `errln!`, never stdout or stderr themselves: {offenders:?}"
    );
}
