//! The person's own status line behind clauth's.

use std::{
    fs,
    io::Write,
    process::{Output, Stdio},
    time::Duration,
};

use clauth::platform::{Clock, EngineLock};

use super::Person;

/// What Claude Code gives its status line.
pub(super) fn input(person: &Person, session: &str) -> Vec<u8> {
    let chat = person.path_of_chat("s1.jsonl");
    serde_json::json!({
        "session_id": session,
        "transcript_path": chat,
        "rate_limits": { "five_hour": { "used_percentage": 41.0, "resets_at": 4_102_444_800_u64 } },
    })
    .to_string()
    .into_bytes()
}

/// Runs `clauth statusline -- <command>` on this input.
pub(super) fn run(person: &Person, command: &[&str], input: &[u8]) -> Output {
    let mut args = vec!["statusline"];
    if !command.is_empty() {
        args.push("--");
        args.extend(command);
    }
    let mut child = person
        .clauth(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    std::thread::scope(|scope| {
        // It reads and writes at once. One that ends without reading all of it breaks the pipe.
        scope.spawn(move || drop(stdin.write_all(input)));
        child.wait_with_output().unwrap()
    })
}

/// Protects the status line that a person has: whatever clauth is given, and whatever is wrong with
/// it, the line and the exit code are those of the person's own command, as in 0.20.
#[test]
fn the_line_is_the_one_of_the_persons_own_command() {
    let person = Person::new("line");
    let own = env!("CARGO_BIN_EXE_clauth");
    let good = input(&person, "s1");
    let mut huge = vec![b' '; 2 << 20];
    huge.extend(&good);
    let outside = input(&person, "../../escaped");
    let check = |state: &str| {
        for (name, input) in [
            ("good", &good[..]),
            ("broken", b"{nope"),
            ("empty", b""),
            ("2 MiB", &huge),
            ("a path for an id", &outside),
        ] {
            let line = run(&person, &[own, "__seam", "echo", "3"], input);
            assert_eq!(line.status.code(), Some(3), "{state}, {name}");
            assert!(line.stdout == input, "{state}, {name}: another output");
            assert_eq!(line.stderr, b"", "{state}, {name}");
        }
        let missing = run(&person, &["/no/such/program"], &good);
        assert_eq!(missing.status.code(), Some(1), "{state}");
        let said = String::from_utf8(missing.stderr).unwrap();
        let first = said.lines().next();
        let want = "Error: could not run the status line command \"/no/such/program\"";
        assert_eq!(first, Some(want), "{state}");
        let clock = Clock::real();
        let begun = clock.boot();
        let nothing = run(&person, &[], &good);
        // It waits for clauth less than a second. The rest is for a computer that is busy.
        let took = clock.boot().saturating_sub(begun);
        assert!(took < Duration::from_secs(20), "{state}: {took:?}");
        assert_eq!(
            (nothing.status.code(), nothing.stdout),
            (Some(0), Vec::new())
        );
    };
    check("no engine");
    let left = fs::read_dir(person.home().readings()).unwrap();
    let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["s1.json"], "one reading, and no path of its own");

    // An engine that accepts and never answers.
    #[cfg(unix)]
    {
        let _lock = EngineLock::try_take(&person.home().lock())
            .unwrap()
            .unwrap();
        let socket = person.home().socket().unwrap();
        let _hangs = std::os::unix::net::UnixListener::bind(socket).unwrap();
        check("an engine that hangs");
    }
    #[cfg(windows)]
    {
        let _lock = EngineLock::try_take(&person.home().lock())
            .unwrap()
            .unwrap();
        check("a lock that nobody answers for");
    }
}
