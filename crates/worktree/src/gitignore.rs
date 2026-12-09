// Trimmed from the `ignore` crate's gitignore module (MIT, Andrew Gallant); `spec/git.md` lists the rules.
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::path::PathBuf;

use exception::Exception;
use exception::exception;
use globset::Candidate;
use globset::GlobBuilder;
use globset::GlobSet;
use globset::GlobSetBuilder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Match {
    None,
    Ignore,
    Whitelist,
}

impl Match {
    pub(crate) fn is_ignore(self) -> bool {
        self == Match::Ignore
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Glob {
    is_whitelist: bool,
    is_only_dir: bool,
}

#[derive(Debug)]
pub(crate) struct Gitignore {
    set: GlobSet,
    root: PathBuf,
    globs: Vec<Glob>,
}

impl Gitignore {
    /// Paths are matched relative to `root`, the directory the rules apply to.
    pub(crate) fn new(root: &Path, contents: &str) -> Result<Self, Exception> {
        let root = strip_prefix(Path::new("./"), root).unwrap_or(root).to_path_buf();
        let mut builder = GlobSetBuilder::new();
        let mut globs = Vec::new();
        for line in contents.strip_prefix('\u{feff}').unwrap_or(contents).lines() {
            let Some((glob, pattern)) = parse_line(line) else { continue };
            let parsed = GlobBuilder::new(&pattern)
                .literal_separator(true)
                .backslash_escape(true)
                .allow_unclosed_class(true)
                .build()
                .map_err(|error| exception!(format!("invalid gitignore glob {line:?}"), source = error))?;
            builder.add(parsed);
            globs.push(glob);
        }
        Ok(Self { set: builder.build()?, root, globs })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.root
    }

    /// The last matching rule wins, as in git.
    pub(crate) fn matched(&self, path: impl AsRef<Path>, is_dir: bool) -> Match {
        if self.globs.is_empty() {
            return Match::None;
        }
        let path = path.as_ref();
        let stripped = self.strip(path);
        // Keep the name when stripping consumes the whole path, so an unanchored glob can match the root itself.
        let path = if stripped.as_os_str().is_empty() { path } else { stripped };
        for index in self.set.matches_candidate(&Candidate::new(path)).into_iter().rev() {
            let glob = self.globs[index];
            if !glob.is_only_dir || is_dir {
                return if glob.is_whitelist { Match::Whitelist } else { Match::Ignore };
            }
        }
        Match::None
    }

    fn strip<'a>(&self, path: &'a Path) -> &'a Path {
        let mut path = strip_prefix(Path::new("./"), path).unwrap_or(path);
        // A bare file name is already relative, and stripping it could eat part of the name.
        if self.root != Path::new(".")
            && path.as_os_str().as_bytes().contains(&b'/')
            && let Some(rest) = strip_prefix(&self.root, path)
        {
            path = strip_prefix(Path::new("/"), rest).unwrap_or(rest);
        }
        path
    }
}

/// Returns `None` for comments, blank lines and no-op lines.
fn parse_line(line: &str) -> Option<(Glob, String)> {
    if line.starts_with('#') {
        return None;
    }
    let line = trim_trailing_unescaped_spaces(line);
    let (line, is_whitelist, is_absolute) = if line.starts_with("\\!") || line.starts_with("\\#") {
        (&line[1..], false, line[1..].starts_with('/'))
    } else {
        let (line, is_whitelist) = line.strip_prefix('!').map_or((line, false), |rest| (rest, true));
        let (line, is_absolute) = line.strip_prefix('/').map_or((line, false), |rest| (rest, true));
        (line, is_whitelist, is_absolute)
    };
    // A bare `!` or `/` is a no-op in git, but would compile to a glob that matches everything.
    if line.is_empty() {
        return None;
    }
    let (line, is_only_dir) =
        line.strip_suffix('/').map_or((line, false), |rest| (rest.strip_suffix('\\').unwrap_or(rest), true));
    let mut pattern = line.to_owned();
    if !is_absolute && !line.contains('/') && !(pattern.starts_with("**/") || pattern == "**") {
        pattern = format!("**/{pattern}");
    }
    // `dir/**` matches what is inside `dir`, not `dir` itself.
    if pattern.ends_with("/**") {
        pattern.push_str("/*");
    }
    Some((Glob { is_whitelist, is_only_dir }, pattern))
}

fn trim_trailing_unescaped_spaces(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut last_space = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if i + 1 >= bytes.len() {
                    return line;
                }
                i += 2;
                last_space = None;
            }
            b' ' => {
                last_space.get_or_insert(i);
                i += 1;
            }
            _ => {
                last_space = None;
                i += 1;
            }
        }
    }
    &line[..last_space.unwrap_or(line.len())]
}

/// Strips whole leading components only: `/foo` is not a prefix of `/foobar`.
fn strip_prefix<'a>(prefix: &Path, path: &'a Path) -> Option<&'a Path> {
    let prefix = prefix.as_os_str().as_bytes();
    let rest = path.as_os_str().as_bytes().strip_prefix(prefix)?;
    if prefix.last().is_some_and(|&b| b != b'/') && rest.first().is_some_and(|&b| b != b'/') {
        return None;
    }
    Some(Path::new(OsStr::from_bytes(rest)))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::Gitignore;
    use super::Glob;
    use super::Match;
    use super::parse_line;
    use super::strip_prefix;
    use super::trim_trailing_unescaped_spaces;

    const ROOT: &str = "/home/foobar/rust/rg";

    fn matched(root: &str, contents: &str, path: &str, is_dir: bool) -> Match {
        Gitignore::new(Path::new(root), contents).unwrap().matched(path, is_dir)
    }

    #[test]
    fn ignores() {
        let cases = [
            (ROOT, "months", "months", false),
            (ROOT, "*.lock", "Cargo.lock", false),
            (ROOT, "*.rs", "src/main.rs", false),
            (ROOT, "src/*.rs", "src/main.rs", false),
            (ROOT, "/*.c", "cat-file.c", false),
            (ROOT, "/src/*.rs", "src/main.rs", false),
            (ROOT, "!src/main.rs\n*.rs", "src/main.rs", false),
            (ROOT, "foo/", "foo", true),
            (ROOT, "**/foo", "foo", false),
            (ROOT, "**/foo", "src/foo", false),
            (ROOT, "**/foo/**", "src/foo/bar", false),
            (ROOT, "**/foo/**", "wat/src/foo/bar/baz", false),
            (ROOT, "**/foo/bar", "foo/bar", false),
            (ROOT, "**/foo/bar", "src/foo/bar", false),
            (ROOT, "abc/**", "abc/x", false),
            (ROOT, "abc/**", "abc/x/y/z", false),
            (ROOT, "a/**/b", "a/b", false),
            (ROOT, "a/**/b", "a/x/y/b", false),
            (ROOT, r"\!xy", "!xy", false),
            (ROOT, r"\#foo", "#foo", false),
            (ROOT, "foo", "./foo", false),
            (ROOT, "target", "grep/target", false),
            (ROOT, "Cargo.lock", "./tabwriter-bin/Cargo.lock", false),
            (ROOT, "/foo/bar/baz", "./foo/bar/baz", false),
            (ROOT, "foo/", "xyz/foo", true),
            ("./src", "/llvm/", "./src/llvm", true),
            (ROOT, "node_modules/ ", "node_modules", true),
            (ROOT, "**/", "foo/bar", true),
            (ROOT, "path1/*", "path1/foo", false),
            (ROOT, ".a/b", ".a/b", false),
            ("./", ".a/b", ".a/b", false),
            (".", ".a/b", ".a/b", false),
            ("./.", ".a/b", ".a/b", false),
            (ROOT, "\\[", "[", false),
            (ROOT, "\\*", "*", false),
            (ROOT, "\\a", "a", false),
            (ROOT, "s*.rs", "sfoo.rs", false),
            (ROOT, "**", "foo.rs", false),
            (ROOT, "**/**/*", "a/foo.rs", false),
            (ROOT, "foo\\/", "foo", true),
            (ROOT, "\u{feff}bom", "bom", false),
            (ROOT, "before\r\nafter", "after", false),
            (ROOT, ".venv\n!", "a/.venv", false),
            (ROOT, "!\n*.tmp", "a/x.tmp", false),
            (ROOT, "/abs", "/home/foobar/rust/rg/abs", false),
        ];
        for (root, contents, path, is_dir) in cases {
            assert_eq!(matched(root, contents, path, is_dir), Match::Ignore, "{contents:?} on {path:?} in {root:?}");
        }
    }

    #[test]
    fn does_not_ignore() {
        let cases = [
            (ROOT, "amonths", "months", false),
            (ROOT, "monthsa", "months", false),
            (ROOT, "/src/*.rs", "src/grep/src/main.rs", false),
            (ROOT, "/*.c", "mozilla-sha1/sha1.c", false),
            (ROOT, "*.rs\n!src/main.rs", "src/main.rs", false),
            (ROOT, "foo/", "foo", false),
            (ROOT, "**/foo/**", "wat/src/afoo/bar/baz", false),
            (ROOT, "**/foo/**", "wat/src/fooa/bar/baz", false),
            (ROOT, "**/foo/bar", "foo/src/bar", false),
            (ROOT, "#foo", "#foo", false),
            (ROOT, "\n\n\n", "foo", false),
            (ROOT, "foo/**", "foo", true),
            ("./third_party/protobuf", "m4/ltoptions.m4", "./third_party/protobuf/csharp/src/x.config", false),
            (ROOT, "!/bar", "foo/bar", false),
            (ROOT, "*\n!**/", "foo", true),
            (ROOT, "src/*.rs", "src/grep/src/main.rs", false),
            (ROOT, "path1/*", "path2/path1/foo", false),
            (ROOT, "s*.rs", "src/foo.rs", false),
            (ROOT, "!", "a/x.tmp", false),
            (ROOT, "/", "a", false),
            (ROOT, "*.html", "foo.HTML", false),
            (ROOT, r#"*[\<\>\:\"\/\\\|\?\*]*"#, "folder/bar.txt", false),
            (ROOT, r#"*[\<\>\:\"\/\\\|\?\*]*"#, "foo.txt", false),
        ];
        for (root, contents, path, is_dir) in cases {
            assert!(!matched(root, contents, path, is_dir).is_ignore(), "{contents:?} on {path:?} in {root:?}");
        }
    }

    #[test]
    fn whitelist_wins_when_last() {
        assert_eq!(matched(ROOT, "*.rs\n!main.rs", "main.rs", false), Match::Whitelist);
        assert_eq!(matched(ROOT, "*.rs\n!main.rs", "lib.rs", false), Match::Ignore);
        assert_eq!(matched(ROOT, "*.rs", "README", false), Match::None);
    }

    #[test]
    fn root_directory() {
        for root in ["/home/andrew/foo", "src/foo", "./src/foo"] {
            assert!(matched(root, "foo/", root, true).is_ignore());
            assert_eq!(matched(root, "foo/", root, false), Match::None);
            assert!(matched(root, "foo/", &format!("{root}/foo"), true).is_ignore());
            assert_eq!(matched(root, "/foo/", root, true), Match::None);
            assert!(matched(root, "/foo/", &format!("{root}/foo"), true).is_ignore());
        }
    }

    #[test]
    fn empty_matcher_keeps_root() {
        let gitignore = Gitignore::new(Path::new(ROOT), "# only a comment\n").unwrap();
        assert_eq!(gitignore.path(), Path::new(ROOT));
        assert_eq!(gitignore.matched("anything", false), Match::None);
        assert_eq!(Gitignore::new(Path::new("./src"), "").unwrap().path(), Path::new("src"));
    }

    #[test]
    fn invalid_glob_is_an_error() {
        Gitignore::new(Path::new(ROOT), "a{b").unwrap_err();
    }

    #[test]
    fn parse_line_rewrites_patterns() {
        let plain = Glob { is_whitelist: false, is_only_dir: false };
        assert_eq!(parse_line("foo"), Some((plain, "**/foo".to_owned())));
        assert_eq!(parse_line("/foo"), Some((plain, "foo".to_owned())));
        assert_eq!(parse_line("a/b"), Some((plain, "a/b".to_owned())));
        assert_eq!(parse_line("**/a"), Some((plain, "**/a".to_owned())));
        assert_eq!(parse_line("abc/**"), Some((plain, "abc/**/*".to_owned())));
        assert_eq!(
            parse_line("!build/"),
            Some((Glob { is_whitelist: true, is_only_dir: true }, "**/build".to_owned()))
        );
        assert_eq!(parse_line(r"\!x"), Some((plain, "**/!x".to_owned())));
        assert_eq!(parse_line("# comment"), None);
        assert_eq!(parse_line("   "), None);
        assert_eq!(parse_line("!"), None);
        assert_eq!(parse_line("!/"), None);
    }

    #[test]
    fn trims_only_unescaped_trailing_spaces() {
        assert_eq!(trim_trailing_unescaped_spaces("foo  "), "foo");
        assert_eq!(trim_trailing_unescaped_spaces("foo\\ "), "foo\\ ");
        assert_eq!(trim_trailing_unescaped_spaces("foo\\   "), "foo\\ ");
        assert_eq!(trim_trailing_unescaped_spaces("foo\\"), "foo\\");
        assert_eq!(trim_trailing_unescaped_spaces("a b"), "a b");
        assert!(matched(ROOT, "foo\\   ", "foo ", false).is_ignore());
        assert!(!matched(ROOT, "foo\\   ", "foo", false).is_ignore());
    }

    #[test]
    fn strip_prefix_keeps_component_boundaries() {
        assert_eq!(strip_prefix(Path::new("/foo"), Path::new("/foo/bar")), Some(Path::new("/bar")));
        assert_eq!(strip_prefix(Path::new("/foo/"), Path::new("/foo/bar")), Some(Path::new("bar")));
        assert_eq!(strip_prefix(Path::new("/foo"), Path::new("/foobar")), None);
        assert_eq!(strip_prefix(Path::new("/foo"), Path::new("/foo")), Some(Path::new("")));
        assert_eq!(strip_prefix(Path::new("/x"), Path::new("/foo")), None);
    }
}
