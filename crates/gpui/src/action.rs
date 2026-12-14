use std::any::Any;
use std::any::TypeId;
use std::collections::HashMap;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Formatter;

pub use no_action::NoAction;
pub(crate) use no_action::Unbind;
pub(crate) use no_action::is_no_action;
pub(crate) use no_action::is_unbind;
use rustc_hash::FxHashMap;

use crate::TypeIdHashBuilder;

/// Declares a module's actions and its `ACTIONS` list, which `App::register_actions` makes known by name.
/// The first list defines unit structs; the others name types defined beside the call, see `spec/action.md`.
#[macro_export]
macro_rules! actions {
    (
        $namespace:ident,
        [ $( $(#[$attr:meta])* $vis:vis $name:ident),* $(,)? ]
        $(with_fields [ $($with_fields:ident),* $(,)? ])?
        $(no_build [ $($no_build:ident),* $(,)? ])?
        $(no_register [ $($no_register:ident),* $(,)? ])?
    ) => {
        $(
            #[derive(::std::clone::Clone, ::std::cmp::PartialEq, ::std::cmp::Eq, ::std::default::Default)]
            $(#[$attr])*
            $vis struct $name;
            $crate::actions!(@impl $namespace, $name);
        )*
        $($( $crate::actions!(@impl $namespace, $with_fields); )*)?
        $($( $crate::actions!(@impl $namespace, $no_build); )*)?
        $($( $crate::actions!(@impl $namespace, $no_register); )*)?

        pub(crate) const ACTIONS: &[$crate::ActionData] = &[
            $( $crate::actions!(@built $namespace, $name), )*
            $($( $crate::actions!(@built $namespace, $with_fields), )*)?
            $($(
                $crate::ActionData {
                    name: concat!(stringify!($namespace), "::", stringify!($no_build)),
                    type_id: ::std::any::TypeId::of::<$no_build>,
                    build: ::std::option::Option::None,
                },
            )*)?
        ];
    };
    (@built $namespace:ident, $type:ident) => {
        $crate::ActionData {
            name: concat!(stringify!($namespace), "::", stringify!($type)),
            type_id: ::std::any::TypeId::of::<$type>,
            build: ::std::option::Option::Some(|| ::std::boxed::Box::new(<$type as ::std::default::Default>::default())),
        }
    };
    (@impl $namespace:ident, $type:ident) => {
        impl $crate::Action for $type {
            fn name(&self) -> &'static str {
                concat!(stringify!($namespace), "::", stringify!($type))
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

/// Keyboard-driven UI commands, bound to keys in the keymap and handled by listeners in the element tree.
/// Registering two actions with the same name panics during `App` creation.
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
        this.register(no_action::ACTIONS);
        this
    }
}

/// One entry of a module's `ACTIONS` list, written by `actions!`.
pub struct ActionData {
    pub name: &'static str,
    pub type_id: fn() -> TypeId,
    pub build: Option<fn() -> Box<dyn Action>>,
}

impl ActionRegistry {
    /// Panics on a name that is already registered.
    pub(crate) fn register(&mut self, actions: &[ActionData]) {
        for action in actions {
            let name = action.name;
            assert!(!self.by_name.contains_key(name), "Action with name `{name}` already registered");
            self.by_name.insert(name, action.build);
            if let Some(build) = action.build {
                self.builders_by_type_id.insert((action.type_id)(), build);
            }
            self.all_names.push(name);
        }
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
    /// Unbinds later bindings for the same keystrokes when they dispatch the named action, regardless of context.
    #[derive(Clone, PartialEq, Eq)]
    pub(crate) struct Unbind(pub(crate) crate::SharedString);

    actions!(
        ed,
        [
            /// Action with special handling which unbinds the keybinding this is associated with,
            /// if it is the highest precedence match.
            pub NoAction
        ]
        no_build [Unbind]
    );

    /// Returns whether or not this action represents a removed key binding.
    pub(crate) fn is_no_action(action: &dyn crate::Action) -> bool {
        action.as_any().is::<NoAction>()
    }

    /// Returns whether or not this action represents an unbind marker.
    pub(crate) fn is_unbind(action: &dyn crate::Action) -> bool {
        action.as_any().is::<Unbind>()
    }
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;

    use super::Action as _;
    use super::ActionRegistry;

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

    impl Default for WithDefault {
        fn default() -> Self {
            Self { count: 3 }
        }
    }

    #[derive(Clone, PartialEq, Eq)]
    struct NeedsInput(usize);

    #[derive(Clone, PartialEq, Eq)]
    struct Unregistered(usize);

    actions!(action_test, [Unit] with_fields [WithDefault] no_build [NeedsInput] no_register [Unregistered]);

    fn registry() -> ActionRegistry {
        let mut registry = ActionRegistry::default();
        registry.register(ACTIONS);
        registry.register(scoped::ACTIONS);
        registry
    }

    #[test]
    fn default_registry_knows_only_gpui_actions() {
        let registry = ActionRegistry::default();
        assert_eq!(registry.all_action_names(), ["ed::NoAction", "ed::Unbind"]);
        assert!(registry.build_action("ed::NoAction").is_some());
        assert!(registry.build_action("ed::Unbind").is_none());
    }

    #[test]
    #[should_panic(expected = "Action with name `action_test::Unit` already registered")]
    fn registering_a_name_twice_panics() {
        let mut registry = registry();
        registry.register(ACTIONS);
    }

    #[test]
    fn actions_take_visibility_per_name() {
        let registry = registry();
        assert!(registry.build_action("action_test::Visible").unwrap().partial_eq(&scoped::Visible));
        assert!(registry.build_action("action_test::Hidden").is_some());
    }

    #[test]
    fn builds_unit_and_default_actions_by_name_and_type() {
        let registry = registry();
        assert!(registry.build_action("action_test::Unit").unwrap().partial_eq(&Unit));
        assert!(registry.build_action("action_test::WithDefault").unwrap().partial_eq(&WithDefault { count: 3 }));
        assert!(registry.build_action_type(&TypeId::of::<WithDefault>()).unwrap().partial_eq(&WithDefault::default()));
        assert!(registry.build_action("action_test::Missing").is_none());
    }

    #[test]
    fn no_build_action_is_named_but_not_built() {
        let registry = registry();
        assert_eq!(NeedsInput(1).name(), "action_test::NeedsInput");
        assert!(registry.all_action_names().contains(&"action_test::NeedsInput"));
        assert!(registry.build_action("action_test::NeedsInput").is_none());
        assert!(registry.build_action_type(&TypeId::of::<NeedsInput>()).is_none());
    }

    #[test]
    fn no_register_action_is_not_named_in_registry() {
        let registry = registry();
        assert_eq!(Unregistered(1).name(), "action_test::Unregistered");
        assert!(!registry.all_action_names().contains(&"action_test::Unregistered"));
        assert!(Unregistered(1).partial_eq(&Unregistered(1)));
        assert!(!Unregistered(1).partial_eq(&Unregistered(2)));
        assert!(!Unregistered(1).partial_eq(&Unit));
        assert!(Unregistered(1).boxed_clone().partial_eq(&Unregistered(1)));
    }
}
