#[macro_export]
macro_rules! write_str {
    ($dst:expr, $($arg:tt)*) => {{
        use std::fmt::Write as _;
        write!($dst, $($arg)*).expect("writing to a String cannot fail")
    }};
}

#[macro_export]
macro_rules! writeln_str {
    ($dst:expr $(, $($arg:tt)*)?) => {{
        use std::fmt::Write as _;
        writeln!($dst $(, $($arg)*)?).expect("writing to a String cannot fail")
    }};
}

#[cfg(test)]
mod tests {
    #[test]
    fn write_str_appends_formatted_text() {
        let mut text = String::from("a");
        crate::write_str!(text, "-{}", 1);
        crate::write_str!(&mut text, "-{x}", x = "b");
        assert_eq!(text, "a-1-b");
    }

    #[test]
    fn writeln_str_appends_formatted_line() {
        let mut text = String::new();
        crate::writeln_str!(text, "{}", 1);
        crate::writeln_str!(&mut text, "two");
        crate::writeln_str!(text);
        assert_eq!(text, "1\ntwo\n\n");
    }
}
