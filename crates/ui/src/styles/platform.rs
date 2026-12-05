/// Expands to a literal so platform-specific hints can use `concat!` without allocating.
#[macro_export]
macro_rules! alt_key_name {
    () => {
        "option"
    };
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy)]
pub(crate) enum PlatformStyle {
    /// Display in macOS style.
    Mac,
}

impl PlatformStyle {
    /// Returns the [`PlatformStyle`] for the current platform.
    pub(crate) const fn platform() -> Self {
        Self::Mac
    }
}
