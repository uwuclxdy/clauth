use super::*;
use crate::types::{private::RUN_FILES, profile::ProfileId, run::RunId, session::SessionId};

fn secrets(pairs: &[(&str, &str)]) -> BTreeMap<String, Secret> {
    let secret = |(name, value): &(&str, &str)| ((*name).to_owned(), Secret::new(*value));
    pairs.iter().map(secret).collect()
}

/// Protects the session that a delegate was started from, and the login that a child signs in
/// with: no variable of another run, pane or account reaches it, whoever set it last.
#[test]
fn a_child_gets_nothing_of_its_parents_run() {
    let launch = |role, by_engine| LaunchNote {
        v: RUN_FILES,
        run: RunId::new("run_1").unwrap(),
        session: SessionId::new("ses_1").unwrap(),
        harness: Harness::Claude,
        profile: ProfileId::new("prf_a").unwrap(),
        folder: "/work".into(),
        role,
        at: "2026-12-30T00:00:00.000Z".parse().unwrap(),
        by_engine,
        inside: None,
        model: Some("opus".to_owned()),
        always: vec!["--always".to_owned()],
        args: vec!["--model".to_owned(), "mine".to_owned()],
        env: Vec::new(),
        script: Some("/script".into()),
    };
    let of_the_profile = [
        ("A", "profile"),
        ("B", "profile"),
        ("CLAUDE_CONFIG_DIR", "x"),
    ];
    let run_secrets = RunSecrets {
        v: RUN_FILES,
        profile: secrets(&of_the_profile),
        launch: secrets(&[("B", "launch")]),
    };
    let outer = ["OUTER".to_owned()];
    for (role, by_engine, is_apart) in [
        (LaunchRole::Main, false, false),
        (LaunchRole::Delegate, false, true),
        (LaunchRole::Main, true, true),
    ] {
        let launch = launch(role, by_engine);
        let home = Path::new("/home/1");
        let child = put_together(&launch, &run_secrets, &outer, home, Stdio::Terminal);
        let child = child.unwrap();
        let wanted = [
            ("A", "profile"),
            ("B", "launch"),
            ("CLAUDE_CONFIG_DIR", "/home/1"),
        ];
        assert_eq!(child.set, Vec::from_iter(secrets(&wanted)));
        let loses = |name: &str| child.remove.iter().any(|removed| removed == name);
        for name in [
            "OUTER",
            "CODEX_HOME",
            "ANTHROPIC_API_KEY",
            "CLAUTH_MCP_DEPTH",
        ] {
            assert!(loses(name), "{name}");
        }
        for name in [
            "HERDR_ENV",
            "HERDR_PANE_ID",
            "CLAUDE_CODE_SESSION_ID",
            "CLAUDE_PID",
        ] {
            assert_eq!(loses(name), is_apart, "{name} {:?}", launch.role);
        }
        assert!(!loses("PATH") && !loses("CLAUDE_CODE_USE_BEDROCK"));
        let args = [
            "__child", "/script", "--model", "opus", "--always", "--model", "mine",
        ];
        assert_eq!(child.args, args);
    }
}
