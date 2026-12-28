//! What a caller sees when it stops reading, driven against the real binary.
#![cfg(unix)]
#![allow(
    clippy::disallowed_methods,
    clippy::allow_attributes,
    reason = "the test spawns the built binary and closes its pipe"
)]

use std::process::{Command, Stdio};

/// The regression: `clauth api --schema | head -1` exited 1 with a broken-pipe message. A reader
/// that left ends the run at exit 0 with nothing on stderr.
#[test]
fn a_reader_that_leaves_ends_the_run_at_zero() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_clauth"))
        .args(["api", "--schema"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn clauth");
    drop(child.stdout.take());
    let output = child.wait_with_output().expect("wait");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr: {stderr}");
    assert!(output.stderr.is_empty(), "stderr: {stderr}");
}

/// The positive control: a reader that stays gets the whole document.
#[test]
fn a_reader_that_stays_gets_the_document() {
    let output = Command::new(env!("CARGO_BIN_EXE_clauth"))
        .args(["api", "--schema"])
        .stdin(Stdio::null())
        .output()
        .expect("run clauth");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    let body: serde_json::Value = serde_json::from_slice(&output.stdout).expect("a JSON document");
    assert!(
        body["actions"]
            .as_array()
            .is_some_and(|rows| rows.len() > 100)
    );
}
