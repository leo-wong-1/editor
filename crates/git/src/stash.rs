use std::str::FromStr;
use std::sync::Arc;

use exception::Exception;
use exception::exception;

use crate::Oid;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct StashEntry {
    pub index: usize,
    pub oid: Oid,
    pub message: String,
    pub branch: Option<String>,
    pub timestamp: i64,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct GitStash {
    pub entries: Arc<[StashEntry]>,
}

impl FromStr for GitStash {
    type Err = Exception;

    fn from_str(s: &str) -> Result<Self, Exception> {
        if s.trim().is_empty() {
            return Ok(Self::default());
        }

        let mut entries = Vec::new();
        let mut errors = Vec::new();

        for (line_num, line) in s.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }

            match parse_stash_line(line) {
                Ok(entry) => entries.push(entry),
                Err(e) => {
                    errors.push(format!("Line {}: {}", line_num + 1, e));
                }
            }
        }

        // If we have some valid entries but also some errors, log the errors but continue
        if !errors.is_empty() && !entries.is_empty() {
            log::warn!("Failed to parse some stash entries: {}", errors.join(", "));
        } else if !errors.is_empty() {
            return Err(exception!(format!("Failed to parse stash entries: {}", errors.join(", "))));
        }

        Ok(Self { entries: entries.into() })
    }
}

/// Parse a single stash line in the format: "stash@{N}\0<oid>\0<timestamp>\0<message>".
fn parse_stash_line(line: &str) -> Result<StashEntry, Exception> {
    let parts: Vec<&str> = line.splitn(4, '\0').collect();

    if parts.len() != 4 {
        return Err(exception!(format!("Expected 4 null-separated parts, got {}", parts.len())));
    }

    let index = parse_stash_index(parts[0])
        .map_err(|error| exception!(format!("Failed to parse stash index from '{}'", parts[0]), source = error))?;

    let oid = Oid::from_str(parts[1])
        .map_err(|error| exception!(format!("Failed to parse OID from '{}'", parts[1]), source = error))?;

    let timestamp = parts[2]
        .parse::<i64>()
        .map_err(|error| exception!(format!("Failed to parse timestamp from '{}'", parts[2]), source = error))?;

    let (branch, message) = parse_stash_message(parts[3]);

    Ok(StashEntry { index, oid, message: message.to_owned(), branch: branch.map(Into::into), timestamp })
}

/// Parse stash index from format "stash@{N}" where N is the index.
fn parse_stash_index(input: &str) -> Result<usize, Exception> {
    let trimmed = input.trim();

    if !trimmed.starts_with("stash@{") || !trimmed.ends_with('}') {
        return Err(exception!("Invalid stash index format: expected 'stash@{N}'".to_owned()));
    }

    let index_str = trimmed
        .strip_prefix("stash@{")
        .and_then(|s| s.strip_suffix('}'))
        .ok_or_else(|| exception!("Failed to extract index from stash reference"))?;

    index_str
        .parse::<usize>()
        .map_err(|error| exception!(format!("Invalid stash index number: '{index_str}'"), source = error))
}

/// Handles "WIP on <branch>: <message>", "On <branch>: <message>" and a bare "<message>".
fn parse_stash_message(input: &str) -> (Option<&str>, &str) {
    // Handle "WIP on <branch>: <message>" pattern
    if let Some(stripped) = input.strip_prefix("WIP on ")
        && let Some(colon_pos) = stripped.find(": ")
    {
        let branch = &stripped[..colon_pos];
        let message = &stripped[colon_pos + 2..];
        if !branch.is_empty() && !message.is_empty() {
            return (Some(branch), message);
        }
    }

    // Handle "On <branch>: <message>" pattern
    if let Some(stripped) = input.strip_prefix("On ")
        && let Some(colon_pos) = stripped.find(": ")
    {
        let branch = &stripped[..colon_pos];
        let message = &stripped[colon_pos + 2..];
        if !branch.is_empty() && !message.is_empty() {
            return (Some(branch), message);
        }
    }

    // Fallback: treat entire input as message with no branch
    (None, input)
}
