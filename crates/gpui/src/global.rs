// lint: expect(module_cycle)
use crate::App;
use crate::BorrowAppContext;

/// Marker for types storable as globals; wrap a private `Global` in a newtype to restrict access.
pub trait Global: 'static {}

/// A trait for reading a global value from the context.
pub trait ReadGlobal {
    /// Panics if a global for that type has not been assigned.
    // lint: expect(module_cycle)
    fn global(cx: &App) -> &Self;
}

impl<T: Global> ReadGlobal for T {
    // lint: expect(module_cycle)
    fn global(cx: &App) -> &Self {
        // lint: expect(module_cycle)
        cx.global::<T>()
    }
}

/// A trait for updating a global value in the context.
pub trait UpdateGlobal {
    /// Gives the closure mutable access to the context and the global simultaneously.
    fn update_global<C, F, R>(cx: &mut C, update: F) -> R
    where
        C: BorrowAppContext,
        F: FnOnce(&mut Self, &mut C) -> R;

    /// Set the global instance of the implementing type.
    fn set_global<C>(cx: &mut C, global: Self)
    where
        C: BorrowAppContext;
}

impl<T: Global> UpdateGlobal for T {
    #[track_caller]
    fn update_global<C, F, R>(cx: &mut C, update: F) -> R
    where
        C: BorrowAppContext,
        F: FnOnce(&mut Self, &mut C) -> R,
    {
        cx.update_global(update)
    }

    fn set_global<C>(cx: &mut C, global: Self)
    where
        C: BorrowAppContext,
    {
        cx.set_global(global);
    }
}
