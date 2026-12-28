//! Reads a source file: its modules, the names each of them has, and every path that it names.

use std::collections::{BTreeMap, BTreeSet};

use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use syn::{spanned::Spanned, visit::Visit};

/// The segments of a path. Those inside the crate start with `crate`.
pub(crate) type Path = Vec<String>;

/// One module of the crate, wherever it is written.
#[derive(Debug, Default)]
pub(crate) struct Module {
    /// Names that lead somewhere else: imports and type aliases, with the paths behind them.
    pub(crate) links: BTreeMap<String, BTreeSet<Path>>,
    /// Paths whose names were all imported.
    pub(crate) globs: BTreeSet<Path>,
    /// Names of items and modules that it defines.
    pub(crate) own: BTreeSet<String>,
    /// Those of them that are macros: they are seen below their definition without an import.
    pub(crate) macros: BTreeSet<String>,
}

/// A path that a file names.
#[derive(Debug)]
pub(crate) struct Named {
    pub(crate) line: usize,
    /// The module it stands in, from the crate's root.
    pub(crate) module: Path,
    pub(crate) path: Path,
    pub(crate) form: Form,
}

/// Where a path stands, as far as the rules differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    Import,
    Macro,
    Other,
}

/// A declaration inside a function, which hides a glob import for that function alone.
#[derive(Debug, Clone)]
pub(crate) struct Local {
    pub(crate) module: Path,
    pub(crate) name: String,
    pub(crate) from: usize,
    pub(crate) to: usize,
}

/// A `macro_rules!` definition: its arms as they stand, to read where it is called.
#[derive(Debug, Clone)]
pub(crate) struct MacroDef {
    pub(crate) name: String,
    pub(crate) arms: Vec<(TokenStream, TokenStream)>,
}

/// A call of a macro, with the arguments it passes.
#[derive(Debug, Clone)]
pub(crate) struct MacroCall {
    pub(crate) name: String,
    pub(crate) module: Path,
    pub(crate) file: String,
    pub(crate) line: usize,
    pub(crate) args: TokenStream,
}

/// What a file holds.
#[derive(Debug, Default)]
pub(crate) struct Read {
    pub(crate) modules: BTreeMap<Path, Module>,
    pub(crate) named: Vec<Named>,
    /// Modules that exist in tests alone.
    pub(crate) tests: BTreeSet<Path>,
    /// Lines that no rule can judge, with the reason.
    pub(crate) refused: Vec<(usize, &'static str)>,
    /// Declarations inside functions.
    pub(crate) locals: Vec<Local>,
    /// `macro_rules!` definitions.
    pub(crate) macros: Vec<MacroDef>,
    /// Calls of macros.
    pub(crate) calls: Vec<MacroCall>,
}

/// Reads a file whose own module is `module`.
pub(crate) fn read(text: &str, module: Path) -> syn::Result<Read> {
    let file = syn::parse_file(text)?;
    let mut reader = Reader {
        module: module.clone(),
        read: Read::default(),
        functions: Vec::new(),
    };
    if file.attrs.iter().any(is_test) {
        reader.read.tests.insert(module.clone());
    }
    reader.read.modules.insert(module, Module::default());
    reader.visit_file(&file);
    Ok(reader.read)
}

/// Whether the attribute is `#[cfg(test)]`.
pub(crate) fn is_test(attribute: &syn::Attribute) -> bool {
    attribute.path().is_ident("cfg")
        && attribute
            .parse_args::<syn::Ident>()
            .is_ok_and(|name| name == "test")
}

struct Reader {
    module: Path,
    read: Read,
    /// The lines of the functions whose bodies we are inside, outermost first.
    functions: Vec<(usize, usize)>,
}

impl Reader {
    fn here(&mut self) -> &mut Module {
        self.read.modules.entry(self.module.clone()).or_default()
    }

    fn name(&mut self, line: usize, path: Path, form: Form) {
        self.read.named.push(Named {
            line,
            module: self.module.clone(),
            path,
            form,
        });
    }

    fn own(&mut self, name: &syn::Ident) {
        self.here().own.insert(plain(name));
    }

    /// A declaration: of the module at its top, or of one function's scope inside a body.
    fn declare(&mut self, name: &syn::Ident) {
        match self.functions.last() {
            Some(&(from, to)) => self.read.locals.push(Local {
                module: self.module.clone(),
                name: plain(name),
                from,
                to,
            }),
            None => self.own(name),
        }
    }

    fn enter(&mut self, name: String, inside: impl FnOnce(&mut Self)) {
        self.here().own.insert(name.clone());
        self.module.push(name);
        self.here();
        inside(self);
        self.module.pop();
    }

    fn import(&mut self, before: &Path, tree: &syn::UseTree) {
        let line = tree.span().start().line;
        match tree {
            syn::UseTree::Path(part) => {
                let mut path = before.clone();
                path.push(plain(&part.ident));
                self.import(&path, &part.tree);
            }
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.import(before, tree);
                }
            }
            syn::UseTree::Glob(_) => {
                self.here().globs.insert(before.clone());
                let mut path = before.clone();
                path.push("*".to_owned());
                self.name(line, path, Form::Import);
            }
            syn::UseTree::Name(syn::UseName { ident }) => self.link(line, before, ident, ident),
            syn::UseTree::Rename(rename) => self.link(line, before, &rename.ident, &rename.rename),
        }
    }

    fn link(&mut self, line: usize, before: &Path, name: &syn::Ident, here: &syn::Ident) {
        let mut path = before.clone();
        // `use a::b::{self}` imports `b`.
        if name != "self" || path.is_empty() {
            path.push(plain(name));
        }
        let here = if here == "self" {
            path.last().cloned().unwrap_or_default()
        } else {
            plain(here)
        };
        self.here()
            .links
            .entry(here)
            .or_default()
            .insert(path.clone());
        self.name(line, path, Form::Import);
    }

    /// A `use` inside a function: its paths are judged, its names hide a glob there alone.
    fn local_import(&mut self, before: &Path, tree: &syn::UseTree) {
        let line = tree.span().start().line;
        match tree {
            syn::UseTree::Path(part) => {
                let mut path = before.clone();
                path.push(plain(&part.ident));
                self.local_import(&path, &part.tree);
            }
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.local_import(before, tree);
                }
            }
            syn::UseTree::Glob(_) => {
                let mut path = before.clone();
                path.push("*".to_owned());
                self.name(line, path, Form::Import);
            }
            syn::UseTree::Name(syn::UseName { ident }) => {
                let mut path = before.clone();
                if ident != "self" || path.is_empty() {
                    path.push(plain(ident));
                }
                let name = if ident == "self" {
                    path.last().cloned().unwrap_or_default()
                } else {
                    plain(ident)
                };
                self.local_name(name);
                self.name(line, path, Form::Import);
            }
            syn::UseTree::Rename(rename) => {
                let mut path = before.clone();
                if rename.ident != "self" || path.is_empty() {
                    path.push(plain(&rename.ident));
                }
                self.local_name(plain(&rename.rename));
                self.name(line, path, Form::Import);
            }
        }
    }

    fn local_name(&mut self, name: String) {
        if let Some(&(from, to)) = self.functions.last() {
            self.read.locals.push(Local {
                module: self.module.clone(),
                name,
                from,
                to,
            });
        }
    }

    /// Finds the paths in tokens that syn leaves alone: the arguments of a macro, an attribute,
    /// the body of a `macro_rules!`.
    fn tokens(&mut self, tokens: TokenStream, place: Place) {
        // Most macros take expressions, statements or items; then nothing has to be guessed.
        if place == Place::Arguments {
            if let Ok(file) = syn::parse2::<syn::File>(tokens.clone()) {
                return self.visit_file(&file);
            }
            let block = quote_block(tokens.clone());
            if let Ok(block) = syn::parse2::<syn::Block>(block) {
                return self.visit_block(&block);
            }
        }
        let tokens: Vec<_> = tokens.into_iter().collect();
        let mut at = 0;
        while at < tokens.len() {
            at = self.token(&tokens, at, place);
        }
    }

    /// Reads what starts at `at` and says where the next thing starts.
    fn token(&mut self, tokens: &[TokenTree], at: usize, place: Place) -> usize {
        match &tokens[at] {
            TokenTree::Group(group) => {
                let module = match (at.checked_sub(2).map(|i| &tokens[i]), at.checked_sub(1)) {
                    (Some(TokenTree::Ident(word)), Some(name)) if word == "mod" => {
                        Some(tokens[name].to_string())
                    }
                    _ => None,
                };
                let inside = group.stream();
                let is_attribute = group.delimiter() == Delimiter::Bracket
                    && at.checked_sub(1).is_some_and(|i| is_sign(&tokens[i], '#'));
                match module {
                    Some(name) => self.enter(name, |reader| reader.tokens(inside, place)),
                    None if is_attribute => self.attribute(inside, place),
                    None => self.tokens(inside, place.within()),
                }
                at + 1
            }
            TokenTree::Ident(_) => {
                let after = |sign| at.checked_sub(1).is_some_and(|i| is_sign(&tokens[i], sign));
                let is_crate = tokens[at].to_string() == "crate";
                // A method or a field.
                if after('.') && !at.checked_sub(2).is_some_and(|i| is_sign(&tokens[i], '.')) {
                    return at + 1;
                }
                // A path from a name that the macro's caller gives: it is read where that stands.
                if after('$') && !is_crate {
                    let mut end = at + 1;
                    while is_colons(tokens, end)
                        && matches!(tokens.get(end + 2), Some(TokenTree::Ident(_)))
                    {
                        end += 3;
                    }
                    return end;
                }
                // `pub(in path)` and `pub(crate)` open an item and use nothing; `pub (T, u8)` is
                // a tuple field whose type is read.
                if tokens[at].to_string() == "pub" {
                    if let Some(TokenTree::Group(group)) = tokens.get(at + 1)
                        && group.delimiter() == Delimiter::Parenthesis
                        && is_visibility_group(group)
                    {
                        return at + 2;
                    }
                    return at + 1;
                }
                // `::name` starts at the root, `<T>::name` does not.
                let from_root = at >= 2
                    && is_colons(tokens, at - 2)
                    && !at.checked_sub(3).is_some_and(|i| is_sign(&tokens[i], '>'));
                let before = if from_root {
                    vec![String::new()]
                } else {
                    Vec::new()
                };
                self.path_in(tokens, at, before, place)
            }
            TokenTree::Literal(literal) if place == Place::Strings => {
                if let Ok(text) = syn::parse_str::<syn::LitStr>(&literal.to_string())
                    && let Ok(inside) = text.value().parse::<TokenStream>()
                {
                    self.tokens(moved_to(literal.span(), inside), Place::Rest);
                }
                at + 1
            }
            TokenTree::Punct(_) | TokenTree::Literal(_) => at + 1,
        }
    }

    /// Reads a path whose next segment is the word at `at`.
    fn path_in(
        &mut self,
        tokens: &[TokenTree],
        mut at: usize,
        mut path: Path,
        place: Place,
    ) -> usize {
        let line = tokens[at].span().start().line;
        loop {
            path.push(tokens[at].to_string().trim_start_matches("r#").to_owned());
            at += 1;
            if !is_colons(tokens, at) {
                break;
            }
            match tokens.get(at + 2) {
                Some(TokenTree::Ident(_)) => at += 2,
                Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace => {
                    if has_dollar(group.stream()) {
                        self.read
                            .refused
                            .push((line, "a macro puts a layer together from parts"));
                        return at + 3;
                    }
                    self.group_in(group, &path, place);
                    return at + 3;
                }
                Some(star) if is_sign(star, '*') => {
                    path.push("*".to_owned());
                    at += 3;
                    break;
                }
                Some(dollar) if is_sign(dollar, '$') && path == ["crate"] => {
                    self.read
                        .refused
                        .push((line, "a macro puts a layer together from parts"));
                    return at + 3;
                }
                _ => break,
            }
        }
        let is_macro = tokens.get(at).is_some_and(|sign| is_sign(sign, '!'))
            && matches!(tokens.get(at + 1), Some(TokenTree::Group(_)));
        if place == Place::Rules && matches!(path[0].as_str(), "self" | "super") && path.len() > 1 {
            self.read.refused.push((
                line,
                "a `macro_rules!` body names a path from where it is called; write `$crate::`",
            ));
        } else {
            self.name(line, path, if is_macro { Form::Macro } else { Form::Other });
        }
        at
    }

    /// Reads `path::{a, b::c}`.
    fn group_in(&mut self, group: &proc_macro2::Group, path: &Path, place: Place) {
        let inside: Vec<_> = group.stream().into_iter().collect();
        for part in inside.split(|token| is_sign(token, ',')) {
            match part.first() {
                Some(TokenTree::Ident(_)) => {
                    self.path_in(part, 0, path.clone(), place);
                }
                Some(star) if is_sign(star, '*') => {
                    let mut path = path.clone();
                    path.push("*".to_owned());
                    self.name(star.span().start().line, path, Form::Other);
                }
                _ => {}
            }
        }
    }

    fn attribute(&mut self, inside: TokenStream, place: Place) {
        let name = inside
            .clone()
            .into_iter()
            .next()
            .map(|name| name.to_string());
        match name.as_deref() {
            // They hold words and the names of lints.
            Some("doc" | "allow" | "expect" | "warn" | "deny" | "forbid") => {}
            // `cfg_attr(<when>, path = "..")` holds further attributes.
            Some("cfg_attr") => {
                for token in inside {
                    if let TokenTree::Group(group) = token {
                        let parts: Vec<_> = group.stream().into_iter().collect();
                        for part in parts.split(|token| is_sign(token, ',')).skip(1) {
                            self.attribute(part.iter().cloned().collect(), place);
                        }
                    }
                }
            }
            Some("path") => {
                let line = inside.span().start().line;
                self.read
                    .refused
                    .push((line, "`#[path]` hides where a module lies"));
            }
            Some("serde" | "schemars") if place != Place::Rules => {
                // Their options are paths and types in strings, and words that are no paths.
                self.tokens(inside, Place::Strings);
            }
            Some("serde" | "schemars") => {
                self.tokens(inside.clone(), Place::Rules);
                self.tokens(inside, Place::Strings);
            }
            _ => self.tokens(inside, place.within()),
        }
    }
}

/// Where tokens come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The arguments of a macro.
    Arguments,
    /// Attributes whose strings hold paths.
    Strings,
    /// The body of a `macro_rules!`.
    Rules,
    Rest,
}

impl Place {
    /// The place of a group in it. Only the whole arguments of a macro may be a file or a block.
    fn within(self) -> Self {
        match self {
            Self::Arguments => Self::Rest,
            Self::Strings | Self::Rules | Self::Rest => self,
        }
    }
}

#[expect(
    clippy::renamed_function_params,
    reason = "syn calls nearly all of them `i`"
)]
impl<'ast> Visit<'ast> for Reader {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        match item {
            syn::Item::Const(item) => self.declare(&item.ident),
            syn::Item::Enum(item) => self.declare(&item.ident),
            syn::Item::Fn(item) => {
                self.declare(&item.sig.ident);
                let from = item.span().start().line;
                let to = item.span().end().line;
                self.functions.push((from, to));
                syn::visit::visit_item_fn(self, item);
                self.functions.pop();
                return;
            }
            syn::Item::Static(item) => self.declare(&item.ident),
            syn::Item::Struct(item) => self.declare(&item.ident),
            syn::Item::Trait(item) => self.declare(&item.ident),
            syn::Item::Union(item) => self.declare(&item.ident),
            syn::Item::Type(item) => {
                self.declare(&item.ident);
                let mut paths = TypePaths::default();
                paths.visit_type(&item.ty);
                if self.functions.is_empty() {
                    for path in paths.found {
                        self.here()
                            .links
                            .entry(plain(&item.ident))
                            .or_default()
                            .insert(path);
                    }
                }
            }
            syn::Item::Macro(item) => {
                if let Some(name) = &item.ident {
                    self.declare(name);
                    if self.functions.is_empty() {
                        self.here().macros.insert(plain(name));
                    }
                    self.read.macros.push(MacroDef {
                        name: plain(name),
                        arms: macro_arms(item.mac.tokens.clone()),
                    });
                    self.tokens(item.mac.tokens.clone(), Place::Rules);
                    return;
                }
            }
            _ => {}
        }
        syn::visit::visit_item(self, item);
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        for attribute in &item.attrs {
            self.visit_attribute(attribute);
        }
        let is_test = item.attrs.iter().any(is_test);
        self.enter(plain(&item.ident), |reader| {
            if is_test {
                reader.read.tests.insert(reader.module.clone());
            }
            for item in item.content.iter().flat_map(|(_, items)| items) {
                reader.visit_item(item);
            }
        });
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let from_root = item.leading_colon.is_some();
        let before = if from_root {
            vec![String::new()]
        } else {
            Vec::new()
        };
        if self.functions.is_empty() {
            self.import(&before, &item.tree);
        } else {
            self.local_import(&before, &item.tree);
        }
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        let name = plain(&item.ident);
        if name == "self" {
            self.read
                .refused
                .push((item.span().start().line, "writes `extern crate self`"));
            return;
        }
        let path = vec![String::new(), name.clone()];
        let here = item.rename.as_ref().map_or(name, |(_, name)| plain(name));
        self.here()
            .links
            .entry(here)
            .or_default()
            .insert(path.clone());
        self.name(item.span().start().line, path, Form::Import);
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        if let Some(&(from, to)) = self.functions.last() {
            let mut names = BTreeSet::new();
            pat_names(&local.pat, &mut names);
            for name in names {
                self.read.locals.push(Local {
                    module: self.module.clone(),
                    name,
                    from,
                    to,
                });
            }
        }
        syn::visit::visit_local(self, local);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.name(path.span().start().line, segments(path), Form::Other);
        syn::visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, call: &'ast syn::Macro) {
        if call.path.leading_colon.is_none()
            && call.path.segments.len() == 1
            && call.path.segments[0].arguments.is_empty()
        {
            self.read.calls.push(MacroCall {
                name: plain(&call.path.segments[0].ident),
                module: self.module.clone(),
                file: String::new(),
                line: call.path.span().start().line,
                args: call.tokens.clone(),
            });
        }
        self.name(
            call.path.span().start().line,
            segments(&call.path),
            Form::Macro,
        );
        self.tokens(call.tokens.clone(), Place::Arguments);
    }

    fn visit_attribute(&mut self, attribute: &'ast syn::Attribute) {
        let name = segments(attribute.path());
        if name.len() > 1 {
            self.name(attribute.span().start().line, name, Form::Other);
        }
        let tokens = match &attribute.meta {
            syn::Meta::Path(path) => quote(path),
            syn::Meta::List(list) => {
                let mut tokens = quote(&list.path);
                tokens.extend([TokenTree::Group(proc_macro2::Group::new(
                    Delimiter::Parenthesis,
                    list.tokens.clone(),
                ))]);
                tokens
            }
            syn::Meta::NameValue(pair) => {
                if let syn::Expr::Macro(value) = &pair.value {
                    self.visit_macro(&value.mac);
                }
                quote(&pair.path)
            }
        };
        self.attribute(tokens, Place::Rest);
    }

    /// `pub(in path)` opens an item and uses nothing.
    fn visit_vis_restricted(&mut self, _: &'ast syn::VisRestricted) {}
}

/// Every path in a type: the bare one, and those in generic arguments, tuples, references,
/// arrays and function types.
#[derive(Default)]
struct TypePaths {
    found: Vec<Path>,
}

impl<'ast> Visit<'ast> for TypePaths {
    fn visit_type_path(&mut self, i: &'ast syn::TypePath) {
        self.found.push(segments(&i.path));
        syn::visit::visit_type_path(self, i);
    }
}

/// The tokens as if all of them stood in one place: those of a string know no line.
fn moved_to(place: proc_macro2::Span, tokens: TokenStream) -> TokenStream {
    let moved = tokens.into_iter().map(|token| {
        let mut token = match token {
            TokenTree::Group(group) => {
                let inside = moved_to(place, group.stream());
                TokenTree::Group(proc_macro2::Group::new(group.delimiter(), inside))
            }
            token => token,
        };
        token.set_span(place);
        token
    });
    moved.collect()
}

/// A path as tokens. An attribute's own name is all that is read of it.
fn quote(path: &syn::Path) -> TokenStream {
    let names = path
        .segments
        .iter()
        .map(|part| TokenTree::Ident(part.ident.clone()));
    names.take(1).collect()
}

fn quote_block(inside: TokenStream) -> TokenStream {
    TokenTree::Group(proc_macro2::Group::new(Delimiter::Brace, inside)).into()
}

fn segments(path: &syn::Path) -> Path {
    let root = path.leading_colon.map(|_| String::new());
    let names = path.segments.iter().map(|part| plain(&part.ident));
    root.into_iter().chain(names).collect()
}

fn plain(name: &syn::Ident) -> String {
    name.to_string().trim_start_matches("r#").to_owned()
}

fn is_sign(token: &TokenTree, sign: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == sign)
}

fn is_colons(tokens: &[TokenTree], at: usize) -> bool {
    let first = matches!(tokens.get(at), Some(TokenTree::Punct(sign))
        if sign.as_char() == ':' && sign.spacing() == Spacing::Joint);
    first && tokens.get(at + 1).is_some_and(|sign| is_sign(sign, ':'))
}

/// Whether a parenthesized group after `pub` is a visibility: `pub(in path)`, `pub(crate)`,
/// `pub(self)` or `pub(super)`.
fn is_visibility_group(group: &proc_macro2::Group) -> bool {
    let parts: Vec<_> = group.stream().into_iter().collect();
    match parts.as_slice() {
        [TokenTree::Ident(word)] => {
            matches!(word.to_string().as_str(), "crate" | "self" | "super")
        }
        [TokenTree::Ident(word), ..] => word == "in",
        _ => false,
    }
}

/// Whether any token in the stream is `$`, at any depth.
pub(crate) fn has_dollar(tokens: TokenStream) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Punct(sign) => sign.as_char() == '$',
        TokenTree::Group(group) => has_dollar(group.stream()),
        _ => false,
    })
}

/// The arms of a `macro_rules!` body: each pattern and body, as tokens.
fn macro_arms(tokens: TokenStream) -> Vec<(TokenStream, TokenStream)> {
    let tokens: Vec<_> = tokens.into_iter().collect();
    let mut arms = Vec::new();
    let mut at = 0;
    while at + 3 < tokens.len() {
        if let TokenTree::Group(pattern) = &tokens[at]
            && is_sign(&tokens[at + 1], '=')
            && is_sign(&tokens[at + 2], '>')
            && let TokenTree::Group(body) = &tokens[at + 3]
        {
            arms.push((pattern.stream(), body.stream()));
            at += 4;
            if tokens.get(at).is_some_and(|sign| is_sign(sign, ';')) {
                at += 1;
            }
            continue;
        }
        at += 1;
    }
    arms
}

/// The names a pattern binds.
fn pat_names(pattern: &syn::Pat, names: &mut BTreeSet<String>) {
    match pattern {
        syn::Pat::Ident(ident) => {
            names.insert(plain(&ident.ident));
            if let Some((_, inside)) = &ident.subpat {
                pat_names(inside, names);
            }
        }
        syn::Pat::Tuple(tuple) => tuple.elems.iter().for_each(|p| pat_names(p, names)),
        syn::Pat::TupleStruct(tuple) => tuple.elems.iter().for_each(|p| pat_names(p, names)),
        syn::Pat::Struct(record) => record
            .fields
            .iter()
            .for_each(|field| pat_names(&field.pat, names)),
        syn::Pat::Slice(slice) => slice.elems.iter().for_each(|p| pat_names(p, names)),
        syn::Pat::Reference(reference) => pat_names(&reference.pat, names),
        syn::Pat::Type(typed) => pat_names(&typed.pat, names),
        syn::Pat::Or(or) => or.cases.iter().for_each(|p| pat_names(p, names)),
        syn::Pat::Paren(paren) => pat_names(&paren.pat, names),
        _ => {}
    }
}

/// Reads one item from text as if it stood in `module` at `line`: what a macro body writes out
/// where the macro is called.
pub(crate) fn read_synthetic(
    module: &Path,
    code: &str,
    line: usize,
) -> Option<(Vec<Named>, Module)> {
    let text = format!("{code}\n");
    let file = syn::parse_file(&text).ok()?;
    let mut reader = Reader {
        module: module.clone(),
        read: Read::default(),
        functions: Vec::new(),
    };
    reader
        .read
        .modules
        .insert(module.clone(), Module::default());
    for item in &file.items {
        reader.visit_item(item);
    }
    let mut named = std::mem::take(&mut reader.read.named);
    for named in &mut named {
        named.line = line;
    }
    let module_data = reader.read.modules.remove(module).unwrap_or_default();
    Some((named, module_data))
}
