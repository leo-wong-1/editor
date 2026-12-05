//! Event models: frames in swimlanes along a timeline, with notes and given/when/then
//! specifications. Port of Pele's `src/diagrams/eventmodeling/index.ts`.

mod model;
mod parser;
mod render;

use super::Diagram;
use super::Input;
use super::Rendered;
use crate::Options;
use crate::error::Error;

/// The `eventmodeling` diagram type. It parses source with its `%%` comment lines kept.
pub(crate) const DIAGRAM: Diagram = Diagram { keep_comments: true, render: render_input };

/// Parses and draws the diagram.
fn render_input(input: &Input<'_>, options: &Options) -> Result<Rendered, Error> {
    let model = parse(input.source, input.title)?;
    Ok(render::render(&model, options))
}

/// The parsed event model: Pele's `EventModelingModel`.
pub(crate) use model::EventModelingModel as Model;

/// As Pele's `eventmodeling.parse`; `title` comes from front matter.
fn parse(source: &str, title: Option<&str>) -> Result<Model, Error> {
    model::build_event_model(&parser::parse_event_model(source)?, source, title)
}
