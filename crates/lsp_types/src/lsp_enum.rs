use std::fmt;
use std::fmt::Formatter;

// Large enough to contain any enumeration name defined in this crate
pub(crate) type PascalCaseBuf = [u8; 32];
pub(crate) const fn fmt_pascal_case_const(name: &str) -> (PascalCaseBuf, usize) {
    let mut buf = [0; 32];
    let mut buf_i = 0;
    let mut name_i = 0;
    let name = name.as_bytes();
    while name_i < name.len() {
        let first = name[name_i];
        name_i += 1;

        buf[buf_i] = first;
        buf_i += 1;

        while name_i < name.len() {
            let rest = name[name_i];
            name_i += 1;
            if rest == b'_' {
                break;
            }

            buf[buf_i] = rest.to_ascii_lowercase();
            buf_i += 1;
        }
    }
    (buf, buf_i)
}

pub(crate) fn fmt_pascal_case(f: &mut Formatter<'_>, name: &str) -> fmt::Result {
    for word in name.split('_') {
        let mut chars = word.chars();
        let first = chars.next().expect("split words are non-empty");
        write!(f, "{first}")?;
        for rest in chars {
            write!(f, "{}", rest.to_lowercase())?;
        }
    }
    Ok(())
}

macro_rules! lsp_enum {
    (impl $typ: ident { $( $(#[$attr:meta])* $vis:vis const $name: ident : $enum_type: ty = $value: expr; )* }) => {
        impl $typ {
            $(
            $(#[$attr])*
            $vis const $name: $enum_type = $value;
            )*
        }

        impl std::fmt::Debug for $typ {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match *self {
                    $(
                    Self::$name => $crate::lsp_enum::fmt_pascal_case(f, stringify!($name)),
                    )*
                    _ => write!(f, "{}({})", stringify!($typ), self.0),
                }
            }
        }

        impl std::convert::TryFrom<&str> for $typ {
            type Error = &'static str;
            fn try_from(value: &str) -> Result<Self, Self::Error> {
                match () {
                    $(
                        _ if {
                            const X: ($crate::lsp_enum::PascalCaseBuf, usize) = $crate::lsp_enum::fmt_pascal_case_const(stringify!($name));
                            let (buf, len) = X;
                            &buf[..len] == value.as_bytes()
                        } => Ok(Self::$name),
                    )*
                    _ => Err("unknown enum variant"),
                }
            }
        }

    }
}
pub(crate) use lsp_enum;

#[cfg(test)]
mod tests {
    use std::fmt;

    use super::fmt_pascal_case;
    use super::fmt_pascal_case_const;

    struct Pascal(&'static str);

    impl fmt::Display for Pascal {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            fmt_pascal_case(f, self.0)
        }
    }

    #[test]
    fn const_and_runtime_forms_agree() {
        for name in ["TEXT", "QUICK_FIX", "SOURCE_ORGANIZE_IMPORTS"] {
            let (buf, len) = fmt_pascal_case_const(name);
            assert_eq!(str::from_utf8(&buf[..len]).unwrap(), Pascal(name).to_string());
        }
        assert_eq!(Pascal("SOURCE_ORGANIZE_IMPORTS").to_string(), "SourceOrganizeImports");
    }
}
