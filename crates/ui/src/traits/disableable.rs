/// Disables an element's interactivity and changes its appearance to reflect it.
pub trait Disableable {
    /// Sets whether the element is disabled.
    fn disabled(self, disabled: bool) -> Self;
}
