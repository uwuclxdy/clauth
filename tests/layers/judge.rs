//! Follows every path to what it means and holds it against the table.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use proc_macro2::{Delimiter, TokenStream, TokenTree};

use crate::{
    read::{
        Form, Local, MacroCall, MacroDef, Module, Named, Path, Read, has_dollar, read,
        read_synthetic,
    },
    table::{
        LAYERS, PARTS, PLATFORM, PURE, PURE_CRATES, PURE_MACROS, PURE_REFUSED, PURE_STD, ROOT,
        SYSTEM_CFG, SYSTEM_STD, TYPES_STD,
    },
};

/// A line that breaks the table.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Breach {
    pub(crate) file: String,
    pub(crate) line: usize,
    pub(crate) layer: String,
    pub(crate) what: String,
    /// The row of the table, or the rule, that it breaks.
    pub(crate) row: String,
}

impl fmt::Display for Breach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            file,
            line,
            layer,
            what,
            row,
        } = self;
        write!(f, "{file}:{line}: `{layer}`: {what}. {row}")
    }
}

/// Where a path leads, one step for each import or alias on the way.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// In the crate, from its root.
    Inside(Path),
    /// In std or another crate.
    Outside(Path),
    /// `super` once too often.
    Nowhere,
}

/// Every breach in a crate, given as its files: the path below `src/` and the text of each.
pub(crate) fn breaches(files: &[(String, String)]) -> Vec<Breach> {
    let mut found = Vec::new();
    let mut whole = Whole::default();
    let mut read_files = Vec::new();
    for (file, text) in files {
        let module = module_of(file);
        match read(text, module.clone()) {
            Ok(mut read) => {
                for call in &mut read.calls {
                    call.file.clone_from(file);
                }
                whole.add(&mut read);
                read_files.push((file, text, module, read));
            }
            Err(error) => found.push(Breach {
                file: file.clone(),
                line: error.span().start().line,
                layer: layer_of(&module).to_owned(),
                what: format!("cannot be read: {error}"),
                row: "Every file has to be read.".to_owned(),
            }),
        }
    }
    let written = whole.apply_macros();
    for (file, text, module, read) in read_files {
        let layer = layer_of(&module).to_owned();
        let mut add = |line, (what, row)| {
            found.push(Breach {
                file: file.clone(),
                line,
                layer: layer.clone(),
                what,
                row,
            });
        };
        if cells_of(&layer).is_none() {
            add(
                1,
                (
                    "is no layer".to_owned(),
                    "Every folder below `src/` has a row in the table.".to_owned(),
                ),
            );
            continue;
        }
        for (line, why) in &read.refused {
            add(
                *line,
                (
                    (*why).to_owned(),
                    "The import test has to see every path.".to_owned(),
                ),
            );
        }
        for named in &read.named {
            if let Some(breach) = whole.judge(&layer, named) {
                add(named.line, breach);
            }
        }
        if layer != PLATFORM && !whole.is_test(&module) {
            let tokens = text.parse().expect("syn has read it");
            for (line, what) in asks_the_system(tokens) {
                add(line, (what, format!("Only `{PLATFORM}` and tests may.")));
            }
        }
    }
    for (file, named) in written {
        let layer = layer_of(&named.module).to_owned();
        if let Some((what, row)) = whole.judge(&layer, &named) {
            found.push(Breach {
                file,
                line: named.line,
                layer,
                what,
                row,
            });
        }
    }
    found.sort();
    found.dedup();
    found
}

/// The module that a file holds: `chain` below `types` for `types/chain.rs`.
fn module_of(file: &str) -> Path {
    let name = file.trim_end_matches(".rs").trim_end_matches("/mod");
    if ["lib", "main"].contains(&name) {
        return Vec::new();
    }
    name.split('/').map(str::to_owned).collect()
}

fn layer_of(module: &[String]) -> &str {
    for (name, _) in PARTS {
        let parts: Vec<&str> = name.split("::").collect();
        if module.len() >= parts.len()
            && parts
                .iter()
                .zip(module)
                .all(|(part, segment)| *part == segment.as_str())
        {
            return name;
        }
    }
    module.first().map_or(ROOT, String::as_str)
}

/// The cells of a layer's row, its own or a part's.
fn cells_of(layer: &str) -> Option<&'static [&'static str]> {
    LAYERS
        .iter()
        .chain(PARTS.iter())
        .find(|(name, _)| *name == layer)
        .map(|(_, cells)| *cells)
}

/// The paths that are being followed, each with the module it stands in: two imports that lead to
/// each other end here.
type Seen = BTreeSet<(Path, Path)>;

#[derive(Debug, Default)]
struct Whole {
    modules: BTreeMap<Path, Module>,
    tests: BTreeSet<Path>,
    locals: Vec<Local>,
    macros: Vec<MacroDef>,
    calls: Vec<MacroCall>,
}

impl Whole {
    fn add(&mut self, read: &mut Read) {
        self.tests.append(&mut read.tests);
        self.locals.append(&mut read.locals);
        self.macros.append(&mut read.macros);
        self.calls.append(&mut read.calls);
        for (path, mut module) in std::mem::take(&mut read.modules) {
            let whole = self.modules.entry(path).or_default();
            whole.globs.append(&mut module.globs);
            whole.own.append(&mut module.own);
            whole.macros.append(&mut module.macros);
            for (name, mut paths) in module.links {
                whole.links.entry(name).or_default().append(&mut paths);
            }
        }
    }

    fn is_test(&self, module: &[String]) -> bool {
        self.tests.iter().any(|test| module.starts_with(test))
    }

    /// Whether a declaration inside a function hides the path's first name at its line.
    fn shadowed(&self, named: &Named) -> bool {
        let Some(first) = named.path.first() else {
            return false;
        };
        if ["crate", "self", "super", ""].contains(&first.as_str()) {
            return false;
        }
        self.locals.iter().any(|local| {
            local.module == named.module
                && local.name == *first
                && (local.from..=local.to).contains(&named.line)
        })
    }

    /// The first thing wrong with a path: what, and the row it breaks.
    fn judge(&self, layer: &str, named: &Named) -> Option<(String, String)> {
        if self.shadowed(named) {
            return None;
        }
        let written = named.path.join("::");
        let places = self.follow(&named.module, &named.path, named.form, &mut BTreeSet::new());
        for place in &places {
            let wrong = match place {
                Place::Nowhere => Some("Too many `super`.".to_owned()),
                Place::Outside(path) => refused_outside(layer, path),
                Place::Inside(path) => {
                    let to = self.layer_at(path);
                    // Behind an open part of a layer lies only what that part itself may lend.
                    (!may_use(layer, to, path)).then(|| row_of(layer))
                }
            };
            if let Some(row) = wrong {
                let to = match place {
                    Place::Inside(path) | Place::Outside(path) => path.join("::"),
                    Place::Nowhere => String::new(),
                };
                let what = if to.is_empty() || written.ends_with(&to) {
                    format!("uses `{written}`")
                } else {
                    format!("uses `{written}`, which is `{to}`")
                };
                return Some((what, row));
            }
        }
        if named.form == Form::Macro && layer != PLATFORM && !self.is_test(&named.module) {
            for place in &places {
                if let Place::Outside(path) = place {
                    let mut path = path.clone();
                    if ["core", "alloc"].contains(&path[0].as_str()) {
                        "std".clone_into(&mut path[0]);
                    }
                    if path == ["std", "env"] || path == ["std", "option_env"] {
                        return Some((
                            format!("calls `{written}`, which asks the build's environment"),
                            format!("Only `{PLATFORM}` and tests may."),
                        ));
                    }
                }
            }
        }
        if named.form != Form::Macro {
            return None;
        }
        if named.path.last().is_some_and(|name| name == "include") {
            return Some((
                "calls `include!`".to_owned(),
                "The import test has to see every path.".to_owned(),
            ));
        }
        if !places.is_empty() || PURE_MACROS.contains(&written.as_str()) {
            return None;
        }
        // A macro is seen below its definition without an import, in another layer too.
        let mut homes = self
            .modules
            .iter()
            .filter(|(_, module)| module.macros.contains(&written));
        let what = format!("calls `{written}!`");
        match homes.next() {
            Some((home, _)) => {
                let to = layer_of(home);
                (!may_use(layer, to, home)).then(|| (format!("{what} of `{to}`"), row_of(layer)))
            }
            None if PURE.contains(&layer) => {
                let open = PURE_MACROS.join(", ");
                Some((
                    what,
                    format!("`{layer}` may call these macros and those of the crate: {open}."),
                ))
            }
            None => None,
        }
    }

    /// The layer of a place in the crate. What stands in the root itself belongs to [`ROOT`].
    fn layer_at<'a>(&self, path: &'a [String]) -> &'a str {
        if path.len() >= 2 {
            let joined = format!("{}::{}", path[0], path[1]);
            if let Some((name, _)) = PARTS.iter().find(|(name, _)| *name == joined)
                && self.modules.contains_key(&path[..2])
            {
                return name;
            }
        }
        match path.first() {
            Some(first) if self.modules.contains_key(&path[..1]) => first,
            _ => ROOT,
        }
    }

    /// Reads what a macro body writes out where the macro is called: a `use` or a `type` lends
    /// there, as if it stood in the caller.
    fn apply_macros(&mut self) -> Vec<(String, Named)> {
        let mut written = Vec::new();
        let calls = std::mem::take(&mut self.calls);
        let macros = std::mem::take(&mut self.macros);
        for call in &calls {
            for def in macros.iter().filter(|def| def.name == call.name) {
                for (pattern, body) in &def.arms {
                    let Some(binds) = bind(pattern.clone(), call.args.clone()) else {
                        continue;
                    };
                    for item in body_items(body.clone()) {
                        let Some(code) = substitute(&item, &binds) else {
                            continue;
                        };
                        let Some((named, module)) = read_synthetic(&call.module, &code, call.line)
                        else {
                            continue;
                        };
                        let whole = self.modules.entry(call.module.clone()).or_default();
                        whole.own.extend(module.own.iter().cloned());
                        for (name, paths) in &module.links {
                            whole
                                .links
                                .entry(name.clone())
                                .or_default()
                                .extend(paths.iter().cloned());
                        }
                        whole.globs.extend(module.globs.iter().cloned());
                        written.extend(named.into_iter().map(|named| (call.file.clone(), named)));
                    }
                }
            }
        }
        written
    }

    /// Where `path` leads from inside `module`: the place it names, then the place behind each
    /// import and alias. Empty for a name that nothing here makes: a variable, a generic, a name
    /// of the prelude.
    fn follow(
        &self,
        module: &[String],
        path: &[String],
        form: Form,
        seen: &mut Seen,
    ) -> Vec<Place> {
        if !seen.insert((module.to_vec(), path.to_vec())) {
            return Vec::new();
        }
        let Some((first, rest)) = path.split_first() else {
            return Vec::new();
        };
        match first.as_str() {
            "crate" => return self.walk(Vec::new(), rest, seen),
            "self" => {
                // `self::super::x` is `super::x`, and `self::crate::x` is `crate::x`.
                if rest
                    .first()
                    .is_some_and(|name| matches!(name.as_str(), "super" | "self" | "crate"))
                {
                    return self.follow(module, rest, form, seen);
                }
                return self.walk(module.to_vec(), rest, seen);
            }
            "super" => {
                let mut from = module.to_vec();
                let mut rest = path;
                while let Some(("super", after)) = rest.split_first().map(|(a, b)| (a.as_str(), b))
                {
                    if from.pop().is_none() {
                        return vec![Place::Nowhere];
                    }
                    rest = after;
                }
                return self.walk(from, rest, seen);
            }
            "" => return outside(rest),
            _ => {}
        }
        let is_known_here = self
            .modules
            .get(module)
            .is_some_and(|here| here.links.contains_key(first) || here.own.contains(first));
        if is_known_here {
            let places = self.walk(module.to_vec(), path, seen);
            // `use json::json;` names itself: then the name is another crate's.
            if !places.is_empty() {
                return places;
            }
        }
        for glob in self
            .modules
            .get(module)
            .into_iter()
            .flat_map(|here| &here.globs)
        {
            let behind = [glob.as_slice(), path].concat();
            if self.brings(module, glob, first, seen) {
                return self.follow(module, &behind, form, seen);
            }
        }
        // A word alone is another crate only where it is imported.
        if path.len() > 1 || form == Form::Import {
            outside(path)
        } else {
            Vec::new()
        }
    }

    /// Whether the glob import of a module of the crate brings this name.
    fn brings(&self, module: &[String], glob: &[String], name: &str, seen: &Seen) -> bool {
        // Its own copy: what one name has been asked for, the next one has not.
        let mut seen = seen.clone();
        let places = self.follow(module, glob, Form::Import, &mut seen);
        places.into_iter().any(|place| match place {
            Place::Inside(path) => self.modules.get(&path).is_some_and(|there| {
                let mut further = there.globs.iter();
                there.own.contains(name)
                    || there.links.contains_key(name)
                    || further.any(|glob| self.brings(&path, glob, name, &seen))
            }),
            Place::Outside(_) | Place::Nowhere => false,
        })
    }

    /// Follows `use document::document;`: the first word is the module or the crate of that name,
    /// never the import itself.
    fn past_itself(&self, at: &[String], path: &[String], seen: &mut Seen) -> Vec<Place> {
        let child = [at, &path[..1]].concat();
        if self.modules.contains_key(&child) {
            self.walk(child, &path[1..], seen)
        } else if self
            .modules
            .get(at)
            .is_some_and(|here| here.own.contains(&path[0]))
        {
            Vec::new()
        } else if path.len() > 1 {
            outside(path)
        } else {
            Vec::new()
        }
    }

    /// Walks down from a module of the crate.
    fn walk(&self, mut at: Path, path: &[String], seen: &mut Seen) -> Vec<Place> {
        let mut rest = path;
        while let Some((name, after)) = rest.split_first() {
            let here = self.modules.get(&at);
            let mut behind = Vec::new();
            let links = here.and_then(|here| here.links.get(name));
            for link in links.into_iter().flatten() {
                let whole = [link.as_slice(), after].concat();
                behind.extend(if link.first() == Some(name) {
                    self.past_itself(&at, &whole, seen)
                } else {
                    self.follow(&at, &whole, Form::Import, seen)
                });
            }
            let is_own = here.is_some_and(|here| here.own.contains(name));
            if links.is_none()
                && !is_own
                && let Some(glob) = here
                    .into_iter()
                    .flat_map(|here| &here.globs)
                    .find(|glob| self.brings(&at, glob, name, seen))
            {
                let whole = [glob.as_slice(), rest].concat();
                behind.extend(self.follow(&at, &whole, Form::Import, seen));
            }
            let mut inside = at.clone();
            inside.push(name.clone());
            if !self.modules.contains_key(&inside) || !behind.is_empty() {
                if links.is_some() && behind.is_empty() && !is_own {
                    return Vec::new();
                }
                inside.extend_from_slice(after);
                let mut places = vec![Place::Inside(inside)];
                places.extend(behind);
                return places;
            }
            at = inside;
            rest = after;
        }
        vec![Place::Inside(at)]
    }
}

fn outside(path: &[String]) -> Vec<Place> {
    /// Another crate starts with a small letter; `Value::Null` and `T::Item` do not. The types of
    /// the language itself have paths too: `f64::MAX`.
    fn is_crate(name: &str) -> bool {
        const LANGUAGE: [&str; 17] = [
            "bool", "char", "str", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "u8",
            "u16", "u32", "u64", "u128", "usize",
        ];
        name.starts_with(|sign: char| sign.is_ascii_lowercase()) && !LANGUAGE.contains(&name)
    }
    if path.first().is_some_and(|name| is_crate(name)) {
        vec![Place::Outside(path.to_vec())]
    } else {
        Vec::new()
    }
}

fn may_use(layer: &str, to: &str, path: &[String]) -> bool {
    if path.is_empty() || path[0] == "*" {
        // The root itself, as a name for everything in it.
        return layer == ROOT;
    }
    if layer == to {
        return true;
    }
    let Some(cells) = cells_of(layer) else {
        return false;
    };
    let layer_is_part = layer.contains("::");
    cells.iter().any(|cell| {
        if cell.contains("::") {
            if to != *cell {
                return false;
            }
            let segments: Vec<&str> = cell.split("::").collect();
            path.len() >= segments.len()
                && segments
                    .iter()
                    .zip(path)
                    .all(|(cell, part)| *cell == part.as_str())
        } else if *cell == to {
            true
        } else if let Some(rest) = to.strip_prefix(*cell)
            && rest.starts_with("::")
        {
            !(layer_is_part && to.contains("::"))
        } else {
            false
        }
    })
}

pub(crate) fn row_of(layer: &str) -> String {
    match cells_of(layer) {
        Some(cells) if !cells.is_empty() => format!("`{layer}` may use: {}.", cells.join(", ")),
        _ => format!("`{layer}` may use nothing."),
    }
}

fn refused_outside(layer: &str, path: &[String]) -> Option<String> {
    let mut path = path.to_vec();
    if ["core", "alloc"].contains(&path[0].as_str()) {
        "std".clone_into(&mut path[0]);
    }
    let whole = path.join("::");
    let is_below = |part: &str| whole == part || whole.starts_with(&format!("{part}::"));
    // `std::env::*` and `std::*` bring what stands below them.
    let brings = |part: &str| {
        path.last().is_some_and(|last| last == "*") && part.starts_with(whole.trim_end_matches('*'))
    };
    if whole == "std::include" {
        return Some("The import test has to see every path.".to_owned());
    }
    if layer != PLATFORM && SYSTEM_STD.iter().any(|part| is_below(part) || brings(part)) {
        return Some(format!("Only `{PLATFORM}` may ask which system this is."));
    }
    if !PURE.contains(&layer) {
        return None;
    }
    if path[0] == "std" {
        let below = whole.strip_prefix("std::").unwrap_or_default();
        let is_macro = PURE_MACROS.contains(&below);
        let extra: &[&str] = if layer == "types" { TYPES_STD } else { &[] };
        let is_open = PURE_STD
            .iter()
            .chain(extra)
            .any(|open| below == *open || below.starts_with(&format!("{open}::")));
        if is_macro || is_open {
            return None;
        }
        let open: Vec<&str> = PURE_STD.iter().chain(extra).copied().collect();
        return Some(format!("Of std, `{layer}` may use: {}.", open.join(", ")));
    }
    if !PURE_CRATES.contains(&path[0].as_str()) {
        return Some(format!(
            "Of other crates, `{layer}` may use: {}.",
            PURE_CRATES.join(", ")
        ));
    }
    let is_hidden = path.iter().any(|part| part.starts_with('_'));
    let is_refused = PURE_REFUSED
        .iter()
        .any(|part| is_below(part) || brings(part));
    (is_hidden || is_refused).then(|| format!("`{layer}` reads no clock, zone or file."))
}

/// The lines outside of tests that are unsafe or ask which system they run on.
fn asks_the_system(tokens: TokenStream) -> Vec<(usize, String)> {
    let tokens: Vec<_> = tokens.into_iter().collect();
    let mut found = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        if is_test_attribute(&tokens[at..]) {
            // Skip the one node the attribute stands on: a body, or a list entry ending in `;`
            // or `,`; angle brackets hide the commas of generic parameters.
            let mut end = at + 2;
            let mut angle = 0usize;
            while end < tokens.len() {
                match &tokens[end] {
                    TokenTree::Group(group)
                        if group.delimiter() == Delimiter::Brace && angle == 0 =>
                    {
                        end += 1;
                        break;
                    }
                    TokenTree::Punct(sign) if angle == 0 && matches!(sign.as_char(), ';' | ',') => {
                        end += 1;
                        break;
                    }
                    TokenTree::Punct(sign) if sign.as_char() == '<' => angle += 1,
                    TokenTree::Punct(sign) if sign.as_char() == '>' => {
                        angle = angle.saturating_sub(1);
                    }
                    _ => {}
                }
                end += 1;
            }
            at = end;
            continue;
        }
        match &tokens[at] {
            TokenTree::Group(group) => found.extend(asks_the_system(group.stream())),
            TokenTree::Ident(word) => {
                let text = word.to_string();
                let name = text.trim_start_matches("r#");
                if name == "unsafe" {
                    found.push((word.span().start().line, "is unsafe".to_owned()));
                } else if matches!(name, "cfg" | "cfg_attr" | "cfg_select") {
                    // `cfg(..)` in an attribute, `cfg!(..)` in code.
                    let asked = tokens[at + 1..]
                        .iter()
                        .take(2)
                        .find_map(|token| match token {
                            TokenTree::Group(group) => Some(group.stream()),
                            _ => None,
                        });
                    if let Some(asked) = asked {
                        if let Some(asked_word) = system_word(asked.clone()) {
                            found.push((
                                word.span().start().line,
                                format!("asks `{name}({asked_word})`"),
                            ));
                        } else if has_dollar(asked) {
                            found.push((
                                word.span().start().line,
                                format!("asks `{name}(..)` of a word from a macro argument"),
                            ));
                        }
                    }
                } else if matches!(name, "env" | "option_env")
                    && tokens.get(at + 1).is_some_and(|sign| is_sign(sign, '!'))
                    && let Some(TokenTree::Group(group)) = tokens.get(at + 2)
                    && !is_package_env(group.stream())
                {
                    found.push((
                        word.span().start().line,
                        format!("asks `{name}!` of the build's environment"),
                    ));
                }
            }
            TokenTree::Punct(_) | TokenTree::Literal(_) => {}
        }
        at += 1;
    }
    found
}

fn is_test_attribute(tokens: &[TokenTree]) -> bool {
    matches!(tokens, [TokenTree::Punct(sign), TokenTree::Group(group), ..]
        if sign.as_char() == '#' && group.stream().to_string().replace(' ', "") == "cfg(test)")
}

/// Whether the macro's argument is one of the package's own `CARGO_PKG_…` variables.
fn is_package_env(tokens: TokenStream) -> bool {
    let Some(TokenTree::Literal(literal)) = tokens.into_iter().next() else {
        return false;
    };
    syn::parse_str::<syn::LitStr>(&literal.to_string())
        .is_ok_and(|name| name.value().starts_with("CARGO_PKG_"))
}

fn is_sign(token: &TokenTree, sign: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == sign)
}

/// A `use` or a `type` item written in a macro body.
#[derive(Debug, Clone, Copy)]
enum ItemKind {
    Use,
    Type,
}

/// The `use` and `type` items a body holds, each as the tokens between its keyword and `;`.
fn body_items(tokens: TokenStream) -> Vec<(ItemKind, Vec<TokenTree>)> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut items = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        if let TokenTree::Ident(word) = &tokens[at] {
            let name = word.to_string();
            let after_path =
                at >= 2 && is_sign(&tokens[at - 1], ':') && is_sign(&tokens[at - 2], ':');
            let after_dot = at >= 1 && is_sign(&tokens[at - 1], '.');
            if (name == "use" || name == "type") && !after_path && !after_dot {
                let kind = if name == "use" {
                    ItemKind::Use
                } else {
                    ItemKind::Type
                };
                let mut end = at + 1;
                while end < tokens.len() && !is_sign(&tokens[end], ';') {
                    end += 1;
                }
                items.push((kind, tokens[at + 1..end.min(tokens.len())].to_vec()));
                at = end + 1;
                continue;
            }
        }
        // An item's own body holds associated types and local imports, not module items.
        at += 1;
    }
    items
}

/// What a macro arm's pattern binds, when it binds anything this reader follows: no repetition,
/// metavariables of one token, and literal tokens matched as they stand.
fn bind(pattern: TokenStream, args: TokenStream) -> Option<BTreeMap<String, Vec<TokenTree>>> {
    let pattern: Vec<TokenTree> = pattern.into_iter().collect();
    let args: Vec<TokenTree> = args.into_iter().collect();
    if pattern.iter().enumerate().any(|(at, token)| {
        is_sign(token, '$') && matches!(pattern.get(at + 1), Some(TokenTree::Group(_)))
    }) {
        return None;
    }
    let mut binds = BTreeMap::new();
    let mut bi = 0;
    let mut pi = 0;
    while pi < pattern.len() {
        if is_sign(&pattern[pi], '$') {
            let name = match pattern.get(pi + 1) {
                Some(TokenTree::Ident(id)) => id.to_string(),
                _ => return None,
            };
            if !pattern.get(pi + 2).is_some_and(|t| is_sign(t, ':')) {
                return None;
            }
            let frag = match pattern.get(pi + 3) {
                Some(TokenTree::Ident(frag)) => frag.to_string(),
                _ => return None,
            };
            pi += 4;
            let captured = match frag.as_str() {
                "ident" | "tt" | "lifetime" | "literal" => {
                    let token = args.get(bi)?.clone();
                    if frag == "ident" && !matches!(token, TokenTree::Ident(_)) {
                        return None;
                    }
                    bi += 1;
                    vec![token]
                }
                _ if pi == pattern.len() => {
                    let rest = args[bi..].to_vec();
                    bi = args.len();
                    rest
                }
                _ => return None,
            };
            binds.insert(name, captured);
            continue;
        }
        if pattern[pi].to_string() != args.get(bi)?.to_string() {
            return None;
        }
        pi += 1;
        bi += 1;
    }
    (bi == args.len()).then_some(binds)
}

/// A body item's text with `$crate` and the bound variables filled in; `None` when a path
/// cannot be read, as a group that holds a variable.
fn substitute(
    item: &(ItemKind, Vec<TokenTree>),
    binds: &BTreeMap<String, Vec<TokenTree>>,
) -> Option<String> {
    let (kind, tokens) = item;
    let body = tokens_text(tokens, binds)?;
    Some(match kind {
        ItemKind::Use => format!("use {body};"),
        ItemKind::Type => format!("type {body};"),
    })
}

fn tokens_text(tokens: &[TokenTree], binds: &BTreeMap<String, Vec<TokenTree>>) -> Option<String> {
    let mut out = String::new();
    let mut at = 0;
    while at < tokens.len() {
        match &tokens[at] {
            TokenTree::Punct(sign) if sign.as_char() == '$' => {
                let TokenTree::Ident(name) = tokens.get(at + 1)? else {
                    return None;
                };
                let name = name.to_string();
                if name == "crate" {
                    out.push_str("crate ");
                } else {
                    let value = binds.get(&name)?;
                    if value.len() == 1 && matches!(value[0], TokenTree::Ident(_)) {
                        out.push_str(&value[0].to_string());
                        out.push(' ');
                    } else {
                        return None;
                    }
                }
                at += 2;
            }
            TokenTree::Group(group) => {
                if has_dollar(group.stream()) {
                    return None;
                }
                let inside: Vec<TokenTree> = group.stream().into_iter().collect();
                let inside = tokens_text(&inside, binds)?;
                let (open, close) = match group.delimiter() {
                    Delimiter::Parenthesis => ("(", ")"),
                    Delimiter::Brace => ("{", "}"),
                    Delimiter::Bracket => ("[", "]"),
                    Delimiter::None => ("", ""),
                };
                out.push_str(open);
                out.push_str(&inside);
                out.push_str(close);
                out.push(' ');
                at += 1;
            }
            TokenTree::Punct(sign) => {
                out.push(sign.as_char());
                if sign.spacing() != proc_macro2::Spacing::Joint {
                    out.push(' ');
                }
                at += 1;
            }
            other => {
                out.push_str(&other.to_string());
                out.push(' ');
                at += 1;
            }
        }
    }
    Some(out)
}

fn system_word(tokens: TokenStream) -> Option<String> {
    tokens.into_iter().find_map(|token| match token {
        TokenTree::Ident(word) => {
            let word = word.to_string();
            SYSTEM_CFG.contains(&word.as_str()).then_some(word)
        }
        TokenTree::Group(group) => system_word(group.stream()),
        TokenTree::Punct(_) | TokenTree::Literal(_) => None,
    })
}
