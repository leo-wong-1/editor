//! Module doc comment.
use std::collections::HashMap;

// TODO: a line comment keyword
/// Doc comment for `Shape`.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape<'a, T: Copy = f64> {
    Circle { radius: T },
    Label(&'a str),
    Unit,
}

const LIMIT: usize = 0x1F + 1_000;
static GREETING: &str = "hello\n\u{1F600}";

pub trait Area {
    fn area(&self) -> f64;
}

impl Area for Shape<'_> {
    fn area(&self) -> f64 {
        match self {
            Shape::Circle { radius } => std::f64::consts::PI * radius.powi(2),
            Shape::Label(text) if text.is_empty() => 0.0,
            _ => 1e-3,
        }
    }
}

macro_rules! square {
    ($x:expr) => {
        $x * $x
    };
}

async fn load(map: &mut HashMap<String, Vec<u8>>, key: &str) -> Option<usize> {
    let raw = r#"raw "string""#;
    let byte = b'a';
    let mut total = 0;
    for (index, value) in map.get(key)?.iter().enumerate() {
        total += square!(*value as usize) + index;
    }
    println!("{raw} {byte} {total:>4}");
    /* block comment */
    Some(total).filter(|&n| n < LIMIT && !GREETING.is_empty())
}

#[cfg(test)]
mod tests {
    #[test]
    fn works() {
        assert_eq!(2 + 2, 4);
    }
}
