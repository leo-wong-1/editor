//! Every icon the app draws, one const per SVG under `assets/icons`. Only the ones some code names end up in the
//! binary; `cargo lint` reports a const nothing uses, and a test here reports an SVG without a const.

use std::fmt;
use std::hash::Hash;
use std::hash::Hasher;

/// An SVG compiled into the binary, identified by its path under `assets/`.
#[derive(Clone, Copy)]
pub struct SvgIcon {
    path: &'static str,
    svg: &'static [u8],
}

/// Embeds `assets/icons/<name>.svg` once, in a `static`, so every copy of the const shares the same bytes.
macro_rules! icon {
    ($name:literal) => {{
        // The static must own the bytes: a const pointing at anonymous bytes gets its own copy in every crate using it.
        static SVG: [u8; include_bytes!(concat!("../../../assets/icons/", $name, ".svg")).len()] =
            *include_bytes!(concat!("../../../assets/icons/", $name, ".svg"));
        SvgIcon { path: concat!("icons/", $name, ".svg"), svg: &SVG }
    }};
}

impl SvgIcon {
    /// The icon's path under `assets/`, which identifies it.
    pub const fn path(self) -> &'static str {
        self.path
    }

    pub const fn svg(self) -> &'static [u8] {
        self.svg
    }
}

// Identity is the path; comparing the bytes would be slower for the same answer.
impl PartialEq for SvgIcon {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

impl Eq for SvgIcon {}

impl Hash for SvgIcon {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.path.hash(state);
    }
}

impl fmt::Debug for SvgIcon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.path)
    }
}

pub const ARROW_CIRCLE: SvgIcon = icon!("arrow_circle");
pub const ARROW_DOWN: SvgIcon = icon!("arrow_down");
pub const ARROW_LEFT: SvgIcon = icon!("arrow_left");
pub const ARROW_RIGHT: SvgIcon = icon!("arrow_right");
pub const ARROW_UP: SvgIcon = icon!("arrow_up");
pub const ARROW_UP_RIGHT: SvgIcon = icon!("arrow_up_right");
pub const BACKSPACE: SvgIcon = icon!("backspace");
pub const BOLT_FILLED: SvgIcon = icon!("bolt_filled");
pub const BOLT_OUTLINED: SvgIcon = icon!("bolt_outlined");
pub const BOOKMARK: SvgIcon = icon!("bookmark");
pub const BOX: SvgIcon = icon!("box");
pub const BOX_OPEN: SvgIcon = icon!("box_open");
pub const CASE_SENSITIVE: SvgIcon = icon!("case_sensitive");
pub const CHAT: SvgIcon = icon!("chat");
pub const CHECK: SvgIcon = icon!("check");
pub const CHEVRON_DOWN: SvgIcon = icon!("chevron_down");
pub const CHEVRON_DOWN_UP: SvgIcon = icon!("chevron_down_up");
pub const CHEVRON_RIGHT: SvgIcon = icon!("chevron_right");
pub const CHEVRON_UP: SvgIcon = icon!("chevron_up");
pub const CHEVRON_UP_DOWN: SvgIcon = icon!("chevron_up_down");
pub const CIRCLE: SvgIcon = icon!("circle");
pub const CLOSE: SvgIcon = icon!("close");
pub const CODE: SvgIcon = icon!("code");
pub const COMMAND: SvgIcon = icon!("command");
pub const CONTROL: SvgIcon = icon!("control");
pub const COPY: SvgIcon = icon!("copy");
pub const DASH: SvgIcon = icon!("dash");
pub const DELETE: SvgIcon = icon!("delete");
pub const DIFF: SvgIcon = icon!("diff");
pub const DIFF_SPLIT: SvgIcon = icon!("diff_split");
pub const DIFF_SPLIT_AUTO: SvgIcon = icon!("diff_split_auto");
pub const DIFF_UNIFIED: SvgIcon = icon!("diff_unified");
pub const ELLIPSIS_VERTICAL: SvgIcon = icon!("ellipsis_vertical");
pub const ENVELOPE: SvgIcon = icon!("envelope");
pub const ESCAPE: SvgIcon = icon!("escape");
pub const EXPAND_DOWN: SvgIcon = icon!("expand_down");
pub const EXPAND_UP: SvgIcon = icon!("expand_up");
pub const EXPAND_VERTICAL: SvgIcon = icon!("expand_vertical");
pub const EYE: SvgIcon = icon!("eye");
pub const FILE_DOC: SvgIcon = icon!("file_doc");
pub const FILE_GIT: SvgIcon = icon!("file_git");
pub const FILE_IGNORED: SvgIcon = icon!("file_ignored");
pub const FILE_LOCK: SvgIcon = icon!("file_lock");
pub const FILE_MULTIPLE: SvgIcon = icon!("file_multiple");
pub const FILE_TREE: SvgIcon = icon!("file_tree");
pub const FILTER: SvgIcon = icon!("filter");
pub const FIT_TO_SCREEN: SvgIcon = icon!("fit_to_screen");
pub const FOLDER_INCLUDE: SvgIcon = icon!("folder_include");
pub const FOLDER_OPEN: SvgIcon = icon!("folder_open");
pub const FOLDER_SEARCH: SvgIcon = icon!("folder_search");
pub const GIT_BRANCH: SvgIcon = icon!("git_branch");
pub const GIT_BRANCH_PLUS: SvgIcon = icon!("git_branch_plus");
pub const GIT_COMMIT: SvgIcon = icon!("git_commit");
pub const GIT_GRAPH: SvgIcon = icon!("git_graph");
pub const GIT_WORKTREE: SvgIcon = icon!("git_worktree");
pub const HASH: SvgIcon = icon!("hash");
pub const HISTORY_RERUN: SvgIcon = icon!("history_rerun");
pub const IMAGE: SvgIcon = icon!("image");
pub const INFO: SvgIcon = icon!("info");
pub const LIBRARY: SvgIcon = icon!("library");
pub const LIST_TREE: SvgIcon = icon!("list_tree");
pub const LOAD_CIRCLE: SvgIcon = icon!("load_circle");
pub const MAGNIFYING_GLASS: SvgIcon = icon!("magnifying_glass");
pub const MAXIMIZE: SvgIcon = icon!("maximize");
pub const MAXIMIZE_ALT: SvgIcon = icon!("maximize_alt");
pub const MINIMIZE: SvgIcon = icon!("minimize");
pub const OPTION: SvgIcon = icon!("option");
pub const PAGE_DOWN: SvgIcon = icon!("page_down");
pub const PAGE_UP: SvgIcon = icon!("page_up");
pub const PIN: SvgIcon = icon!("pin");
pub const PLAY_FILLED: SvgIcon = icon!("play_filled");
pub const PLAY_OUTLINED: SvgIcon = icon!("play_outlined");
pub const PLUS: SvgIcon = icon!("plus");
pub const REGEX: SvgIcon = icon!("regex");
pub const REPLACE: SvgIcon = icon!("replace");
pub const REPLACE_ALL: SvgIcon = icon!("replace_all");
pub const REPLACE_NEXT: SvgIcon = icon!("replace_next");
pub const REPLY_ARROW_RIGHT: SvgIcon = icon!("reply_arrow_right");
pub const RERUN: SvgIcon = icon!("rerun");
pub const RETURN: SvgIcon = icon!("return");
pub const SERVER: SvgIcon = icon!("server");
pub const SHIFT: SvgIcon = icon!("shift");
pub const SPACE: SvgIcon = icon!("space");
pub const SPARKLE: SvgIcon = icon!("sparkle");
pub const SPLIT_DOWN: SvgIcon = icon!("split_down");
pub const SPLIT_RIGHT: SvgIcon = icon!("split_right");
pub const SQUARE_DOT: SvgIcon = icon!("square_dot");
pub const SQUARE_MINUS: SvgIcon = icon!("square_minus");
pub const SQUARE_PLUS: SvgIcon = icon!("square_plus");
pub const STOP: SvgIcon = icon!("stop");
pub const TAB: SvgIcon = icon!("tab");
pub const TERMINAL: SvgIcon = icon!("terminal");
pub const TERMINAL_ALT: SvgIcon = icon!("terminal_alt");
pub const THIS_WINDOW: SvgIcon = icon!("this_window");
pub const TRASH: SvgIcon = icon!("trash");
pub const UNDO: SvgIcon = icon!("undo");
pub const UNPIN: SvgIcon = icon!("unpin");
pub const WARNING: SvgIcon = icon!("warning");
pub const WHOLE_WORD: SvgIcon = icon!("whole_word");
pub const X_CIRCLE: SvgIcon = icon!("x_circle");

/// File and folder icons for panels, tabs and pickers (`file_icons` crate).
pub mod file {
    use super::SvgIcon;

    pub const ASTRO: SvgIcon = icon!("file_icons/astro");
    pub const AUDIO: SvgIcon = icon!("file_icons/audio");
    pub const BALLERINA: SvgIcon = icon!("file_icons/ballerina");
    pub const BOOK: SvgIcon = icon!("file_icons/book");
    pub const BUN: SvgIcon = icon!("file_icons/bun");
    pub const C: SvgIcon = icon!("file_icons/c");
    pub const CAIRO: SvgIcon = icon!("file_icons/cairo");
    pub const CHEVRON_DOWN: SvgIcon = icon!("file_icons/chevron_down");
    pub const CHEVRON_RIGHT: SvgIcon = icon!("file_icons/chevron_right");
    pub const CODE: SvgIcon = icon!("file_icons/code");
    pub const COFFEESCRIPT: SvgIcon = icon!("file_icons/coffeescript");
    pub const CPP: SvgIcon = icon!("file_icons/cpp");
    pub const CSS: SvgIcon = icon!("file_icons/css");
    pub const DART: SvgIcon = icon!("file_icons/dart");
    pub const DATABASE: SvgIcon = icon!("file_icons/database");
    pub const DIFF: SvgIcon = icon!("file_icons/diff");
    pub const DOCKER: SvgIcon = icon!("file_icons/docker");
    pub const EDITORCONFIG: SvgIcon = icon!("file_icons/editorconfig");
    pub const ELIXIR: SvgIcon = icon!("file_icons/elixir");
    pub const ELM: SvgIcon = icon!("file_icons/elm");
    pub const ERLANG: SvgIcon = icon!("file_icons/erlang");
    pub const ESLINT: SvgIcon = icon!("file_icons/eslint");
    pub const FILE: SvgIcon = icon!("file_icons/file");
    pub const FOLDER: SvgIcon = icon!("file_icons/folder");
    pub const FOLDER_OPEN: SvgIcon = icon!("file_icons/folder_open");
    pub const FONT: SvgIcon = icon!("file_icons/font");
    pub const FSHARP: SvgIcon = icon!("file_icons/fsharp");
    pub const GIT: SvgIcon = icon!("file_icons/git");
    pub const GITLAB: SvgIcon = icon!("file_icons/gitlab");
    pub const GLEAM: SvgIcon = icon!("file_icons/gleam");
    pub const GO: SvgIcon = icon!("file_icons/go");
    pub const GRAPHQL: SvgIcon = icon!("file_icons/graphql");
    pub const HASKELL: SvgIcon = icon!("file_icons/haskell");
    pub const HCL: SvgIcon = icon!("file_icons/hcl");
    pub const HELM: SvgIcon = icon!("file_icons/helm");
    pub const HEROKU: SvgIcon = icon!("file_icons/heroku");
    pub const HTML: SvgIcon = icon!("file_icons/html");
    pub const IMAGE: SvgIcon = icon!("file_icons/image");
    pub const INFO: SvgIcon = icon!("file_icons/info");
    pub const JAVA: SvgIcon = icon!("file_icons/java");
    pub const JAVASCRIPT: SvgIcon = icon!("file_icons/javascript");
    pub const JULIA: SvgIcon = icon!("file_icons/julia");
    pub const JUPYTER: SvgIcon = icon!("file_icons/jupyter");
    pub const KDL: SvgIcon = icon!("file_icons/kdl");
    pub const KOTLIN: SvgIcon = icon!("file_icons/kotlin");
    pub const LOCK: SvgIcon = icon!("file_icons/lock");
    pub const LUA: SvgIcon = icon!("file_icons/lua");
    pub const LUAU: SvgIcon = icon!("file_icons/luau");
    pub const METAL: SvgIcon = icon!("file_icons/metal");
    pub const NIM: SvgIcon = icon!("file_icons/nim");
    pub const NIX: SvgIcon = icon!("file_icons/nix");
    pub const OCAML: SvgIcon = icon!("file_icons/ocaml");
    pub const ODIN: SvgIcon = icon!("file_icons/odin");
    pub const PHOENIX: SvgIcon = icon!("file_icons/phoenix");
    pub const PHP: SvgIcon = icon!("file_icons/php");
    pub const PRETTIER: SvgIcon = icon!("file_icons/prettier");
    pub const PRISMA: SvgIcon = icon!("file_icons/prisma");
    pub const PUPPET: SvgIcon = icon!("file_icons/puppet");
    pub const PYTHON: SvgIcon = icon!("file_icons/python");
    pub const R: SvgIcon = icon!("file_icons/r");
    pub const REACT: SvgIcon = icon!("file_icons/react");
    pub const ROC: SvgIcon = icon!("file_icons/roc");
    pub const RUBY: SvgIcon = icon!("file_icons/ruby");
    pub const RUST: SvgIcon = icon!("file_icons/rust");
    pub const SASS: SvgIcon = icon!("file_icons/sass");
    pub const SCALA: SvgIcon = icon!("file_icons/scala");
    pub const SETTINGS: SvgIcon = icon!("file_icons/settings");
    pub const SURREALQL: SvgIcon = icon!("file_icons/surrealql");
    pub const SWIFT: SvgIcon = icon!("file_icons/swift");
    pub const TCL: SvgIcon = icon!("file_icons/tcl");
    pub const TERMINAL: SvgIcon = icon!("file_icons/terminal");
    pub const TERRAFORM: SvgIcon = icon!("file_icons/terraform");
    pub const TOML: SvgIcon = icon!("file_icons/toml");
    pub const TYPESCRIPT: SvgIcon = icon!("file_icons/typescript");
    pub const V: SvgIcon = icon!("file_icons/v");
    pub const VIDEO: SvgIcon = icon!("file_icons/video");
    pub const VYPER: SvgIcon = icon!("file_icons/vyper");
    pub const WGSL: SvgIcon = icon!("file_icons/wgsl");
    pub const YAML: SvgIcon = icon!("file_icons/yaml");
    pub const ZIG: SvgIcon = icon!("file_icons/zig");
}

/// Silhouettes that knock out the background under an icon decoration, emulating a stroke.
pub mod knockout {
    use super::SvgIcon;

    pub const DOT_BG: SvgIcon = icon!("knockouts/dot_bg");
    pub const DOT_FG: SvgIcon = icon!("knockouts/dot_fg");
    pub const TRIANGLE_BG: SvgIcon = icon!("knockouts/triangle_bg");
    pub const TRIANGLE_FG: SvgIcon = icon!("knockouts/triangle_fg");
    pub const X_BG: SvgIcon = icon!("knockouts/x_bg");
    pub const X_FG: SvgIcon = icon!("knockouts/x_fg");
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;

    #[test]
    fn consts_carry_their_path_and_bytes() {
        assert_eq!(CHECK.path(), "icons/check.svg");
        assert_eq!(CHECK.svg(), include_bytes!("../../../assets/icons/check.svg"));
        assert_eq!(file::RUST.path(), "icons/file_icons/rust.svg");
        assert_eq!(knockout::X_FG.path(), "icons/knockouts/x_fg.svg");
    }

    /// Every SVG under `assets/icons` has a const in this file, so the folder holds only what ships.
    #[test]
    fn every_icon_file_has_a_const() {
        let source = include_str!("icons.rs");
        let icons = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/icons"));
        let mut missing = Vec::new();
        let mut dirs = vec![icons.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display())) {
                let path = entry.expect("the entry is read").path();
                if path.is_dir() {
                    dirs.push(path);
                } else if let Some(name) =
                    path.strip_prefix(icons).expect("walked under icons").to_str().and_then(|p| p.strip_suffix(".svg"))
                    && !source.contains(&format!("icon!(\"{name}\")"))
                {
                    missing.push(name.to_owned());
                }
            }
        }
        assert!(missing.is_empty(), "no const in crates/icons for: {missing:?}");
    }

    #[test]
    fn identity_is_the_path() {
        assert_eq!(CHECK, SvgIcon { path: "icons/check.svg", svg: b"" });
        assert_ne!(CHECK, CLOSE);
        assert_eq!(format!("{CHECK:?}"), "icons/check.svg");
    }
}
