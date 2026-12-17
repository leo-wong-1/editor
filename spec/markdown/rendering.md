# Markdown rendering

- `markdown` is the shared renderer (pulldown-cmark, selection, code
  highlighting via the language registry) used by hover
  popovers, completions docs, diagnostics, notifications, git and the preview.
  It knows nothing about diagrams: callers can take over closed fenced code
  blocks with `MarkdownElement::render_code_block_with`.
- Code blocks show a copy-on-hover button unless the caller hides it; there is
  no wrap button and no custom code-block renderer beyond that hook.
- Preview-only behaviour lives in `markdown_preview`: its style, and Mermaid
  diagrams (cache, Preview/Code tabs), plugged in through that hook.
- Only markdown files are previewed; HTML files are opened in the browser.
  Files never auto-open in the preview.
- HTML is not rendered anywhere: HTML blocks and inline tags show as their
  raw source text, except that HTML comments are hidden and `<code>` spans
  render as inline code.
- Images are not rendered (a document with images belongs in HTML): an image
  is a link to its destination, showing the alt text; without alt text it
  shows nothing, like a link without text. Inside a link, the enclosing link's
  destination wins. Find, Copy and Copy as Markdown treat the alt text as
  link text.
- The preview is virtualized (`MarkdownElement::virtualized`): the element is
  its own scroll container (a `gpui::list`) whose items are the top-level
  blocks, so only visible blocks are built and laid out each frame. A reparse
  keeps the measured heights of blocks whose source (and footnote position)
  didn't change; edited blocks are remeasured in place so the scroll position
  holds. Selection, links and hit testing work on the visible blocks' text;
  Copy and select-all cover the whole document, with Copy's text derived
  from the parse instead of the layout. Other callers (popovers, docs) lay
  out the whole document in one element as before.
- The preview's right-click menu has "Copy File Location": the
  worktree-relative `path:line` of the source line under the pointer (off the
  text, the nearest line), or `path:start-end` of the selection when there is
  one, in the editor's format (`editor.md`). `editor::CopyFileLocation` in a
  focused preview copies the selection's location, or else that of the
  editor's cursor (a click in the preview moves it). Lines are counted in the
  source the preview last parsed.
- A block a caller renders itself (e.g. a mermaid diagram) maps its source
  through an invisible anchor line, used only for hit testing: it is not part
  of copied text, IME text or selection bounds.
- Container nesting (blockquotes, lists, HTML blocks, ...) is capped at 64
  levels; deeper containers fold into the innermost one. GPUI layout, prepaint,
  paint and taffy recurse once per element on the main thread stack (no
  `stacksafe`), so the cap keeps pathological input from overflowing it.
- Smoke-test documents for the preview live in `test/`.
