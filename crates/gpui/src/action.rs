use std::any::Any;
use std::any::TypeId;
use std::collections::HashMap;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Formatter;

use gpui_util::TypeIdHashBuilder;
pub use no_action::NoAction;
pub(crate) use no_action::Unbind;
pub(crate) use no_action::is_no_action;
pub(crate) use no_action::is_unbind;
use rustc_hash::FxHashMap;

/// Defines and registers unit structs that can be used as actions. For a type with fields, use `action!`.
///
/// Each name carries its own visibility: `actions!(editor, [pub Copy, pub(crate) Fold, Private])`.
#[macro_export]
macro_rules! actions {
    ($namespace:ident, [ $( $(#[$attr:meta])* $vis:vis $name:ident),* $(,)? ]) => {
        $(
            #[derive(::std::clone::Clone, ::std::cmp::PartialEq, ::std::cmp::Eq, ::std::default::Default)]
            $(#[$attr])*
            $vis struct $name;
            $crate::action!($namespace, $name);
        )*
    };
}

/// Implements `Action` for a type that is `Clone + PartialEq`, and registers its name.
///
/// - `action!(editor, SelectNext)` names it `editor::SelectNext`. The type must implement
///   `Default`: the default value is what the action's name builds (command palette, menus,
///   `edctl action`).
/// - `no_build` marks an action that only makes sense with its fields set by the caller. It
///   cannot be built from its name, so it is never listed as available.
/// - `no_build, no_register` also skips registering the name.
#[macro_export]
macro_rules! action {
    ($namespace:ident, $type:ident) => {
        $crate::action!(
            @register $type,
            concat!(stringify!($namespace), "::", stringify!($type)),
            ::std::option::Option::Some(|| ::std::boxed::Box::new(<$type as ::std::default::Default>::default()))
        );
    };
    ($namespace:ident, $type:ident, no_build) => {
        $crate::action!(
            @register $type,
            concat!(stringify!($namespace), "::", stringify!($type)),
            ::std::option::Option::None
        );
    };
    ($namespace:ident, $type:ident, no_build, no_register) => {
        $crate::action!(@impl $type, concat!(stringify!($namespace), "::", stringify!($type)));
    };
    (@register $type:ident, $name:expr, $build:expr) => {
        $crate::action!(@impl $type, $name);
        $crate::inventory::submit! {
            $crate::MacroActionData {
                name: $name,
                type_id: ::std::any::TypeId::of::<$type>,
                build: $build,
            }
        }
    };
    (@impl $type:ident, $name:expr) => {
        impl $crate::Action for $type {
            fn name(&self) -> &'static str {
                $name
            }

            fn partial_eq(&self, action: &dyn $crate::Action) -> bool {
                action.as_any().downcast_ref::<Self>().is_some_and(|action| self == action)
            }

            fn boxed_clone(&self) -> ::std::boxed::Box<dyn $crate::Action> {
                ::std::boxed::Box::new(::std::clone::Clone::clone(self))
            }
        }
    };
}

/// Actions are used to implement keyboard-driven UI. When you declare an action, you can bind keys
/// to the action in the keymap and listeners for that action in the element tree.
///
/// `actions!` declares unit struct actions; `action!` implements this trait for a type with fields.
///
/// Registering the actions with the same name will result in a panic during  `App` creation.
pub trait Action: Any + Send {
    /// Clone the action into a new box.
    fn boxed_clone(&self) -> Box<dyn Action>;

    /// Do a partial equality check on this action and the other.
    fn partial_eq(&self, action: &dyn Action) -> bool;

    /// Get the name of this action, for displaying in UI.
    fn name(&self) -> &'static str;
}

impl Debug for dyn Action {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("dyn Action").field("name", &self.name()).finish()
    }
}

impl dyn Action {
    /// Type-erase Action type.
    pub fn as_any(&self) -> &dyn Any {
        self as &dyn Any
    }
}

type ActionBuilder = fn() -> Box<dyn Action>;

pub(crate) struct ActionRegistry {
    /// `None` for an action that cannot be built from its name (`no_build`).
    by_name: FxHashMap<&'static str, Option<ActionBuilder>>,
    builders_by_type_id: HashMap<TypeId, ActionBuilder, TypeIdHashBuilder>,
    all_names: Vec<&'static str>, // So we can return a static slice.
}

impl Default for ActionRegistry {
    fn default() -> Self {
        let mut this = ActionRegistry {
            by_name: FxHashMap::default(),
            builders_by_type_id: HashMap::default(),
            all_names: Vec::default(),
        };
        for action in inventory::iter::<MacroActionData> {
            this.insert_action(action);
        }
        this
    }
}

/// This type must be public so that our macros can build it in other crates.
/// But this is an implementation detail and should not be used directly.
#[doc(hidden)]
pub struct MacroActionData {
    pub name: &'static str,
    pub type_id: fn() -> TypeId,
    pub build: Option<ActionBuilder>,
}

inventory::collect!(MacroActionData);

impl ActionRegistry {
    fn insert_action(&mut self, action: &MacroActionData) {
        let name = action.name;
        assert!(!self.by_name.contains_key(name), "Action with name `{name}` already registered");
        self.by_name.insert(name, action.build);
        if let Some(build) = action.build {
            self.builders_by_type_id.insert((action.type_id)(), build);
        }
        self.all_names.push(name);
    }

    /// Builds the action of the given type, if it is registered and can be built without input.
    pub(crate) fn build_action_type(&self, type_id: &TypeId) -> Option<Box<dyn Action>> {
        Some(self.builders_by_type_id.get(type_id)?())
    }

    /// Builds the action with the given name, if it is registered and can be built without input.
    pub(crate) fn build_action(&self, name: &str) -> Option<Box<dyn Action>> {
        Some((*self.by_name.get(name)?)?())
    }

    pub(crate) const fn all_action_names(&self) -> &[&'static str] {
        self.all_names.as_slice()
    }
}

mod no_action {
    use crate as gpui;

    actions!(
        ed,
        [
            /// Action with special handling which unbinds the keybinding this is associated with,
            /// if it is the highest precedence match.
            pub NoAction
        ]
    );

    /// Action with special handling which unbinds later bindings for the same keystrokes when they
    /// dispatch the named action, regardless of that action's context.
    ///
    #[derive(Clone, PartialEq, Eq)]
    pub(crate) struct Unbind(pub(crate) gpui_shared_string::SharedString);
    action!(ed, Unbind, no_build);

    /// Returns whether or not this action represents a removed key binding.
    pub(crate) fn is_no_action(action: &dyn gpui::Action) -> bool {
        action.as_any().is::<NoAction>()
    }

    /// Returns whether or not this action represents an unbind marker.
    pub(crate) fn is_unbind(action: &dyn gpui::Action) -> bool {
        action.as_any().is::<Unbind>()
    }
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;

    use super::Action as _;
    use super::ActionRegistry;

    actions!(action_test, [Unit]);

    mod scoped {
        actions!(
            action_test,
            [
                /// Reachable from the parent module.
                pub(super) Visible,
                Hidden
            ]
        );
    }

    #[derive(Clone, PartialEq, Eq)]
    struct WithDefault {
        count: usize,
    }
    action!(action_test, WithDefault);

    impl Default for WithDefault {
        fn default() -> Self {
            Self { count: 3 }
        }
    }

    #[derive(Clone, PartialEq, Eq)]
    struct NeedsInput(usize);
    action!(action_test, NeedsInput, no_build);

    #[derive(Clone, PartialEq, Eq)]
    struct Unregistered(usize);
    action!(action_test, Unregistered, no_build, no_register);

    #[test]
    fn actions_take_visibility_per_name() {
        let registry = ActionRegistry::default();
        assert!(registry.build_action("action_test::Visible").unwrap().partial_eq(&scoped::Visible));
        assert!(registry.build_action("action_test::Hidden").is_some());
    }

    #[test]
    fn builds_unit_and_default_actions_by_name_and_type() {
        let registry = ActionRegistry::default();
        assert!(registry.build_action("action_test::Unit").unwrap().partial_eq(&Unit));
        assert!(registry.build_action("action_test::WithDefault").unwrap().partial_eq(&WithDefault { count: 3 }));
        assert!(registry.build_action_type(&TypeId::of::<WithDefault>()).unwrap().partial_eq(&WithDefault::default()));
        assert!(registry.build_action("action_test::Missing").is_none());
    }

    #[test]
    fn no_build_action_is_named_but_not_built() {
        let registry = ActionRegistry::default();
        assert_eq!(NeedsInput(1).name(), "action_test::NeedsInput");
        assert!(registry.all_action_names().contains(&"action_test::NeedsInput"));
        assert!(registry.build_action("action_test::NeedsInput").is_none());
        assert!(registry.build_action_type(&TypeId::of::<NeedsInput>()).is_none());
    }

    #[test]
    fn no_register_action_is_not_named_in_registry() {
        let registry = ActionRegistry::default();
        assert_eq!(Unregistered(1).name(), "action_test::Unregistered");
        assert!(!registry.all_action_names().contains(&"action_test::Unregistered"));
        assert!(Unregistered(1).partial_eq(&Unregistered(1)));
        assert!(!Unregistered(1).partial_eq(&Unregistered(2)));
        assert!(!Unregistered(1).partial_eq(&Unit));
        assert!(Unregistered(1).boxed_clone().partial_eq(&Unregistered(1)));
    }
}
