use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use editor::Editor;
use editor::GotoDefinitionKind;
use editor::OpenResultsIn;
use editor::actions::FindAllReferences;
use editor::actions::GoToDefinition;
use editor::actions::GoToImplementation;
use editor::actions::GoToTypeDefinition;
use editor::hover_links::HoverLink;
use file_icons::FileIcons;
use fuzzy::StringMatchCandidate;
use gpui::ActionTable;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncWindowContext;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::HighlightStyle;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::Styled as _;
use gpui::StyledText;
use gpui::Subscription;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::TextStyle;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use gpui::relative;
use gpui::rems;
use gpui_shared_string::SharedString;
use gpui_util::ResultExt as _;
use language::Buffer;
use language::LanguageAwareStyling;
use language::Location;
use language_core::highlight_map::HighlightId;
use picker::Picker;
use picker::PickerDelegate;
use project::LocationLink;
use project::ProjectPath;
use rope::Point;
use rustc_hash::FxHashMap;
use text::Anchor;
use ui::Color;
use ui::Divider;
use ui::DynamicSpacing;
use ui::Icon;
use ui::IconSize;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::ListItem;
use ui::ListItemSpacing;
use ui::Toggleable as _;
use ui::font;
use ui::h_flex;
use ui::v_flex;
use workspace::ModalView;
use workspace::Toast;
use workspace::Workspace;
use workspace::notifications::NotificationId;
use workspace::pane::NavigationEntry;

/// Handles the navigation actions on full editors, ahead of the editor's own handlers. When
/// the action resolves to [`OpenResultsIn::Picker`], we open the filterable picker; otherwise
/// we `cx.propagate()` so the editor's own handler runs and builds a multibuffer.
pub fn init(editor_actions: &mut ActionTable<Editor>) {
    let is_full = |editor: &Editor, _: &App| editor.mode().is_full();
    editor_actions.add_if(is_full, |editor, action: &GoToDefinition, window, cx| {
        handle_nav_action(action.open_results_in, LspPickerKind::Definition, editor, window, cx);
    });
    editor_actions.add_if(is_full, |editor, action: &GoToImplementation, window, cx| {
        handle_nav_action(action.open_results_in, LspPickerKind::Implementation, editor, window, cx);
    });
    editor_actions.add_if(is_full, |editor, action: &GoToTypeDefinition, window, cx| {
        handle_nav_action(action.open_results_in, LspPickerKind::TypeDefinition, editor, window, cx);
    });
    editor_actions.add_if(is_full, |editor, action: &FindAllReferences, window, cx| {
        handle_nav_action(action.open_results_in, LspPickerKind::References, editor, window, cx);
    });
}

/// Either opens the picker for the editor, or propagates the action so the
/// editor's built-in (multibuffer) handler runs. A `None` argument falls back to
/// opening the multibuffer.
fn handle_nav_action(
    open_results_in: Option<OpenResultsIn>,
    kind: LspPickerKind,
    editor: &Editor,
    window: &Window,
    cx: &mut Context<Editor>,
) {
    if open_results_in != Some(OpenResultsIn::Picker) {
        cx.propagate();
        return;
    }
    let Some(workspace) = editor.workspace() else {
        return;
    };
    let editor = cx.entity();
    workspace.update(cx, |_, cx| LspLocationsPicker::open(kind, editor, window, cx));
}

/// Runs the LSP query for `kind` and returns the raw locations. Returns `None`
/// (and reports any error) when there is nothing to query, so the caller stops
/// without an empty-results toast. Deduplication and dropping fileless results
/// happen later in [`build_location_matches`].
async fn run_picker_query(
    kind: LspPickerKind,
    editor: &WeakEntity<Editor>,
    workspace: &WeakEntity<Workspace>,
    cx: &mut AsyncWindowContext,
) -> Option<Vec<Location>> {
    let query = editor.update(cx, |editor, cx| kind.run_query(editor, cx)).ok().flatten()?;
    match query.await {
        Ok(locations) => Some(locations),
        Err(error) => {
            log::error!("LSP {kind:?} query failed: {error:#}");
            workspace.update(cx, |workspace, cx| workspace.show_error(error, cx)).log_err();
            None
        }
    }
}

/// Runs the query for `kind` and builds the displayable, deduped matches.
async fn run_picker_matches(
    kind: LspPickerKind,
    editor: &WeakEntity<Editor>,
    workspace: &WeakEntity<Workspace>,
    cx: &mut AsyncWindowContext,
) -> Option<Vec<LocationMatch>> {
    let locations = run_picker_query(kind, editor, workspace, cx).await?;
    editor.update(cx, |_, cx| build_location_matches(&locations, cx)).ok()
}

fn show_no_results_toast(workspace: &WeakEntity<Workspace>, kind: LspPickerKind, cx: &mut AsyncWindowContext) {
    workspace
        .update(cx, |workspace, cx| {
            struct NoLspResults;
            workspace
                .show_toast(Toast::new(NotificationId::unique::<NoLspResults>(), kind.empty_message()).autohide(), cx);
        })
        .log_err();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LspPickerKind {
    References,
    Definition,
    Implementation,
    TypeDefinition,
}

impl LspPickerKind {
    const fn placeholder(self) -> &'static str {
        match self {
            LspPickerKind::References => "Filter references…",
            LspPickerKind::Definition => "Filter definitions…",
            LspPickerKind::Implementation => "Filter implementations…",
            LspPickerKind::TypeDefinition => "Filter type definitions…",
        }
    }

    /// Message shown when the query produces no results, so the command does not
    /// appear to silently do nothing.
    const fn empty_message(self) -> &'static str {
        match self {
            LspPickerKind::References => "No references found",
            LspPickerKind::Definition => "No definitions found",
            LspPickerKind::Implementation => "No implementations found",
            LspPickerKind::TypeDefinition => "No type definitions found",
        }
    }

    /// Runs the query for this kind against the active editor, returning the raw
    /// locations to populate the picker.
    fn run_query(self, editor: &mut Editor, cx: &mut Context<Editor>) -> Option<Task<anyhow::Result<Vec<Location>>>> {
        match self {
            LspPickerKind::References => editor.find_all_references_locations(cx),
            LspPickerKind::Definition => editor.definition_locations_of_kind(GotoDefinitionKind::Symbol, cx),
            LspPickerKind::Implementation => {
                editor.definition_locations_of_kind(GotoDefinitionKind::Implementation, cx)
            }
            LspPickerKind::TypeDefinition => editor.definition_locations_of_kind(GotoDefinitionKind::Type, cx),
        }
    }
}

struct LspLocationsPicker {
    picker: Entity<Picker<LspLocationsDelegate>>,
    _subscription: Subscription,
}

impl LspLocationsPicker {
    /// Opens the picker for `kind`: runs a fresh LSP query and shows the
    /// results. An empty definitions query falls back to references, matching
    /// [`Editor::go_to_definition`].
    fn open(kind: LspPickerKind, editor: Entity<Editor>, window: &Window, cx: &Context<Workspace>) {
        let editor = editor.downgrade();
        cx.spawn_in(window, async move |workspace, cx| {
            // The kind the user invoked, kept for user-facing messages even if
            // the query below falls back to references.
            let invoked_kind = kind;
            let mut kind = kind;

            // Count on the built matches (not raw locations): they are deduped by
            // range and exclude fileless results, so a single distinct result
            // jumps directly and a fileless-only result reports "no results"
            // instead of opening a blank picker.
            let Some(mut matches) = run_picker_matches(kind, &editor, &workspace, cx).await else {
                return;
            };

            if matches.is_empty() && kind == LspPickerKind::Definition {
                kind = LspPickerKind::References;
                let Some(references) = run_picker_matches(kind, &editor, &workspace, cx).await else {
                    return;
                };
                matches = references;
            }

            if matches.is_empty() {
                show_no_results_toast(&workspace, invoked_kind, cx);
                return;
            }

            if matches.len() == 1 {
                if let Some(location_match) = matches.into_iter().next() {
                    let location = Location { buffer: location_match.buffer, range: location_match.anchor_range };
                    if let Ok(task) =
                        editor.update_in(cx, |editor, window, cx| editor.open_location(location, false, window, cx))
                    {
                        task.await.log_err();
                    }
                }
                return;
            }

            workspace
                .update_in(cx, |workspace, window, cx| {
                    workspace.toggle_modal(window, cx, |window, cx| Self::new(kind, matches, editor, None, window, cx));
                })
                .log_err();
        })
        .detach();
    }

    fn new(
        kind: LspPickerKind,
        matches: Vec<LocationMatch>,
        editor: WeakEntity<Editor>,
        origin: Option<NavigationEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let delegate = LspLocationsDelegate::new(kind, matches, editor, origin);
        let picker = cx.new(|cx| Picker::list(delegate, window, cx));
        let subscription = cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| {
            cx.emit(DismissEvent);
        });
        Self { picker, _subscription: subscription }
    }
}

impl ModalView for LspLocationsPicker {}

impl EventEmitter<DismissEvent> for LspLocationsPicker {}

impl Focusable for LspLocationsPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for LspLocationsPicker {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().child(self.picker.clone())
    }
}

struct LocationMatch {
    path: ProjectPath,
    buffer: Entity<Buffer>,
    anchor_range: Range<Anchor>,
    range: Range<usize>,
    display_text: String,
    syntax_highlights: Vec<(Range<usize>, HighlightId)>,
    match_range: Range<usize>,
    line_number: u32,
}

/// A row in the grouped display list: a non-selectable file header, a match, or
/// a separator between file groups. `selected_index` indexes into this list.
enum Entry {
    Header(ProjectPath),
    Match(usize),
    Separator,
}

struct LspLocationsDelegate {
    kind: LspPickerKind,
    editor: WeakEntity<Editor>,
    origin: Option<NavigationEntry>,
    all_matches: Vec<LocationMatch>,
    candidates: Arc<[StringMatchCandidate]>,
    matches: Vec<usize>,
    entries: Vec<Entry>,
    selected_index: usize,
    max_line_number: u32,
}

impl LspLocationsDelegate {
    fn new(
        kind: LspPickerKind,
        all_matches: Vec<LocationMatch>,
        editor: WeakEntity<Editor>,
        origin: Option<NavigationEntry>,
    ) -> Self {
        // Match against the line text and the file path, mirroring the fuzzy
        // matching every other ed picker uses.
        let candidates = all_matches
            .iter()
            .enumerate()
            .map(|(index, location_match)| {
                StringMatchCandidate::new(
                    index,
                    format!("{} {}", location_match.display_text, location_match.path.path.as_unix_str()),
                )
            })
            .collect();
        let matches = (0..all_matches.len()).collect();
        let mut this = Self {
            kind,
            editor,
            origin,
            all_matches,
            candidates,
            matches,
            entries: Vec::new(),
            selected_index: 0,
            max_line_number: 0,
        };
        this.rebuild_entries();
        this
    }

    /// Rebuilds the grouped [`Self::entries`] from the filtered [`Self::matches`]:
    /// one header per file, its matches, and a separator before every group
    /// after the first. Selection snaps to the first selectable row.
    fn rebuild_entries(&mut self) {
        let mut entries = Vec::with_capacity(self.matches.len());
        let mut last_path: Option<&ProjectPath> = None;
        let mut max_line_number = 0;
        for &match_index in &self.matches {
            let location_match = &self.all_matches[match_index];
            if last_path != Some(&location_match.path) {
                if last_path.is_some() {
                    entries.push(Entry::Separator);
                }
                entries.push(Entry::Header(location_match.path.clone()));
                last_path = Some(&location_match.path);
            }
            max_line_number = max_line_number.max(location_match.line_number);
            entries.push(Entry::Match(match_index));
        }
        self.entries = entries;
        self.max_line_number = max_line_number;
        self.selected_index = self.first_selectable_index().unwrap_or(0);
    }

    fn first_selectable_index(&self) -> Option<usize> {
        self.entries.iter().position(|entry| matches!(entry, Entry::Match(_)))
    }

    fn selected_location_match(&self) -> Option<&LocationMatch> {
        match self.entries.get(self.selected_index)? {
            Entry::Match(match_index) => self.all_matches.get(*match_index),
            Entry::Header(_) | Entry::Separator => None,
        }
    }

    fn open_selected(&mut self, split: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(location_match) = self.selected_location_match() else {
            return;
        };
        let location = Location { buffer: location_match.buffer.clone(), range: location_match.anchor_range.clone() };
        let Some(editor) = self.editor.upgrade() else {
            return;
        };
        editor
            .update(cx, |editor, cx| {
                if let Some(origin) = self.origin.take() {
                    editor.navigate_to_hover_links(
                        None,
                        vec![HoverLink::Text(LocationLink { origin: None, target: location })],
                        Some(origin),
                        split,
                        window,
                        cx,
                    )
                } else {
                    editor.open_location(location, split, window, cx)
                }
            })
            .detach_and_log_err(cx);
        cx.emit(DismissEvent);
    }
}

fn build_location_matches(locations: &[Location], cx: &App) -> Vec<LocationMatch> {
    use gpui::EntityId;
    let mut snapshots: FxHashMap<EntityId, language::BufferSnapshot> = FxHashMap::default();
    let mut matches = Vec::with_capacity(locations.len());

    for location in locations {
        let snapshot =
            snapshots.entry(location.buffer.entity_id()).or_insert_with(|| location.buffer.read(cx).snapshot());

        let Some(file) = snapshot.file() else {
            continue;
        };
        let path = ProjectPath { worktree_id: file.worktree_id(cx), path: Arc::clone(file.path()) };

        let start_offset: usize = snapshot.summary_for_anchor(&location.range.start);
        let end_offset: usize = snapshot.summary_for_anchor(&location.range.end);
        let row = snapshot.offset_to_point(start_offset).row;
        let line_start = snapshot.point_to_offset(Point::new(row, 0));
        let line_end = snapshot.point_to_offset(Point::new(row, snapshot.line_len(row)));
        let full_line: String = snapshot.text_for_range(line_start..line_end).collect();

        // The row shows the line with leading indentation trimmed. Offsets below
        // are relative to that displayed text.
        let display_text = full_line.trim_start().to_owned();
        let visible_start = line_end.saturating_sub(display_text.len());
        let visible_end = line_end;

        // Precompute syntax highlights for the displayed text so rendering a row
        // never re-snapshots the buffer or re-runs highlighting.
        let mut syntax_highlights = Vec::new();
        let mut offset = 0;
        for chunk in
            snapshot.chunks(visible_start..visible_end, LanguageAwareStyling { syntax: true, diagnostics: false })
        {
            let chunk_len = chunk.text.len();
            if let Some(id) = chunk.syntax_highlight_id {
                syntax_highlights.push((offset..offset + chunk_len, id));
            }
            offset += chunk_len;
        }

        // The match span, clamped into the displayed text. `clamp` bounds each
        // endpoint to the line; `min`/`max` then keep the range well-ordered even
        // for a malformed/inverted LSP range (clamping alone preserves bounds but
        // not `start <= end`).
        let clamped_start = start_offset.clamp(visible_start, visible_end) - visible_start;
        let clamped_end = end_offset.clamp(visible_start, visible_end) - visible_start;
        let match_range = clamped_start.min(clamped_end)..clamped_start.max(clamped_end);

        matches.push(LocationMatch {
            path,
            buffer: location.buffer.clone(),
            anchor_range: location.range.clone(),
            range: start_offset..end_offset,
            display_text,
            syntax_highlights,
            match_range,
            line_number: row + 1,
        });
    }

    // Group by file and order by position so the grouped display list is stable,
    // then drop exact-duplicate ranges a server may report more than once.
    matches.sort_by(|a, b| a.path.cmp(&b.path).then(a.range.start.cmp(&b.range.start)));
    matches.dedup_by(|a, b| a.path == b.path && a.range == b.range);
    matches
}

impl PickerDelegate for LspLocationsDelegate {
    type ListItem = AnyElement;

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        self.kind.placeholder().into()
    }

    fn match_count(&self) -> usize {
        self.entries.len()
    }

    fn can_select(&self, ix: usize, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> bool {
        matches!(self.entries.get(ix), Some(Entry::Match(_)))
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn select_on_hover(&self) -> bool {
        false
    }

    fn set_selected_index(&mut self, ix: usize, _window: &mut Window, _cx: &mut Context<Picker<Self>>) {
        self.selected_index = ix;
    }

    fn update_matches(&mut self, query: String, _window: &mut Window, cx: &mut Context<Picker<Self>>) -> Task<()> {
        let query = query.trim().to_owned();
        let candidates = Arc::clone(&self.candidates);
        cx.spawn(async move |picker, cx| {
            let matches = if query.is_empty() {
                (0..candidates.len()).collect()
            } else {
                let string_matches = fuzzy::match_strings_async(
                    &candidates,
                    &query,
                    fuzzy::Case::Ignore,
                    fuzzy::LengthPenalty::On,
                    candidates.len(),
                    &AtomicBool::default(),
                    cx.background_executor().clone(),
                )
                .await;
                let mut indices =
                    string_matches.into_iter().map(|string_match| string_match.candidate_id).collect::<Vec<_>>();
                // Restore the file-grouped, positional order (fuzzy returns by score).
                indices.sort_unstable();
                indices
            };
            picker
                .update(cx, |picker, cx| {
                    picker.delegate.matches = matches;
                    picker.delegate.rebuild_entries();
                    cx.notify();
                })
                .ok();
        })
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.open_selected(secondary, window, cx);
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        cx.emit(DismissEvent);
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        match self.entries.get(ix)? {
            Entry::Separator => {
                Some(div().py(DynamicSpacing::Base04.rems()).child(Divider::horizontal()).into_any_element())
            }
            Entry::Header(path) => {
                let file_name = path.path.file_name().map_or_default(str::to_owned);
                let directory = path.path.parent().map(|x| x.display()).map_or_default(SharedString::new);
                let file_icon = FileIcons::get_icon(path.path.as_std_path(), cx)
                    .map(|icon| Icon::from_path(icon).color(Color::Muted).size(IconSize::Small));
                Some(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .px(DynamicSpacing::Base06.rems())
                        .py_1()
                        .gap_1p5()
                        .children(file_icon)
                        .child(h_flex().gap_1().child(Label::new(file_name).size(LabelSize::Small)).when(
                            !directory.is_empty(),
                            |this| {
                                this.child(
                                    Label::new(directory).size(LabelSize::Small).color(Color::Muted).truncate_start(),
                                )
                            },
                        ))
                        .into_any_element(),
                )
            }
            Entry::Match(match_index) => {
                let location_match = self.all_matches.get(*match_index)?;
                Some(
                    ListItem::new(ix)
                        .spacing(ListItemSpacing::Sparse)
                        .inset(true)
                        .toggle_state(selected)
                        .child(
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .gap_2p5()
                                .text_sm()
                                .child(
                                    h_flex()
                                        .w(rems((self.max_line_number.max(1).ilog10() + 1) as f32 * 0.5))
                                        .justify_end()
                                        .child(
                                            Label::new(location_match.line_number.to_string())
                                                .color(Color::Custom(theme::theme().colors().text_muted.opacity(0.5))),
                                        ),
                                )
                                .child(
                                    div().flex_1().min_w_0().truncate().child(render_matched_line(location_match, cx)),
                                ),
                        )
                        .into_any_element(),
                )
            }
        }
    }
}

/// Renders the precomputed displayed line, resolving the stored syntax highlight
/// ids against the current theme and overlaying the match with a highlighted
/// background and bold weight.
fn render_matched_line(location_match: &LocationMatch, cx: &App) -> StyledText {
    let text_style = TextStyle {
        color: theme::theme().colors().text,
        font_family: font::buffer_font().family.clone(),
        font_features: font::buffer_font().features.clone(),
        font_size: font::buffer_font_size(cx).into(),
        font_weight: font::buffer_font().weight,
        line_height: relative(1.),
        ..Default::default()
    };

    let syntax_theme = theme::theme().syntax();
    let syntax_highlights = location_match
        .syntax_highlights
        .iter()
        .filter_map(|(range, id)| Some((range.clone(), syntax_theme.get(*id).copied()?)))
        .collect::<Vec<_>>();

    let match_style = HighlightStyle {
        background_color: Some(theme::theme().colors().search_match_background),
        font_weight: Some(gpui::FontWeight::BOLD),
        ..Default::default()
    };
    let match_highlight = (location_match.match_range.clone(), match_style);

    let highlights = gpui::combine_highlights(syntax_highlights, [match_highlight]);
    StyledText::new(location_match.display_text.clone()).with_default_highlights(&text_style, highlights)
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;

    use super::*;

    #[test]
    fn init_handles_navigation_on_full_editors_only() {
        let mut table = ActionTable::default();
        init(&mut table);

        let mut expected = [
            TypeId::of::<GoToDefinition>(),
            TypeId::of::<GoToImplementation>(),
            TypeId::of::<GoToTypeDefinition>(),
            TypeId::of::<FindAllReferences>(),
        ];
        expected.sort();
        assert_eq!(table.action_types(), expected);
        assert!(table.conditional().all(|conditional| conditional));
    }
}
