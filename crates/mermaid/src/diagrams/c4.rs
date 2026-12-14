//! C4 diagrams: people, systems, containers and components in nested boundaries, joined by
//! relations. Port of Pele's `src/diagrams/c4/index.ts`.

use super::Diagram;
use super::Input;
use super::Rendered;
use crate::Options;
use crate::error::Error;

mod db;
mod layout;
mod lexer;
mod parser;
mod render;
mod route;
mod tokens;
mod types;

/// The parsed C4 model: Pele's `C4Db`.
pub(crate) use db::C4Db as Model;

/// The `c4` diagram type.
pub(crate) const DIAGRAM: Diagram = Diagram { keep_comments: false, render: render_input };

fn render_input(input: &Input<'_>, options: &Options) -> Result<Rendered, Error> {
    let model = parse(input.source, input.title)?;
    render::render(&model, options)
}

/// As Pele's `c4.parse`; a non-empty front matter `title` is kept.
fn parse(source: &str, title: Option<&str>) -> Result<Model, Error> {
    let mut db = Model::default();
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        db.title = Some(title.to_owned());
    }
    parser::parse_c4(source, &mut db)?;
    Ok(db)
}
