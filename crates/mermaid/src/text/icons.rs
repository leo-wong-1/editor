//! Host icons for labels. Port of Pele's `src/text/icons.ts`, minus its module state: the resolver
//! is passed explicitly (`None` for no icons), and memoizing is up to the host's closure.

/// Returns the SVG markup of a host icon by name, such as `fa:fa-car`, or `None` when the host
/// has no icon by that name.
pub(crate) type IconResolver<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The markup of the icon `name`, or an empty string when there is no resolver or it has no such
/// icon. A label leaves room for an icon only when this is not empty.
pub(crate) fn icon_markup(icons: Option<IconResolver<'_>>, name: &str) -> String {
    icons.and_then(|resolve| resolve(name)).unwrap_or_default()
}
