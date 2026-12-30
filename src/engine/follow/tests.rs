use super::*;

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
