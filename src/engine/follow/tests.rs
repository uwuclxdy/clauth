#![expect(
    clippy::disallowed_methods,
    reason = "a test makes the folder of a run"
)]

use std::fs;

use super::*;
use crate::platform::TempHome;

/// Protects a session that lives from being cleaned away under its feet, and its login from two
/// that bring it back at once: nothing is touched while a runner or a child may live.
#[test]
fn only_a_run_that_nobody_carries_is_settled() {
    use Life::{Dead, Lives, Unknown};
    // Whether the last word is there, the runner, the child.
    for (has_end, runner, child, finding) in [
        (true, Some(Lives), Some(Lives), Finding::Over),
        (true, Some(Dead), None, Finding::Over),
        (false, Some(Lives), None, Finding::Carried),
        (false, Some(Lives), Some(Lives), Finding::Carried),
        // It still takes the login back.
        (false, Some(Lives), Some(Dead), Finding::Carried),
        (false, Some(Dead), Some(Lives), Finding::Alone),
        (false, Some(Dead), Some(Dead), Finding::Dead),
        // The child waits at its gate, and ends there without a runner.
        (false, Some(Dead), None, Finding::Dead),
        (false, None, None, Finding::Unclaimed),
        (false, Some(Unknown), Some(Unknown), Finding::Elsewhere),
        (false, Some(Unknown), None, Finding::Elsewhere),
        (false, Some(Dead), Some(Unknown), Finding::Elsewhere),
    ] {
        let found = judge(has_end, runner, child);
        assert_eq!(found, finding, "{has_end} {runner:?} {child:?}");
    }
}

/// Protects a run's real end from a made-up one, and the home of a session that lives: whatever a
/// runner does while an engine reads its files, and then dies, is seen.
#[test]
fn what_a_dead_runner_left_is_read_after_it_died() {
    const AT: &str = "2026-12-30T00:00:00.000Z";
    let temp = TempHome::new();
    let process = |pid| format!("[process]\nboot = \"b\"\npid = {pid}\nstarted = 1\n");
    for (child_lives, finding) in [(true, Finding::Alone), (false, Finding::Over)] {
        let folder = temp.user().join(format!("{finding:?}"));
        fs::create_dir_all(&folder).unwrap();
        let write = |name: &str, text: String| fs::write(folder.join(name), text).unwrap();
        write("runner.toml", format!("v = 1\n{}", process(1)));
        let look = Look::at(&folder, |asked| {
            if asked.pid == 2 {
                return if child_lives { Life::Lives } else { Life::Dead };
            }
            // It does all this while the engine reads, and is dead when the engine asks.
            write(
                "child.toml",
                format!("v = 1\nat = \"{AT}\"\n{}", process(2)),
            );
            if !child_lives {
                let end = format!("ended = \"{AT}\"\nunplaced = false\n");
                write("end.toml", format!("v = 1\noutcome = \"finished\"\n{end}"));
            }
            Life::Dead
        });
        assert_eq!(look.unwrap().finding, finding);
    }
}
