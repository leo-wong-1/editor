//! Use case diagrams: actors, use cases, notes, JSON tables, and system boundaries, joined by
//! relationships. Port of Pele's `src/diagrams/usecase/index.ts`.

use super::Diagram;
use super::Input;
use super::Rendered;
use crate::Options;
use crate::error::Error;

mod db;
mod graph;
mod json;
mod lexer;
mod parser;
mod render;
mod tokens;
mod types;

/// The parsed use case model: Pele's `UsecaseModel`.
pub(crate) use types::UsecaseModel as Model;

/// The `usecase` diagram type.
pub(crate) const DIAGRAM: Diagram = Diagram { keep_comments: false, render: render_input };

/// Parses and draws the diagram.
fn render_input(input: &Input<'_>, options: &Options) -> Result<Rendered, Error> {
    let model = parse(input.source, input.title)?;
    Ok(render::render(&model, input.config, options))
}

/// As Pele's `usecase.parse`; `title` comes from front matter.
fn parse(source: &str, title: Option<&str>) -> Result<Model, Error> {
    parser::parse_usecase(source, title)
}
