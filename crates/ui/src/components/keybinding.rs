use gpui::AbsoluteLength;
use gpui::Action;
use gpui::AnyElement;
use gpui::App;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Global;
use gpui::IntoElement;
use gpui::KeybindingKeystroke;
use gpui::Modifiers;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui::relative;
use gpui_shared_string::SharedString;
use icons::SvgIcon;

use crate::Color;
use crate::DynamicSpacing;
use crate::Icon;
use crate::IconSize;
use crate::Label;
use crate::LabelCommon as _;
use crate::LabelSize;
use crate::PlatformStyle;
use crate::h_flex;
use crate::styles::TextSize;

#[derive(Debug)]
enum Source {
    Action { action: Box<dyn Action>, focus_handle: Option<FocusHandle> },
}

impl Clone for Source {
    fn clone(&self) -> Self {
        match self {
            Source::Action { action, focus_handle } => {
                Source::Action { action: action.boxed_clone(), focus_handle: focus_handle.clone() }
            }
        }
    }
}

#[derive(Clone, Debug, IntoElement)]
pub struct KeyBinding {
    source: Source,
    size: Option<AbsoluteLength>,
    style: KeyBindingStyle,
    color: Option<Color>,
    /// Indicates whether the keybinding is currently disabled.
    disabled: bool,
}

/// Controls how a [`KeyBinding`] is presented.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KeyBindingStyle {
    /// Render each key using compact key dimensions and muted colors.
    #[default]
    Default,
    /// Render keys and modifier symbols using the same metrics and colors as a [`Label`].
    Label,
}

struct KeyBindingVisibility(bool);

impl Global for KeyBindingVisibility {}

impl Default for KeyBindingVisibility {
    fn default() -> Self {
        Self(true)
    }
}

impl KeyBinding {
    /// Returns the highest precedence keybinding for an action. This is the last binding added to
    /// the keymap. User bindings are added after built-in bindings so that they take precedence.
    pub fn for_action(action: &dyn Action, cx: &App) -> Self {
        Self::new(action, None, cx)
    }

    /// Like `for_action`, but lets you specify the context from which keybindings are matched.
    pub fn for_action_in(action: &dyn Action, focus: &FocusHandle, cx: &App) -> Self {
        Self::new(action, Some(focus.clone()), cx)
    }

    /// Returns whether keybindings are visible application-wide.
    fn default_visibility(cx: &mut App) -> bool {
        cx.default_global::<KeyBindingVisibility>().0
    }

    fn new(action: &dyn Action, focus_handle: Option<FocusHandle>, _cx: &App) -> Self {
        Self {
            source: Source::Action { action: action.boxed_clone(), focus_handle },
            size: None,
            style: KeyBindingStyle::Default,
            color: None,
            disabled: false,
        }
    }

    /// Sets the size for this [`KeyBinding`].
    pub fn size(mut self, size: impl Into<AbsoluteLength>) -> Self {
        self.size = Some(size.into());
        self
    }

    /// Sets how this keybinding is presented.
    pub const fn style(mut self, style: KeyBindingStyle) -> Self {
        self.style = style;
        self
    }

    /// Sets the color used to render the keybinding.
    pub const fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Sets whether this keybinding is currently disabled.
    /// Disabled keybinds will be rendered in a dimmed state.
    pub(crate) const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// Capitalizes the first character of a string.
///
/// This function takes a string slice as input and returns a new `String` with the first character
/// capitalized.
fn capitalize(str: &str) -> String {
    let mut chars = str.chars();
    match chars.next() {
        None => String::new(),
        Some(first_char) => first_char.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn render_key(
    key: &str,
    color: Option<Color>,
    platform_style: PlatformStyle,
    size: impl Into<Option<AbsoluteLength>>,
    style: KeyBindingStyle,
) -> AnyElement {
    let key_icon = icon_for_key(key, platform_style);
    if let Some(icon) = key_icon {
        KeyIcon::new(icon, color).size(size).into_any_element()
    } else {
        let key = capitalize(key);
        match style {
            KeyBindingStyle::Default => Key::new(&key, color).size(size).into_any_element(),
            KeyBindingStyle::Label => LabelKey::new(&key, color).size(size).into_any_element(),
        }
    }
}

impl RenderOnce for KeyBinding {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !Self::default_visibility(cx) {
            return gpui::Empty.into_any_element();
        }

        let render_keybinding = |keystrokes: &[KeybindingKeystroke]| {
            let color = if self.disabled {
                Some(Color::Disabled)
            } else {
                self.color.or(match self.style {
                    KeyBindingStyle::Default => None,
                    KeyBindingStyle::Label => Some(Color::Default),
                })
            };

            h_flex()
                .gap(DynamicSpacing::Base04.rems())
                .flex_none()
                .children(keystrokes.iter().map(|keystroke| {
                    h_flex()
                        .flex_none()
                        .when(self.style == KeyBindingStyle::Default, |this| this.py_0p5())
                        .rounded_xs()
                        .text_color(color.unwrap_or(Color::Muted).color())
                        .children(render_keybinding_keystroke_with_style(
                            keystroke,
                            color,
                            self.size,
                            PlatformStyle::platform(),
                            self.style,
                        ))
                }))
                .into_any_element()
        };

        match self.source {
            Source::Action { action, focus_handle } => focus_handle
                .or_else(|| window.focused(cx))
                .and_then(|focus| window.highest_precedence_binding_for_action_in(action.as_ref(), &focus))
                .or_else(|| window.highest_precedence_binding_for_action(action.as_ref()))
                .map(|binding| render_keybinding(binding.keystrokes())),
        }
        .unwrap_or_else(|| gpui::Empty.into_any_element())
    }
}

fn render_keybinding_keystroke_with_style(
    keystroke: &KeybindingKeystroke,
    color: Option<Color>,
    size: impl Into<Option<AbsoluteLength>>,
    platform_style: PlatformStyle,
    style: KeyBindingStyle,
) -> Vec<AnyElement> {
    let size = size.into();
    let mut elements = Vec::new();
    let modifiers = render_modifiers_with_style(keystroke.modifiers(), platform_style, color, size, true, style)
        .collect::<Vec<_>>();
    if style == KeyBindingStyle::Label && !modifiers.is_empty() {
        elements.push(h_flex().children(modifiers).mr_0p5().into_any_element());
    } else {
        elements.extend(modifiers);
    }
    elements.push(render_key(keystroke.key(), color, platform_style, size, style));
    elements
}

fn icon_for_key(key: &str, platform_style: PlatformStyle) -> Option<SvgIcon> {
    match key {
        "left" => Some(icons::ARROW_LEFT),
        "right" => Some(icons::ARROW_RIGHT),
        "up" => Some(icons::ARROW_UP),
        "down" => Some(icons::ARROW_DOWN),
        "backspace" => Some(icons::BACKSPACE),
        "delete" => Some(icons::DELETE),
        "return" => Some(icons::RETURN),
        "enter" => Some(icons::RETURN),
        "tab" => Some(icons::TAB),
        "space" => Some(icons::SPACE),
        "escape" => Some(icons::ESCAPE),
        "pagedown" => Some(icons::PAGE_DOWN),
        "pageup" => Some(icons::PAGE_UP),
        "shift" if platform_style == PlatformStyle::Mac => Some(icons::SHIFT),
        "control" if platform_style == PlatformStyle::Mac => Some(icons::CONTROL),
        "platform" if platform_style == PlatformStyle::Mac => Some(icons::COMMAND),
        "function" if platform_style == PlatformStyle::Mac => Some(icons::CONTROL),
        "alt" if platform_style == PlatformStyle::Mac => Some(icons::OPTION),
        _ => None,
    }
}

fn render_modifiers_with_style(
    modifiers: &Modifiers,
    platform_style: PlatformStyle,
    color: Option<Color>,
    size: Option<AbsoluteLength>,
    trailing_separator: bool,
    style: KeyBindingStyle,
) -> impl Iterator<Item = AnyElement> {
    #[derive(Clone)]
    enum KeyOrIcon {
        Key(&'static str),
        Icon(SvgIcon),
    }

    struct Modifier {
        enabled: bool,
        mac: KeyOrIcon,
    }

    let mac_modifier = |icon, label| match style {
        KeyBindingStyle::Default => KeyOrIcon::Icon(icon),
        KeyBindingStyle::Label => KeyOrIcon::Key(label),
    };

    let table = {
        [
            Modifier { enabled: modifiers.function, mac: mac_modifier(icons::CONTROL, "Fn") },
            Modifier { enabled: modifiers.control, mac: mac_modifier(icons::CONTROL, "⌃") },
            Modifier { enabled: modifiers.alt, mac: mac_modifier(icons::OPTION, "⌥") },
            Modifier { enabled: modifiers.platform, mac: mac_modifier(icons::COMMAND, "⌘") },
            Modifier { enabled: modifiers.shift, mac: mac_modifier(icons::SHIFT, "⇧") },
        ]
    };

    let platform_keys =
        table.into_iter().filter(|modifier| modifier.enabled).map(move |modifier| match platform_style {
            PlatformStyle::Mac => Some(modifier.mac),
        });

    let separator = match platform_style {
        PlatformStyle::Mac => None,
    };

    let platform_keys = itertools::intersperse(platform_keys, separator.clone());

    platform_keys.chain((modifiers.modified() && trailing_separator).then_some(separator)).flatten().map(
        move |key_or_icon| match key_or_icon {
            KeyOrIcon::Key(key) => match style {
                KeyBindingStyle::Default => Key::new(key, color).size(size).into_any_element(),
                KeyBindingStyle::Label => LabelKey::new(key, color).size(size).into_any_element(),
            },
            KeyOrIcon::Icon(icon) => KeyIcon::new(icon, color).size(size).into_any_element(),
        },
    )
}

#[derive(IntoElement)]
struct Key {
    key: SharedString,
    color: Option<Color>,
    size: Option<AbsoluteLength>,
}

impl RenderOnce for Key {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let single_char = self.key.len() == 1;
        let size = self.size.unwrap_or_else(|| TextSize::default().rems(cx).into());

        div()
            .py_0()
            .map(|this| if single_char { this.w(size).flex().flex_none().justify_center() } else { this.px_0p5() })
            .h(size)
            .text_size(size)
            .line_height(relative(1.))
            .text_color(self.color.unwrap_or(Color::Muted).color())
            .child(self.key)
    }
}

impl Key {
    fn new(key: impl Into<SharedString>, color: Option<Color>) -> Self {
        Self { key: key.into(), color, size: None }
    }

    fn size(mut self, size: impl Into<Option<AbsoluteLength>>) -> Self {
        self.size = size.into();
        self
    }
}

#[derive(IntoElement)]
struct LabelKey {
    key: SharedString,
    color: Option<Color>,
    size: Option<AbsoluteLength>,
}

impl RenderOnce for LabelKey {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let size = self.size.map_or_default(|size| LabelSize::Custom(size.to_rems(window.rem_size())));

        Label::new(self.key).size(size).color(self.color.unwrap_or(Color::Default))
    }
}

impl LabelKey {
    fn new(key: impl Into<SharedString>, color: Option<Color>) -> Self {
        Self { key: key.into(), color, size: None }
    }

    fn size(mut self, size: impl Into<Option<AbsoluteLength>>) -> Self {
        self.size = size.into();
        self
    }
}

#[derive(IntoElement)]
struct KeyIcon {
    icon: SvgIcon,
    color: Option<Color>,
    size: Option<AbsoluteLength>,
}

impl RenderOnce for KeyIcon {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let size = self.size.unwrap_or_else(|| IconSize::Small.rems().into());

        Icon::new(self.icon)
            .size(IconSize::Custom(size.to_rems(window.rem_size())))
            .color(self.color.unwrap_or(Color::Muted))
    }
}

impl KeyIcon {
    const fn new(icon: SvgIcon, color: Option<Color>) -> Self {
        Self { icon, color, size: None }
    }

    fn size(mut self, size: impl Into<Option<AbsoluteLength>>) -> Self {
        self.size = size.into();
        self
    }
}

pub fn text_for_keystroke(modifiers: &Modifiers, key: &str, _cx: &App) -> String {
    keystroke_text(*modifiers, key, PlatformStyle::platform())
}

/// Returns a textual representation of the given [`Keystroke`].
fn keystroke_text(modifiers: Modifiers, key: &str, platform_style: PlatformStyle) -> String {
    let mut text = String::new();
    let delimiter = '-';

    if modifiers.function {
        text.push_str("Fn");
        text.push(delimiter);
    }

    if modifiers.control {
        match platform_style {
            PlatformStyle::Mac => text.push_str("Control"),
        }
        text.push(delimiter);
    }

    if modifiers.platform {
        match platform_style {
            PlatformStyle::Mac => text.push_str("Command"),
        }
        text.push(delimiter);
    }

    if modifiers.alt {
        match platform_style {
            PlatformStyle::Mac => text.push_str("Option"),
        }
        text.push(delimiter);
    }

    if modifiers.shift {
        text.push_str("Shift");
        text.push(delimiter);
    }

    let key = match key {
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        key => &capitalize(key),
    };
    text.push_str(key);

    text
}

#[cfg(test)]
mod tests {
    use super::capitalize;

    #[test]
    fn capitalize_first_letter() {
        assert_eq!(capitalize("hello"), "Hello");
        assert_eq!(capitalize("WORLD"), "WORLD");
        assert_eq!(capitalize(""), "");
    }
}
