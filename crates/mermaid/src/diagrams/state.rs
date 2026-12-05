//! State diagrams: Mermaid's `stateDiagram` and `stateDiagram-v2`. Port of Pele's
//! `src/diagrams/state/index.ts`.

mod db;
mod lexer;
mod parser;
mod render;
mod tokens;
mod types;

use super::Diagram;
use super::Input;
use super::Rendered;
use crate::Options;
use crate::error::Error;

/// The `state` diagram type.
pub(crate) const DIAGRAM: Diagram = Diagram { keep_comments: false, render: render_input };

fn render_input(input: &Input<'_>, options: &Options) -> Result<Rendered, Error> {
    let db = parse(input.source, input.title)?;
    Ok(render::render(&db, input.config, options))
}

/// The parsed state diagram model: Pele's `StateDb`.
pub(crate) use db::StateDb as Model;

/// As Pele's `state.parse`; `title` comes from front matter.
fn parse(source: &str, title: Option<&str>) -> Result<Model, Error> {
    let mut db = Model::default();
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        db.title = Some(title.to_owned());
    }
    parser::parse_state(source, &mut db)?;
    Ok(db)
}
