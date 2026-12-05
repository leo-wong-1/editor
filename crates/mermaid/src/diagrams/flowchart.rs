//! Flowcharts: Mermaid's `graph` and `flowchart` diagrams, which swimlane diagrams share. Port of
//! Pele's `src/diagrams/flowchart/index.ts`.

mod db;
mod graph;
mod lexer;
mod parser;
mod render;
mod shapes;
mod tokens;
mod types;

use super::Diagram;
use super::Input;
use super::Rendered;
use crate::Options;
use crate::error::Error;
use crate::yaml::Value;

/// The `flowchart` diagram type.
pub(crate) const DIAGRAM: Diagram = Diagram { keep_comments: false, render: render_input };

fn render_input(input: &Input<'_>, options: &Options) -> Result<Rendered, Error> {
    let db = parse(input.source, input.config, input.title, Some(input.max_edges))?;
    Ok(render::render(&db, input.config, options))
}

/// The parsed flowchart model: Pele's `FlowDb`.
pub(crate) use db::FlowDb as Model;

/// As Pele's `flowchart.parse`; of `config` only `flowchart.inheritDir` is read, and `max_edges`
/// bounds the edge count.
fn parse(source: &str, config: &Value, title: Option<&str>, max_edges: Option<usize>) -> Result<Model, Error> {
    let inherit_dir =
        matches!(property(config, "flowchart").and_then(|flow| property(flow, "inheritDir")), Some(Value::Bool(true)));
    let mut db = Model::new(db::Options { inherit_dir, max_edges });
    if let Some(title) = title.filter(|title| !title.is_empty()) {
        db.title = Some(title.to_owned());
    }
    parser::parse_flowchart(source, &mut db)?;
    Ok(db)
}

/// A property of a YAML mapping, as JavaScript's `value.key` reads it.
fn property<'v>(value: &'v Value, key: &str) -> Option<&'v Value> {
    let Value::Object(entries) = value else {
        return None;
    };
    entries.iter().find(|(own, _)| own == key).map(|(_, value)| value)
}
