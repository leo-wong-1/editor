//! XY charts: lines and bars over a category or numeric x axis. Port of Pele's
//! `src/diagrams/xychart/index.ts`.

mod db;
mod lexer;
mod parser;
mod render;
mod ticks;
mod tokens;

use super::Diagram;
use super::Input;
use super::Rendered;
use crate::Options;
use crate::error::Error;

/// The `xychart` diagram type.
pub(crate) const DIAGRAM: Diagram = Diagram { keep_comments: false, render: render_input };

fn render_input(input: &Input<'_>, options: &Options) -> Result<Rendered, Error> {
    let model = parse(input.source, input.title)?;
    render::render(&model, input.config, options)
}

/// The parsed XY chart model: Pele's `XyChartDb`.
pub(crate) use db::XyChartDb as Model;

/// As Pele's `xychart.parse`; `title` comes from front matter.
fn parse(source: &str, title: Option<&str>) -> Result<Model, Error> {
    let mut db = Model::default();
    db.title = title.map(str::to_owned);
    parser::parse_xychart(source, &mut db)?;
    Ok(db)
}
