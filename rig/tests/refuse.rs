//! The maker of the made-up home refuses the real home, `.clauth`, `.claude`
//! and `.codex` in it, their insides and links, a folder that is not empty,
//! and a missing or empty `HOME`.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(home: &Path, target: &Path, manifest: Option<&Path>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rig"));
    cmd.env_clear().env("HOME", home);
    cmd.env("PATH", "/usr/bin:/bin");
    cmd.args(["home", "--target"]).arg(target);
    cmd.args(["--chats", "2", "--projects", "2"]);
    cmd.args(["--profiles", "3", "--bytes", "10000"]);
    if let Some(path) = manifest {
        cmd.arg("--manifest").arg(path);
    }
    cmd.output().unwrap()
}

#[test]
fn refuses_the_real_home_and_its_login_folders() {
    let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/refuse/home");
    let _ = fs::remove_dir_all(&home);
    let tmp = home.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    let refused = |target: &Path, manifest: Option<&Path>| {
        let out = run(&home, target, manifest);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains("refused"), "{out:?}");
    };
    refused(&home, None);
    for inside in [".clauth", ".claude", ".codex", ".clauth/profiles/one"] {
        refused(&home.join(inside), None);
        assert!(!home.join(inside.split('/').next().unwrap()).exists());
    }
    let claude = home.join(".claude");
    refused(&tmp.join("never"), Some(&claude.join("manifest.json")));
    assert!(!claude.exists() && !tmp.join("never").exists());
    let full = tmp.join("full");
    fs::create_dir_all(&full).unwrap();
    fs::write(full.join("keep"), "kept\n").unwrap();
    refused(&full, None);
    assert_eq!(fs::read_to_string(full.join("keep")).unwrap(), "kept\n");
    let good = tmp.join("made");
    assert!(run(&home, &good, None).status.success());
    assert!(good.join(".clauth/profiles").is_dir() && tmp.join("made.manifest.json").is_file());
    refused(&good, None);
    #[cfg(unix)]
    {
        let link = |target: &Path, at: &Path| std::os::unix::fs::symlink(target, at).unwrap();
        link(&home, &tmp.join("home-link"));
        refused(&tmp.join("home-link"), None);
        link(&home.join(".clauth"), &tmp.join("clauth-link"));
        refused(&tmp.join("clauth-link"), None);
        link(&claude.join("projects"), &tmp.join("inside-link"));
        refused(&tmp.join("fine"), Some(&tmp.join("inside-link/m.json")));
        assert!(!claude.exists() && !tmp.join("fine").exists());
        fs::create_dir_all(tmp.join("dotfiles")).unwrap();
        link(&tmp.join("dotfiles"), &claude);
        refused(&claude.join("made"), None);
        assert_eq!(fs::read_dir(tmp.join("dotfiles")).unwrap().count(), 0);
    }
    for (name, value) in [("unset", None), ("empty", Some(""))] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rig"));
        cmd.env_clear().env("PATH", "/usr/bin:/bin");
        if let Some(value) = value {
            cmd.env("HOME", value);
        }
        let target = tmp.join(format!("no-home-{name}"));
        cmd.args(["home", "--target"]).arg(&target);
        cmd.args(["--chats", "2", "--projects", "2"]);
        cmd.args(["--profiles", "3", "--bytes", "10000"]);
        let out = cmd.output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(err.contains("HOME"), "{err}");
        assert!(!target.exists(), "HOME {name} wrote {target:?}");
    }
}
