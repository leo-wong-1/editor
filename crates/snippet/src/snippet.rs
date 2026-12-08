mod built_in;

use std::collections::BTreeMap;
use std::ops::Range;

pub use built_in::SnippetDefinition;
pub use built_in::snippets_for;
use exception::Exception;
use exception::exception;
use smallvec::SmallVec;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snippet {
    pub text: String,
    pub tabstops: Vec<TabStop>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabStop {
    pub ranges: SmallVec<[Range<isize>; 2]>,
    pub choices: Option<Vec<String>>,
}

impl Snippet {
    pub fn parse(source: &str) -> Result<Self, Exception> {
        let mut text = String::with_capacity(source.len());
        let mut tabstops = BTreeMap::new();
        parse_snippet(source, false, &mut text, &mut tabstops)
            .map_err(|error| exception!("failed to parse snippet", source = error))?;

        let len = text.len().cast_signed();
        let final_tabstop = tabstops.remove(&0);
        let mut tabstops = tabstops.into_values().collect::<Vec<_>>();

        if let Some(final_tabstop) = final_tabstop {
            tabstops.push(final_tabstop);
        } else {
            let end_tabstop = TabStop { ranges: std::iter::once(len..len).collect(), choices: None };

            if !tabstops.last().is_some_and(|t| *t == end_tabstop) {
                tabstops.push(end_tabstop);
            }
        }

        Ok(Snippet { text, tabstops })
    }
}

fn parse_snippet<'a>(
    mut source: &'a str,
    nested: bool,
    text: &mut String,
    tabstops: &mut BTreeMap<usize, TabStop>,
) -> Result<&'a str, Exception> {
    loop {
        match source.chars().next() {
            None => return Ok(""),
            Some('$') => {
                source = parse_tabstop(&source[1..], text, tabstops)?;
            }
            Some('\\') => {
                // Backslash escapes some characters, per the LSP spec's snippet `Grammar` section.
                source = &source[1..];
                if let Some(c) = source.chars().next() {
                    if c == '$' || c == '\\' || c == '}' {
                        text.push(c);
                        // All escapable characters are 1 byte long:
                        source = &source[1..];
                    } else {
                        text.push('\\');
                    }
                } else {
                    text.push('\\');
                }
            }
            Some('}') => {
                if nested {
                    return Ok(source);
                }
                text.push('}');
                source = &source[1..];
            }
            Some(_) => {
                let chunk_end = source.find(['}', '$', '\\']).unwrap_or(source.len());
                let (chunk, rest) = source.split_at(chunk_end);
                text.push_str(chunk);
                source = rest;
            }
        }
    }
}

fn parse_tabstop<'a>(
    mut source: &'a str,
    text: &mut String,
    tabstops: &mut BTreeMap<usize, TabStop>,
) -> Result<&'a str, Exception> {
    let tabstop_start = text.len();
    let tabstop_index;
    let mut choices = None;

    if source.starts_with('{') {
        let (index, rest) = parse_int(&source[1..])?;
        tabstop_index = index;
        source = rest;

        if source.starts_with('|') {
            (source, choices) = parse_choices(&source[1..], text)?;
        }

        if source.starts_with(':') {
            source = parse_snippet(&source[1..], true, text, tabstops)?;
        }

        if source.starts_with('}') {
            source = &source[1..];
        } else {
            return Err(exception!("expected a closing brace"));
        }
    } else {
        let (index, rest) = parse_int(source)?;
        tabstop_index = index;
        source = rest;
    }

    tabstops
        .entry(tabstop_index)
        .or_insert_with(|| TabStop { ranges: SmallVec::default(), choices })
        .ranges
        .push(tabstop_start.cast_signed()..text.len().cast_signed());
    Ok(source)
}

fn parse_int(source: &str) -> Result<(usize, &str), Exception> {
    let len = source.find(|c: char| !c.is_ascii_digit()).unwrap_or(source.len());
    if len == 0 {
        return Err(exception!("expected an integer"));
    }
    let (prefix, suffix) = source.split_at(len);
    Ok((prefix.parse()?, suffix))
}

fn parse_choices<'a>(mut source: &'a str, text: &mut String) -> Result<(&'a str, Option<Vec<String>>), Exception> {
    let mut found_default_choice = false;
    let mut current_choice = String::new();
    let mut choices = Vec::new();

    loop {
        match source.chars().next() {
            None => return Ok(("", Some(choices))),
            Some('\\') => {
                source = &source[1..];

                if let Some(c) = source.chars().next() {
                    current_choice.push(c);
                    if !found_default_choice {
                        text.push(c);
                    }
                    source = &source[c.len_utf8()..];
                }
            }
            Some(',') => {
                found_default_choice = true;
                source = &source[1..];
                choices.push(current_choice);
                current_choice = String::new();
            }
            Some('|') => {
                source = &source[1..];
                choices.push(current_choice);
                return Ok((source, Some(choices)));
            }
            Some(_) => {
                let chunk_end = source
                    .find([',', '|', '\\'])
                    .ok_or_else(|| exception!("Placeholder choice doesn't contain closing pipe-character '|'"))?;
                let (chunk, rest) = source.split_at(chunk_end);

                if !found_default_choice {
                    text.push_str(chunk);
                }

                current_choice.push_str(chunk);
                source = rest;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tabstops_and_choices() {
        let snippet = Snippet::parse("a${1|x,y|}b$0").unwrap();
        assert_eq!(snippet.text, "axb");
        assert_eq!(snippet.tabstops[0].choices, Some(vec!["x".to_owned(), "y".to_owned()]));
        assert_eq!(snippet.tabstops[1].ranges[0], 3..3);
    }

    #[test]
    fn parse_error_stacks_cause() {
        let error = Snippet::parse("${1:a").unwrap_err();
        assert_eq!(error.message, "failed to parse snippet");
        assert!(error.to_string().contains("\n1: ERROR expected a closing brace at crates/snippet/"), "{error}");
        let error = Snippet::parse("${1|a").unwrap_err();
        assert!(error.to_string().contains("closing pipe-character"));
        let error = Snippet::parse("$x").unwrap_err();
        assert!(error.to_string().contains("expected an integer"));
    }
}
