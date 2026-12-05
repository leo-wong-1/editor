use std::fmt;
use std::fmt::Debug;
use std::fmt::Formatter;
use std::ops::Range;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathWithRange {
    pub path: Arc<str>,
    range: Option<Range<LineCol>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct LineCol {
    line: u32,
    col: Option<u32>,
}

impl Debug for LineCol {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self.col {
            Some(col) => write!(f, "L{}:{}", self.line, col),
            None => write!(f, "L{}", self.line),
        }
    }
}

impl LineCol {
    fn new(str: impl AsRef<str>) -> Option<Self> {
        let str = str.as_ref();
        match str.split_once(':') {
            Some((line, col)) => match (line.parse::<u32>(), col.parse::<u32>()) {
                (Ok(line), Ok(col)) => Some(Self { line, col: Some(col) }),
                _ => None,
            },
            None => match str.parse::<u32>() {
                Ok(line) => Some(Self { line, col: None }),
                Err(_) => None,
            },
        }
    }
}

impl PathWithRange {
    pub(crate) fn new(str: impl AsRef<str>) -> Self {
        let str = str.as_ref();
        // Models sometimes prefix a language ("```rust path#L1"); discard it.
        let str = match str.trim_end().rfind(' ') {
            Some(space) => &str[space + 1..],
            None => str.trim_start(),
        };

        match str.rsplit_once('#') {
            Some((path, after_hash)) => {
                // Be tolerant to the model omitting the "L" prefix, lowercasing it,
                // or including it more than once.
                let after_hash = after_hash.replace(['L', 'l'], "");

                let range = {
                    let mut iter = after_hash.split('-').filter_map(LineCol::new);
                    iter.next().map(|start| iter.next().map(|end| start..end).unwrap_or(start..start))
                };

                Self { path: path.into(), range }
            }
            None => Self { path: str.into(), range: None },
        }
    }
}
