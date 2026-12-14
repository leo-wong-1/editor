//! Every action declared in `crates/actions` is handled somewhere, and one that cannot be
//! built from its name is also constructed somewhere. Reads the source, see `spec/action.md`.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use proc_macro2::Delimiter;
use proc_macro2::TokenStream;
use proc_macro2::TokenTree;

#[derive(Default)]
struct Action {
    /// `no_build` or `no_register`: only code or a key binding can trigger it.
    needs_construction: bool,
    handled: bool,
    constructed: bool,
}

/// Namespace, then type name.
type Actions = BTreeMap<String, BTreeMap<String, Action>>;

fn crates_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates")
}

fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("directory is readable") {
        let path = entry.expect("entry is readable").path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

/// The file as a flat token list: `::` is one token, group delimiters are tokens, literals are `""`.
fn tokens(path: &Path) -> Vec<String> {
    let source = fs::read_to_string(path).expect("source is readable");
    let stream: TokenStream = source.parse().unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut tokens = Vec::new();
    flatten(stream, &mut tokens);
    tokens
}

fn flatten(stream: TokenStream, tokens: &mut Vec<String>) {
    for tree in stream {
        match tree {
            TokenTree::Ident(ident) => tokens.push(ident.to_string()),
            TokenTree::Literal(_) => tokens.push("\"\"".to_owned()),
            TokenTree::Punct(punct) if punct.as_char() == ':' && tokens.last().is_some_and(|last| last == ":") => {
                tokens.pop();
                tokens.push("::".to_owned());
            }
            TokenTree::Punct(punct) => tokens.push(punct.as_char().to_string()),
            TokenTree::Group(group) => {
                let (open, close) = match group.delimiter() {
                    Delimiter::Parenthesis => ("(", ")"),
                    Delimiter::Brace => ("{", "}"),
                    Delimiter::Bracket => ("[", "]"),
                    Delimiter::None => ("", ""),
                };
                tokens.push(open.to_owned());
                flatten(group.stream(), tokens);
                tokens.push(close.to_owned());
            }
        }
    }
}

/// The index after the group that opens at `open`.
fn group_end(tokens: &[String], open: usize) -> usize {
    let mut depth = 0;
    for (ix, token) in tokens.iter().enumerate().skip(open) {
        match token.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return ix + 1;
        }
    }
    tokens.len()
}

/// Reads a module's `actions!(namespace, [..] with_fields [..] no_build [..] no_register [..])`.
fn declared(tokens: &[String], actions: &mut Actions) {
    let Some(start) = tokens.windows(3).position(|window| window == ["actions", "!", "("]) else {
        return;
    };
    let end = group_end(tokens, start + 2);
    let names = actions.entry(tokens[start + 3].clone()).or_default();
    let mut needs_construction = false;
    let mut ix = start + 4;
    while ix < end {
        let token = tokens[ix].as_str();
        if token == "#" {
            ix = group_end(tokens, ix + 1);
            continue;
        }
        match token {
            "with_fields" => needs_construction = false,
            "no_build" | "no_register" => needs_construction = true,
            name if name.starts_with(char::is_uppercase) => {
                names.insert(name.to_owned(), Action { needs_construction, ..Action::default() });
            }
            _ => {}
        }
        ix += 1;
    }
}

/// What a file imports from `actions`: namespaces (`use actions::pane;`) and types by name.
#[derive(Default)]
struct Imports {
    namespaces: BTreeSet<String>,
    names: BTreeMap<String, String>,
    /// Token indexes inside `use` items, which are not usages.
    skip: BTreeSet<usize>,
}

fn imports(path: &Path, tokens: &[String], actions: &Actions) -> Imports {
    let mut imports = Imports::default();
    for (start, _) in tokens.iter().enumerate().filter(|(_, token)| *token == "use") {
        let end = tokens[start..].iter().position(|token| token == ";").map_or(tokens.len(), |len| start + len);
        imports.skip.extend(start..end);
        let item: Vec<&str> = tokens[start + 1..end].iter().map(String::as_str).collect();
        match item[..] {
            ["actions", "::", namespace] if actions.contains_key(namespace) => {
                imports.namespaces.insert(namespace.to_owned());
            }
            ["actions", "::", namespace, "::", name]
                if actions.get(namespace).is_some_and(|n| n.contains_key(name)) =>
            {
                imports.names.insert(name.to_owned(), namespace.to_owned());
            }
            // Anything else from an action namespace (a brace list, a glob, an alias) would hide usages.
            ["actions", "::", namespace, "::", _, _, ..] | ["actions", "::", namespace, "::", "{" | "*"]
                if actions.contains_key(namespace) =>
            {
                panic!("{}: import action types one per `use`, without alias: {}", path.display(), item.concat());
            }
            _ => {}
        }
    }
    imports
}

/// The action a path starting at `ix` names, and the path's length in tokens.
fn action_at<'a>(tokens: &'a [String], ix: usize, imports: &'a Imports) -> Option<(&'a str, &'a str, usize)> {
    let token = |offset: usize| tokens.get(ix + offset).map(String::as_str);
    let qualified = ix > 0 && tokens[ix - 1] == "::";
    match (token(0)?, token(1), token(2), token(3), token(4)) {
        ("actions", Some("::"), Some(namespace), Some("::"), Some(name)) if !qualified => Some((namespace, name, 5)),
        (namespace, Some("::"), Some(name), ..) if !qualified && imports.namespaces.contains(namespace) => {
            Some((namespace, name, 3))
        }
        (name, ..) if !qualified => Some((imports.names.get(name)?.as_str(), name, 1)),
        _ => None,
    }
}

fn record_usages(path: &Path, actions: &mut Actions) {
    let tokens = tokens(path);
    let imports = imports(path, &tokens, actions);
    let mut ix = 0;
    while ix < tokens.len() {
        let found = if imports.skip.contains(&ix) { None } else { action_at(&tokens, ix, &imports) };
        let Some((namespace, name, len)) = found else {
            ix += 1;
            continue;
        };
        if let Some(action) = actions.get_mut(namespace).and_then(|names| names.get_mut(name)) {
            // A handler takes `_: &Action`; `::<Action>` names the type without making a value.
            let before = |offset: usize| ix.checked_sub(offset).map(|ix| tokens[ix].as_str());
            if (before(1) == Some("&") && before(2) == Some(":")) || before(1) == Some("<") {
                action.handled = true;
            } else {
                action.constructed = true;
            }
        }
        ix += len;
    }
}

#[test]
fn every_action_is_handled_and_can_be_triggered() {
    let crates = crates_dir();
    let mut declarations = Vec::new();
    rust_files(&crates.join("actions/src"), &mut declarations);
    let mut actions = Actions::new();
    for path in &declarations {
        declared(&tokens(path), &mut actions);
    }
    assert!(actions.values().map(BTreeMap::len).sum::<usize>() > 100, "action declarations were not read");

    let mut sources = Vec::new();
    rust_files(&crates, &mut sources);
    for path in sources.iter().filter(|path| !declarations.contains(path)) {
        record_usages(path, &mut actions);
    }

    let mut problems = Vec::new();
    for (namespace, names) in &actions {
        for (name, action) in names {
            if !action.handled {
                problems.push(format!("{namespace}::{name} has no handler"));
            }
            if action.needs_construction && !action.constructed {
                problems.push(format!("{namespace}::{name} is never constructed, so nothing can trigger it"));
            }
        }
    }
    assert!(problems.is_empty(), "unused actions, remove them or use them:\n{}", problems.join("\n"));
}
