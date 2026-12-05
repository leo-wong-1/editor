//! Timelines: time periods with their events, grouped in sections. Port of Pele's
//! `src/diagrams/timeline/index.ts`.

mod db;
mod lexer;
mod parser;
mod render;

use super::Diagram;
use super::Input;
use super::Rendered;
use crate::Options;
use crate::error::Error;

/// The `timeline` diagram type.
pub(crate) const DIAGRAM: Diagram = Diagram { keep_comments: false, render: render_input };

fn render_input(input: &Input<'_>, options: &Options) -> Result<Rendered, Error> {
    let model = parse(input.source, input.title)?;
    Ok(render::render(&model, input.config, options))
}

/// The parsed timeline model: Pele's `TimelineDb`.
pub(crate) use db::TimelineDb as Model;

/// As Pele's `timeline.parse`; `title` comes from front matter.
fn parse(source: &str, title: Option<&str>) -> Result<Model, Error> {
    let mut db = Model::default();
    db.title = title.map(str::to_owned);
    parser::parse_timeline(source, &mut db)?;
    Ok(db)
}
