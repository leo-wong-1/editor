use std::error::Error;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Display;
use std::fmt::Formatter;
use std::fmt::Write as _;

use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Severity {
    #[serde(rename = "INFO")]
    Info = 1,
    #[serde(rename = "WARN")]
    Warn = 2,
    #[serde(rename = "ERROR")]
    Error = 3,
}

impl Severity {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERROR",
        }
    }
}

impl Display for Severity {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Declare each code once as a `const`, in the `error_code` module of its crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorCode(&'static str);

impl ErrorCode {
    pub const fn new(code: &'static str) -> Self {
        Self(code)
    }
}

impl Display for ErrorCode {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

pub struct Exception {
    pub severity: Severity,
    pub code: Option<ErrorCode>,
    pub message: String,
    pub location: Option<&'static str>,
    pub source: Option<Box<Exception>>,
}

impl Exception {
    fn backtrace(&self) -> String {
        let mut trace = String::with_capacity(256);
        let mut index = 0;
        let mut current = Some(self);
        while let Some(exception) = current {
            if index > 0 {
                trace.push('\n');
            }
            write!(trace, "{index}: {} ", exception.severity).expect("writing to a String cannot fail");
            if let Some(code) = exception.code {
                write!(trace, "[{code}] ").expect("writing to a String cannot fail");
            }
            trace.push_str(&exception.message);
            if let Some(location) = exception.location {
                write!(trace, " at {location}").expect("writing to a String cannot fail");
            }
            index += 1;
            current = exception.source.as_deref();
        }
        trace
    }
}

impl Debug for Exception {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        Display::fmt(self, f)
    }
}

impl Display for Exception {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}\n{}", self.message, self.backtrace())
    }
}

#[macro_export]
macro_rules! exception {
    ($message:expr $(, severity = $severity:expr)? $(, code = $code:expr)? $(, source = $source:expr)? $(,)?) => {{
        #[allow(unused_mut)]
        let mut result = $crate::Exception {
            severity: $crate::Severity::Error,
            code: ::core::option::Option::None,
            message: ::core::convert::Into::into($message),
            location: ::core::option::Option::Some(concat!(file!(), ":", line!())),
            source: ::core::option::Option::None,
        };
        $( result.severity = $severity; )?
        $( result.code = ::core::option::Option::Some($code); )?
        $( result.source = ::core::option::Option::Some(::std::boxed::Box::new(::core::convert::Into::into($source))); )?
        result
    }};
}

fn source(error: Option<&(dyn Error + 'static)>) -> Option<Box<Exception>> {
    error.map(|error| {
        Box::new(Exception {
            severity: Severity::Error,
            code: None,
            message: error.to_string(),
            location: None,
            source: source(error.source()),
        })
    })
}

impl<T: Error + 'static> From<T> for Exception {
    fn from(error: T) -> Self {
        Self {
            severity: Severity::Error,
            code: None,
            message: error.to_string(),
            location: None,
            source: source(error.source()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    #[test]
    fn macro_sets_location_and_options() {
        let exception = exception!("bad", severity = Severity::Warn, code = ErrorCode::new("E1"));
        let location = format!("{}:{}", file!(), line!() - 1);
        assert_eq!(exception.message, "bad");
        assert_eq!(exception.severity, Severity::Warn);
        assert_eq!(exception.code, Some(ErrorCode::new("E1")));
        assert_eq!(exception.location, Some(location.as_str()));
    }

    #[test]
    fn macro_stacks_std_source() {
        let exception = exception!(format!("read {}", 1), source = io::Error::other("denied"));
        let source = exception.source.unwrap();
        assert_eq!(exception.message, "read 1");
        assert_eq!(source.message, "denied");
        assert!(source.location.is_none());
    }

    #[test]
    fn from_keeps_std_source_chain() {
        #[derive(Debug)]
        struct Outer(io::Error);
        impl Display for Outer {
            fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
                f.write_str("outer")
            }
        }
        impl Error for Outer {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                Some(&self.0)
            }
        }
        let exception = Exception::from(Outer(io::Error::other("inner")));
        assert_eq!(exception.message, "outer");
        assert_eq!(exception.source.unwrap().message, "inner");
    }

    #[test]
    fn backtrace_with_single() {
        let exception = Exception {
            severity: Severity::Error,
            code: Some(ErrorCode::new("E001")),
            message: "bad input".to_owned(),
            location: Some("src/foo.rs:10"),
            source: None,
        };
        assert_eq!(exception.backtrace(), "0: ERROR [E001] bad input at src/foo.rs:10");
    }

    #[test]
    fn backtrace_with_nested_error() {
        let root = Exception {
            severity: Severity::Error,
            code: None,
            message: "root cause".to_owned(),
            location: Some("src/root.rs:1"),
            source: None,
        };
        let middle = Exception {
            severity: Severity::Error,
            code: Some(ErrorCode::new("MID")),
            message: "middle".to_owned(),
            location: None,
            source: Some(Box::new(root)),
        };
        let top = Exception {
            severity: Severity::Warn,
            code: Some(ErrorCode::new("TOP")),
            message: "top".to_owned(),
            location: Some("src/top.rs:5"),
            source: Some(Box::new(middle)),
        };
        assert_eq!(
            top.backtrace(),
            "0: WARN [TOP] top at src/top.rs:5\n1: ERROR [MID] middle\n2: ERROR root cause at src/root.rs:1"
        );
    }

    #[test]
    fn display_is_message_then_backtrace() {
        let exception = exception!("top");
        let line = line!() - 1;
        let expected = format!("top\n0: ERROR top at {}:{line}", file!());
        assert_eq!(format!("{exception}"), expected);
        assert_eq!(format!("{exception:?}"), expected);
    }

    #[test]
    fn compare_severity() {
        assert!(Severity::Info < Severity::Warn);
        assert!(Severity::Warn < Severity::Error);
        assert_eq!(Severity::Warn.to_string(), "WARN");
    }

    #[test]
    fn exception_is_send_and_sync() {
        fn assert<T: Send + Sync + 'static>() {}
        assert::<Exception>();
    }
}
