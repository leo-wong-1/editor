//! Entity relationship diagrams: entities with attributes, relationships, and subgraphs. Port of
//! Pele's `src/diagrams/er/index.ts`.

mod db;
mod graph;
mod lexer;
mod markers;
mod parser;
mod render;
mod tokens;
mod types;

use super::Diagram;
use super::Input;
use super::Rendered;
use crate::Options;
use crate::error::Error;

/// The `er` diagram type.
pub(crate) const DIAGRAM: Diagram = Diagram { keep_comments: false, render: render_input };

/// Parses and draws an ER diagram.
fn render_input(input: &Input<'_>, options: &Options) -> Result<Rendered, Error> {
    let db = parse(input.source, input.title)?;
    Ok(render::render(&db, input.config, options))
}

/// The parsed ER model: Pele's `ErDb`.
pub(crate) use db::ErDb as Model;

/// As Pele's `er.parse`; `title` comes from front matter.
fn parse(source: &str, title: Option<&str>) -> Result<Model, Error> {
    let mut db = Model::default();
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        db.title = Some(title.to_owned());
    }
    parser::parse_er(source, &mut db)?;
    Ok(db)
}
