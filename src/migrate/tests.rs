//! The four observer tests: config keys stay out of output and errors, and a
//! link to a login is not opened; `--out` inside the home is refused; cache
//! choice, plan and window rules as a table; a bad roster leaves the old file.
#![expect(
    clippy::disallowed_methods,
    reason = "the tests build made-up homes and read the observer's output with std::fs"
)]
use super::command::{Failure, run};
use super::home::{OldWindow, read_home};
use serde_json::Value;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
/// The table's reading time: 2027-01-15T08:00:00Z.
const AT_MS: u64 = 1_800_000_000_000;
fn scratch(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("clauth-observe-{test}-{}", std::process::id()));
    let _unused = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}
fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}
fn args(home: &Path, out: &Path) -> Vec<OsString> {
    vec![
        OsString::from("--home"),
        home.as_os_str().to_os_string(),
        OsString::from("--out"),
        out.as_os_str().to_os_string(),
    ]
}
/// One window row as `label used resets read`; `HH:MM` on the reading day, `-`
/// for null; rows joined by `; `.
fn windows_text(windows: &[OldWindow]) -> String {
    let short = |value: &Option<String>| match value {
        Some(text) => text[11..16].to_string(),
        None => "-".to_string(),
    };
    let row = |w: &OldWindow| {
        let (label, used) = (&w.label, w.used);
        format!(
            "{label} {used:?} {} {}",
            short(&w.resets_at),
            short(&w.read_at)
        )
    };
    windows.iter().map(row).collect::<Vec<_>>().join("; ")
}
/// A key where 0.20's `config.toml` takes one, in a whole file and on the line
/// of a broken file: neither reaches `old-home.json`, the broken file is named
/// by position, and the run succeeds.
#[test]
fn a_key_in_a_whole_and_a_broken_config_shows_in_no_output_and_no_error() {
    let dir = scratch("keys");
    let home = dir.join("home");
    let whole_key = "sk-fake-WHOLE-KEY-8f3a";
    let broken_key = "sk-fake-BROKEN-KEY-1c7d";
    write(
        &home.join("profiles.toml"),
        "active_profile = \"whole\"\nprofiles = [\"whole\", \"broken\"]\n",
    );
    write(
        &home.join("profiles/whole/config.toml"),
        &format!(
            "id = \"whole-id\"\ndisabled = false\n{whole_key}_top = \"{whole_key}-top\"\n\
             [env]\nANTHROPIC_AUTH_TOKEN = \"{whole_key}-env\"\nANTHROPIC_API_KEY = \"{whole_key}-key\"\n\
             [models]\ndefault = \"claude-sonnet-4-5\"\n{whole_key}_models = \"{whole_key}-m\"\n\
             [console]\ntoken = \"{whole_key}-console\"\n{whole_key}_console = \"{whole_key}-c\"\n\
             [model_picker]\noptions = [\"a\"]\n{whole_key}_picker = \"{whole_key}-p\"\n\
             [proxy]\nservice = \"shunt\"\naccount = \"acct\"\n{whole_key}_proxy = \"{whole_key}-x\"\n"
        ),
    );
    write(
        &home.join("profiles/broken/config.toml"),
        &format!(
            "top = \"{broken_key}\"\nbase_url = \"{broken_key}-unterminated\ndisabled = false\n"
        ),
    );
    let usage = "{\"plan\":{\"tier\":{\"Max\":5}},\"five_hour\":{\"utilization\":41.5,\
                 \"resets_at\":\"2027-01-15T09:00:00Z\"},\"fetched_at\":1799999940000}";
    write(&home.join("profiles/whole/usage_cache.json"), usage);
    write(&home.join("profiles/broken/usage_cache.json"), usage);
    let out = dir.join("out");
    assert_eq!(run(&args(&home, &out)), Ok(()));
    let text = fs::read_to_string(out.join("old-home.json")).unwrap();
    for key in [whole_key, broken_key] {
        assert!(!text.contains(key), "a config key reached old-home.json");
    }
    let reading: Value = serde_json::from_str(&text).unwrap();
    let broken = reading["unreadable"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["file"] == "profiles/broken/config.toml")
        .unwrap();
    let why = broken["why"].as_str().unwrap();
    assert!(
        why.contains("line 2") && why.contains("column ") && !why.contains(broken_key),
        "why: {why}"
    );
    let profiles = reading["profiles"].as_array().unwrap();
    let whole = profiles.iter().find(|p| p["name"] == "whole").unwrap();
    assert_eq!(whole["id"], "whole-id");
    assert_eq!(whole["disabled"], false);
    assert_eq!(whole["plan"], "Max");
    assert_eq!(whole["windows"][0]["label"], "5h");
    let broken = profiles.iter().find(|p| p["name"] == "broken").unwrap();
    assert_eq!(broken["id"], Value::Null);
    assert_eq!(broken["disabled"], Value::Null);
    assert_eq!(broken["plan"], "Max");
    #[cfg(unix)]
    {
        let links = dir.join("links");
        let login = "fake-login-marker-9e2a";
        let cache = r#"{"claudeAiOauth":{"loggedIn":"LOGIN"},"plan":{"tier":{"Max":5},"plan_display_name":"Max"},"five_hour":{"utilization":88.0,"resets_at":"2027-01-15T09:00:00Z"}}"#
            .replace("LOGIN", login);
        write(
            &links.join("profiles.toml"),
            "profiles = [\"whole\", \"linked\", \"away\", \"moved\"]\n",
        );
        write(
            &links.join("profiles/whole/config.toml"),
            "id = \"whole-id\"\n",
        );
        write(&links.join("profiles/whole/usage_cache.json"), &cache);
        write(&links.join("profiles/whole/credentials.json"), &cache);
        write(
            &links.join("profiles/linked/config.toml"),
            "id = \"linked-id\"\n",
        );
        std::os::unix::fs::symlink(
            "../whole/credentials.json",
            links.join("profiles/linked/usage_cache.json"),
        )
        .unwrap();
        let outside = dir.join("away-profile");
        write(&outside.join("config.toml"), "id = \"away-id\"\n");
        write(&outside.join("usage_cache.json"), &cache);
        std::os::unix::fs::symlink(&outside, links.join("profiles/away")).unwrap();
        std::os::unix::fs::symlink("whole", links.join("profiles/moved")).unwrap();
        let out = dir.join("links-out");
        assert_eq!(run(&args(&links, &out)), Ok(()));
        let text = fs::read_to_string(out.join("old-home.json")).unwrap();
        assert!(!text.contains(login), "a login key reached old-home.json");
        let reading: Value = serde_json::from_str(&text).unwrap();
        let profiles = reading["profiles"].as_array().unwrap();
        let profile = |name: &str| profiles.iter().find(|p| p["name"] == name).unwrap().clone();
        let why = |file: &str| -> String {
            reading["unreadable"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["file"] == file)
                .unwrap_or_else(|| panic!("no unreadable entry for {file}"))["why"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let linked = profile("linked");
        assert_eq!(linked["id"], "linked-id");
        assert_eq!(linked["plan"], Value::Null);
        assert_eq!(linked["windows"].as_array().unwrap().len(), 0);
        let linked_why = why("profiles/linked/usage_cache.json");
        assert!(
            !linked_why.contains(login) && !linked_why.contains('/'),
            "{linked_why}"
        );
        let away = profile("away");
        assert_eq!(away["id"], Value::Null);
        assert_eq!(away["plan"], Value::Null);
        assert_eq!(away["windows"].as_array().unwrap().len(), 0);
        for file in [
            "profiles/away/config.toml",
            "profiles/away/usage_cache.json",
        ] {
            let away_why = why(file);
            assert!(
                !away_why.contains(login) && !away_why.contains('/'),
                "{away_why}"
            );
        }
        let moved = profile("moved");
        assert_eq!(moved["id"], "whole-id");
        assert_eq!(moved["plan"], "Max");
        assert_eq!(moved["windows"][0]["label"], "5h");
        assert_eq!(moved["windows"][0]["used"], 88.0);
    }
}
/// `--out` equal to the home, inside it, or through a link or a missing part
/// into it is refused with nothing made; a folder outside it is written; a
/// `--home` behind a missing part reads the folder it resolves to, and one
/// that is no folder ends the run with exit 1 naming it.
#[test]
fn out_in_the_home_is_refused_through_a_link_too() {
    let dir = scratch("outside");
    let home = dir.join("home");
    write(&home.join("profiles.toml"), "profiles = []\n");
    let refused = |out: &Path| matches!(run(&args(&home, out)), Err(Failure { code: 2, .. }));
    assert!(refused(&home) && refused(&home.join(".")));
    let inside = home.join("out");
    assert!(
        refused(&inside) && !inside.exists(),
        "the refused out folder was made"
    );
    assert!(
        refused(&dir.join("nope/../home")) && refused(&dir.join("nope/../home/out")),
        "the refusal passed a missing part before .."
    );
    assert!(
        !dir.join("nope").exists(),
        "the refused out folder was made"
    );
    #[cfg(unix)]
    {
        let link = dir.join("link");
        std::os::unix::fs::symlink(&home, &link).unwrap();
        assert!(refused(&link) && refused(&link.join("sub")) && !home.join("sub").exists());
        let dangle = dir.join("dangle");
        std::os::unix::fs::symlink(home.join("newsub"), &dangle).unwrap();
        assert!(
            refused(&dangle),
            "the refusal passed a dangling link into the home"
        );
        assert!(!home.join("newsub").exists());
    }
    assert_eq!(
        fs::read_dir(&home).unwrap().count(),
        1,
        "the home gained a file"
    );
    let broken = dir.join("broken");
    write(&broken.join("profiles.toml"), "profiles = \"a\"\n");
    let error = run(&args(&dir.join("nope/../broken"), &dir.join("out-b")))
        .expect_err("a roster behind a missing part and .. is read");
    assert_eq!(error.code, 1, "{error:?}");
    assert!(error.message.contains("profiles.toml"), "{}", error.message);
    let absent = dir.join("nosuch");
    let error = run(&args(&absent, &dir.join("out-c"))).expect_err("a home that is no folder");
    assert_eq!(error.code, 1, "{error:?}");
    assert!(error.message.contains("nosuch"), "{}", error.message);
    assert!(!dir.join("out-c").exists());
    let out = dir.join("out");
    assert_eq!(run(&args(&home, &out)), Ok(()));
    let written: Vec<_> = fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(written, vec![OsString::from("old-home.json")]);
}
/// One table row: name, `config.toml`, cache file the cache text is written to
/// (empty text leaves it absent), cache JSON, expected windows, expected plan.
type Case = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Option<&'static str>,
);
#[rustfmt::skip]
const CASES: [Case; 13] = [
    ("login", "", "usage_cache.json", r#"{"plan":{"tier":{"Max":5},"plan_display_name":"Max"},"five_hour":{"utilization":41.5,"resets_at":"2027-01-15T09:00:00Z"},"monthly":{"utilization":12.0,"resets_at":"2027-01-15T09:00:00Z"},"weekly_scoped":[{"label":"7d fable","utilization":61.0,"resets_at":"2027-01-15T09:00:00Z"}],"fetched_at":1799999940000,"five_hour_read_at":1799999940000}"#, "5h 41.5 09:00 07:59; 30d 12.0 09:00 07:59; 7d fable 61.0 09:00 07:59", Some("Max")),
    ("provider-key", "base_url = \"https://api.deepseek.com\"\napi_key = \"sk-fake-test\"\n", "third_party_cache.json", r#"{"is_available":true,"rows":[],"bars":[{"label":"5h","pct":120.0,"resets_at":"2027-01-15T09:00:00Z"},{"label":"5h","pct":10.0,"resets_at":"2027-01-15T09:00:00Z"}]}"#, "5h 100.0 09:00 -", None),
    ("proxy", "base_url = \"http://127.0.0.1:18401\"\n[proxy]\nservice = \"shunt\"\naccount = \"acct-1\"\n", "third_party_cache.json", r#"{"is_available":true,"rows":[],"bars":[{"label":"5h","pct":20.0,"resets_at":"2027-01-15T09:00:00Z"}]}"#, "5h 20.0 09:00 -", None),
    ("best-effort", "base_url = \"http://127.0.0.1:18401\"\napi_key = \"sk-fake-test\"\n", "third_party_cache.json", r#"{"is_available":true,"rows":[],"bars":[{"label":"5h","pct":50.0,"resets_at":"2027-01-15T09:00:00Z"}],"best_effort":true}"#, "", None),
    ("lapsed", "", "usage_cache.json", r#"{"five_hour":{"utilization":5.0,"resets_at":"2027-01-15T07:00:00Z"},"seven_day":{"utilization":6.0,"resets_at":"2027-01-15T09:00:00Z"}}"#, "7d 6.0 09:00 -", None),
    ("no-reset", "", "usage_cache.json", r#"{"monthly":{"utilization":7.0},"five_hour":{"utilization":5.0,"resets_at":"2027-01-15T07:00:00Z"}}"#, "30d 7.0 - -", None),
    ("marked-30d", "base_url = \"http://127.0.0.1:18401\"\napi_key = \"sk-fake-test\"\n", "third_party_cache.json", r#"{"is_available":true,"rows":[],"bars":[{"label":"30d","pct":44.0,"resets_at":"2027-01-15T09:00:00Z"},{"label":"30d","pct":55.0,"resets_at":"2027-01-15T09:00:00Z","inference_quota":true}]}"#, "30d 55.0 09:00 -", None),
    ("keyless", "base_url = \"https://example.invalid/v1\"\n", "usage_cache.json", r#"{"plan":{"tier":{"Max":5},"plan_display_name":"Max"},"five_hour":{"utilization":9.0,"resets_at":"2027-01-15T09:00:00Z"}}"#, "5h 9.0 09:00 -", None),
    ("missing", "", "usage_cache.json", "", "", None),
    ("no-zone", "", "usage_cache.json", r#"{"five_hour":{"utilization":5.0,"resets_at":"2027-01-15T07:00:00"}}"#, "", None),
    ("lowercase", "", "usage_cache.json", r#"{"five_hour":{"utilization":5.0,"resets_at":"2027-01-15T07:00:00z"}}"#, "5h 5.0 07:00 -", None),
    ("space", "", "usage_cache.json", r#"{"five_hour":{"utilization":5.0,"resets_at":"2027-01-15 07:00:00Z"}}"#, "5h 5.0 07:00 -", None),
    ("bad-date", "", "usage_cache.json", r#"{"five_hour":{"utilization":5.0,"resets_at":"2026-02-30T09:00:00Z"}}"#, "", None),
];
/// Which cache is taken, which windows count and which plan counts: 0.20's
/// `usage_cache_is_third_party`, `maintained_plan`, `usage_windows`,
/// `window_row_is_live` and `windows_info`.
#[test]
fn which_cache_is_taken_and_which_windows_count() {
    let dir = scratch("table");
    let home = dir.join("home");
    let names: Vec<String> = CASES
        .iter()
        .map(|(name, ..)| format!("\"{name}\""))
        .collect();
    write(
        &home.join("profiles.toml"),
        &format!("profiles = [{}]\n", names.join(", ")),
    );
    for (name, config, file, cache, _, _) in CASES {
        let folder = home.join("profiles").join(name);
        write(&folder.join("config.toml"), config);
        if !cache.is_empty() {
            write(&folder.join(file), cache);
        }
    }
    let reading = read_home(&home, AT_MS).unwrap();
    assert!(
        reading.unreadable.is_empty(),
        "unreadable: {:?}",
        reading.unreadable
    );
    for (name, _, _, _, expected, expected_plan) in CASES {
        let got = reading.profiles.iter().find(|p| p.name == name).unwrap();
        assert_eq!(windows_text(&got.windows), expected, "windows of {name}");
        assert_eq!(got.plan.as_deref(), expected_plan, "plan of {name}");
    }
}
/// A roster that cannot be read ends the run with its file and position, makes
/// no output folder, and leaves an existing `old-home.json` as it was.
#[test]
fn a_roster_that_cannot_be_read_leaves_the_old_file() {
    let cases = [
        ("profiles = [\"a\"\n", "", "profiles.toml", true),
        ("profiles = \"a\"\n", "", "profiles.toml", true),
        ("active_profile = \"a\"\n", "", "profiles.toml", false),
        (
            "profiles = [\"a\"]\n",
            "[ids]\nx = 5\n",
            "codex-profiles.toml",
            true,
        ),
    ];
    for (index, (profiles_toml, codex_toml, named, positioned)) in cases.into_iter().enumerate() {
        let dir = scratch(&format!("roster-{index}"));
        let home = dir.join("home");
        write(&home.join("profiles.toml"), profiles_toml);
        if !codex_toml.is_empty() {
            write(&home.join("codex-profiles.toml"), codex_toml);
        }
        let out = dir.join("out");
        let kept = out.join("old-home.json");
        let before = "{\"kept\": true}\n";
        write(&kept, before);
        let stamp = fs::metadata(&kept).unwrap().modified().unwrap();
        let error = run(&args(&home, &out)).expect_err(named);
        assert_eq!(error.code, 1, "{named}: {error:?}");
        assert!(error.message.contains(named), "{named}: {}", error.message);
        if positioned {
            assert!(
                error.message.contains("line "),
                "{named}: {}",
                error.message
            );
            assert!(
                error.message.contains("column "),
                "{named}: {}",
                error.message
            );
        }
        assert_eq!(fs::read_to_string(&kept).unwrap(), before, "{named}");
        assert_eq!(
            fs::metadata(&kept).unwrap().modified().unwrap(),
            stamp,
            "{named}"
        );
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1, "{named}");
        let fresh = dir.join("fresh-out");
        assert!(matches!(
            run(&args(&home, &fresh)),
            Err(Failure { code: 1, .. })
        ));
        assert!(!fresh.exists(), "{named}: the output folder was made");
    }
}
