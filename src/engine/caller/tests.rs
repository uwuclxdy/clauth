use super::*;
use crate::platform::{Link, Process};

/// A chain out of the words of a table: the program's arguments, `*` in front of a terminal, the
/// nearest process first.
fn chain_of(elsewhere: bool, links: &[&str]) -> Chain {
    let link = |line: &&str| {
        let (terminal, line) = line
            .strip_prefix('*')
            .map_or((false, *line), |rest| (true, rest));
        let argv: Vec<String> = line.split(' ').map(ToOwned::to_owned).collect();
        let program = argv[0].rsplit('/').next().unwrap().to_owned();
        Link {
            pid: 1,
            process: Process { program, argv },
            terminal,
        }
    };
    Chain {
        links: links.iter().map(link).collect(),
        elsewhere,
    }
}

/// Protects this computer: a model, a sandbox and a program without a person must never have the
/// rights of the person who sits there.
#[test]
fn only_a_terminal_with_no_harness_above_it_is_the_desk() {
    let nobody = Rung::Nobody { elsewhere: false };
    let claude = Rung::Session(Harness::Claude);
    let table: [(&[&str], Rung); 15] = [
        (&["clauth", "bash", "*kitty", "systemd"], Rung::Desk),
        (&["curl", "bash", "*tmux", "systemd"], Rung::Desk),
        (&["curl", "sh", "claude", "bash", "*kitty"], claude.clone()),
        // One that opens a terminal for its tools holds the other side of it.
        (
            &["curl", "bash", "*claude", "bash", "*kitty"],
            claude.clone(),
        ),
        (&["claude", "bash", "*kitty"], claude.clone()),
        // Its tools can open one too, and another in that.
        (
            &["curl", "*script", "bash", "claude", "bash", "kitty"],
            claude.clone(),
        ),
        (
            &["curl", "sh", "*python3", "script", "claude", "systemd"],
            claude.clone(),
        ),
        (
            &["sh", "/opt/claude/versions/2.1.3", "*kitty"],
            claude.clone(),
        ),
        (
            &["sh", "node /x/@anthropic-ai/claude-code/cli.js", "*kitty"],
            claude,
        ),
        (
            &["sh", "/usr/bin/codex exec", "*kitty"],
            Rung::Session(Harness::Codex),
        ),
        // An editor that has a file of that name open is no harness.
        (&["sh", "vim claude", "*kitty"], Rung::Desk),
        (&["curl", "systemd"], nobody.clone()),
        (&["curl", "bash", "systemd"], nobody.clone()),
        (&["curl"], nobody.clone()),
        (&[], nobody),
    ];
    for (links, want) in table {
        assert_eq!(rung(&chain_of(false, links)), want, "{links:?}");
        assert_eq!(
            rung(&chain_of(true, links)),
            Rung::Nobody { elsewhere: true },
            "from another namespace: {links:?}"
        );
    }
}
