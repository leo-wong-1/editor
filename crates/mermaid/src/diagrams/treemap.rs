//! Treemaps: nested sections and valued leaves drawn as nested rectangles. Port of Pele's
//! `src/diagrams/treemap/index.ts`.

use super::Diagram;
use super::Input;
use super::Rendered;
use crate::Options;
use crate::error::Error;

mod format;
mod layout;
mod model;
mod parser;
mod render;

/// The parsed treemap: Pele's `TreemapModel`.
pub(crate) use model::TreemapModel as Model;

/// The `treemap` diagram type.
pub(crate) const DIAGRAM: Diagram = Diagram { keep_comments: false, render: render_input };

fn render_input(input: &Input<'_>, options: &Options) -> Result<Rendered, Error> {
    let model = parse(input.source, input.title)?;
    Ok(render::render(&model, input.config, options))
}

/// As Pele's `treemap.parse`; `title` comes from front matter.
fn parse(source: &str, title: Option<&str>) -> Result<Model, Error> {
    Ok(model::build_treemap(parser::parse_treemap(source)?, title))
}
