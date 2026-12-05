use std::borrow::Cow;
use std::cell::Cell;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::mem;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use gpui::AnyElement;
use gpui::App;
use gpui::AsyncWindowContext;
use gpui::Bounds;
use gpui::Context;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::Focusable as _;
use gpui::FontWeight;
use gpui::Hsla;
use gpui::InteractiveElement as _;
use gpui::IntoElement as _;
use gpui::MouseButton;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::ScrollHandle;
use gpui::Size;
use gpui::StatefulInteractiveElement as _;
use gpui::StyleRefinement;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::TextStyleRefinement;
use gpui::VisualContext as _;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::px;
use gpui::rems;
use language::CharKind;
use language::DiagnosticEntry;
use language::Language;
use language::LanguageRegistry;
use lsp_types::DiagnosticSeverity;
use markdown::Markdown;
use markdown::MarkdownElement;
use markdown::MarkdownStyle;
use multi_buffer::Anchor;
use multi_buffer::AnchorRangeExt as _;
use multi_buffer::MultiBufferOffset;
use multi_buffer::MultiBufferSnapshot;
use multi_buffer::ToOffset as _;
use multi_buffer::ToPoint as _;
use project::HoverBlock;
use project::HoverBlockKind;
use refineable::Refineable as _;
use ui::Color;
use ui::CopyButton;
use ui::ScrollAxes;
use ui::Scrollbars;
use ui::StyledExt as _;
use ui::StyledTypography as _;
use ui::WithScrollbar as _;
use ui::font;
use ui::h_flex;
use ui::theme_is_transparent;
use url::Url;
use workspace::OpenOptions;
use workspace::OpenVisible;
use workspace::Workspace;

use crate::DisplayPoint;
use crate::DisplayRow;
use crate::Editor;
use crate::EditorSnapshot;
use crate::GlobalDiagnosticRenderer;
use crate::HighlightKey;
use crate::Hover;
use crate::TextLayoutDetails;
use crate::code_lens::HoverCodeLens;
use crate::display_map::InlayHighlight;
use crate::display_map::ToDisplayPoint as _;
use crate::display_map::is_invisible;
use crate::hover_links::RangeInEditor;
use crate::movement;

const MAX_HOVER_BYTES: usize = 100_000;
const HOVER_POPOVER_DELAY: Duration = Duration::from_millis(300);
const HOVER_POPOVER_HIDING_DELAY: Duration = Duration::from_millis(300);

/// Bindable action which uses the most recent selection head to trigger a hover.
pub(crate) fn hover(editor: &mut Editor, _: &Hover, window: &mut Window, cx: &mut Context<Editor>) {
    let head = editor.selections.newest_anchor().head();
    show_hover(editor, head, true, window, cx);
}

/// The internal hover action dispatches between `show_hover` or `hide_hover`
/// depending on whether a point to hover over is provided.
pub(crate) fn hover_at(
    editor: &mut Editor,
    anchor: Option<Anchor>,
    mouse_position: Option<gpui::Point<Pixels>>,
    window: &Window,
    cx: &mut Context<Editor>,
) {
    editor.hover_state.hint_hover_task = None;
    if show_keyboard_hover(editor, window, cx) {
        return;
    }

    if let Some(anchor) = anchor {
        editor.hover_state.hiding_delay_task = None;
        editor.hover_state.closest_mouse_distance = None;
        show_hover(editor, anchor, false, window, cx);
    } else if !editor.hover_state.visible() {
        editor.hover_state.info_task = None;
    } else {
        let getting_closer =
            mouse_position.is_some_and(|mouse_position| editor.hover_state.is_mouse_getting_closer(mouse_position));

        // If we are moving away and a timer is already running, just let it count down.
        if !getting_closer && editor.hover_state.hiding_delay_task.is_some() {
            return;
        }

        // If we are moving closer, or if no timer is running at all, start/restart the timer.
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOVER_POPOVER_HIDING_DELAY).await;
            this.update(cx, |editor, cx| {
                hide_popovers(editor, cx);
            })
            .ok();
        });
        editor.hover_state.hiding_delay_task = Some(task);
    }
}

fn show_keyboard_hover(editor: &mut Editor, window: &Window, cx: &mut Context<Editor>) -> bool {
    if let Some(anchor) =
        editor.hover_state.info_popovers.iter().find_map(|p| if *p.keyboard_grace.borrow() { p.anchor } else { None })
    {
        show_hover(editor, anchor, false, window, cx);
        return true;
    }

    if let Some(anchor) =
        editor.hover_state.diagnostic_popover.as_ref().and_then(|d| (*d.keyboard_grace.borrow()).then_some(d.anchor))
    {
        show_hover(editor, anchor, false, window, cx);
        return true;
    }

    false
}

pub(crate) struct InlayHover {
    pub(crate) range: InlayHighlight,
    pub(crate) tooltip: HoverBlock,
}

pub(crate) fn hover_at_inlay(
    editor: &mut Editor,
    inlay_hover: InlayHover,
    window: &Window,
    cx: &Context<Editor>,
) -> Option<Task<()>> {
    if editor.pending_rename.is_some() {
        return None;
    }
    let project = editor.project.clone()?;

    let symbol_range = RangeInEditor::Inlay(inlay_hover.range);
    if editor.hover_state.info_popovers.iter().any(|popover| popover.symbol_range == symbol_range) {
        editor.hover_state.hiding_delay_task = None;
        return Some(Task::ready(()));
    }

    editor.hover_state.info_task = None;
    editor.hover_state.hiding_delay_task = None;
    editor.hover_state.closest_mouse_distance = None;

    Some(cx.spawn_in(window, async move |editor, cx| {
        cx.background_executor().timer(HOVER_POPOVER_DELAY).await;
        let language_registry = project.read_with(cx, |project, _| Arc::clone(project.languages()));
        let parsed_content = parse_blocks(&[inlay_hover.tooltip], Some(&language_registry), None, cx);

        editor
            .update(cx, |editor, cx| {
                let subscription =
                    parsed_content.as_ref().map(|parsed_content| cx.observe(parsed_content, |_, _, cx| cx.notify()));
                editor.hover_state.diagnostic_popover = None;
                editor.hover_state.info_popovers = vec![InfoPopover {
                    symbol_range,
                    fallback_state: None,
                    code_lenses: Vec::new(),
                    parsed_content,
                    scroll_handle: ScrollHandle::new(),
                    keyboard_grace: Rc::new(RefCell::new(false)),
                    anchor: None,
                    last_bounds: Rc::new(Cell::new(None)),
                    _subscription: subscription,
                }];
                cx.notify();
            })
            .ok();
    }))
}

/// Triggered by `Hover` when the cursor is not over a symbol, or when the selections changed.
pub(crate) fn hide_hover(editor: &mut Editor, cx: &mut Context<Editor>) -> bool {
    editor.hover_state.hint_hover_task = None;
    hide_popovers(editor, cx)
}

/// Triggered by `Hover` when the cursor may be over a symbol.
fn show_hover(
    editor: &mut Editor,
    anchor: Anchor,
    ignore_timeout: bool,
    window: &Window,
    cx: &mut Context<Editor>,
) -> Option<()> {
    editor.hover_state.hint_hover_task = None;
    if editor.pending_rename.is_some() {
        return None;
    }

    let snapshot = editor.snapshot(cx);

    let (buffer_position, _) = snapshot.buffer_snapshot().anchor_to_buffer_anchor(anchor)?;
    let buffer = editor.buffer.read(cx).buffer(buffer_position.buffer_id)?;

    let language_registry = editor.project().map(|project| Arc::clone(project.read(cx).languages()));
    let provider = editor.semantics_provider.clone()?;

    editor.hover_state.hiding_delay_task = None;
    editor.hover_state.closest_mouse_distance = None;

    if !ignore_timeout {
        if same_info_hover(editor, &snapshot, anchor)
            || same_diagnostic_hover(editor, &snapshot, anchor)
            || editor.hover_state.diagnostic_popover.is_some()
        {
            // Hover triggered from same location as last time. Don't show again.
            return None;
        }
        hide_hover(editor, cx);
    }

    let all_diagnostics_active = editor.all_diagnostics_active();
    let active_group_id = editor.active_diagnostic_group_id();

    let renderer = GlobalDiagnosticRenderer::global(cx);
    let task = cx.spawn_in(window, async move |this, cx| {
        let result = async move {
            // If we need to delay, delay a set amount initially before making the lsp request
            let delay = if ignore_timeout {
                None
            } else {
                let lsp_request_early = HOVER_POPOVER_DELAY / 2;
                cx.background_executor()
                    .timer(HOVER_POPOVER_DELAY.checked_sub(lsp_request_early).expect("half delay is less than delay"))
                    .await;

                // Construct delay task to wait for later

                Some(cx.background_executor().timer(lsp_request_early))
            };

            let hover_request = cx.update(|_, cx| provider.hover(&buffer, buffer_position, cx))?;
            let code_lens_task =
                this.update(cx, |editor, cx| editor.hover_code_lenses(&buffer, buffer_position, cx)).ok().flatten();

            if let Some(delay) = delay {
                delay.await;
            }
            let offset = anchor.to_offset(snapshot.buffer_snapshot());
            let local_diagnostic = if all_diagnostics_active {
                None
            } else {
                snapshot
                    .buffer_snapshot()
                    .diagnostics_with_buffer_ids_in_range::<MultiBufferOffset>(offset..offset)
                    .filter(|(_, diagnostic)| Some(diagnostic.diagnostic.group_id) != active_group_id)
                    // Find the entry with the most specific range
                    .min_by_key(|(_, entry)| entry.range.end - entry.range.start)
            };

            let diagnostic_popover = if let Some((buffer_id, local_diagnostic)) = local_diagnostic {
                let group = snapshot
                    .buffer_snapshot()
                    .diagnostic_group(buffer_id, local_diagnostic.diagnostic.group_id)
                    .collect::<Vec<_>>();
                let point_range = local_diagnostic.range.start.to_point(snapshot.buffer_snapshot())
                    ..local_diagnostic.range.end.to_point(snapshot.buffer_snapshot());
                let markdown = cx.update(|_, cx| {
                    renderer
                        .as_ref()
                        .and_then(|renderer| {
                            renderer.render_hover(group, point_range, buffer_id, language_registry.clone(), cx)
                        })
                        .context("no rendered diagnostic")
                })??;

                let (background_color, border_color) = cx.update(|_, _| {
                    let status_colors = theme::theme().status();
                    match local_diagnostic.diagnostic.severity {
                        DiagnosticSeverity::ERROR => (status_colors.error_background, status_colors.error_border),
                        DiagnosticSeverity::WARNING => (status_colors.warning_background, status_colors.warning_border),
                        DiagnosticSeverity::INFORMATION => (status_colors.info_background, status_colors.info_border),
                        DiagnosticSeverity::HINT => (status_colors.hint_background, status_colors.hint_border),
                        _ => (status_colors.ignored_background, status_colors.ignored_border),
                    }
                })?;

                let subscription = this.update(cx, |_, cx| cx.observe(&markdown, |_, _, cx| cx.notify()))?;

                let local_diagnostic = DiagnosticEntry::new(
                    snapshot.buffer_snapshot().anchor_before(local_diagnostic.range.start)
                        ..snapshot.buffer_snapshot().anchor_after(local_diagnostic.range.end),
                    local_diagnostic.diagnostic.to_owned(),
                );

                let scroll_handle = ScrollHandle::new();

                Some(DiagnosticPopover {
                    local_diagnostic,
                    markdown,
                    border_color,
                    scroll_handle,
                    background_color,
                    keyboard_grace: Rc::new(RefCell::new(ignore_timeout)),
                    anchor,
                    last_bounds: Rc::new(Cell::new(None)),
                    _subscription: subscription,
                })
            } else {
                None
            };

            this.update(cx, |this, _| {
                this.hover_state.diagnostic_popover = diagnostic_popover;
            })?;

            let invisible_char = if let Some(invisible) =
                snapshot.buffer_snapshot().chars_at(anchor).next().filter(|&c| is_invisible(c))
            {
                let after = snapshot
                    .buffer_snapshot()
                    .anchor_after(anchor.to_offset(snapshot.buffer_snapshot()) + invisible.len_utf8());
                Some((invisible, anchor..after))
            } else if let Some(invisible) =
                snapshot.buffer_snapshot().reversed_chars_at(anchor).next().filter(|&c| is_invisible(c))
            {
                let before = snapshot
                    .buffer_snapshot()
                    .anchor_before(anchor.to_offset(snapshot.buffer_snapshot()) - invisible.len_utf8());

                Some((invisible, before..anchor))
            } else {
                None
            };

            let hovers_response = if let Some(hover_request) = hover_request {
                hover_request.await.unwrap_or_default()
            } else {
                Vec::new()
            };
            let snapshot = this.update_in(cx, |this, _, cx| this.snapshot(cx))?;
            let mut hover_highlights = Vec::with_capacity(hovers_response.len());
            let mut info_popovers =
                Vec::with_capacity(hovers_response.len() + if invisible_char.is_some() { 1 } else { 0 });

            if let Some((invisible, range)) = invisible_char {
                let blocks = vec![HoverBlock {
                    text: format!("Unicode character U+{:02X}", invisible as u32),
                    kind: HoverBlockKind::PlainText,
                }];
                let parsed_content = parse_blocks(&blocks, language_registry.as_ref(), None, cx);
                let scroll_handle = ScrollHandle::new();
                let subscription = this
                    .update(cx, |_, cx| {
                        parsed_content.as_ref().map(|parsed_content| cx.observe(parsed_content, |_, _, cx| cx.notify()))
                    })
                    .ok()
                    .flatten();
                info_popovers.push(InfoPopover {
                    symbol_range: RangeInEditor::Text(range),
                    fallback_state: None,
                    code_lenses: Vec::new(),
                    parsed_content,
                    scroll_handle,
                    keyboard_grace: Rc::new(RefCell::new(ignore_timeout)),
                    anchor: Some(anchor),
                    last_bounds: Rc::new(Cell::new(None)),
                    _subscription: subscription,
                });
            }

            let doc_link_task = this
                .update(cx, |editor, cx| editor.document_links_at(buffer.clone(), buffer_position, cx))
                .ok()
                .flatten();
            let doc_link_tooltips = match doc_link_task {
                Some(task) => task
                    .await
                    .into_iter()
                    .filter_map(|(_, link)| {
                        let multi_buffer_range =
                            snapshot.buffer_snapshot().buffer_anchor_range_to_anchor_range(link.range.clone())?;
                        let tooltip = link.tooltip?;
                        Some((multi_buffer_range, tooltip))
                    })
                    .collect::<Vec<_>>(),
                None => Vec::new(),
            };

            // Lenses go into the first hover popover only.
            let mut code_lenses = match code_lens_task {
                Some(task) => task.await,
                None => Vec::new(),
            };
            let buffer_snapshot = snapshot.buffer_snapshot();
            for hover_result in hovers_response {
                // Create symbol range of anchors for highlighting and filtering of future requests.
                let (range, fallback_state) = hover_result
                    .range
                    .and_then(|range| buffer_snapshot.buffer_anchor_range_to_anchor_range(range))
                    .filter(|range| !range.to_offset(buffer_snapshot).is_empty())
                    .map_or_else(
                        || {
                            let range = fallback_hover_range(buffer_snapshot, anchor);
                            let fallback_state = FallbackHoverState::new(buffer_snapshot, &range);
                            (range, Some(fallback_state))
                        },
                        |range| (range, None),
                    );

                let blocks = hover_result.contents;
                let language = hover_result.language;
                let parsed_content = parse_blocks(&blocks, language_registry.as_ref(), language, cx);
                let scroll_handle = ScrollHandle::new();
                hover_highlights.push(range.clone());
                let subscription = this
                    .update(cx, |_, cx| {
                        parsed_content.as_ref().map(|parsed_content| cx.observe(parsed_content, |_, _, cx| cx.notify()))
                    })
                    .ok()
                    .flatten();
                info_popovers.push(InfoPopover {
                    symbol_range: RangeInEditor::Text(range),
                    fallback_state,
                    code_lenses: mem::take(&mut code_lenses),
                    parsed_content,
                    scroll_handle,
                    keyboard_grace: Rc::new(RefCell::new(ignore_timeout)),
                    anchor: Some(anchor),
                    last_bounds: Rc::new(Cell::new(None)),
                    _subscription: subscription,
                });
            }

            for (multi_buffer_range, tooltip) in doc_link_tooltips {
                let blocks = vec![HoverBlock { text: tooltip.to_string(), kind: HoverBlockKind::Markdown }];
                let parsed_content = parse_blocks(&blocks, language_registry.as_ref(), None, cx);
                let scroll_handle = ScrollHandle::new();
                let subscription = this
                    .update(cx, |_, cx| {
                        parsed_content.as_ref().map(|parsed_content| cx.observe(parsed_content, |_, _, cx| cx.notify()))
                    })
                    .ok()
                    .flatten();
                info_popovers.push(InfoPopover {
                    symbol_range: RangeInEditor::Text(multi_buffer_range),
                    fallback_state: None,
                    code_lenses: Vec::new(),
                    parsed_content,
                    scroll_handle,
                    keyboard_grace: Rc::new(RefCell::new(ignore_timeout)),
                    anchor: Some(anchor),
                    last_bounds: Rc::new(Cell::new(None)),
                    _subscription: subscription,
                });
            }

            this.update_in(cx, |editor, window, cx| {
                if hover_highlights.is_empty() {
                    editor.clear_background_highlights(HighlightKey::HoverState, cx);
                } else {
                    // Highlight the selected symbol using a background highlight
                    editor.highlight_background(
                        HighlightKey::HoverState,
                        &hover_highlights,
                        |_, theme| theme.colors().element_hover, // todo update theme
                        cx,
                    );
                }

                editor.hover_state.info_popovers = info_popovers;
                cx.notify();
                window.refresh();
            })?;

            anyhow::Ok(())
        }
        .await;
        match result {
            Ok(()) => Some(()),
            Err(error) => {
                log::error!("{error:#}");
                None
            }
        }
    });

    editor.hover_state.info_task = Some(task);
    None
}

/// The range to use for a hover result whose language server reported no usable range.
fn fallback_hover_range(buffer_snapshot: &MultiBufferSnapshot, anchor: Anchor) -> Range<Anchor> {
    let offset = anchor.to_offset(buffer_snapshot);
    let syntax_offset = if offset == buffer_snapshot.len()
        || buffer_snapshot.chars_at(offset).next().is_some_and(char::is_whitespace)
    {
        match buffer_snapshot.reversed_chars_at(offset).next() {
            Some(character) if !character.is_whitespace() => offset - character.len_utf8(),
            _ if offset == buffer_snapshot.len() => return anchor..anchor,
            _ => offset,
        }
    } else {
        offset
    };
    if buffer_snapshot.chars_at(syntax_offset).next().is_some_and(|character| !character.is_whitespace())
        && let Some(range) = buffer_snapshot.enclosing_range(syntax_offset..syntax_offset)
        && !range.is_empty()
        && (syntax_offset == offset || range.end == offset)
    {
        return buffer_snapshot.anchor_after(range.start)..buffer_snapshot.anchor_before(range.end);
    }

    let classifier = buffer_snapshot.char_classifier_at(offset);
    if buffer_snapshot
        .chars_at(offset)
        .next()
        .is_some_and(|character| classifier.kind(character) == CharKind::Punctuation)
    {
        return anchor..anchor;
    }

    let (range, kind) = buffer_snapshot.surrounding_word(offset, None);
    if kind != Some(CharKind::Word) {
        return anchor..anchor;
    }
    buffer_snapshot.anchor_after(range.start)..buffer_snapshot.anchor_before(range.end)
}

fn same_info_hover(editor: &mut Editor, snapshot: &EditorSnapshot, anchor: Anchor) -> bool {
    editor.hover_state.info_popovers.iter_mut().any(|InfoPopover { symbol_range, fallback_state, .. }| {
        symbol_range.as_text_range().is_some_and(|range| {
            let buffer_snapshot = snapshot.buffer_snapshot();
            let hover_range = range.to_offset(buffer_snapshot);
            let offset = anchor.to_offset(buffer_snapshot);
            if let Some(fallback_state) = fallback_state {
                if fallback_state.edit_count != buffer_snapshot.edit_count() {
                    return false;
                }
                if offset == hover_range.end {
                    if fallback_state.non_text_state_update_count != buffer_snapshot.non_text_state_update_count() {
                        *fallback_state = FallbackHoverState::new(buffer_snapshot, &range);
                    }
                    return fallback_state.includes_end;
                }
            }
            // LSP returns a hover result for the end index of ranges that should be hovered, so we need to
            // use an inclusive range here to check if we should dismiss the popover
            (hover_range.start..=hover_range.end).contains(&offset)
        })
    })
}

fn same_diagnostic_hover(editor: &Editor, snapshot: &EditorSnapshot, anchor: Anchor) -> bool {
    editor.hover_state.diagnostic_popover.as_ref().is_some_and(|diagnostic| {
        let hover_range = diagnostic.local_diagnostic.range.to_offset(snapshot.buffer_snapshot());
        let offset = anchor.to_offset(snapshot.buffer_snapshot());

        // Here we do basically the same as in `same_info_hover`, see comment there for an explanation
        (hover_range.start..=hover_range.end).contains(&offset)
    })
}

fn parse_blocks(
    blocks: &[HoverBlock],
    language_registry: Option<&Arc<LanguageRegistry>>,
    language: Option<Arc<Language>>,
    cx: &mut AsyncWindowContext,
) -> Option<Entity<Markdown>> {
    let combined_text = combine_hover_blocks(blocks);
    cx.new_window_entity(|_window, cx| {
        Markdown::new(combined_text.into(), language_registry.cloned(), language.map(|language| language.name()), cx)
    })
    .ok()
}

fn combine_hover_blocks(blocks: &[HoverBlock]) -> String {
    let mut combined = String::new();
    let mut budget = MAX_HOVER_BYTES;
    let mut dropped_blocks = false;
    let last_block_index = blocks.iter().rposition(|block| !block.text.trim().is_empty());
    for (index, block) in blocks.iter().enumerate() {
        let text = block.text.trim();
        if text.is_empty() {
            continue;
        }
        let separator = if combined.is_empty() { "" } else { "\n\n" };
        let is_last_block = Some(index) == last_block_index;
        let reserved_for_dropped_marker = if is_last_block { 0 } else { "\n\n…".len() };
        let mut truncated_inline = false;
        let piece = match &block.kind {
            HoverBlockKind::PlainText | HoverBlockKind::Markdown => {
                let Some(block_budget) = budget.checked_sub(separator.len() + reserved_for_dropped_marker) else {
                    dropped_blocks = true;
                    break;
                };
                match fit_in_budget(text.len(), block_budget) {
                    BudgetFit::Fits => Cow::Borrowed(text),
                    BudgetFit::TooSmall => {
                        dropped_blocks = true;
                        break;
                    }
                    BudgetFit::NeedsTruncation => {
                        truncated_inline = true;
                        Cow::Owned(truncate_hover_markdown(text, block_budget))
                    }
                }
            }
            HoverBlockKind::Code { language } => {
                let language = language.replace(['`', '\r', '\n'], "");
                let fence = wrapping_code_fence(text);
                let overhead =
                    separator.len() + reserved_for_dropped_marker + fence.len() * 2 + language.len() + "\n\n".len();
                let Some(block_budget) = budget.checked_sub(overhead) else {
                    dropped_blocks = true;
                    break;
                };
                let text = match fit_in_budget(text.len(), block_budget) {
                    BudgetFit::Fits => Cow::Borrowed(text),
                    BudgetFit::TooSmall => {
                        dropped_blocks = true;
                        break;
                    }
                    BudgetFit::NeedsTruncation => {
                        truncated_inline = true;
                        Cow::Owned(format!(
                            "{}…",
                            truncated_to_byte_budget(text, block_budget.saturating_sub("…".len()))
                        ))
                    }
                };
                Cow::Owned(format!("{fence}{language}\n{text}\n{fence}"))
            }
        };
        budget = budget.saturating_sub(separator.len() + piece.len());
        combined.push_str(separator);
        combined.push_str(&piece);
        if truncated_inline {
            dropped_blocks = !is_last_block;
            break;
        }
    }
    if dropped_blocks {
        if !combined.is_empty() {
            combined.push_str("\n\n");
        }
        combined.push('…');
    }
    combined
}

enum BudgetFit {
    Fits,
    NeedsTruncation,
    TooSmall,
}

const fn fit_in_budget(len: usize, budget: usize) -> BudgetFit {
    if len <= budget {
        BudgetFit::Fits
    } else if budget <= "…".len() {
        BudgetFit::TooSmall
    } else {
        BudgetFit::NeedsTruncation
    }
}

fn truncated_to_byte_budget(text: &str, budget: usize) -> &str {
    let mut end = budget.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn wrapping_code_fence(text: &str) -> String {
    let mut longest_run = 0;
    let mut current_run = 0;
    for byte in text.bytes() {
        if byte == b'`' {
            current_run += 1;
            longest_run = longest_run.max(current_run);
        } else {
            current_run = 0;
        }
    }
    "`".repeat((longest_run + 1).max(3))
}

fn truncate_hover_markdown(text: &str, max_len: usize) -> String {
    let mut cut = max_len.saturating_sub("…".len()).min(text.len());
    loop {
        let mut truncated = truncated_to_byte_budget(text, cut);
        if let Some(&split_byte) = text.as_bytes().get(truncated.len())
            && (split_byte == b'`' || split_byte == b'~')
        {
            let mut end = truncated.len();
            while end > 0 && text.as_bytes()[end - 1] == split_byte {
                end -= 1;
            }
            truncated = &text[..end];
        }
        if let Some(&next_byte) = text.as_bytes().get(truncated.len())
            && next_byte != b'\n'
            && !truncated.ends_with('\n')
            && ends_with_code_fence_line(truncated)
        {
            let line_start = truncated.rfind('\n').map_or(0, |index| index + 1);
            truncated = &text[..line_start];
        }
        let ellipsis = if ends_with_code_fence_line(truncated) { "\n…" } else { "…" };
        let closing_fence = unclosed_code_fence(truncated);
        let total_len =
            truncated.len() + ellipsis.len() + closing_fence.as_ref().map_or(0, |fence| "\n".len() + fence.len());
        if total_len <= max_len || truncated.is_empty() {
            return match closing_fence {
                Some(fence) => format!("{truncated}{ellipsis}\n{fence}"),
                None => format!("{truncated}{ellipsis}"),
            };
        }
        cut = truncated.len().saturating_sub(total_len - max_len);
    }
}

fn ends_with_code_fence_line(text: &str) -> bool {
    text.lines().next_back().is_some_and(|line| parse_code_fence(line).is_some())
}

struct CodeFence {
    fence_char: char,
    len: usize,
    has_info: bool,
}

fn parse_code_fence(line: &str) -> Option<CodeFence> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let first_char @ ('`' | '~') = trimmed.chars().next()? else {
        return None;
    };
    let len = trimmed.chars().take_while(|&c| c == first_char).count();
    if len < 3 {
        return None;
    }
    let info = trimmed[len..].trim();
    if first_char == '`' && info.contains('`') {
        return None;
    }
    Some(CodeFence { fence_char: first_char, len, has_info: !info.is_empty() })
}

fn unclosed_code_fence(markdown: &str) -> Option<String> {
    let mut open_fence: Option<CodeFence> = None;
    for line in markdown.lines() {
        let Some(fence) = parse_code_fence(line) else {
            continue;
        };
        match &open_fence {
            None => open_fence = Some(fence),
            Some(open) => {
                if fence.fence_char == open.fence_char && fence.len >= open.len && !fence.has_info {
                    open_fence = None;
                }
            }
        }
    }
    open_fence.map(|fence| fence.fence_char.to_string().repeat(fence.len))
}

pub fn hover_markdown_style(window: &Window) -> MarkdownStyle {
    let ui_font_family = font::ui_font().family.clone();
    let ui_font_features = font::ui_font().features.clone();
    let buffer_font_family = font::buffer_font().family.clone();
    let buffer_font_features = font::buffer_font().features.clone();
    let buffer_font_weight = font::buffer_font().weight;

    let mut base_text_style = window.text_style();
    base_text_style.refine(&TextStyleRefinement {
        font_family: Some(ui_font_family),
        font_features: Some(ui_font_features),
        color: Some(theme::theme().colors().editor_foreground),
        ..Default::default()
    });
    MarkdownStyle {
        base_text_style,
        code_block: StyleRefinement::default()
            .my(rems(1.))
            .font_buffer()
            .font_features(buffer_font_features.clone())
            .font_weight(buffer_font_weight),
        inline_code: TextStyleRefinement {
            background_color: Some(theme::theme().colors().background),
            font_family: Some(buffer_font_family),
            font_features: Some(buffer_font_features),
            font_weight: Some(buffer_font_weight),
            ..Default::default()
        },
        rule_color: theme::theme().colors().border,
        block_quote_border_color: Color::Muted.color(),
        block_quote: TextStyleRefinement { color: Some(Color::Muted.color()), ..Default::default() },
        link: TextStyleRefinement {
            color: Some(theme::theme().colors().editor_foreground),
            underline: Some(gpui::UnderlineStyle {
                thickness: px(1.),
                color: Some(theme::theme().colors().editor_foreground),
                wavy: false,
            }),
            ..Default::default()
        },
        syntax: theme::theme().syntax(),
        selection_background_color: theme::theme().colors().element_selection_background,
        heading: StyleRefinement::default().font_weight(FontWeight::BOLD).text_base().mt(rems(1.)).mb_0(),
        table_columns_min_size: true,
        ..Default::default()
    }
}

pub fn diagnostics_markdown_style(window: &Window) -> MarkdownStyle {
    let ui_font_family = font::ui_font().family.clone();
    let ui_font_features = font::ui_font().features.clone();
    let buffer_font_family = font::buffer_font().family.clone();
    let buffer_font_features = font::buffer_font().features.clone();

    let mut base_text_style = window.text_style();
    base_text_style.refine(&TextStyleRefinement {
        font_family: Some(ui_font_family),
        font_features: Some(ui_font_features),
        color: Some(theme::theme().colors().editor_foreground),
        ..Default::default()
    });
    MarkdownStyle {
        base_text_style,
        code_block: StyleRefinement::default().my(rems(1.)).font_buffer(),
        inline_code: TextStyleRefinement {
            background_color: Some(theme::theme().colors().editor_background.opacity(0.5)),
            font_family: Some(buffer_font_family),
            font_features: Some(buffer_font_features),
            ..Default::default()
        },
        rule_color: theme::theme().colors().border,
        block_quote_border_color: Color::Muted.color(),
        block_quote: TextStyleRefinement { color: Some(Color::Muted.color()), ..Default::default() },
        link: TextStyleRefinement {
            color: Some(theme::theme().colors().editor_foreground),
            underline: Some(gpui::UnderlineStyle {
                thickness: px(1.),
                color: Some(theme::theme().colors().editor_foreground),
                wavy: false,
            }),
            ..Default::default()
        },
        syntax: theme::theme().syntax(),
        selection_background_color: theme::theme().colors().element_selection_background,
        height_is_multiple_of_line_height: true,
        heading: StyleRefinement::default().font_weight(FontWeight::BOLD).text_base().mb_0(),
        table_columns_min_size: true,
        ..Default::default()
    }
}

fn parse_file_link(link: &str) -> Option<(PathBuf, Option<String>)> {
    let uri = Url::parse(link).ok().filter(|uri| uri.scheme() == "file")?;
    let fragment = uri.fragment().map(ToOwned::to_owned);
    let path = uri.to_file_path().unwrap_or_else(|()| {
        let encoded = uri.path();

        percent_encoding::percent_decode_str(encoded)
            .decode_utf8()
            .map(Cow::into_owned)
            .map_or_else(|_| PathBuf::from(encoded), PathBuf::from)
    });

    Some((path, fragment))
}

pub fn open_markdown_url(workspace: Option<Entity<Workspace>>, link: &str, window: &mut Window, cx: &mut App) {
    if let Some((path, fragment)) = parse_file_link(link)
        && let Some(workspace) = workspace
    {
        workspace.update(cx, |workspace, cx| {
            let task = workspace.open_abs_path(
                path,
                OpenOptions { visible: Some(OpenVisible::None), ..Default::default() },
                window,
                cx,
            );

            cx.spawn_in(window, async move |_, cx| {
                let result: anyhow::Result<()> = async {
                    let item = task.await?;
                    // Ruby LSP uses URLs with #L1,1-4,4
                    // we'll just take the first number and assume it's a line number
                    let Some(fragment) = fragment else {
                        return anyhow::Ok(());
                    };
                    let mut accum = 0_u32;
                    for c in fragment.chars() {
                        if c.is_ascii_digit() && accum < u32::MAX / 2 {
                            accum *= 10;
                            accum += c as u32 - '0' as u32;
                        } else if accum > 0 {
                            break;
                        }
                    }
                    if accum == 0 {
                        return Ok(());
                    }
                    let Some(editor) = cx.update(|_, cx| item.act_as::<Editor>(cx))? else {
                        return Ok(());
                    };
                    editor.update_in(cx, |editor, window, cx| {
                        // lint: expect(module_cycle)
                        editor.change_selections(crate::SelectionEffects::default(), window, cx, |selections| {
                            selections.select_ranges([rope::Point::new(accum - 1, 0)..rope::Point::new(accum - 1, 0)]);
                        });
                    })
                }
                .await;
                if let Err(error) = result {
                    log::error!("{error:#}");
                }
            })
            .detach();
        });
        return;
    }

    if let Some(workspace) = workspace {
        workspace.update(cx, |workspace, cx| {
            workspace.open_url_or_file(link, None, window, cx);
        });
    } else {
        cx.open_url(link);
    }
}

#[derive(Default)]
pub(crate) struct HoverState {
    info_popovers: Vec<InfoPopover>,
    diagnostic_popover: Option<DiagnosticPopover>,
    info_task: Option<Task<Option<()>>>,
    closest_mouse_distance: Option<Pixels>,
    hiding_delay_task: Option<Task<()>>,
    pub(crate) hint_hover_task: Option<Task<()>>,
}

impl HoverState {
    pub(crate) const fn visible(&self) -> bool {
        !self.info_popovers.is_empty() || self.diagnostic_popover.is_some()
    }

    fn is_mouse_getting_closer(&mut self, mouse_position: gpui::Point<Pixels>) -> bool {
        if !self.visible() {
            return false;
        }

        let mut popover_bounds = Vec::new();
        for info_popover in &self.info_popovers {
            if let Some(bounds) = info_popover.last_bounds.get() {
                popover_bounds.push(bounds);
            }
        }
        if let Some(diagnostic_popover) = &self.diagnostic_popover
            && let Some(bounds) = diagnostic_popover.last_bounds.get()
        {
            popover_bounds.push(bounds);
        }

        if popover_bounds.is_empty() {
            return false;
        }

        let distance = popover_bounds
            .iter()
            .map(|bounds| self.distance_from_point_to_bounds(mouse_position, *bounds))
            .min_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal))
            .unwrap_or(px(f32::MAX));

        if let Some(closest_distance) = self.closest_mouse_distance
            && distance > closest_distance + px(4.0)
        {
            return false;
        }

        self.closest_mouse_distance = Some(distance.min(self.closest_mouse_distance.unwrap_or(distance)));
        true
    }

    fn distance_from_point_to_bounds(&self, point: gpui::Point<Pixels>, bounds: Bounds<Pixels>) -> Pixels {
        let center_x = bounds.origin.x + bounds.size.width / 2.;
        let center_y = bounds.origin.y + bounds.size.height / 2.;
        let dx: f32 = ((point.x - center_x).abs() - bounds.size.width / 2.).max(px(0.0)).into();
        let dy: f32 = ((point.y - center_y).abs() - bounds.size.height / 2.).max(px(0.0)).into();
        px(dx.hypot(dy))
    }

    pub(crate) fn render(
        &mut self,
        snapshot: &EditorSnapshot,
        visible_rows: Range<DisplayRow>,
        max_size: Size<Pixels>,
        text_layout_details: &TextLayoutDetails,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) -> Option<(DisplayPoint, Vec<AnyElement>)> {
        if !self.visible() {
            return None;
        }
        // If there is a diagnostic, position the popovers based on that.
        // Otherwise use the start of the hover range
        let anchor = self
            .diagnostic_popover
            .as_ref()
            .map(|diagnostic_popover| &diagnostic_popover.local_diagnostic.range.start)
            .or_else(|| {
                self.info_popovers.iter().find_map(|info_popover| match &info_popover.symbol_range {
                    RangeInEditor::Text(range) => Some(&range.start),
                    RangeInEditor::Inlay(_) => None,
                })
            })
            .or_else(|| {
                self.info_popovers.iter().find_map(|info_popover| match &info_popover.symbol_range {
                    RangeInEditor::Text(_) => None,
                    RangeInEditor::Inlay(range) => Some(&range.inlay_position),
                })
            })?;
        let mut point = anchor.to_display_point(&snapshot.display_snapshot);
        // Clamp the point within the visible rows in case the popup source spans multiple lines
        if visible_rows.end <= point.row() {
            point = movement::up_by_rows(
                &snapshot.display_snapshot,
                point,
                1 + (point.row() - visible_rows.end).0,
                text::SelectionGoal::None,
                true,
                text_layout_details,
            )
            .0;
        } else if point.row() < visible_rows.start {
            point = movement::down_by_rows(
                &snapshot.display_snapshot,
                point,
                (visible_rows.start - point.row()).0,
                text::SelectionGoal::None,
                true,
                text_layout_details,
            )
            .0;
        }

        if !visible_rows.contains(&point.row()) {
            log::error!("Hover popover point out of bounds after moving");
            return None;
        }

        let mut elements = Vec::new();

        if let Some(diagnostic_popover) = self.diagnostic_popover.as_ref() {
            elements.push(diagnostic_popover.render(max_size, window, cx));
        }
        for info_popover in &mut self.info_popovers {
            elements.push(info_popover.render(max_size, window, cx));
        }

        Some((point, elements))
    }

    pub(crate) fn focused(&self, window: &Window, cx: &Context<Editor>) -> bool {
        let mut hover_popover_is_focused = false;
        for info_popover in &self.info_popovers {
            if let Some(markdown_view) = &info_popover.parsed_content
                && markdown_view.focus_handle(cx).is_focused(window)
            {
                hover_popover_is_focused = true;
            }
        }
        if let Some(diagnostic_popover) = &self.diagnostic_popover
            && diagnostic_popover.markdown.focus_handle(cx).is_focused(window)
        {
            hover_popover_is_focused = true;
        }
        hover_popover_is_focused
    }
}

struct InfoPopover {
    symbol_range: RangeInEditor,
    parsed_content: Option<Entity<Markdown>>,
    scroll_handle: ScrollHandle,
    keyboard_grace: Rc<RefCell<bool>>,
    anchor: Option<Anchor>,
    last_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    code_lenses: Vec<HoverCodeLens>,
    fallback_state: Option<FallbackHoverState>,
    _subscription: Option<Subscription>,
}

struct FallbackHoverState {
    edit_count: usize,
    non_text_state_update_count: usize,
    includes_end: bool,
}

impl FallbackHoverState {
    fn new(buffer_snapshot: &MultiBufferSnapshot, range: &Range<Anchor>) -> Self {
        let offsets = range.to_offset(buffer_snapshot);
        let includes_end = offsets.end == buffer_snapshot.len()
            || fallback_hover_range(buffer_snapshot, range.end).to_offset(buffer_snapshot) == offsets;
        Self {
            edit_count: buffer_snapshot.edit_count(),
            non_text_state_update_count: buffer_snapshot.non_text_state_update_count(),
            includes_end,
        }
    }
}

impl InfoPopover {
    fn render(&self, max_size: Size<Pixels>, window: &mut Window, cx: &mut Context<Editor>) -> AnyElement {
        let keyboard_grace = Rc::clone(&self.keyboard_grace);
        let this = cx.entity().downgrade();
        let this2 = this.clone();
        let bounds_cell = Rc::clone(&self.last_bounds);
        div()
            .id("info_popover")
            .occlude()
            .elevation_2()
            .child(
                canvas(
                    {
                        move |bounds, _window, _cx| {
                            bounds_cell.set(Some(bounds));
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            // Prevent a mouse down/move on the popover from being propagated to the editor,
            // because that would dismiss the popover.
            .on_mouse_move({
                move |_, _, cx: &mut App| {
                    this.update(cx, |editor, _| {
                        editor.hover_state.closest_mouse_distance = Some(px(0.0));
                        editor.hover_state.hiding_delay_task = None;
                        editor.hover_state.hint_hover_task = None;
                    })
                    .ok();
                    cx.stop_propagation();
                }
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let mut keyboard_grace = keyboard_grace.borrow_mut();
                *keyboard_grace = false;
                cx.stop_propagation();
            })
            .when(!self.code_lenses.is_empty(), |this| {
                this.child(render_code_lenses(&self.code_lenses, max_size.width, self.parsed_content.is_some(), cx))
            })
            .when_some(self.parsed_content.clone(), |this, markdown| {
                this.child(
                    div()
                        .id("info-md-container")
                        .overflow_y_scroll()
                        .max_w(max_size.width)
                        .max_h(max_size.height)
                        .track_scroll(&self.scroll_handle)
                        .child(
                            MarkdownElement::new(markdown, hover_markdown_style(window))
                                .scroll_handle(self.scroll_handle.clone())
                                .hide_code_block_copy_button()
                                .on_url_click(move |link, window, cx| {
                                    open_markdown_url(
                                        this2.read_with(cx, |editor, _| editor.workspace()).ok().flatten(),
                                        &link,
                                        window,
                                        cx,
                                    );
                                })
                                .p_2(),
                        ),
                )
                .custom_scrollbars(
                    Scrollbars::new(ScrollAxes::Both).tracked_scroll_handle(&self.scroll_handle),
                    window,
                    cx,
                )
            })
            .into_any_element()
    }
}

fn render_code_lenses(
    code_lenses: &[HoverCodeLens],
    max_width: Pixels,
    has_content_below: bool,
    cx: &Context<Editor>,
) -> AnyElement {
    let colors = theme::theme().colors();
    let lens_color = colors.editor_code_lens_foreground.unwrap_or(colors.text_muted);
    let hover_color = colors.text;
    let border_color = colors.border_variant;
    let editor = cx.entity().downgrade();
    h_flex()
        .id("info-code-lenses")
        .max_w(max_width)
        .flex_wrap()
        .px_2()
        .py_1()
        .gap_x_2()
        .font_ui()
        .text_sm()
        .text_color(lens_color)
        .when(has_content_below, |this| this.border_b_1().border_color(border_color))
        .children(code_lenses.iter().enumerate().map(|(ix, lens)| {
            div().id(ix).child(lens.title.clone()).when_some(lens.action.clone(), |this, action| {
                let editor = editor.clone();
                this.cursor_pointer().hover(move |style| style.text_color(hover_color)).on_click(
                    move |_, window, cx| {
                        editor
                            .update(cx, |editor, cx| {
                                hide_hover(editor, cx);
                                editor.run_code_lens_action(action.clone(), window, cx);
                            })
                            .ok();
                    },
                )
            })
        }))
        .into_any_element()
}

struct DiagnosticPopover {
    local_diagnostic: DiagnosticEntry<Anchor>,
    markdown: Entity<Markdown>,
    border_color: Hsla,
    background_color: Hsla,
    keyboard_grace: Rc<RefCell<bool>>,
    anchor: Anchor,
    last_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    _subscription: Subscription,
    scroll_handle: ScrollHandle,
}

impl DiagnosticPopover {
    fn render(&self, max_size: Size<Pixels>, window: &mut Window, cx: &mut Context<Editor>) -> AnyElement {
        let keyboard_grace = Rc::clone(&self.keyboard_grace);
        let this = cx.entity().downgrade();
        let bounds_cell = Rc::clone(&self.last_bounds);
        div()
            .id("diagnostic")
            .occlude()
            .elevation_2_borderless()
            .child(
                canvas(
                    {
                        move |bounds, _window, _cx| {
                            bounds_cell.set(Some(bounds));
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
            // Don't draw the background color if the theme
            // allows transparent surfaces.
            .when(theme_is_transparent(), |this| this.bg(gpui::transparent_black()))
            // Prevent a mouse move on the popover from being propagated to the editor,
            // because that would dismiss the popover.
            .on_mouse_move({
                let this = this.clone();
                move |_, _, cx: &mut App| {
                    this.update(cx, |editor, _| {
                        editor.hover_state.closest_mouse_distance = Some(px(0.0));
                        editor.hover_state.hiding_delay_task = None;
                        editor.hover_state.hint_hover_task = None;
                    })
                    .ok();
                    cx.stop_propagation();
                }
            })
            // Prevent a mouse down on the popover from being propagated to the editor,
            // because that would move the cursor.
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                let mut keyboard_grace = keyboard_grace.borrow_mut();
                *keyboard_grace = false;
                cx.stop_propagation();
            })
            .child(
                div()
                    .relative()
                    .py_1()
                    .pl_2()
                    .pr_8()
                    .bg(self.background_color)
                    .border_1()
                    .border_color(self.border_color)
                    .rounded_lg()
                    .child(
                        div()
                            .id("diagnostic-content-container")
                            .max_w(max_size.width)
                            .max_h(max_size.height)
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .child(
                                MarkdownElement::new(self.markdown.clone(), diagnostics_markdown_style(window))
                                    .hide_code_block_copy_button()
                                    .on_url_click(move |link, window, cx| {
                                        if let Some(renderer) = GlobalDiagnosticRenderer::global(cx) {
                                            this.update(cx, |this, cx| {
                                                renderer.as_ref().open_link(this, link, window, cx);
                                            })
                                            .ok();
                                        }
                                    }),
                            ),
                    )
                    .child(div().absolute().top_1().right_1().child({
                        let message = self.local_diagnostic.diagnostic.message.as_shared_string().clone();
                        CopyButton::new("copy-diagnostic", message).tooltip_label("Copy Diagnostic")
                    }))
                    .custom_scrollbars(
                        Scrollbars::new(ScrollAxes::Both).tracked_scroll_handle(&self.scroll_handle),
                        window,
                        cx,
                    ),
            )
            .into_any_element()
    }
}

fn hide_popovers(editor: &mut Editor, cx: &mut Context<Editor>) -> bool {
    let info_popovers = editor.hover_state.info_popovers.drain(..);
    let diagnostics_popover = editor.hover_state.diagnostic_popover.take();
    let did_hide = info_popovers.count() > 0 || diagnostics_popover.is_some();

    editor.hover_state.info_task = None;
    editor.hover_state.hiding_delay_task = None;
    editor.hover_state.closest_mouse_distance = None;

    editor.clear_background_highlights(HighlightKey::HoverState, cx);

    if did_hide {
        cx.notify();
    }

    did_hide
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::parse_file_link;

    #[test]
    fn decodes_percent_encoded_path_and_keeps_fragment() {
        let (path, fragment) = parse_file_link("file:///tmp/a%20b.rs#L3").unwrap();
        assert_eq!(path, PathBuf::from("/tmp/a b.rs"));
        assert_eq!(fragment.as_deref(), Some("L3"));
    }

    #[test]
    fn rejects_non_file_scheme() {
        assert!(parse_file_link("https://example.com/a.rs").is_none());
    }
}
