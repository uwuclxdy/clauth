//! Reads every import of the crate and holds it against the layer table (`table.rs`).
//!
//! It sees `use` trees with groups, renames and globs, `self` and `super`, paths in expressions,
//! types and patterns, in the options of serde and schemars, and in the tokens of a macro. What
//! it cannot follow it refuses. It does not see through a method: those stand in `clippy.toml`.
#![allow(
    clippy::disallowed_methods,
    clippy::allow_attributes,
    reason = "the import test reads the source files"
)]

mod compile;
mod judge;
mod read;
mod table;

use std::{
    fs,
    path::{Path, PathBuf},
};

use judge::{Breach, breaches};
use table::LAYERS;

/// The files below `src/`, each with its path from there.
fn source() -> Vec<(String, String)> {
    fn collect(root: &Path, folder: PathBuf, files: &mut Vec<(String, String)>) {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                collect(root, path, files);
            } else if path.extension().is_some_and(|end| end == "rs") {
                let name: Vec<_> = path
                    .strip_prefix(root)
                    .unwrap()
                    .iter()
                    .map(|part| part.to_str().unwrap())
                    .collect();
                files.push((name.join("/"), fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect(&root, root.clone(), &mut files);
    files
}

fn show(found: &[Breach]) -> String {
    found.iter().map(|breach| format!("\n{breach}")).collect()
}

/// Protects everybody who builds a layer from one that reaches around another.
#[test]
fn every_import_is_open_to_its_layer() {
    let found = breaches(&source());
    assert!(found.is_empty(), "{}", show(&found));
}

/// The crate with `text` added at the end of a file.
fn with(files: &[(String, String)], file: &str, text: &str) -> Vec<(String, String)> {
    let mut files = files.to_vec();
    match files.iter_mut().find(|(name, _)| name == file) {
        Some((_, all)) => all.extend(["\n", text, "\n"]),
        None => files.push((file.to_owned(), format!("{text}\n"))),
    }
    files
}

/// A small crate in which every module of the table offers a `Thing` and a `thing()`.
fn small_crate() -> Vec<(String, String)> {
    let names: Vec<_> = LAYERS.iter().map(|(layer, _)| *layer).collect();
    let root = names
        .iter()
        .map(|layer| format!("pub mod {layer};\n"))
        .collect();
    let mut files = vec![("lib.rs".to_owned(), root)];
    let parts = ["login/door", "login/take_back"].map(|part| format!("{part}.rs"));
    let folders = names.iter().map(|layer| format!("{layer}/mod.rs"));
    for file in folders.chain(parts) {
        files.push((file, "pub struct Thing;\npub fn thing() {}\n".to_owned()));
    }
    with(&files, "login/mod.rs", "pub mod door;\npub mod take_back;")
}

/// Each way to write a use of `target`, a path such as `store` or `login::door`, in a file of a
/// layer's folder.
fn forms(target: &str) -> [String; 12] {
    [
        format!("use crate::{target}::Thing as Used;"),
        format!("use super::super::{target}::Thing as Used;"),
        format!("use crate::{{{target}::{{Thing as Used}}}};"),
        format!("fn planted() {{ assert!(matches!(crate::{target}::Thing, _)); }}"),
        format!("pub use super::super::{target} as lent;\nfn planted(_: lent::Thing) {{}}"),
        format!("use crate::{target}::*;"),
        format!("fn planted() {{ use super::super::{target} as far; far::thing(); }}"),
        format!("type Planted = Vec<super::super::{target}::Thing>;"),
        format!("mod deep {{ use super::super::super::{target}::Thing; }}"),
        format!("vec![1, 2; Planted {{ thing?: Option<crate::{target}::Thing>, }}];"),
        format!("#[serde(default = \"crate::{target}::thing\")]\nstruct Planted;"),
        format!("macro_rules! planted {{ () => {{ $crate::{target}::thing() }}; }}"),
    ]
}

#[test]
fn a_planted_import_is_judged_by_the_row_of_its_layer() {
    let files = small_crate();
    assert_eq!(breaches(&files), []);
    for (layer, cells) in LAYERS {
        let targets = LAYERS.iter().map(|(name, _)| *name);
        let targets = targets.chain(["login::door", "login::take_back"]);
        for target in targets.filter(|target| target.split("::").next() != Some(layer)) {
            let whole = target.split("::").next().unwrap();
            let open = cells.contains(&target) || cells.contains(&whole);
            // One file for each form, two lines down.
            let forms = forms(target);
            let mut files = files.clone();
            for (i, form) in forms.iter().enumerate() {
                files.push((
                    format!("{layer}/planted_{i:02}.rs"),
                    format!("//! x\n\n{form}\n"),
                ));
            }
            let found = breaches(&files);
            if open {
                assert!(found.is_empty(), "{layer} may use {target}{}", show(&found));
                continue;
            }
            for (i, form) in forms.iter().enumerate() {
                let file = format!("{layer}/planted_{i:02}.rs");
                let mut here = found.iter().filter(|breach| breach.file == file).peekable();
                assert!(here.peek().is_some(), "{layer} may not: {form}");
                let row = format!("`{layer}` may use");
                assert!(
                    here.all(|breach| {
                        breach.layer == *layer && breach.line >= 3 && breach.row.starts_with(&row)
                    }),
                    "{form}{}",
                    show(&found)
                );
            }
        }
    }
}

/// A layer lends what it may use itself; whoever may not use the third layer cannot reach it so.
#[test]
fn nobody_reaches_a_third_layer_through_another() {
    let small = small_crate();
    for lends in [
        "pub use crate::store::Thing as Lent;",
        "pub use crate::store::{Thing as Lent};",
        "pub type Lent = crate::store::Thing;",
        "pub type Lent = Option<crate::store::Thing>;",
        "pub type Lent = Vec<crate::store::Thing>;",
        "pub type Lent = (crate::store::Thing,);",
        "pub type Lent = &'static crate::store::Thing;",
        "pub type Lent = [crate::store::Thing; 1];",
        "pub type Lent = fn(crate::store::Thing);",
        "mod inner { pub use crate::store::Thing as Lent; }\npub use inner::*;",
    ] {
        let files = with(&small, "engine/mod.rs", lends);
        assert_eq!(breaches(&files), [], "{lends}");
        for uses in [
            "use crate::engine::Lent;",
            "use crate::engine::*;\nfn planted(_: Lent) {}",
            "fn planted() { assert!(crate::engine::Lent); }",
        ] {
            let found = breaches(&with(&files, "api/mod.rs", uses));
            assert!(!found.is_empty(), "{lends} {uses}");
            assert_eq!(found[0].row, "`api` may use: engine, platform, types.");
        }
    }
    // A macro needs no import below its definition.
    let files = with(
        &small,
        "store/mod.rs",
        "macro_rules! open_store { () => {}; }",
    );
    let calls = |layer: &str| {
        breaches(&with(
            &files,
            &format!("{layer}/mod.rs"),
            "fn planted() { open_store!(); }",
        ))
        .len()
    };
    assert_eq!((calls("engine"), calls("store")), (0, 0));
    assert_eq!((calls("tui"), calls("core")), (1, 1));

    // What the open part of a layer lends is its own; what it takes from the rest of `login`
    // is not open with it.
    let files = with(
        &small,
        "login/door.rs",
        "pub struct Own;\npub use super::Thing as Whole;",
    );
    let uses = |layer: &str, path: &str| {
        breaches(&with(
            &files,
            &format!("{layer}/mod.rs"),
            &format!("use {path};"),
        ))
        .len()
    };
    assert_eq!(uses("cli", "crate::login::door::Own"), 0);
    assert_eq!(uses("cli", "crate::login::door::Whole"), 1);
    assert_eq!(uses("cli", "crate::login::Thing"), 1);
    assert_eq!(uses("cli", "crate::login"), 1);
    assert_eq!(uses("runner", "crate::login::door::Own"), 1);
}

/// Protects the core from the clock, files and the environment, and every layer but `platform`
/// from the system it runs on.
#[test]
fn a_planted_way_out_is_found() {
    let files = small_crate();
    let refused = [
        ("core/mod.rs", "fn p() { std::time::SystemTime::now(); }"),
        ("core/mod.rs", "use std::time::*;"),
        ("core/mod.rs", "use std::time;"),
        ("core/mod.rs", "use ::std::time::Instant;"),
        ("core/mod.rs", "use std as s;\nfn p() { s::fs::read(1); }"),
        ("core/mod.rs", "use std::{self as s};"),
        ("core/mod.rs", "extern crate std as s;"),
        ("core/mod.rs", "extern crate self as me;\nuse me::store;"),
        ("core/mod.rs", "extern crate self as me;"),
        ("lib.rs", "extern crate self as clauth;"),
        ("core/chain.rs", "use self::super::super::store::Thing;"),
        (
            "core/chain.rs",
            "fn planted() { self::super::super::platform::thing(); }",
        ),
        (
            "api/sub.rs",
            "use self::super::super::store::Thing as Used;\nfn p(_: Used) {}",
        ),
        (
            "core/mod.rs",
            "static X: std::sync::OnceLock<u8> = std::sync::OnceLock::new();",
        ),
        ("core/mod.rs", "pub use std::sync::OnceLock;"),
        (
            "core/mod.rs",
            "fn p() { jiff::tz::TimeZoneDatabase::from_env(); }",
        ),
        (
            "core/mod.rs",
            "fn p() { jiff::tz::TimeZoneDatabase::from_dir(\"/x\"); }",
        ),
        (
            "core/mod.rs",
            "fn p() { jiff::tz::TimeZoneDatabase::from_concatenated_path(\"/x\"); }",
        ),
        (
            "core/mod.rs",
            "fn p() { let _ = jiff::tz::TimeZone::try_system_with_tz_env(None); }",
        ),
        (
            "core/mod.rs",
            "fn p(t: jiff::Timestamp) { let _ = jiff::Timestamp::in_tz(t, \"x\"); }",
        ),
        (
            "core/mod.rs",
            "fn p() { let _ = jiff::ZonedDateTime::in_tz; }",
        ),
        (
            "core/mod.rs",
            "fn p(t: jiff::civil::DateTime) { let _ = jiff::civil::DateTime::in_tz(t, \"x\"); }",
        ),
        (
            "core/mod.rs",
            "fn p(t: jiff::civil::Date) { let _ = jiff::civil::Date::in_tz(t, \"x\"); }",
        ),
        (
            "core/mod.rs",
            "fn p() { let _ = jiff::fmt::temporal::DateTimeParser::parse_zoned_datetime; }",
        ),
        (
            "core/mod.rs",
            "fn p() { let _ = jiff::fmt::temporal::Pieces::to_time_zone; }",
        ),
        (
            "core/mod.rs",
            "fn p() { let _ = jiff::fmt::strtime::BrokenDownTime::to_zoned_datetime; }",
        ),
        (
            "core/mod.rs",
            "fn p() { let _ = jiff::tz::include!(\"/x\"); }",
        ),
        (
            "engine/mod.rs",
            "pub struct S {\n    #[cfg(test)]\n    pub a: u8,\n    #[cfg(unix)]\n    pub b: u8,\n}",
        ),
        (
            "engine/mod.rs",
            "pub enum E {\n    #[cfg(test)]\n    Fake,\n    #[cfg(windows)]\n    Pipe,\n}",
        ),
        (
            "store/mod.rs",
            "fn p(x: u8) -> u8 { match x { #[cfg(test)] 0 => 1, 1 => unsafe { q() }, _ => 0 } }",
        ),
        (
            "engine/mod.rs",
            "fn p() { q(#[cfg(test)] 1, cfg!(windows)); }",
        ),
        (
            "engine/mod.rs",
            "pub fn os() -> bool { r#cfg!(any(unix, windows)) }",
        ),
        (
            "engine/mod.rs",
            "macro_rules! enabled { ($which:ident) => { cfg!($which) }; }\npub fn os() -> bool { enabled!(unix) }",
        ),
        (
            "engine/mod.rs",
            "use std::env as e;\nconst X: &str = e!(\"HOME\");",
        ),
        ("core/mod.rs", "fn p() { jiff::Timestamp::now(); }"),
        (
            "core/mod.rs",
            "use jiff::Timestamp as T;\nfn p() { T::now(); }",
        ),
        ("core/mod.rs", "use jiff::*;"),
        (
            "core/mod.rs",
            "fn p(f: &std::path::Path) -> bool { f.exists() }",
        ),
        ("core/mod.rs", "fn p() { std::io::stdin(); }"),
        ("core/mod.rs", "fn p() { println!(\"x\"); }"),
        ("core/mod.rs", "fn p() { format!(\"{}\", dbg!(1)); }"),
        ("core/mod.rs", "fn p() { std::eprintln!(\"x\"); }"),
        ("core/mod.rs", "fn p() { alloc::sync::Weak::<u8>::new(); }"),
        ("core/mod.rs", "use std::sync::{Arc, Mutex};"),
        ("core/mod.rs", "fn p() { tokio::spawn(async {}); }"),
        ("core/mod.rs", "use serde::__private;"),
        ("core/mod.rs", "use super::store::Thing;"),
        ("core/mod.rs", "use super::super::store;"),
        ("core/mod.rs", "use super::*;"),
        (
            "core/mod.rs",
            "macro_rules! p { () => { super::super::store::open() }; }",
        ),
        (
            "core/mod.rs",
            "macro_rules! p { ($l:ident) => { $crate::$l::open() }; }",
        ),
        ("core/mod.rs", "json! { [crate::store::open()] }"),
        ("types/mod.rs", "const X: &str = env!(\"PATH\");"),
        ("types/mod.rs", "include!(\"x.rs\");"),
        ("store/mod.rs", "use std::include as i;\ni!(\"x.rs\");"),
        ("types/mod.rs", "#[path = \"x.rs\"]\nmod p;"),
        ("types/mod.rs", "#[cfg_attr(test, path = \"x.rs\")]\nmod p;"),
        ("store/mod.rs", "fn p() { unsafe { q() } }"),
        ("store/mod.rs", "fn p() { vec![unsafe { q() }]; }"),
        ("engine/mod.rs", "#[cfg(windows)]\nfn p() {}"),
        ("engine/mod.rs", "fn p() -> bool { cfg!(any(unix)) }"),
        (
            "engine/mod.rs",
            "#[cfg(all(test, not(target_os = \"linux\")))]\nfn p() {}",
        ),
        ("engine/mod.rs", "#[cfg_attr(unix, inline)]\nfn p() {}"),
        (
            "engine/mod.rs",
            "#[cfg(target_arch = \"x86_64\")]\nfn p() {}",
        ),
        (
            "engine/mod.rs",
            "#[cfg(target_pointer_width = \"64\")]\nfn p() {}",
        ),
        (
            "engine/mod.rs",
            "#[cfg(target_endian = \"little\")]\nfn p() {}",
        ),
        (
            "engine/mod.rs",
            "#[cfg(target_feature = \"avx2\")]\nfn p() {}",
        ),
        ("engine/mod.rs", "#[cfg(target_env = \"gnu\")]\nfn p() {}"),
        (
            "engine/mod.rs",
            "#[cfg(target_vendor = \"apple\")]\nfn p() {}",
        ),
        (
            "engine/mod.rs",
            "#[cfg(target_family = \"unix\")]\nfn p() {}",
        ),
        (
            "engine/mod.rs",
            "fn p() -> bool { cfg!(target_arch = \"aarch64\") }",
        ),
        (
            "engine/mod.rs",
            "#[cfg_attr(target_arch = \"x86_64\", inline)]\nfn p() {}",
        ),
        ("engine/mod.rs", "const X: &str = env!(\"HOME\");"),
        (
            "engine/mod.rs",
            "const X: Option<&str> = option_env!(\"HOME\");",
        ),
        ("engine/mod.rs", "use std::os::unix::fs::MetadataExt;"),
        (
            "engine/mod.rs",
            "fn p() -> bool { cfg!(target_env = \"msvc\") }",
        ),
        (
            "engine/mod.rs",
            "cfg_select! { windows => { fn p() {} } _ => {} }",
        ),
        ("engine/mod.rs", "use std::cfg as c;"),
        ("engine/mod.rs", "use std::env::consts::OS;"),
        (
            "engine/mod.rs",
            "use std::env as e;\nconst X: &str = e::consts::OS;",
        ),
        ("engine/mod.rs", "use std::env::*;"),
        (
            "engine/mod.rs",
            "#[cfg(test)]\nmod t {}\nfn p() { unsafe { q() } }",
        ),
        ("extra/mod.rs", "//! No row in the table."),
        ("tui/mod.rs", "use crate::"),
    ];
    for (file, planted) in refused {
        let found = breaches(&with(&files, file, planted));
        assert!(
            found.iter().all(|breach| breach.file == file),
            "{}",
            show(&found)
        );
        assert!(!found.is_empty(), "{file}: {planted}");
    }

    let open = [
        (
            "core/mod.rs",
            "use std::{collections::*, fmt, sync::Arc, time::Duration};",
        ),
        (
            "core/mod.rs",
            "use core::cmp::Ordering;\nfn p() -> Option<Ordering> { None }",
        ),
        (
            "core/mod.rs",
            "fn p() { let time = 1; assert_eq!(time, vec![1][0], \"std::time\"); }",
        ),
        (
            "api/sub.rs",
            "use self::super::Thing as Own;\nfn p(_: Own) {}",
        ),
        (
            "core/mod.rs",
            "use serde_json::json;\nfn p() { json!({ \"a\": 1 }); }",
        ),
        (
            "core/mod.rs",
            "fn p(t: jiff::Timestamp) -> jiff::Timestamp { t }",
        ),
        (
            "core/mod.rs",
            "/// `crate::store::open` does more.\nfn p() {}",
        ),
        (
            "store/mod.rs",
            "#[cfg(test)]\nmod t { fn p() { unsafe { q() } } }",
        ),
        (
            "store/mod.rs",
            "#[cfg(test)]\nuse std::env::args;\nfn p() {}",
        ),
        (
            "store/mod.rs",
            "#[cfg(test)]\nfn f<A, B>() { unsafe { q() }; }",
        ),
        (
            "store/mod.rs",
            "fn p() { #[cfg(test)] let _ = 1; cfg!(feature = \"x\"); }",
        ),
        ("engine/mod.rs", "use std::env as e;\nfn p() {}"),
        ("types/mod.rs", "use std::sync::OnceLock;"),
        (
            "api/mod.rs",
            "macro_rules! a { () => { pub struct A(pub(crate) u8, pub u8); }; }\na!();",
        ),
        (
            "engine/mod.rs",
            "macro_rules! own { () => { pub type Mine = $crate::engine::Thing; }; }\nown!();",
        ),
        (
            "api/mod.rs",
            "macro_rules! m { () => { use $crate::engine::Thing as T; }; }\nm!();",
        ),
        (
            "core/mod.rs",
            "fn p(t: jiff::Timestamp) -> jiff::ZonedDateTime { t.to_zoned_datetime(jiff::tz::TimeZone::UTC) }",
        ),
        ("store/mod.rs", "#[cfg(feature = \"x\")]\nfn p() {}"),
        (
            "store/mod.rs",
            "#[cfg(debug_assertions)]\nfn unsafe_or_windows() {}",
        ),
        ("engine/mod.rs", "fn p() -> bool { cfg!(feature = \"x\") }"),
        (
            "store/mod.rs",
            "const X: &str = env!(\"CARGO_PKG_VERSION\");",
        ),
        (
            "store/mod.rs",
            "const X: Option<&str> = option_env!(\"CARGO_PKG_VERSION\");",
        ),
        (
            "platform/mod.rs",
            "#[cfg(windows)]\nfn p() { unsafe { q(std::env::consts::OS) } }",
        ),
        ("tui/mod.rs", "use ratatui::style::Color;"),
    ];
    for (file, planted) in open {
        let found = breaches(&with(&files, file, planted));
        assert!(found.is_empty(), "{planted}{}", show(&found));
    }
}

/// Protects `runner` and `cli` from the other part of `login`: a part lends only its own, and
/// `take_back` uses `platform` and `types` alone.
#[test]
fn the_parts_of_login_have_rows_of_their_own() {
    let small = small_crate();
    let found = |file: &str, plant: &str| {
        let hits: Vec<_> = breaches(&with(&small, file, plant))
            .into_iter()
            .filter(|breach| breach.file == file)
            .collect();
        hits
    };
    let take_back = found("login/take_back.rs", "use crate::wire::Thing as Used;");
    assert_eq!(take_back.len(), 1, "{take_back:?}");
    assert_eq!(take_back[0].layer, "login::take_back");
    assert_eq!(
        take_back[0].row,
        "`login::take_back` may use: platform, types."
    );
    let rest = found("login/take_back.rs", "use super::Thing as Used;");
    assert_eq!(rest.len(), 1, "{rest:?}");
    assert_eq!(rest[0].layer, "login::take_back");
    assert_eq!(
        found(
            "login/take_back.rs",
            "use crate::platform::Thing as P;\nuse crate::types::Thing as T;"
        ),
        []
    );
    assert_eq!(found("login/door.rs", "use crate::wire::Thing as W;"), []);
    assert_eq!(found("login/door.rs", "use super::Thing as T;"), []);
    let borrowed = found("login/door.rs", "pub use super::take_back::Thing as Mark;");
    assert_eq!(borrowed.len(), 1, "{borrowed:?}");
    assert_eq!(borrowed[0].layer, "login::door");
    // A re-export through `door` reaches nothing of `take_back`.
    let files = with(
        &with(&small, "login/take_back.rs", "pub fn marker() {}"),
        "login/door.rs",
        "pub use super::take_back::marker;",
    );
    let found = breaches(&with(
        &files,
        "cli/mod.rs",
        "pub use crate::login::door::marker;",
    ));
    let in_cli: Vec<_> = found
        .iter()
        .filter(|breach| breach.file == "cli/mod.rs")
        .collect();
    assert_eq!(in_cli.len(), 1, "{found:?}");
    assert_eq!(
        in_cli[0].row,
        "`cli` may use: client, platform, types, login::door."
    );
    let in_runner: Vec<_> = breaches(&with(
        &files,
        "runner/mod.rs",
        "use crate::login::door::marker;",
    ));
    assert!(!in_runner.is_empty(), "runner may not use door");
}

/// Protects the layers from an item a macro writes out only when it is called.
#[test]
fn a_macro_body_writes_its_items_where_it_is_called() {
    let small = small_crate();
    let lender = "macro_rules! lend { () => { pub use $crate::store::Thing as Lent; }; }\nlend!();";
    let files = with(&small, "engine/mod.rs", lender);
    let found = breaches(&with(&files, "api/mod.rs", "use crate::engine::Lent;"));
    let in_api: Vec<_> = found
        .iter()
        .filter(|breach| breach.file == "api/mod.rs")
        .collect();
    assert_eq!(in_api.len(), 1, "{found:?}");
    assert_eq!(in_api[0].row, "`api` may use: engine, platform, types.");

    let typed = "macro_rules! lend { ($n:ident) => { pub type $n = $crate::store::Thing; }; }\nlend!(Lent);";
    let files = with(&small, "engine/mod.rs", typed);
    let found = breaches(&with(
        &files,
        "api/mod.rs",
        "fn p(_: crate::engine::Lent) {}",
    ));
    let in_api: Vec<_> = found
        .iter()
        .filter(|breach| breach.file == "api/mod.rs")
        .collect();
    assert_eq!(in_api.len(), 1, "{found:?}");
    assert_eq!(in_api[0].row, "`api` may use: engine, platform, types.");

    // The same written out in the macro's arguments is read at the caller too.
    let args = "macro_rules! items { ($($i:item)*) => { $($i)* }; }\nitems! { pub use crate::store::Thing as Lent; }";
    let files = with(&small, "engine/mod.rs", args);
    let found = breaches(&with(&files, "api/mod.rs", "use crate::engine::Lent;"));
    assert!(
        found.iter().any(|breach| breach.file == "api/mod.rs"),
        "{found:?}"
    );

    // What the macro cannot follow is refused where the body stands; a readable one stays open.
    let hidden = "macro_rules! m { ($l:tt) => { use $crate::{$l::thing}; }; }\nm!(store);";
    let found = breaches(&with(&small, "api/mod.rs", hidden));
    assert!(
        found.iter().any(|breach| breach.file == "api/mod.rs"),
        "{found:?}"
    );
    let readable = "macro_rules! m { () => { use $crate::engine::Thing as T; }; }\nm!();";
    assert_eq!(breaches(&with(&small, "api/mod.rs", readable)), []);

    // A tuple field after `pub` is a type, not a visibility restriction.
    let tuple = "macro_rules! m { () => { pub struct A(pub (crate::store::Thing, u8)); }; }\nm!();";
    let found = breaches(&with(&small, "api/mod.rs", tuple));
    assert!(
        found.iter().any(|breach| breach.file == "api/mod.rs"),
        "{found:?}"
    );
}

/// Protects a function that calls through a glob from a local declaration of the same name in a
/// different function.
#[test]
fn a_declaration_in_a_function_hides_a_glob_there_alone() {
    let small = small_crate();
    let files = with(
        &with(&small, "store/mod.rs", "pub fn target() {}"),
        "engine/mod.rs",
        "pub use crate::store::*;",
    );
    let api = "use crate::engine::*;\npub fn probe() {\n    target();\n}\npub fn other() {\n    fn target() {}\n    target();\n}";
    let found = breaches(&with(&files, "api/mod.rs", api));
    let in_api: Vec<_> = found
        .iter()
        .filter(|breach| breach.file == "api/mod.rs")
        .collect();
    assert_eq!(in_api.len(), 1, "{found:?}");
    assert!(in_api[0].what.contains("target"), "{:?}", in_api[0]);
    let line = in_api[0].line;
    assert!(
        (4..=6).contains(&line),
        "the breach is at probe's call: {}",
        in_api[0]
    );

    // A declaration alone in its function hides the glob there.
    let hidden = "use crate::engine::*;\npub fn other() {\n    fn target() {}\n    target();\n}";
    assert_eq!(breaches(&with(&files, "api/mod.rs", hidden)), []);
    let local =
        "use crate::engine::*;\npub fn other() {\n    let target = 1;\n    let _ = target;\n}";
    assert_eq!(breaches(&with(&files, "api/mod.rs", local)), []);
}

/// Protects the gate from a build script that would compile a question about the system into
/// every layer.
#[test]
fn no_build_script_stands_beside_the_layers() {
    fn manifest_names_a_build_script(manifest: &str) -> bool {
        let Ok(document) = manifest.parse::<toml_edit::DocumentMut>() else {
            return true;
        };
        document
            .get("package")
            .and_then(|package| package.get("build"))
            .is_some()
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(
        !root.join("build.rs").exists(),
        "a build.rs stands at the root"
    );
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(
        !manifest_names_a_build_script(&manifest),
        "Cargo.toml names a build script"
    );
    assert!(manifest_names_a_build_script(
        "[package]\nname = \"x\"\nbuild = \"build.rs\"\n"
    ));
    assert!(!manifest_names_a_build_script(
        "[package]\nname = \"x\"\n[build-dependencies]\nfoo = \"1\"\n"
    ));
    assert!(!manifest_names_a_build_script(
        "[package]\nname = \"x\"\n[package.metadata]\nbuild = 1\n"
    ));
    let scratch = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("layers-build-check");
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::write(scratch.join("build.rs"), "fn main() {}\n").unwrap();
    assert!(scratch.join("build.rs").exists());
    std::fs::remove_file(scratch.join("build.rs")).unwrap();
    std::fs::remove_dir(&scratch).unwrap();
}
