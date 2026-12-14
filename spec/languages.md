# Languages

- Module layering in `language`, with no use going back up: leaf types (`file`,
  `char_classifier`, `text_diff`, `language_settings`, `task_context`,
  `language_config`, `language_name`, `code_label`, `highlight_map`,
  `server_status`) →
  `language_registry` → `lexer_tokens` → `buffer`.
  There is no `language_core` crate: nothing used it without `language`.
  Settings are data and know nothing about
  buffers: a buffer caches its language's settings, refreshed when the
  language or file changes (`Buffer::settings`, no lookup), and resolves an
  embedded language's with `settings_at` (same on `BufferSnapshot`).
- There is no tree-sitter: no grammars, queries (`.scm`), syntax tree, syntax
  layers or background parse. Everything syntactic comes from the in-tree lexer
  (`lexer.md`, "Lexer tokens" below) or a language server. What that changed:
  - Outline, breadcrumbs and symbol navigation come from LSP document symbols.
    Without a server only Markdown has an outline (its headings); CSS, HTML,
    JSON and YAML have none.
  - Expand/shrink selection (`SelectLargerSyntaxNode`), unwrap, move to
    enclosing start/end and hover's fallback range grow through
    `BufferSnapshot::enclosing_range`: the highlighted token, the string or
    comment, each bracket pair without then with its brackets, the buffer.
    Select next/previous sibling is removed.
  - Text objects and "fold function bodies" are removed; folding is by indent.
  - A diagnostics excerpt grows to the largest enclosing bracket pair under 32
    rows (was: the enclosing outline item or statement).
  - Test-code detection (hide tests in find references) is lexical:
    `BufferSnapshot::test_item_ranges`, from a test attribute to the end of
    the item's first `{}` block or `;`.
  - Runnables are found by each language scanning the text (`tasks.md`).
  - Embedded languages are those the lexer embeds (Markdown fences, HTML
    `<script>`/`<style>`): `language_at`, `language_scope_at` and
    `settings_at` resolve them through the registry by grammar name.
    Injections by query (SQL or regex in a Go/JS
    string, SQL comments in Python, Markdown inline) are gone, and with them
    the Markdown-Inline language.
  - The `edctl syntax-tree` and `highlights` commands are removed.
- Language settings: each language's complete `LanguageSettings` is a
  function in its own module in `crates/languages/src` (e.g. `rust::settings()`;
  Diff, Env, Git Commit, Log and Plain Text have small modules of their own),
  registered with the language. There is no global default to override and no
  merging, so a language's settings are read in one place. Languages that share
  settings call the same function (JSON/JSONC, TypeScript/TSX/JavaScript,
  Go Mod/Go Work). Buffers without a
  registered language use `LanguageSettings::fallback()` (in `language`).
  - Per-language fields are only those a language may need to differ in: tab
    size, hard tabs, soft wrap (off or at the editor width), preferred line
    length, wrap guides, formatter (auto or a language server), code actions on
    format, trailing whitespace / final newline on save, LSP document
    symbols or none, on-type formatting,
    auto-indent on paste, and word completions (fallback or disabled). The
    types live in `language::language_settings`; there is no
    `settings_content` crate.
  - Everything else is fixed: inlay hints, indent guides and LSP completion
    options are constants in `language::language_settings`; the rest is inlined
    where used. Files are always formatted on save (save-without-format still
    skips it); there are no external-command formatters or modifications-only
    formatting. Soft-wrapped lines keep the original line's indentation. Indent
    guides use indent-aware colors with no background. Whitespace is drawn
    only inside selections. Auto-indent follows brackets. LSP completions
    replace the text after the cursor only when the completion ends with it.
    LSP folding ranges are off. Other always-on behaviour with no setting: comment/list continuation,
    list indent on tab, autoclose and auto-surround, linked edits, completions
    on input and their documentation, word diff, language tasks (LSP tasks
    preferred), and language servers.
  - JSX tag auto-close applies to languages whose `config.toml` sets
    `jsx_tag_auto_close = true` (JavaScript, TSX); there is no setting. Typing
    the `>` of an opening tag inserts its closing tag at once when more tags
    of that name open than close in the file (a fragment `<>` is always
    closed). Counting by name, not by nesting, is the trade-off for not
    having a tree.
  - Extra file globs that select a language before path suffixes (`tsconfig*.json`
    → JSONC, `.env.*` → Env, agent rule files → Markdown) are registered with the
    language's settings. `config.toml` carries no settings (tab size, hard tabs,
    soft wrap, auto-indent on paste).
  - There are no per-language task variables, so the Rust run/target-dir and
    Python test-runner overrides are gone.
- One language, one file: everything for a language lives in
  `crates/languages/src`. Its module (`rust.rs`) has a `languages()` function
  returning its `LanguageDef`s: LSP adapters, task
  context, manifest name, settings and extra file globs.
  Its data lives in `crates/languages/config/{lang}.toml` (`rust.toml`),
  compiled in with `include_str!`, so a missing file
  is a build error and no build script or embed crate is needed. `languages::init` is the
  single place that lists the modules and registers every definition.
  - Modules that cover several languages return them all (Go/Go Mod/Go Work,
    JSON/JSONC, Terraform/Terraform Vars, TSX/TypeScript/JavaScript).
  - Semantic token rules are the `semantic_token_rules` array in `config.toml`
    (`configuration.md`), not a separate file.
  - A language's lexer grammar is the one named like it (or aliased to its
    name); `config.toml` has no `grammar` key.
  - `config.toml` (`LanguageConfig`) is what the lexer cannot know: file
    matching, comment delimiters, autoclose/surround pairs, indent patterns,
    per-scope overrides, word characters, semantic token rules. Outdent rules are only
    `decrease_indent_patterns`; a block comment is always the
    `{ start, prefix, end, tab_size }` table. There are no hidden languages:
    every registered language is listed in the selector.
- One `LanguageRegistry` per process, a gpui global set at startup
  (`LanguageRegistry::global(cx)`), like `Fs::global(cx)`. There is no
  `AppState`: nothing threads the registry or the fs through workspace
  constructors or open functions.
  - Nothing is loaded lazily: `languages::init` parses every config and
    registers every language and LSP adapter once at startup, before any
    project or buffer exists. The registry holds built `Arc<Language>`s and
    every lookup (`language_for_name`, `language_for_name_or_extension`,
    `language_for_file`, `language_for_file_path`) is synchronous and
    returns `Option<Arc<Language>>`. File matching (longest path suffix, user
    `file_types` globs first, then the first line) runs over the languages
    themselves.
  - A buffer gets its language in the turn it is added to the buffer store
    (`LspStore::on_buffer_added`), so it is never shown unhighlighted first.
  - Registering after startup is not supported: there is no registry
    version, change subscription or re-detection of open buffers' languages.
- Outlines use LSP document symbols by default
  (`lsp_document_symbols: true`); Markdown sets it to `false` because there is
  no Markdown language server, and its `#` headings make up the outline
  (nested by level, each to the next heading that is not deeper). LSP symbols are fetched per buffer, so in a multibuffer refreshing one
  file never cancels another file's pending fetch.
- Diff, Git Commit, Go Mod, Go Work, Terraform, Terraform Vars and TOML are
  still registered languages (file matching, comments, brackets, gopls for Go
  Mod/Work, terraform-ls for Terraform, tombi for TOML, Diff's
  keep-trailing-whitespace settings, the Git Commit editor). Git Commit, Go
  Mod and Go Work have no lexer grammar, so they are not highlighted and get
  no scopes, brackets or auto-indent from one.
- Log is a registered language (`.log`, the `log` grammar of `lexer.md`), so
  it can be picked in the language selector; saving keeps trailing whitespace
  and the final line as they are. The ed log (`ed::OpenLog`) and the LSP log
  open with it selected; the LSP log's RPC trace is JSON and its server info
  has no language.
- The ed log and the LSP log open as a tab in the active pane, never in a
  split. There is one LSP log tab per workspace: opening it again activates it.
- TOML's language server is `tombi` (`tombi lsp`). It provides formatting
  (the TOML formatter under `"auto"`), lint diagnostics, completions and schema
  validation; configuration comes from the project's `tombi.toml` /
  `[tool.tombi]`. tombi defaults to TOML v1.0.0 and has no CLI or
  initialization option for the version, so this repo's root `tombi.toml`
  sets `toml-version = "v1.1.0"` (the lexer accepts 1.1 syntax).
- Terraform (`.tf`) and Terraform Vars (`.tfvars`) use `terraform-ls`
  (`terraform-ls serve`, from `PATH` only) with LSP language ids `terraform`
  and `terraform-vars`. It provides completions, navigation, references,
  hover, diagnostics, document symbols (the outline) and formatting (the
  formatter under `"auto"`). Resource references only resolve once
  terraform-ls has the provider schema, which needs `terraform` on `PATH` and
  providers installed for the host platform (`terraform init`).
  terraform-ls has no definition for indexed references such as
  `module.x["k"]`, so the adapter opts into the definition symbol fallback
  below with label `"x"` (its workspace symbols are named `module "x"`).
  Other HCL files (`.hcl`, stacks, tests) are not
  registered and stay Plain Text.
- Definition symbol fallback (`LspAdapter::definition_symbol_label`, opt-in,
  project-level so cmd-hover links and go to definition both get it): when an
  adapter's server returns no definition, the word under the cursor is looked
  up with workspace symbols, and the one symbol from that server whose name
  ends with the adapter's label is the definition. Symbols in the current
  file's directory win; any ambiguity yields nothing (then the editor falls
  back to references).
- Language server command override: `<worktree root>/.ed/lsp.json` maps a
  server name (`terraform-ls`, `tsgo`, `biome`, `ty`, `ruff`, ...) to the full
  argv that starts it, e.g.
  `{"terraform-ls": ["container", "machine", "run", "-i", "--", "terraform-ls", "serve"]}`.
  This is how a server runs somewhere else (a container, another host) as
  long as paths match the host's.
  - It replaces only the launch: the adapter still supplies initialization
    options, settings and quirks, so the command must be that server (any
    build or location), not a different implementation.
  - A listed server skips the adapter's own lookup entirely (`PATH`,
    `node_modules/.bin`, `.venv`, `npx`, `uvx`); there is no fallback, and a
    command that fails to start is reported as the server's failure. Unlisted
    servers are unchanged.
  - The command runs without a shell in the worktree root with the project's
    shell environment; a bare program name is resolved on the shell `PATH`.
  - An overridden server is sent a null `processId`, since the editor's pid
    means nothing where the server runs and servers that watch their parent
    (tsgo) would exit.
  - The file is read each time a server starts and isn't watched: restart the
    server after editing it. A missing file means no overrides; an invalid one
    fails every server start in that worktree. It is not validated against
    trust: opening a project runs the commands its `.ed/lsp.json` names.
- rust-analyzer's check runs `cargo clippy`. Clippy's Cargo-group lints
  (`wildcard_dependencies`, etc.) have no span and are reported at line 1 of
  the clippy config, once per crate and target. rust-analyzer drops
  diagnostics for files outside its VFS, and a virtual workspace root isn't in
  it, so the adapter adds the worktree root's `clippy.toml` / `.clippy.toml`
  (absolute paths) to `vfs.extraIncludes`. Exact duplicate diagnostics in a
  publish are collapsed to one. These warnings show in the diagnostics pane
  under the clippy config, not at the offending `Cargo.toml` line.
- rust-analyzer is told the client supports `experimental.snippetTextEdit`
  (a text edit with `insertTextFormat: 2`), so its assists mark where the
  cursor goes; `lsp_types::Edit` reads that shape as a snippet edit
  (`editor.md`, rename after extract).
- rust-analyzer re-runs its check only on `didSave`, so a change made on disk
  (an agent, `git checkout`) would leave cargo diagnostics stale. The editor
  sends `rust-analyzer/runFlycheck` for the workspace when a buffer reloads
  from disk or an unopened, non-ignored `.rs` file changes, debounced 1s per
  server so a burst is one check. Manual saves keep the immediate `didSave`
  path. Not covered: a dirty buffer whose file changed on disk (it doesn't
  reload), and `Cargo.toml`, which rust-analyzer reloads itself.
- Fish (`.fish`, a `fish` shebang) is a registered language with no language
  server or tasks: `# ` comments, bracket and quote autoclose, and indent after
  a block opener (`function`, `if`, `else`, `switch`, `case`, `for`, `while`,
  `begin`) back out at `end`, `else` and `case`. `case` lines sit at the
  `switch`'s level, not one in as `fish_indent` puts them: a line pattern
  cannot tell the first `case` from the next, the same trade-off as Shell
  Script's `case`.
- CSV is not a registered language: `.csv` opens as Plain Text and gets the
  `csv` grammar's column colours by file name (`lexer.md`).
- C and C++ are not registered languages (no clangd, comments, brackets or
  per-language settings): their files open as Plain Text and are highlighted
  by the lexer grammar their file name selects (below).
- SQL, Dockerfile, JSDoc, Regex and the hidden Zed Keybind Context
  languages are removed. Their files open as Plain Text and are
  highlighted the same way where a lexer grammar exists.
- A buffer's language comes only from its file (name/extension, first
  line) or a manual pick in the language selector. Untitled buffers
  are never detected from their contents (no ML detection, no
  `language_detection` setting) and stay Plain Text until saved or picked.
- The status bar language button and the language selector follow the buffer
  under the cursor, including in multi-buffer views (diffs, commits), and act
  on the pane shown in the current mode (the history pane in Git History).
- Nothing is parsed when a buffer loads: it is lexed the first time something
  asks about its syntax (drawing it, a scope lookup, an edit's auto-indent),
  so bulk loads that are never shown (project search, multi-file diffs) cost
  nothing. There is no "reparsed" event: syntax changes with the text
  (`Edited`) or the language (`LanguageChanged`), and whatever follows syntax
  listens to those two. `non_text_state_update_count` counts only what the
  text version does not (language, syntax override, settings, diagnostics,
  capability, file), so its readers compare the text version too.
- Comment keyword: a `TODO` that opens a comment (`// TODO`, `# TODO(me)`,
  `<!-- TODO`: only the comment marker and spaces before it, whole word, upper
  case) is highlighted as `comment.todo` in every language. A `TODO` later in
  the comment is not, and neither is one in a doc comment (`comment.doc`): the
  rule is narrow so that only the first bytes of each plain comment are read. It is one pass over the highlight runs
  (`Runs` in `language::lexer_tokens`), not a per-language rule, so it covers
  every grammar, including HTML comments in Markdown. There is no keyword list and no setting.
  - Semantic token rules do not map `comment` tokens, since their style would
    paint over the keyword; the lexer already colours comments.
- Lexer tokens (`language::lexer_tokens`): a buffer whose language has a
  grammar in the in-tree lexer (`lexer.md`, looked up by language name; every
  registered language but Go Mod, Go Work, Git Commit and Plain Text) is lexed once
  per version, and that pass answers everything syntactic:
  - highlights, with the comment keyword; semantic tokens layer on top.
    Drawing borrows the cached runs (`BufferChunks` holds the slice and an
    index, no copy per iterator or seek). `Language::highlight_text` (labels,
    Markdown code blocks) lexes for the runs alone and builds nothing else.
  - string/comment/element scope (`language_scope_at`): the token class at
    the offset picks the `string`, `comment` or `element` (class text: JSX
    children, only where `config.toml` has that override) scope, so
    `config.toml` overrides and `not_in` apply. A string
    scope excludes its two ends, a comment or element scope includes them.
  - spell check ranges: strings, comments and
    text without escape sequences, and names after a `defines` word (`spellcheck.md`).
  - bracket pairs: the grammar's `brackets`, paired
    by nesting over the whole buffer, never inside strings or comments.
    Pairs never cross and each stores its parent, so the pairs overlapping a
    range are found in O(log pairs + nesting depth + matches).
    Not pairs any more: `<` `>`, Rust's closure `|` `|`, and quotes.
  - auto-indent: a line keeps the indent of the
    line before, one more inside a bracket opened on it (closed or not) or
    after a line matching `increase_indent_pattern`; a line that closes a
    bracket returns to the line that opened it, and one matching a decrease
    pattern goes one level out. Nothing else indents (`lexer.md`).
  - embedded parts, Markdown headings and tag names (for the items above the
    list: embedded languages, the heading outline, JSX auto-close).
  - The tokens live in a cell the buffer shares with its snapshots, filled
    on the first read. Every change to the text (`Buffer::text_mut`: edit,
    undo, redo, fast-forward) or to the grammar gives the buffer an empty
    cell, so a snapshot keeps the tokens of its own version (auto-indent
    reads the text before and after an edit) and nothing compares versions.
    No incremental state. Buffers over 1 MiB are not lexed:
    no highlights, scopes, brackets or auto-indent.
  - Auto-indent is computed and applied synchronously as the outermost
    transaction of an edit ends, inside that transaction: the indent is undone
    with the edit that asked for it and `Edited` is emitted once; there is no
    pending indent to wait for. Accepted cost: a very large each-line paste
    indents on the main thread without a time bound.
  - A grammar forced with `Buffer::set_syntax`, or picked by file name for a
    buffer without a language, only highlights.
- Highlighting without a language: a buffer whose language has no grammar by
  its name (Plain Text, Go Mod, ...) or that has no language gets the lexer
  grammar named by its file name, then its extension, then the interpreter of
  a `#!` first line (each matched against grammar names and aliases, ignoring
  case); there is no separate fallback highlighter. Such a buffer is only
  highlighted (no scopes, brackets or indent from the grammar).
  - A single file opened on its own (the file is its own worktree root) is
    detected by its file name like any other file.
  - The status bar language button shows the grammar's name (e.g. "lua") when
    a buffer has no language or is Plain Text.
  - Markdown code fences and HTML `<script>`/`<style>` are lexed by the named
    grammar inside the host's pass (`lexer.md`, embedding); a fence naming no
    bundled grammar stays plain.
  - Search query inputs (buffer search, project search, text finder) are
    highlighted with the `regex` grammar while regex mode is on
    (`Buffer::set_syntax`), and stay unhighlighted otherwise.
  - LSP semantic tokens layer on top as usual.
- HTML uses `vscode-html-language-server` (from `vscode-langservers-extracted`),
  started with `--stdio` and `provideFormatter: true`.
- Jupyter notebooks and integrated REPL execution are removed, including kernel
  management, remote kernel launching, execution controls, settings, and shortcuts.
- Python source editing remains supported. `.ipynb` files open as ordinary text.
- Python tooling is uv-only:
  - The only Python language servers are `ty` (types, completions) and `ruff`
    (lint, format, organize imports); both run by default and `ruff` is the
    formatter. pyright, basedpyright and pylsp are removed.
  - Each resolves from the worktree's `.venv/bin`, then `PATH`, then
    `uvx <tool> server` (latest release from uv's cache).
  - There is no toolchain/virtual-environment discovery, selector, status bar
    item or persisted toolchain. The only environment ed knows is `.venv` at
    the worktree root; ty finds it on its own.
  - Built-in Python tasks (run file/module/selection, pytest) run
    through `uv run python …` from the worktree root.
  - `terminal.detect_venv` (bool, default true): terminals and tasks opened in a
    worktree with a `.venv` get `VIRTUAL_ENV` set and `.venv/bin` prepended to
    `PATH`; no activation script is run.
- Messages to a language server (requests, responses, notifications) are written
  in the order they were sent, through one queue. Notifications are serialized
  lazily but never overtake an earlier request, so e.g. a formatting request
  always sees the document version from the `didChange` sent before it.
- A language server message that offers no actions is not shown again while a
  notification with the same server, level and message is still visible.
- A completion request tells each server about a trigger character only if
  that server registered it; other servers get an invoked completion.
- A failed LSP request is logged once, by `LspStore::request_lsp`, and only
  when it is a fault: no answer (timeout, dead connection, malformed response)
  or a JSON-RPC protocol error (parse error, invalid request, method not found,
  invalid params), decided by error type and code, never message text. A
  server's own error answer is not logged (terraform-ls answers "no definition
  here" with one); it shows in the LSP log's RPC trace.
- The `lsp` crate exposes only its own client types (`LanguageServer`,
  `LanguageServerId`, ...); protocol types are imported from `lsp_types`
  directly, not re-exported through `lsp`.
- Client-capability strings in `lsp_types` (resolve properties, item defaults)
  are `Cow<'static, str>`, not `&'static str`: `Request::Params` must be
  `DeserializeOwned`, and `Cow` still lets `initialize` send literals unallocated.
- `initialize` sends the workspace as `workspaceFolders` plus `rootUri` (for
  servers that predate workspace folders); the long-deprecated `rootPath` is
  not sent.
- `editor::RestartLanguageServer` restarts the servers relevant to the current
  buffer, including servers previously stopped with `editor::StopLanguageServer`.
- The status-bar LSP menu keeps a stopped server listed as "Stopped" under the
  worktree it last ran in, so "Restart Server" and "Restart All Servers" stay
  reachable after stopping one or all servers.
- JSON schemas are not bundled. json-language-server downloads the SchemaStore
  schemas for `tsconfig*.json` and `package.json` itself on each start (no
  schema completion/validation offline); JSONC files get an inline
  trailing-comma schema. The `vscode/content` schema request is not handled.
- There is no managed Node.js runtime and no `node` settings (`node.path`,
  `node.npm_path` are removed). Node-based tooling uses `node`/`npx` from the
  shell `PATH`.
- Language servers are never installed by ed and there is no setting for a
  server's binary path (`lsp.<server>.binary.path` is removed). A server starts
  from a user installation the adapter finds (`PATH`, or the project). Node-based
  servers (css/html/json, yaml, bash, tombi) then fall back to
  `npx --yes --package <pkg> <bin>`, unpinned: npx prefers a version installed
  in the project, else the latest release from npm's cache, downloading it on
  first use.
- Adapters reach the worktree through `language::LspAdapterDelegate`, a concrete
  struct (worktree root, shell env, `which`, binary status), not a trait.
  `LspAdapter` stays a trait object, so it keeps `async_trait` until `dyn`
  async traits are stable.
- A missing server is not an error: its binary status is "Not Installed"
  (`BinaryStatus::NotInstalled`, raised by `find_binary` returning
  `ServerNotInstalled`). The LSP menu still lists it, greyed out like a stopped
  server and labelled "Not Installed", with "View Message" naming the binary
  it looked for on `PATH`; the activity indicator and the LSP button's
  indicator dot show nothing. Restarting the server after installing it starts
  it. A server is tied to its worktree when a buffer registers with it, before
  it runs, and the LSP button records that even before its menu exists;
  otherwise a server that never starts would have no menu entry. Any other
  startup problem (spawn or initialize failure, tsgo finding
  TypeScript < 7) is still a failure ("Failed to run …", "Error").
- JavaScript, TypeScript and TSX run two servers, `tsgo` and `biome`. vtsls,
  typescript-language-server and ESLint are removed.
  - `tsgo` is the TypeScript 7 native language server (`tsc --lsp --stdio`).
    It provides completions, navigation, rename, hover, inlay hints and type
    errors. Only TypeScript 7+ is supported: the nearest
    `node_modules/typescript` at or above the worktree root is used when its
    major version is ≥ 7, and the server refuses to start (naming the found
    version) when it is older. Projects without `typescript` run
    `npx --yes --package typescript@^7 tsc --lsp --stdio`. `tsc` on `PATH` is
    never used, since it is commonly an old global install.
  - JavaScript gets the same tsgo features. Type errors only show where the
    project opts in (`checkJs` / `// @ts-check`).
- `biome` (`biome lsp-proxy`) runs for JavaScript, TypeScript, TSX, JSON, JSONC
  and CSS (alongside the JSON and CSS servers for those). It provides lint
  diagnostics and code actions (`source.fixAll.biome`,
  `source.organizeImports.biome`). It resolves like the Biome formatter, from the
  worktree root. Formatting stays on the Biome CLI (below).
- There are no `lsp.<server>` settings. Each adapter hardcodes its server's
  binary arguments, initialization options and workspace configuration
  (rust-analyzer: nightly rustfmt, clippy check, all cargo features). A
  settings change never restarts a server, since nothing that settings control
  feeds into a server's identity. yaml/json don't resolve relative schema paths
  against the worktree.
- YAML files under a `kube/` directory (`**/kube/**/*.yaml`, `*.yml`) use
  yaml-language-server's built-in `kubernetes` schema for completion, hover
  and validation. Core Kubernetes types only; a
  `# yaml-language-server: $schema=<url>` modeline covers other files and CRDs.
- Server binary statuses no longer include checking-for-update or downloading.
- No Vue.js support: no grammar, language server, `tsserver/request` bridge,
  default settings or `.vue` file icon. `.vue` files open as Plain Text.
- No Tailwind CSS or Emmet support: the `tailwindcss-language-server` and
  `emmet-language-server` adapters, Emmet abbreviation actions and the
  editor's inline input block are removed.
- No LSP call hierarchy: no Show Incoming/Outgoing Calls actions, menu items or
  picker. The client does not advertise `callHierarchy` capability, so servers
  never offer it.
- Grammar configs cannot scope language servers to syntax regions
  (`scope_opt_in_language_servers` / `opt_into_language_servers` removed).
- Which servers run for a language, and their order, is decided in code only:
  every adapter registered for the language runs, in registration order (the
  first is the primary server). The `languages.<lang>.language_servers` setting
  (`"!name"` / `"..."` syntax) is removed, as are "available" adapters that only
  start when named in settings. There is no `enable_language_server` setting.
- No direnv integration (`load_direnv` removed). A project's environment is the
  login shell's environment captured after `cd` into the worktree, so shell
  hooks (direnv, mise, asdf) still apply if configured in the user's shell.
- Yarn Plug'n'Play is not supported. LSP locations inside `.zip` archives or Yarn
  `__virtual__` paths are not resolved, and tsgo only uses
  `node_modules/typescript` (never `.yarn/sdks`).
  Yarn remains usable as a package manager / task runner (`yarn.lock` detection).
- Prettier is removed (no Prettier server, default Prettier install, plugins,
  `prettier` language setting, or `"prettier"` formatter value). Built-in formatting
  for web languages uses Biome instead:
  - `formatter: "auto"` formats CSS, GraphQL, JavaScript, JSON, JSONC, TSX and
    TypeScript with Biome; the list is hardcoded with no setting. Other languages
    under `"auto"` use the primary language server.
  - Biome resolves in order: nearest `node_modules/.bin/biome` above the file,
    `biome` on the shell `PATH`, then `npx --yes @biomejs/biome`.
  - Each format runs `biome format --stdin-file-path <path>` once, from the file's
    directory, so the project's `biome.json` applies. Unsaved buffers use
    `untitled.<ext>`. Editor settings such as `tab_size` are not passed to Biome.
  - Format Selections formats the whole buffer and keeps only edits that overlap
    the selections.
  - As with other `"auto"` formatters, Biome failures are logged and not shown to the user.
- External library sources (e.g. dependency crates) open as library worktrees,
  see "External libraries" in `project-panel.md`. Each language recognizes its
  own library paths through a `LibraryProvider` registered by the `languages`
  crate. Rust recognizes, by directory layout only (any `CARGO_HOME` /
  `RUSTUP_HOME`):
  - `registry/src/<index>/<name>-<version>/`, named `<name>-<version>`
  - `git/checkouts/<repo>-<hash>/<rev>/`, named `<repo>@<rev>`
  - `lib/rustlib/src/rust/library/<crate>/` (std sources), named `<crate>`
