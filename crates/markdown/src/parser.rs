use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use gpui::SharedString;
use linkify::LinkFinder;
use pulldown_cmark::Alignment;
use pulldown_cmark::CowStr;
use pulldown_cmark::HeadingLevel;
use pulldown_cmark::LinkType;
use pulldown_cmark::MetadataBlockKind;
use pulldown_cmark::Options;
use pulldown_cmark::Parser;
pub use pulldown_cmark::TagEnd as MarkdownTagEnd;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;

use crate::MarkdownOptions;
use crate::path_range::PathWithRange;

const PARSE_OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_FOOTNOTES)
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS)
    .union(Options::ENABLE_SMART_PUNCTUATION)
    .union(Options::ENABLE_HEADING_ATTRIBUTES)
    .union(Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS)
    .union(Options::ENABLE_OLD_FOOTNOTES)
    .union(Options::ENABLE_GFM)
    .union(Options::ENABLE_SUPERSCRIPT)
    .union(Options::ENABLE_SUBSCRIPT);

#[derive(Default)]
struct ParseState {
    events: Vec<(Range<usize>, MarkdownEvent)>,
    root_block_starts: Vec<usize>,
    depth: usize,
}

#[derive(Debug, Default)]
pub(crate) struct ParsedMarkdownData {
    pub(crate) events: Vec<(Range<usize>, MarkdownEvent)>,
    pub(crate) language_names: FxHashSet<SharedString>,
    pub(crate) language_paths: FxHashSet<Arc<str>>,
    pub(crate) root_block_starts: Vec<usize>,
    pub(crate) metadata_blocks: BTreeMap<usize, ParsedMetadataBlock>,
    pub(crate) heading_slugs: FxHashMap<SharedString, usize>,
    pub(crate) footnote_definitions: FxHashMap<SharedString, usize>,
    /// Source spans of link reference definitions (`[id]: https://example.com`), which are
    /// consumed by the parser and never appear in any event range.
    pub(crate) link_definition_spans: Vec<Range<usize>>,
    pub(crate) has_untagged_code_block: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ParsedMetadataBlock {
    pub(crate) content_range: Range<usize>,
    pub(crate) rows: Option<Vec<MetadataRow>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MetadataRow {
    pub(crate) key: Range<usize>,
    pub(crate) value: Range<usize>,
}

impl ParseState {
    fn push_event(&mut self, range: Range<usize>, event: MarkdownEvent) {
        match &event {
            MarkdownEvent::Start(_) => {
                if self.depth == 0 {
                    self.root_block_starts.push(range.start);
                    self.events.push((range.clone(), MarkdownEvent::RootStart));
                }
                self.depth += 1;
                self.events.push((range, event));
            }
            MarkdownEvent::End(_) => {
                self.events.push((range.clone(), event));
                if self.depth > 0 {
                    self.depth -= 1;
                    if self.depth == 0 {
                        let root_block_index = self.root_block_starts.len() - 1;
                        self.events.push((range, MarkdownEvent::RootEnd(root_block_index)));
                    }
                }
            }
            MarkdownEvent::Rule if self.depth == 0 && !range.is_empty() => {
                self.root_block_starts.push(range.start);
                let root_block_index = self.root_block_starts.len() - 1;
                self.events.push((range.clone(), MarkdownEvent::RootStart));
                self.events.push((range.clone(), event));
                self.events.push((range, MarkdownEvent::RootEnd(root_block_index)));
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => {
                self.events.push((range, event));
            }
        }
    }
}

const MAX_DUPLICATE_HEADING_SLUGS: usize = 128;

fn build_heading_slugs(source: &str, events: &[(Range<usize>, MarkdownEvent)]) -> FxHashMap<SharedString, usize> {
    let mut slugs = FxHashMap::default();
    let mut slug_counts: FxHashMap<String, usize> = FxHashMap::default();
    let mut inside_heading = false;
    let mut heading_text = String::new();
    let mut heading_source_start: Option<usize> = None;

    for (range, event) in events {
        match event {
            MarkdownEvent::Start(MarkdownTag::Heading { .. }) => {
                inside_heading = true;
                heading_text.clear();
                heading_source_start = None;
            }
            MarkdownEvent::End(MarkdownTagEnd::Heading(_)) if inside_heading => {
                let source_offset = heading_source_start.unwrap_or(range.start);
                let base_slug = generate_heading_slug(&heading_text);
                let count = slug_counts.entry(base_slug.clone()).or_insert(0);
                let mut slug = if *count == 0 { base_slug.clone() } else { format!("{base_slug}-{count}") };
                *count += 1;
                while slugs.contains_key(slug.as_str()) {
                    let Some(count) = slug_counts.get_mut(&base_slug) else {
                        slug.clear();
                        break;
                    };
                    if *count >= MAX_DUPLICATE_HEADING_SLUGS {
                        slug.clear();
                        break;
                    }
                    slug = format!("{base_slug}-{count}");
                    *count += 1;
                }
                if !slug.is_empty() {
                    slugs.insert(SharedString::from(slug), source_offset);
                }
                inside_heading = false;
            }
            MarkdownEvent::Text | MarkdownEvent::Code if inside_heading => {
                if heading_source_start.is_none() {
                    heading_source_start = Some(range.start);
                }
                heading_text.push_str(&source[range.clone()]);
            }
            MarkdownEvent::SubstitutedCode(substituted) if inside_heading => {
                if heading_source_start.is_none() {
                    heading_source_start = Some(range.start);
                }
                heading_text.push_str(substituted);
            }
            MarkdownEvent::SubstitutedText(substituted) if inside_heading => {
                if heading_source_start.is_none() {
                    heading_source_start = Some(range.start);
                }
                heading_text.push_str(substituted);
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        }
    }

    slugs
}

fn parse_metadata_table_rows(source: &str, source_range: Range<usize>) -> Option<Vec<MetadataRow>> {
    let mut rows = Vec::new();
    let mut line_start = source_range.start;

    for line in source[source_range].split_inclusive('\n') {
        let line_end = line_start + line.len();
        let content_end = line_start + line.trim_end_matches(['\r', '\n']).len();
        let content_range = line_start..content_end;
        let line_text = &source[content_range.clone()];

        if line_text.is_empty() || line_text.chars().next().is_some_and(char::is_whitespace) {
            return None;
        }

        let delimiter = line_text.find(':')?;
        let key = trim_metadata_range(source, content_range.start..content_range.start + delimiter);
        let value = trim_metadata_range(source, content_range.start + delimiter + 1..content_range.end);
        if key.is_empty() || value.is_empty() {
            return None;
        }

        rows.push(MetadataRow { key, value });
        line_start = line_end;
    }

    if rows.is_empty() { None } else { Some(rows) }
}

fn trim_metadata_range(source: &str, range: Range<usize>) -> Range<usize> {
    let text = &source[range.clone()];
    let start_offset = text.len() - text.trim_start().len();
    let end_offset = text.trim_end().len();
    let start = range.start + start_offset;
    let end = (range.start + end_offset).max(start);
    start..end
}

fn yaml_frontmatter_candidate(text: &str) -> Option<&str> {
    let after_fence = text.strip_prefix("---")?;
    let opening_whitespace_length =
        after_fence.bytes().take_while(|byte| *byte != b'\n' && byte.is_ascii_whitespace()).count();
    let after_opening_line = after_fence.get(opening_whitespace_length..)?.strip_prefix('\n')?;

    let first_content = after_opening_line.trim_start_matches([' ', '\t', '\u{b}', '\u{c}']);
    if first_content.is_empty() || first_content.starts_with(['\r', '\n']) {
        return None;
    }

    let mut line_start = text.len() - after_opening_line.len();
    let lines = after_opening_line.split_inclusive('\n');
    for line in lines {
        if let Some(suffix) = line.strip_prefix("---").or_else(|| line.strip_prefix("...")) {
            let suffix = suffix.trim_start_matches(' ');
            let line_ending_length = if suffix.starts_with("\r\n") {
                Some(2)
            } else if suffix.starts_with(['\r', '\n']) {
                Some(1)
            } else if suffix.is_empty() {
                Some(0)
            } else {
                None
            };
            if let Some(line_ending_length) = line_ending_length {
                return text.get(..line_start + line.len() - suffix.len() + line_ending_length);
            }
        }
        line_start += line.len();
    }
    None
}

#[derive(Debug)]
struct TextRange<'a> {
    source_range: Range<usize>,
    merged_range: Range<usize>,
    parsed: CowStr<'a>,
}

fn event_for(text: &str, range: Range<usize>, str: &str) -> (Range<usize>, MarkdownEvent) {
    if str == &text[range.clone()] {
        (range, MarkdownEvent::Text)
    } else {
        (range, MarkdownEvent::SubstitutedText(str.to_owned()))
    }
}

fn push_autolinked_text(
    text: &str,
    merged_text: &str,
    ranges: &mut std::iter::Peekable<std::vec::IntoIter<TextRange<'_>>>,
    state: &mut ParseState,
) {
    let mut finder = LinkFinder::new();
    finder.kinds(&[linkify::LinkKind::Url]);

    // Find links in the merged text
    for link in finder.links(merged_text) {
        let link_start_in_merged = link.start();
        let link_end_in_merged = link.end();

        while ranges.peek().is_some_and(|range| range.merged_range.end <= link_start_in_merged) {
            let range = ranges.next().expect("range was just peeked");
            let (range, event) = event_for(text, range.source_range, &range.parsed);
            state.push_event(range, event);
        }

        let Some(range) = ranges.peek_mut() else {
            continue;
        };
        let prefix_len = link_start_in_merged - range.merged_range.start;
        if prefix_len > 0 {
            let (head, tail) = range.parsed.split_at(prefix_len);
            let (event_range, event) =
                event_for(text, range.source_range.start..range.source_range.start + prefix_len, head);
            state.push_event(event_range, event);
            range.parsed = CowStr::Boxed(tail.into());
            range.merged_range.start += prefix_len;
            range.source_range.start += prefix_len;
        }

        let link_start_in_source = range.source_range.start;
        let mut link_end_in_source = range.source_range.end;
        let mut link_events = Vec::new();

        while ranges.peek().is_some_and(|range| range.merged_range.end <= link_end_in_merged) {
            let range = ranges.next().expect("range was just peeked");
            link_end_in_source = range.source_range.end;
            link_events.push(event_for(text, range.source_range, &range.parsed));
        }

        if let Some(range) = ranges.peek_mut() {
            let prefix_len = link_end_in_merged - range.merged_range.start;
            if prefix_len > 0 {
                let (head, tail) = range.parsed.split_at(prefix_len);
                link_events.push(event_for(
                    text,
                    range.source_range.start..range.source_range.start + prefix_len,
                    head,
                ));
                range.parsed = CowStr::Boxed(tail.into());
                range.merged_range.start += prefix_len;
                range.source_range.start += prefix_len;
                link_end_in_source = range.source_range.start;
            }
        }
        let link_range = link_start_in_source..link_end_in_source;

        state.push_event(
            link_range.clone(),
            MarkdownEvent::Start(MarkdownTag::Link {
                link_type: LinkType::Autolink,
                dest_url: SharedString::from(link.as_str()),
                title: SharedString::default(),
                id: SharedString::default(),
            }),
        );
        for (range, event) in link_events {
            state.push_event(range, event);
        }
        state.push_event(link_range, MarkdownEvent::End(MarkdownTagEnd::Link));
    }
}

pub(crate) fn parse_markdown_with_options(text: &str, options: MarkdownOptions) -> ParsedMarkdownData {
    let MarkdownOptions { parse_heading_slugs, render_metadata_blocks: parse_metadata_blocks } = options;
    let mut state = ParseState::default();
    let mut language_names = FxHashSet::default();
    let mut language_paths = FxHashSet::default();
    let mut has_untagged_code_block = false;
    let mut metadata_blocks = BTreeMap::default();
    let mut within_link = false;
    let mut within_code_block = false;
    let mut within_metadata = false;
    let mut within_table = false;
    let mut current_metadata_block_start = None;
    let mut metadata_block_content_range: Option<Range<usize>> = None;
    let mut frontmatter = Vec::new();
    if parse_metadata_blocks && let Some(candidate) = yaml_frontmatter_candidate(text) {
        let mut parser = Parser::new_ext(candidate, PARSE_OPTIONS.union(Options::ENABLE_YAML_STYLE_METADATA_BLOCKS))
            .into_offset_iter()
            .peekable();
        if let Some((
            pulldown_cmark::Event::Start(pulldown_cmark::Tag::MetadataBlock(MetadataBlockKind::YamlStyle)),
            range,
        )) = parser.peek()
        {
            let frontmatter_end = range.end;
            frontmatter.extend(parser.take_while(|(_, range)| range.start < frontmatter_end));
        }
    }
    let body_start = frontmatter.last().map_or(0, |(_, range)| range.end);
    let parser = Parser::new_ext(&text[body_start..], PARSE_OPTIONS);
    let mut link_definition_spans = parser
        .reference_definitions()
        .iter()
        .map(|(_, definition)| definition.span.start + body_start..definition.span.end + body_start)
        .collect::<Vec<_>>();
    link_definition_spans.sort_by_key(|span| span.start);
    let mut parser = frontmatter
        .into_iter()
        .chain(
            parser.into_offset_iter().map(|(event, range)| (event, range.start + body_start..range.end + body_start)),
        )
        .peekable();
    while let Some((pulldown_event, range)) = parser.next() {
        if within_metadata && !parse_metadata_blocks {
            if let pulldown_cmark::Event::End(pulldown_cmark::TagEnd::MetadataBlock(_)) = pulldown_event {
                within_metadata = false;
                current_metadata_block_start = None;
                metadata_block_content_range = None;
            }
            continue;
        }
        match pulldown_event {
            pulldown_cmark::Event::Start(tag) => {
                let tag = match tag {
                    pulldown_cmark::Tag::Link { link_type, dest_url, title, id } => {
                        within_link = true;
                        MarkdownTag::Link {
                            link_type,
                            dest_url: SharedString::from(dest_url.into_string()),
                            title: SharedString::from(title.into_string()),
                            id: SharedString::from(id.into_string()),
                        }
                    }
                    pulldown_cmark::Tag::MetadataBlock(kind) => {
                        within_metadata = true;
                        current_metadata_block_start = Some(range.start);
                        metadata_block_content_range = None;
                        if !parse_metadata_blocks {
                            continue;
                        }
                        MarkdownTag::MetadataBlock(kind)
                    }
                    pulldown_cmark::Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Indented) => {
                        within_code_block = true;
                        MarkdownTag::CodeBlock {
                            kind: CodeBlockKind::Indented,
                            metadata: CodeBlockMetadata {
                                content_range: range.clone(),
                                line_count: 1,
                                is_fenced_closed: false,
                            },
                        }
                    }
                    pulldown_cmark::Tag::CodeBlock(pulldown_cmark::CodeBlockKind::Fenced(ref info)) => {
                        within_code_block = true;
                        let code_block_source = &text[range.clone()];
                        let content_range = extract_code_block_content_range(code_block_source);
                        let is_fenced_closed = content_range.end < code_block_source.len();
                        let content_range = content_range.start + range.start..content_range.end + range.start;

                        // Valid to use bytes since multi-byte UTF-8 doesn't use ASCII chars.
                        let line_count = text[content_range.clone()].bytes().filter(|c| *c == b'\n').count();

                        let metadata = CodeBlockMetadata { content_range, line_count, is_fenced_closed };

                        let info = info.trim();
                        let kind = if info.is_empty() {
                            has_untagged_code_block = true;
                            CodeBlockKind::Fenced
                            // Languages should never contain a slash, and PathRanges always should.
                            // (Models are told to specify them relative to a workspace root.)
                        } else if info.contains('/') {
                            let path_range = PathWithRange::new(info);
                            language_paths.insert(Arc::clone(&path_range.path));
                            CodeBlockKind::FencedSrc(path_range)
                        } else {
                            let language = SharedString::from(info);
                            language_names.insert(language.clone());
                            CodeBlockKind::FencedLang(language)
                        };

                        MarkdownTag::CodeBlock { kind, metadata }
                    }
                    pulldown_cmark::Tag::Paragraph => MarkdownTag::Paragraph,
                    pulldown_cmark::Tag::Heading { level, id, classes, attrs } => {
                        let id = id.map(|id| SharedString::from(id.into_string()));
                        let classes = classes.into_iter().map(|c| SharedString::from(c.into_string())).collect();
                        let attrs = attrs
                            .into_iter()
                            .map(|(key, value)| {
                                (
                                    SharedString::from(key.into_string()),
                                    value.map(|v| SharedString::from(v.into_string())),
                                )
                            })
                            .collect();
                        MarkdownTag::Heading { level, id, classes, attrs }
                    }
                    pulldown_cmark::Tag::BlockQuote(kind) => MarkdownTag::BlockQuote(kind),
                    pulldown_cmark::Tag::List(start_number) => MarkdownTag::List(start_number),
                    pulldown_cmark::Tag::Item => MarkdownTag::Item,
                    pulldown_cmark::Tag::FootnoteDefinition(label) => {
                        MarkdownTag::FootnoteDefinition(SharedString::from(label.to_string()))
                    }
                    pulldown_cmark::Tag::Table(alignments) => {
                        within_table = true;
                        MarkdownTag::Table(alignments)
                    }
                    pulldown_cmark::Tag::TableHead => MarkdownTag::TableHead,
                    pulldown_cmark::Tag::TableRow => MarkdownTag::TableRow,
                    pulldown_cmark::Tag::TableCell => MarkdownTag::TableCell,
                    pulldown_cmark::Tag::Emphasis => MarkdownTag::Emphasis,
                    pulldown_cmark::Tag::Strong => MarkdownTag::Strong,
                    pulldown_cmark::Tag::Strikethrough => MarkdownTag::Strikethrough,
                    pulldown_cmark::Tag::Superscript => MarkdownTag::Superscript,
                    pulldown_cmark::Tag::Subscript => MarkdownTag::Subscript,
                    pulldown_cmark::Tag::Image { link_type, dest_url, title, id } => MarkdownTag::Image {
                        link_type,
                        dest_url: SharedString::from(dest_url.into_string()),
                        title: SharedString::from(title.into_string()),
                        id: SharedString::from(id.into_string()),
                    },
                    pulldown_cmark::Tag::HtmlBlock => MarkdownTag::HtmlBlock,
                    pulldown_cmark::Tag::DefinitionList => MarkdownTag::DefinitionList,
                    pulldown_cmark::Tag::DefinitionListTitle => MarkdownTag::DefinitionListTitle,
                    pulldown_cmark::Tag::DefinitionListDefinition => MarkdownTag::DefinitionListDefinition,
                };
                state.push_event(range, MarkdownEvent::Start(tag));
            }
            pulldown_cmark::Event::End(tag) => {
                if tag == pulldown_cmark::TagEnd::Link {
                    within_link = false;
                } else if tag == pulldown_cmark::TagEnd::CodeBlock {
                    within_code_block = false;
                } else if let pulldown_cmark::TagEnd::MetadataBlock(_) = tag {
                    within_metadata = false;
                    let block_start = current_metadata_block_start.take();
                    let content_range = metadata_block_content_range.take();
                    if parse_metadata_blocks
                        && let (Some(block_start), Some(content_range)) = (block_start, content_range)
                    {
                        metadata_blocks.insert(
                            block_start,
                            ParsedMetadataBlock {
                                rows: parse_metadata_table_rows(text, content_range.clone()),
                                content_range,
                            },
                        );
                    }
                    if !parse_metadata_blocks {
                        continue;
                    }
                } else if tag == pulldown_cmark::TagEnd::Table {
                    within_table = false;
                }
                state.push_event(range, MarkdownEvent::End(tag));
            }
            pulldown_cmark::Event::Text(parsed) => {
                if within_metadata {
                    match &mut metadata_block_content_range {
                        Some(content_range) => {
                            content_range.start = content_range.start.min(range.start);
                            content_range.end = content_range.end.max(range.end);
                        }
                        None => metadata_block_content_range = Some(range.clone()),
                    }
                    state.push_event(range, MarkdownEvent::Text);
                    continue;
                }

                if within_code_block {
                    let (range, event) = event_for(text, range, &parsed);
                    state.push_event(range, event);
                    continue;
                }

                let mut last_len = parsed.len();
                let mut ranges = vec![TextRange { source_range: range, merged_range: 0..last_len, parsed }];

                while let Some((pulldown_cmark::Event::Text(_), _)) = parser.peek() {
                    let Some((pulldown_cmark::Event::Text(next_text), next_range)) = parser.next() else {
                        unreachable!()
                    };
                    let next_len = last_len + next_text.len();
                    ranges.push(TextRange {
                        source_range: next_range,
                        merged_range: last_len..next_len,
                        parsed: next_text,
                    });
                    last_len = next_len;
                }

                let mut merged_text =
                    String::with_capacity(ranges.last().expect("ranges are non-empty").merged_range.end);
                for range in &ranges {
                    merged_text.push_str(&range.parsed);
                }

                let mut ranges = ranges.into_iter().peekable();

                if !within_link && !within_code_block {
                    push_autolinked_text(text, &merged_text, &mut ranges, &mut state);
                }

                for range in ranges {
                    let (range, event) = event_for(text, range.source_range, &range.parsed);
                    state.push_event(range, event);
                }
            }
            pulldown_cmark::Event::Code(parsed) => {
                let content_range = extract_code_content_range(&text[range.clone()]);
                let content_range = content_range.start + range.start..content_range.end + range.start;
                let source = &text[content_range.clone()];
                let event = if within_table && source.contains(r"\|") {
                    MarkdownEvent::SubstitutedCode(parsed.to_string())
                } else {
                    MarkdownEvent::Code
                };
                state.push_event(content_range, event);
            }
            pulldown_cmark::Event::Html(_) => state.push_event(range, MarkdownEvent::Html),
            pulldown_cmark::Event::InlineHtml(_) => state.push_event(range, MarkdownEvent::InlineHtml),
            pulldown_cmark::Event::FootnoteReference(label) => {
                state.push_event(range, MarkdownEvent::FootnoteReference(SharedString::from(label.to_string())));
            }
            pulldown_cmark::Event::SoftBreak => state.push_event(range, MarkdownEvent::SoftBreak),
            pulldown_cmark::Event::HardBreak => state.push_event(range, MarkdownEvent::HardBreak),
            pulldown_cmark::Event::Rule => state.push_event(range, MarkdownEvent::Rule),
            pulldown_cmark::Event::TaskListMarker(checked) => {
                state.push_event(range, MarkdownEvent::TaskListMarker(checked));
            }
            pulldown_cmark::Event::InlineMath(_) | pulldown_cmark::Event::DisplayMath(_) => {}
        }
    }

    let heading_slugs =
        if parse_heading_slugs { build_heading_slugs(text, &state.events) } else { FxHashMap::default() };
    let footnote_definitions = build_footnote_definitions(&state.events);

    ParsedMarkdownData {
        events: state.events,
        language_names,
        language_paths,
        root_block_starts: state.root_block_starts,
        metadata_blocks,
        heading_slugs,
        footnote_definitions,
        link_definition_spans,
        has_untagged_code_block,
    }
}

fn build_footnote_definitions(events: &[(Range<usize>, MarkdownEvent)]) -> FxHashMap<SharedString, usize> {
    let mut definitions = FxHashMap::default();
    let mut current_label: Option<SharedString> = None;

    for (range, event) in events {
        match event {
            MarkdownEvent::Start(MarkdownTag::FootnoteDefinition(label)) => {
                current_label = Some(label.clone());
            }
            MarkdownEvent::End(MarkdownTagEnd::FootnoteDefinition) => {
                current_label = None;
            }
            MarkdownEvent::Text if current_label.is_some() => {
                if let Some(label) = current_label.take() {
                    definitions.entry(label).or_insert(range.start);
                }
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        }
    }

    definitions
}

/// A static-lifetime equivalent of pulldown_cmark::Event so we can cache the
/// parse result for rendering without resorting to unsafe lifetime coercion.
#[derive(Clone, Debug, PartialEq)]
pub enum MarkdownEvent {
    /// Start and end events are guaranteed to be balanced.
    Start(MarkdownTag),
    /// End of a tagged element.
    End(MarkdownTagEnd),
    /// Text that uses the associated range from the markdown source.
    Text,
    /// Text that differs from the markdown source - typically due to substitution of HTML entities
    /// and smart punctuation.
    SubstitutedText(String),
    /// An inline code node.
    Code,
    /// An inline code node that differs from the markdown source due to escape decoding.
    SubstitutedCode(String),
    /// An HTML node.
    Html,
    /// An inline HTML node.
    InlineHtml,
    /// The definition may be missing, and definitions and references may occur in any order.
    FootnoteReference(SharedString),
    /// A soft line break.
    SoftBreak,
    /// A hard line break.
    HardBreak,
    /// A horizontal ruler.
    Rule,
    /// A task list marker, rendered as a checkbox in HTML. Contains a true when it is checked.
    TaskListMarker(bool),
    /// Start of a root-level block (a top-level structural element like a paragraph, heading, list, etc.).
    RootStart,
    /// End of a root-level block. Contains the root block index.
    RootEnd(usize),
}

/// Tags for elements that can contain other elements.
#[derive(Clone, Debug, PartialEq)]
pub enum MarkdownTag {
    /// A paragraph of text and other inline elements.
    Paragraph,

    /// The last `#`-prefixed identifier wins; classes are `.`-prefixed, custom attributes
    /// unprefixed with an optional value (`myattr=myvalue`).
    Heading {
        level: HeadingLevel,
        id: Option<SharedString>,
        classes: Vec<SharedString>,
        /// The first item of the tuple is the attr and second one the value.
        attrs: Vec<(SharedString, Option<SharedString>)>,
    },

    BlockQuote(Option<pulldown_cmark::BlockQuoteKind>),

    /// A code block.
    CodeBlock {
        kind: CodeBlockKind,
        metadata: CodeBlockMetadata,
    },

    /// A HTML block.
    HtmlBlock,

    /// A list. If the list is ordered the field indicates the number of the first item.
    /// Contains only list items.
    List(Option<u64>), // TODO: add delim and tight for ast (not needed for html)

    /// A list item.
    Item,

    /// A footnote definition. The value contained is the footnote's label by which it can
    /// be referred to.
    FootnoteDefinition(SharedString),

    /// A table. Contains a vector describing the text-alignment for each of its columns.
    Table(Vec<Alignment>),

    /// A table header. Contains only `TableCell`s. Note that the table body starts immediately
    /// after the closure of the `TableHead` tag. There is no `TableBody` tag.
    TableHead,

    /// A table row. Is used both for header rows as body rows. Contains only `TableCell`s.
    TableRow,
    TableCell,

    // span-level tags
    Emphasis,
    Strong,
    Strikethrough,
    Superscript,
    Subscript,

    /// A link.
    Link {
        link_type: LinkType,
        dest_url: SharedString,
        title: SharedString,
        /// Identifier of reference links, e.g. `world` in the link `[hello][world]`.
        id: SharedString,
    },

    /// An image. The first field is the link type, the second the destination URL and the third is a title,
    /// the fourth is the link identifier.
    Image {
        link_type: LinkType,
        dest_url: SharedString,
        title: SharedString,
        /// Identifier of reference links, e.g. `world` in the link `[hello][world]`.
        id: SharedString,
    },

    /// A metadata block.
    MetadataBlock(MetadataBlockKind),

    DefinitionList,
    DefinitionListTitle,
    DefinitionListDefinition,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodeBlockKind {
    Indented,
    /// Triple backticks, optionally followed by a language or a PathRange
    /// (```path/to/foo.rs#L123-456).
    Fenced,
    FencedLang(SharedString),
    FencedSrc(PathWithRange),
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct CodeBlockMetadata {
    pub(crate) content_range: Range<usize>,
    line_count: usize,
    pub(crate) is_fenced_closed: bool,
}

fn extract_code_content_range(text: &str) -> Range<usize> {
    let text_len = text.len();
    if text_len == 0 {
        return 0..0;
    }

    let start_ticks = text.chars().take_while(|&c| c == '`').count();

    if start_ticks == 0 || start_ticks > text_len {
        return 0..text_len;
    }

    let end_ticks = text.chars().rev().take_while(|&c| c == '`').count();

    if end_ticks != start_ticks || text_len < start_ticks + end_ticks {
        return 0..text_len;
    }

    start_ticks..text_len - end_ticks
}

fn extract_code_block_content_range(text: &str) -> Range<usize> {
    let mut range = 0..text.len();
    let Some(fence_character) = text.as_bytes().first().copied().filter(|character| matches!(character, b'`' | b'~'))
    else {
        return range;
    };
    let opening_fence_len = text.bytes().take_while(|character| *character == fence_character).count();
    if opening_fence_len < 3 {
        return range;
    }

    range.start += opening_fence_len;
    if let Some(newline_ix) = text[range.clone()].find('\n') {
        range.start += newline_ix + 1;
    }

    let text_without_line_ending = text.trim_end_matches(['\r', '\n']);
    let closing_line_start = text_without_line_ending.rfind('\n').map_or(0, |newline_ix| newline_ix + 1);
    if closing_line_start >= range.start {
        let closing_line = &text_without_line_ending[closing_line_start..];
        let closing_fence = closing_line.trim_start_matches(' ');
        let indentation_len = closing_line.len() - closing_fence.len();
        let closing_fence_len = closing_fence.bytes().take_while(|character| *character == fence_character).count();
        let trailing_characters = &closing_fence[closing_fence_len..];
        if indentation_len <= 3
            && closing_fence_len >= opening_fence_len
            && trailing_characters.bytes().all(|character| matches!(character, b' ' | b'\t'))
        {
            range.end = closing_line_start;
        }
    }

    if range.start > range.end {
        range.end = range.start;
    }
    range
}

/// Generates a URL-friendly slug from heading text (e.g. "Hello World" → "hello-world").
fn generate_heading_slug(text: &str) -> String {
    text.trim()
        .chars()
        .filter_map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                Some(c.to_lowercase().next().unwrap_or(c))
            } else if c == ' ' {
                Some('-')
            } else {
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_heading_slug_keeps_word_chars_and_dashes_spaces() {
        assert_eq!(generate_heading_slug("  Hello World! "), "hello-world");
        assert_eq!(generate_heading_slug("a_b-c.d"), "a_b-cd");
    }

    #[test]
    fn event_for_marks_substituted_text() {
        assert_eq!(event_for("a &amp; b", 0..7, "a &"), (0..7, MarkdownEvent::SubstitutedText("a &".to_owned())));
        assert_eq!(event_for("abc", 0..3, "abc"), (0..3, MarkdownEvent::Text));
    }

    #[test]
    fn push_autolinked_text_wraps_urls_in_links() {
        let text = "see https://a.com now";
        let mut ranges =
            vec![TextRange { source_range: 0..text.len(), merged_range: 0..text.len(), parsed: CowStr::from(text) }]
                .into_iter()
                .peekable();
        let mut state = ParseState { depth: 1, ..Default::default() };

        push_autolinked_text(text, text, &mut ranges, &mut state);

        assert_eq!(
            state.events,
            vec![
                (0..4, MarkdownEvent::Text),
                (
                    4..17,
                    MarkdownEvent::Start(MarkdownTag::Link {
                        link_type: LinkType::Autolink,
                        dest_url: SharedString::from("https://a.com"),
                        title: SharedString::default(),
                        id: SharedString::default(),
                    })
                ),
                (4..17, MarkdownEvent::Text),
                (4..17, MarkdownEvent::End(MarkdownTagEnd::Link)),
            ]
        );
        let rest = ranges.next().expect("trailing text stays in ranges");
        assert_eq!((rest.source_range, rest.parsed.as_ref()), (17..21, " now"));
        assert!(ranges.next().is_none());
    }
}
