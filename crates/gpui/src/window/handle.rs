use std::any;
use std::any::TypeId;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Formatter;
use std::hash::Hash;
use std::hash::Hasher;
use std::marker::PhantomData;
use std::ops::Deref;
use std::ops::DerefMut;

use exception::Exception;
use exception::exception;

use super::Window;
// lint: expect(module_cycle)
use crate::AnyView;
use crate::App;
use crate::AppContext;
use crate::Context;
use crate::Entity;
// lint: expect(module_cycle)
use crate::Render;

slotmap::new_key_type! {
    /// A unique identifier for a window.
    pub struct WindowId;
}

impl WindowId {
    /// Converts this window ID to a `u64`.
    pub fn as_u64(&self) -> u64 {
        self.0.as_ffi()
    }
}

impl From<u64> for WindowId {
    fn from(value: u64) -> Self {
        WindowId(slotmap::KeyData::from_ffi(value))
    }
}

/// A handle to a window with a specific root view type.
/// Note that this does not keep the window alive on its own.
pub struct WindowHandle<V> {
    any_handle: AnyWindowHandle,
    state_type: PhantomData<fn(V) -> V>,
}

impl<V> Deref for WindowHandle<V> {
    type Target = AnyWindowHandle;

    fn deref(&self) -> &Self::Target {
        &self.any_handle
    }
}

impl<V> DerefMut for WindowHandle<V> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.any_handle
    }
}

impl<V> Debug for WindowHandle<V> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("WindowHandle").field("any_handle", &self.any_handle.id.as_u64()).finish()
    }
}

// lint: expect(module_cycle)
impl<V: 'static + Render> WindowHandle<V> {
    /// Creates a new handle from a window ID.
    /// This does not check if the root type of the window is `V`.
    pub(crate) fn new(id: WindowId) -> Self {
        WindowHandle {
            any_handle: AnyWindowHandle {
                id,
                state_type: TypeId::of::<V>(),
                root_entity_type_name: any::type_name::<V>(),
            },
            state_type: PhantomData,
        }
    }

    /// Fails if the window has been closed or the root view's type does not match.
    pub fn update<C, R>(
        &self,
        cx: &mut C,
        update: impl FnOnce(&mut V, &mut Window, &mut Context<V>) -> R,
    ) -> Result<R, Exception>
    where
        C: AppContext,
    {
        cx.update_window(self.any_handle, |root_view, window, cx| {
            #[expect(clippy::map_err_ignore, reason = "the error is the unmatched view itself")]
            let view =
                // lint: expect(module_cycle)
                root_view.downcast::<V>().map_err(|_| exception!("the type of the window's root view has changed"))?;

            Ok(view.update(cx, |view, cx| update(view, window, cx)))
        })?
    }

    /// Fails if the window is closed or the root view's type does not match `V`.
    pub fn entity<C>(&self, cx: &C) -> Result<Entity<V>, Exception>
    where
        C: AppContext,
    {
        cx.read_window(self, |root_view, _cx| root_view)
    }

    /// `None` if the window is closed or currently borrowed.
    pub fn is_active(&self, cx: &mut App) -> Option<bool> {
        cx.update_window(self.any_handle, |_, window, _| window.is_window_active()).ok()
    }
}

impl<V> Copy for WindowHandle<V> {}

impl<V> Clone for WindowHandle<V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<V> PartialEq for WindowHandle<V> {
    fn eq(&self, other: &Self) -> bool {
        self.any_handle == other.any_handle
    }
}

impl<V> Eq for WindowHandle<V> {}

impl<V> Hash for WindowHandle<V> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.any_handle.hash(state);
    }
}

impl<V: 'static> From<WindowHandle<V>> for AnyWindowHandle {
    fn from(val: WindowHandle<V>) -> Self {
        val.any_handle
    }
}

/// A handle to a window with any root view type, which can be downcast to a window with a specific root view type.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct AnyWindowHandle {
    pub(crate) id: WindowId,
    state_type: TypeId,
    root_entity_type_name: &'static str,
}

impl AnyWindowHandle {
    /// Get the ID of this window.
    pub const fn window_id(&self) -> WindowId {
        self.id
    }

    /// Attempt to convert this handle to a window handle with a specific root view type.
    /// If the types do not match, this will return `None`.
    pub fn downcast<T: 'static>(&self) -> Option<WindowHandle<T>> {
        (TypeId::of::<T>() == self.state_type).then_some(WindowHandle { any_handle: *self, state_type: PhantomData })
    }

    /// Fails if the window has been closed.
    pub fn update<C, R>(
        self,
        cx: &mut C,
        // lint: expect(module_cycle)
        update: impl FnOnce(AnyView, &mut Window, &mut App) -> R,
    ) -> Result<R, Exception>
    where
        C: AppContext,
    {
        cx.update_window(self, update)
    }
}
