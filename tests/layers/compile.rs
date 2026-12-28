//! Proves the layer table with the compiler: each layer is checked in a small crate that declares
//! it and everything in its reach, and nothing else, so no spelling of a path outside the reach
//! compiles.

use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

use crate::{
    judge::row_of,
    table::{LAYERS, ROOT},
};

/// The two checks share one build folder, and a build folder takes one cargo at a time.
static BUILD: Mutex<()> = Mutex::new(());

/// A layer and the modules it may use, those they may use, and so on.
fn reach(layer: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![layer.to_owned()];
    while let Some(name) = stack.pop() {
        if !seen.insert(name.clone()) {
            continue;
        }
        let cells = LAYERS
            .iter()
            .find(|(here, _)| *here == name)
            .map_or(&[][..], |(_, cells)| *cells);
        for cell in cells {
            let whole = cell.split("::").next().unwrap_or(cell);
            stack.push(whole.to_owned());
        }
    }
    seen
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn workspace() -> &'static Path {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
}

fn cargo() -> std::ffi::OsString {
    option_env!("CARGO")
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("CARGO"))
        .unwrap_or_else(|| "cargo".into())
}

/// Writes the small crate into `dir`, with one `#[path]` module for each layer and its folder.
fn write_case(
    dir: &Path,
    layers: &[(String, PathBuf)],
    manifest: &str,
    lock: &str,
    toolchain: &str,
) -> std::io::Result<()> {
    fs::create_dir_all(dir.join("src"))?;
    fs::write(dir.join("Cargo.toml"), manifest)?;
    fs::write(dir.join("Cargo.lock"), lock)?;
    fs::write(dir.join("rust-toolchain.toml"), toolchain)?;
    let mut lib = String::new();
    for (name, folder) in layers {
        let path = folder.join("mod.rs");
        let path = path.to_string_lossy().replace('\\', "\\\\");
        writeln!(lib, "#[path = \"{path}\"]\npub mod {name};").unwrap();
    }
    fs::write(dir.join("src/lib.rs"), lib)
}

/// The message a failed check gives: the layer or layers its errors name, each with its row in
/// the words of the import test, before the compiler's own text.
fn failure(stderr: &str, layers: &[(String, PathBuf)]) -> String {
    let mut named: Vec<&str> = layers
        .iter()
        .filter(|(_, folder)| {
            let dir = folder.to_string_lossy();
            stderr.contains(dir.as_ref())
        })
        .map(|(name, _)| name.as_str())
        .collect();
    if named.is_empty() {
        named = layers.iter().map(|(name, _)| name.as_str()).collect();
    }
    let rows: Vec<String> = named.iter().map(|layer| row_of(layer)).collect();
    format!("{}\n{stderr}", rows.join("\n"))
}

/// Checks one small crate; `Err` carries the rows and the compiler's text.
fn check(dir: &Path, layers: &[(String, PathBuf)], build: &Path) -> Result<(), String> {
    let build_dir = format!("build.build-dir={:?}", build.to_string_lossy());
    let output = Command::new(cargo())
        .args([
            "check",
            "--offline",
            "--locked",
            "--lib",
            "--quiet",
            "--config",
            &build_dir,
            "--config",
            "build.rustc-wrapper=\"\"",
        ])
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", build)
        .output()
        .unwrap_or_else(|error| panic!("cargo check could not start: {error}"));
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(failure(&stderr, layers))
    }
}

fn manifest_and_lock() -> (String, String, String) {
    let dir = root();
    let manifest = fs::read_to_string(dir.join("Cargo.toml")).unwrap();
    // Its own workspace, so that the checkout's manifest is not taken for its root.
    let manifest = format!("{manifest}\n[workspace]\n");
    let lock = fs::read_to_string(dir.join("Cargo.lock")).unwrap();
    let toolchain = fs::read_to_string(dir.join("rust-toolchain.toml")).unwrap();
    (manifest, lock, toolchain)
}

/// Copies a layer's folder, so that a line can be planted in it.
fn copy_layer(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.exists() {
        fs::remove_dir_all(to)?;
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            copy_layer(&path, &to.join(entry.file_name()))?;
        } else {
            fs::copy(&path, to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Protects every layer from every path outside its row: no spelling of one compiles.
///
/// Each layer compiles its own small crate, which takes minutes; `ci.yml` runs it on Linux.
#[test]
#[ignore = "compiles one small crate per layer; run it with --ignored or in CI"]
fn the_compiler_proves_each_layer_reach() {
    let _guard = BUILD.lock().unwrap();
    let (manifest, lock, toolchain) = manifest_and_lock();
    let build = workspace().join("layers-compile/build");
    let src = root().join("src");
    let mut failed = Vec::new();
    for (layer, _) in LAYERS {
        if *layer == ROOT {
            continue;
        }
        let reach = reach(layer);
        let layers: Vec<(String, PathBuf)> = reach
            .iter()
            .map(|name| (name.clone(), src.join(name)))
            .collect();
        let dir = workspace().join(format!("layers-compile/case-{layer}"));
        write_case(&dir, &layers, &manifest, &lock, &toolchain).unwrap();
        if let Err(message) = check(&dir, &layers, &build) {
            failed.push(format!("{layer}: {message}"));
        }
    }
    assert!(
        failed.is_empty(),
        "a layer used what its reach does not hold:\n{}",
        failed.join("\n")
    );
}

/// Protects the proof itself: a line that reaches below `core` does not compile in its crate,
/// and the error names `core` and its row before the compiler's text.
#[test]
#[ignore = "shares the compiler proof's crate; run it with --ignored or in CI"]
fn the_compiler_refuses_a_planted_line() {
    let _guard = BUILD.lock().unwrap();
    let (manifest, lock, toolchain) = manifest_and_lock();
    let build = workspace().join("layers-compile/build");
    let src = root().join("src");
    let copies = workspace().join("layers-compile/control");
    fs::create_dir_all(&copies).unwrap();
    let core = copies.join("core");
    copy_layer(&src.join("core"), &core).unwrap();
    let chain = core.join("chain.rs");
    let original = fs::read_to_string(&chain).unwrap();
    fs::write(
        &chain,
        format!(
            "{original}\npub fn planted() {{ self::super::super::platform::emit_err(format_args!(\"x\")); }}\n"
        ),
    )
    .unwrap();
    let layers = vec![
        ("core".to_owned(), core),
        ("types".to_owned(), src.join("types")),
    ];
    let dir = workspace().join("layers-compile/control-crate");
    write_case(&dir, &layers, &manifest, &lock, &toolchain).unwrap();
    let Err(message) = check(&dir, &layers, &build) else {
        panic!("a line outside the reach compiled; the compiler proof is broken");
    };
    assert!(
        message.starts_with("`core` may use: types."),
        "the error names the layer and its row first: {message}"
    );
    assert!(
        message.contains("platform"),
        "the compiler's own text follows: {message}"
    );
}
