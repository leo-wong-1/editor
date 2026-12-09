use std::error::Error;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Display;
use std::fmt::Formatter;
use std::fmt::Write as _;
use std::panic::Location;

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

#[derive(Clone)]
pub struct Exception {
    pub code: Option<ErrorCode>,
    pub message: String,
    pub location: Option<&'static Location<'static>>,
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
            write!(trace, "{index}: ").expect("writing to a String cannot fail");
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

/// The backtrace, as `unwrap` and `expect` print it.
impl Debug for Exception {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.backtrace())
    }
}

/// `{}` is the message of every cause, one per line, for the user; `{:#}` is the backtrace, for the log.
impl Display for Exception {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            return f.write_str(&self.backtrace());
        }
        f.write_str(&self.message)?;
        let mut current = self.source.as_deref();
        while let Some(exception) = current {
            write!(f, "\n{}", exception.message)?;
            current = exception.source.as_deref();
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! exception {
    ($(code = $code:expr,)? $(source = $source:expr,)? $format:literal $($arg:tt)*) => {{
        #[allow(unused_mut)]
        let mut result = $crate::Exception {
            code: ::core::option::Option::None,
            message: ::std::format!($format $($arg)*),
            location: ::core::option::Option::Some(::core::panic::Location::caller()),
            source: ::core::option::Option::None,
        };
        $( result.code = ::core::option::Option::Some($code); )?
        $(
            let mut source: $crate::Exception = ::core::convert::Into::into($source);
            // a std error converted here was not raised here, this frame already has the location
            if source.location == result.location {
                source.location = ::core::option::Option::None;
            }
            // inherit the cause's code, so callers only ever compare the top level `code`
            result.code = result.code.or(source.code);
            result.source = ::core::option::Option::Some(::std::boxed::Box::new(source));
        )?
        result
    }};
}

fn source(error: Option<&(dyn Error + 'static)>) -> Option<Box<Exception>> {
    error.map(|error| {
        Box::new(Exception { code: None, message: error.to_string(), location: None, source: source(error.source()) })
    })
}

impl<T: Error + 'static> From<T> for Exception {
    /// The location is where `?` converted the error.
    #[track_caller]
    fn from(error: T) -> Self {
        Self {
            code: None,
            message: error.to_string(),
            location: Some(Location::caller()),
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
        let exception = exception!(code = ErrorCode::new("E1"), "bad");
        let line = line!() - 1;
        let location = exception.location.unwrap();
        assert_eq!(exception.message, "bad");
        assert_eq!(exception.code, Some(ErrorCode::new("E1")));
        assert_eq!((location.file(), location.line()), (file!(), line));
    }

    #[test]
    fn macro_stacks_std_source() {
        let exception = exception!(source = io::Error::other("denied"), "read {}", 1);
        let source = exception.source.unwrap();
        assert_eq!(exception.message, "read 1");
        assert_eq!(source.message, "denied");
        assert!(source.location.is_none());
    }

    #[test]
    fn macro_formats_message() {
        let name = "a.txt";
        assert_eq!(exception!("read {name}").message, "read a.txt");
        assert_eq!(exception!("read {}, attempt {}", name, 2).message, "read a.txt, attempt 2");
        assert_eq!(exception!(code = ErrorCode::new("E1"), "read {name:?}",).message, "read \"a.txt\"");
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
    fn question_mark_records_its_location() {
        fn read() -> Result<(), Exception> {
            let result: Result<(), io::Error> = Err(io::Error::other("denied"));
            result?;
            Ok(())
        }
        let line = line!() - 3;
        let exception = read().unwrap_err();
        let location = exception.location.unwrap();
        assert_eq!(exception.message, "denied");
        assert_eq!((location.file(), location.line()), (file!(), line));
    }

    #[test]
    fn macro_keeps_location_of_exception_source() {
        let inner = exception!("inner");
        let location = inner.location;
        let outer = exception!(source = inner, "outer");
        assert_eq!(outer.source.unwrap().location, location);
    }

    #[test]
    fn backtrace_with_single() {
        let exception = exception!(code = ErrorCode::new("E001"), "bad input");
        let location = exception.location.unwrap();
        assert_eq!(exception.backtrace(), format!("0: [E001] bad input at {location}"));
    }

    #[test]
    fn backtrace_with_nested_error() {
        let middle = exception!(code = ErrorCode::new("MID"), source = io::Error::other("root cause"), "middle");
        let middle_location = middle.location.unwrap();
        let top = exception!(code = ErrorCode::new("TOP"), source = middle, "top");
        let top_location = top.location.unwrap();
        assert_eq!(
            top.backtrace(),
            format!("0: [TOP] top at {top_location}\n1: [MID] middle at {middle_location}\n2: root cause")
        );
    }

    #[test]
    fn display_is_messages_and_alternate_is_backtrace() {
        let exception = exception!(source = io::Error::other("cause"), "top");
        let backtrace = format!("0: top at {}\n1: cause", exception.location.unwrap());
        assert_eq!(format!("{exception}"), "top\ncause");
        assert_eq!(format!("{exception:#}"), backtrace);
        assert_eq!(format!("{exception:?}"), backtrace);
    }

    #[test]
    fn macro_inherits_source_code() {
        let inner_code = ErrorCode::new("E1");
        let outer = exception!(source = exception!(code = inner_code, "inner"), "outer");
        assert_eq!(outer.code, Some(inner_code));
        let top = exception!(source = outer, "top");
        assert_eq!(top.code, Some(inner_code));

        let outer_code = ErrorCode::new("E2");
        let outer = exception!(code = outer_code, source = exception!(code = inner_code, "inner"), "outer");
        assert_eq!(outer.code, Some(outer_code));

        let outer = exception!(source = io::Error::other("denied"), "outer");
        assert_eq!(outer.code, None);
    }

    #[test]
    fn exception_is_send_and_sync() {
        fn assert<T: Send + Sync + 'static>() {}
        assert::<Exception>();
    }
}
