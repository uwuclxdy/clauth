use super::*;

/// Protects a secret that stands in a chat: each form that clauth 0.20 masked is masked, and the
/// words around it stay.
#[test]
fn everything_that_looks_like_a_secret_is_masked() {
    // Each `~` goes: a scanner takes a whole key in a file for a real one.
    let secrets = [
        ("prefix ", "sk-~ant-api03-ABCDEFGHIJKLMNOPQRST", " suffix"),
        ("token ", "ghp_~16C7e42F292c6912E7710c838347Ae178B4a", " x"),
        (
            "pat ",
            "github_~pat_11ABCDE0000aBcDeFgHiJkLmNoPqRsTuV",
            " x",
        ),
        ("slack ", "xoxb-~EXAMPLE-fake-slack-token", " end"),
        ("google ", "AIza~SyD-abc_defgh", " end"),
        ("aws ", "AKIA~IOSFODNN7EXAMPLE", " key"),
        ("jwt ", "eyJ~hbGciOi.eyJ~zdWIiOi.doz~jgNryP", " done"),
        ("auth: Bearer ", "abcDEF~123456ghi789", " done"),
        ("https://alice:", "hunter2~secretpw", "@host.example/a.git"),
        (r#"{"api_key": ""#, "super~secret~value", r#""} end"#),
        (r#"{"password":""#, r#"with\"a~quote"#, r#"","a":1}"#),
        (r#"-d "{\"password\":\""#, "hunt~er2", r#"\",\"a\":1}""#),
        (r#"{\\\"token\\\": \\\""#, "hunt~er2", r#"\\\"}"#),
        ("MY_PASSWORD = ", "hunt~er2", " next"),
        ("hash ", "0123456789abcdef~0123456789abcdef", " done"),
        ("ein Schlüssel: é ", "sk-~ABCDEFGH1234", " ✓"),
    ];
    for (before, secret, after) in secrets {
        let text = format!("{before}{}{after}", secret.replace('~', ""));
        assert_eq!(masked(&text), format!("{before}[REDACTED]{after}"));
    }
    // Words, paths and numbers stay, and so does a run that is too short for a key.
    for text in [
        "a sk-short b",
        "see docs/gettingstartedguide/readme for setup",
        "a task-force at 10:30, x = 5, https://host.example:80/a@b",
    ] {
        assert_eq!(masked(text), text);
    }
}
