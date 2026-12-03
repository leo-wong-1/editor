use std::any::Any;
use std::any::TypeId;
use std::borrow::Borrow;
use std::borrow::BorrowMut;
use std::ops;
use std::sync::Arc;

use anyhow::Result;
use futures::FutureExt as _;

use super::App;
// lint: expect(module_cycle) spawned futures get the async form of this context
use super::AsyncWindowContext;
use super::Entity;
// lint: expect(module_cycle)
use crate::AnyView;
// lint: expect(module_cycle)
use crate::AnyWindowHandle;
use crate::AppContext;
// lint: expect(module_cycle) spawned futures get the async form of this context
use crate::AsyncApp;
use crate::Effect;
use crate::EntityId;
use crate::EventEmitter;
// lint: expect(module_cycle)
use crate::FocusHandle;
// lint: expect(module_cycle)
use crate::FocusOutEvent;
// lint: expect(module_cycle)
use crate::Focusable;
use crate::Global;
use crate::Reservation;
use crate::Subscription;
use crate::Task;
use crate::WeakEntity;
// lint: expect(module_cycle)
use crate::WeakFocusHandle;
// lint: expect(module_cycle)
use crate::Window;
// lint: expect(module_cycle)
use crate::WindowHandle;

/// The app context, with specialized behavior for the given entity.
pub struct Context<'a, T> {
    app: &'a mut App,
    entity_state: WeakEntity<T>,
}

impl<T> ops::Deref for Context<'_, T> {
    type Target = App;

    fn deref(&self) -> &Self::Target {
        self.app
    }
}

impl<T> ops::DerefMut for Context<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.app
    }
}

impl<'a, T: 'static> Context<'a, T> {
    pub(crate) const fn new_context(app: &'a mut App, entity_state: WeakEntity<T>) -> Self {
        Self { app, entity_state }
    }

    /// The entity id of the entity backing this context.
    pub fn entity_id(&self) -> EntityId {
        self.entity_state.entity_id
    }

    /// Returns a handle to the entity belonging to this context.
    pub fn entity(&self) -> Entity<T> {
        self.weak_entity().upgrade().expect("The entity must be alive if we have a entity context")
    }

    /// Returns a weak handle to the entity belonging to this context.
    pub fn weak_entity(&self) -> WeakEntity<T> {
        self.entity_state.clone()
    }

    /// Arranges for the given function to be called whenever [`Context::notify`] is
    /// called with the given entity.
    pub fn observe<W>(
        &mut self,
        entity: &Entity<W>,
        mut on_notify: impl FnMut(&mut T, Entity<W>, &mut Context<T>) + 'static,
    ) -> Subscription
    where
        T: 'static,
        W: 'static,
    {
        let observer = self.weak_entity();
        self.app.observe_internal(entity, move |entity, cx| invoke_observer(&observer, entity, cx, &mut on_notify))
    }

    /// Observe changes to ourselves.
    pub fn observe_self(&mut self, mut on_event: impl FnMut(&mut T, &mut Context<T>) + 'static) -> Subscription
    where
        T: 'static,
    {
        let this = self.entity();
        self.app.observe(&this, move |this, cx| this.update(cx, |this, cx| on_event(this, cx)))
    }

    /// Subscribe to an event type from another entity.
    pub fn subscribe<T2, Evt>(
        &mut self,
        entity: &Entity<T2>,
        mut on_event: impl FnMut(&mut T, Entity<T2>, &Evt, &mut Context<T>) + 'static,
    ) -> Subscription
    where
        T: 'static,
        T2: 'static + EventEmitter<Evt>,
        Evt: 'static,
    {
        let subscriber = self.weak_entity();
        self.app.subscribe_internal(entity, move |entity, event, cx| {
            invoke_subscriber(&subscriber, entity, event, cx, &mut on_event)
        })
    }

    /// Subscribe to an event type from ourself.
    pub fn subscribe_self<Evt>(
        &mut self,
        mut on_event: impl FnMut(&mut T, &Evt, &mut Context<T>) + 'static,
    ) -> Subscription
    where
        T: 'static + EventEmitter<Evt>,
        Evt: 'static,
    {
        let this = self.entity();
        self.app.subscribe(&this, move |this, evt, cx| this.update(cx, |this, cx| on_event(this, evt, cx)))
    }

    /// Register a callback to be invoked when GPUI releases this entity.
    pub fn on_release(&self, on_release: impl FnOnce(&mut T, &mut App) + 'static) -> Subscription
    where
        T: 'static,
    {
        self.app.release_listeners.insert(
            self.entity_state.entity_id,
            Box::new(move |this, cx| {
                let this = this.downcast_mut().expect("invalid entity type");
                on_release(this, cx);
            }),
        )
    }

    /// Register a callback to be run on the release of another entity.
    pub fn observe_release<T2>(
        &self,
        entity: &Entity<T2>,
        on_release: impl FnOnce(&mut T, &mut T2, &mut Context<T>) + 'static,
    ) -> Subscription
    where
        T: Any,
        T2: 'static,
    {
        let entity_id = entity.entity_id();
        let this = self.weak_entity();
        self.app.release_listeners.insert(
            entity_id,
            Box::new(move |entity, cx| {
                let entity = entity.downcast_mut().expect("invalid entity type");
                if let Some(this) = this.upgrade() {
                    this.update(cx, |this, cx| on_release(this, entity, cx));
                }
            }),
        )
    }

    /// Register a callback to for updates to the given global.
    pub fn observe_global<G: 'static>(&mut self, mut f: impl FnMut(&mut T, &mut Context<T>) + 'static) -> Subscription
    where
        T: 'static,
    {
        let handle = self.weak_entity();
        let (subscription, activate) = self
            .global_observers
            .insert_pending(TypeId::of::<G>(), Box::new(move |cx| handle.update(cx, |view, cx| f(view, cx)).is_ok()));
        self.defer(move |_| activate());
        subscription
    }

    /// Arrange for the given function to be invoked whenever the application is quit.
    /// The future returned from this callback will be polled for up to [crate::SHUTDOWN_TIMEOUT] until the app fully quits.
    #[track_caller]
    pub fn on_app_quit<Fut>(&self, mut on_quit: impl FnMut(&mut T, &mut Context<T>) -> Fut + 'static) -> Subscription
    where
        Fut: 'static + Future<Output = ()>,
        T: 'static,
    {
        let handle = self.weak_entity();
        self.app.on_app_quit(move |cx| {
            let future = handle.update(cx, |entity, cx| on_quit(entity, cx)).ok();
            async move {
                if let Some(future) = future {
                    future.await;
                }
            }
            .boxed_local()
        })
    }

    /// Tell GPUI that this entity has changed and observers of it should be notified.
    pub fn notify(&mut self) {
        self.app.notify(self.entity_state.entity_id);
    }

    /// Spawn the future returned by the given function.
    /// The function is provided a weak handle to the entity owned by this context and a context that can be held across await points.
    /// The returned task must be held or detached.
    #[track_caller]
    #[inline(always)]
    pub fn spawn<AsyncFn, R>(&self, f: AsyncFn) -> Task<R>
    where
        T: 'static,
        // lint: expect(module_cycle) spawned futures get the async form of this context
        AsyncFn: AsyncFnOnce(WeakEntity<T>, &mut AsyncApp) -> R + 'static,
        R: 'static,
    {
        let this = self.weak_entity();
        self.app.spawn(async move |cx| f(this, cx).await)
    }

    /// Convenience method for accessing view state in an event callback.
    ///
    /// Many GPUI callbacks take the form of `Fn(&E, &mut Window, &mut App)`,
    /// but it's often useful to be able to access view state in these
    /// callbacks. This method provides a convenient way to do so.
    #[inline(always)]
    pub fn listener<E: ?Sized>(
        &self,
        // lint: expect(module_cycle)
        listener: impl Fn(&mut T, &E, &mut Window, &mut Context<T>) + 'static,
        // lint: expect(module_cycle)
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let view = self.entity().downgrade();
        // lint: expect(module_cycle)
        move |event: &E, window: &mut Window, cx: &mut App| {
            invoke_listener(&view, window, cx, &|view, window, cx| {
                listener(view, event, window, cx);
            });
        }
    }

    /// Convenience method for producing view state in a closure.
    /// See `listener` for more details.
    pub fn processor<E, R>(
        &self,
        // lint: expect(module_cycle)
        f: impl Fn(&mut T, E, &mut Window, &mut Context<T>) -> R + 'static,
        // lint: expect(module_cycle)
    ) -> impl Fn(E, &mut Window, &mut App) -> R + 'static {
        let view = self.entity();
        // lint: expect(module_cycle)
        move |e: E, window: &mut Window, cx: &mut App| view.update(cx, |view, cx| f(view, e, window, cx))
    }

    /// Sets a given callback to be run on the next frame.
    // lint: expect(module_cycle)
    pub fn on_next_frame(&self, window: &mut Window, f: impl FnOnce(&mut T, &mut Window, &mut Context<T>) + 'static)
    where
        T: 'static,
    {
        let view = self.entity();
        // lint: expect(module_cycle)
        window.on_next_frame(move |window, cx| view.update(cx, |view, cx| f(view, window, cx)));
    }

    /// Schedules the given function to be run at the end of the current effect cycle, allowing entities
    /// that are currently on the stack to be returned to the app.
    // lint: expect(module_cycle)
    pub fn defer_in(&mut self, window: &Window, f: impl FnOnce(&mut T, &mut Window, &mut Context<T>) + 'static) {
        let view = self.weak_entity();
        let entity_id = self.entity_id();
        // lint: expect(module_cycle)
        self.ensure_window(entity_id, window.handle.id);
        self.app.defer(move |cx| {
            cx.with_window(entity_id, |window, cx| {
                view.update(cx, |view, cx| f(view, window, cx)).ok();
            });
        });
    }

    /// Observe another entity for changes to its state, as tracked by [`Context::notify`].
    pub fn observe_in<V2>(
        &mut self,
        observed: &Entity<V2>,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        mut on_notify: impl FnMut(&mut T, Entity<V2>, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription
    where
        V2: 'static,
        T: 'static,
    {
        let observed_id = observed.entity_id();
        let observed = observed.downgrade();
        let observer = self.weak_entity();
        let observer_id = self.entity_id();
        // lint: expect(module_cycle)
        self.ensure_window(observer_id, window.handle.id);
        self.new_observer(observed_id, Box::new(move |cx| invoke_observer_in(&observer, &observed, cx, &mut on_notify)))
    }

    /// Subscribe to events emitted by another entity.
    /// The entity to which you're subscribing must implement the [`EventEmitter`] trait.
    /// The callback will be invoked with a reference to the current view, a handle to the emitting `Entity`, the event, a mutable reference to the `Window`, and the context for the entity.
    pub fn subscribe_in<Emitter, Evt>(
        &mut self,
        emitter: &Entity<Emitter>,
        // lint: expect(module_cycle)
        window: &Window,
        // lint: expect(module_cycle)
        mut on_event: impl FnMut(&mut T, &Entity<Emitter>, &Evt, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription
    where
        Emitter: EventEmitter<Evt>,
        Evt: 'static,
    {
        let emitter = emitter.downgrade();
        let subscriber = self.weak_entity();
        let subscriber_id = self.entity_id();
        // lint: expect(module_cycle)
        self.ensure_window(subscriber_id, window.handle.id);
        self.new_subscription(
            emitter.entity_id(),
            (
                TypeId::of::<Evt>(),
                Box::new(move |event, cx| invoke_subscriber_in(&subscriber, &emitter, event, cx, &mut on_event)),
            ),
        )
    }

    /// Register a callback to be invoked when the view is released.
    ///
    /// The callback receives a handle to the view's window. This handle may be
    /// invalid, if the window was closed before the view was released.
    pub fn on_release_in(
        &mut self,
        // lint: expect(module_cycle)
        window: &Window,
        // lint: expect(module_cycle)
        on_release: impl FnOnce(&mut T, &mut Window, &mut App) + 'static,
    ) -> Subscription {
        let entity = self.entity();
        self.app.observe_release_in(&entity, window, on_release)
    }

    /// Register a callback to be invoked when the given Entity is released.
    pub fn observe_release_in<T2>(
        &self,
        observed: &Entity<T2>,
        // lint: expect(module_cycle)
        window: &Window,
        // lint: expect(module_cycle)
        mut on_release: impl FnMut(&mut T, &mut T2, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription
    where
        T: 'static,
        T2: 'static,
    {
        let observer = self.weak_entity();
        self.app.observe_release_in(observed, window, move |observed, window, cx| {
            observer.update(cx, |observer, cx| on_release(observer, observed, window, cx)).ok();
        })
    }

    /// Register a callback to be invoked when the window is resized.
    pub fn observe_window_bounds(
        &self,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        mut callback: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        let view = self.weak_entity();
        window
            // lint: expect(module_cycle)
            .bounds_observers
            .insert(Box::new(move |window, cx| view.update(cx, |view, cx| callback(view, window, cx)).is_ok()))
    }

    /// Register a callback to be invoked when the window is activated or deactivated.
    pub fn observe_window_activation(
        &self,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        mut callback: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        let view = self.weak_entity();
        window
            // lint: expect(module_cycle)
            .activation_observers
            .insert(Box::new(move |window, cx| view.update(cx, |view, cx| callback(view, window, cx)).is_ok()))
    }

    /// Register a callback to be invoked when the window's pending input changes.
    pub fn observe_pending_input(
        &self,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        mut callback: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        let view = self.weak_entity();
        window
            // lint: expect(module_cycle)
            .pending_input_observers
            .insert(Box::new(move |window, cx| view.update(cx, |view, cx| callback(view, window, cx)).is_ok()))
    }

    /// Register a listener to be called when the given focus handle receives focus.
    /// Returns a subscription and persists until the subscription is dropped.
    pub fn on_focus(
        &mut self,
        // lint: expect(module_cycle)
        handle: &FocusHandle,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        mut listener: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        let view = self.weak_entity();
        // lint: expect(module_cycle)
        let focus_id = handle.id;
        // lint: expect(module_cycle)
        let (subscription, activate) = window.new_focus_listener(Box::new(move |event, window, cx| {
            view.update(cx, |view, cx| {
                // lint: expect(module_cycle)
                if event.previous_focus_path.last() != Some(&focus_id)
                    // lint: expect(module_cycle)
                    && event.current_focus_path.last() == Some(&focus_id)
                {
                    listener(view, window, cx);
                }
            })
            .is_ok()
        }));
        self.defer(|_| activate());
        subscription
    }

    /// Register a listener to be called when the given focus handle or one of its descendants receives focus.
    /// This does not fire if the given focus handle - or one of its descendants - was previously focused.
    /// Returns a subscription and persists until the subscription is dropped.
    pub fn on_focus_in(
        &mut self,
        // lint: expect(module_cycle)
        handle: &FocusHandle,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        mut listener: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        let view = self.weak_entity();
        // lint: expect(module_cycle)
        let focus_id = handle.id;
        // lint: expect(module_cycle)
        let (subscription, activate) = window.new_focus_listener(Box::new(move |event, window, cx| {
            view.update(cx, |view, cx| {
                // lint: expect(module_cycle)
                if event.is_focus_in(focus_id) {
                    listener(view, window, cx);
                }
            })
            .is_ok()
        }));
        self.defer(|_| activate());
        subscription
    }

    /// Register a listener to be called when the given focus handle loses focus.
    /// Returns a subscription and persists until the subscription is dropped.
    pub fn on_blur(
        &mut self,
        // lint: expect(module_cycle)
        handle: &FocusHandle,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        mut listener: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        let view = self.weak_entity();
        // lint: expect(module_cycle)
        let focus_id = handle.id;
        // lint: expect(module_cycle)
        let (subscription, activate) = window.new_focus_listener(Box::new(move |event, window, cx| {
            view.update(cx, |view, cx| {
                // lint: expect(module_cycle)
                if event.previous_focus_path.last() == Some(&focus_id)
                    // lint: expect(module_cycle)
                    && event.current_focus_path.last() != Some(&focus_id)
                {
                    listener(view, window, cx);
                }
            })
            .is_ok()
        }));
        self.defer(|_| activate());
        subscription
    }

    /// Register a listener to be called when nothing in the window has focus.
    /// This typically happens when the node that was focused is removed from the tree,
    /// and this callback lets you chose a default place to restore the users focus.
    /// Returns a subscription and persists until the subscription is dropped.
    pub fn on_focus_lost(
        &mut self,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        mut listener: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        let view = self.weak_entity();
        let (subscription, activate) = window
            // lint: expect(module_cycle)
            .focus_lost_listeners
            .insert_pending(Box::new(move |window, cx| view.update(cx, |view, cx| listener(view, window, cx)).is_ok()));
        self.defer(|_| activate());
        subscription
    }

    /// Register a listener to be called when the given focus handle or one of its descendants loses focus.
    /// Returns a subscription and persists until the subscription is dropped.
    pub fn on_focus_out(
        &mut self,
        // lint: expect(module_cycle)
        handle: &FocusHandle,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        mut listener: impl FnMut(&mut T, FocusOutEvent, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        let view = self.weak_entity();
        // lint: expect(module_cycle)
        let focus_id = handle.id;
        // lint: expect(module_cycle)
        let (subscription, activate) = window.new_focus_listener(Box::new(move |event, window, cx| {
            view.update(cx, |view, cx| {
                // lint: expect(module_cycle)
                if let Some(blurred_id) = event.previous_focus_path.last().copied()
                    // lint: expect(module_cycle)
                    && event.is_focus_out(focus_id)
                {
                    // lint: expect(module_cycle)
                    let event = FocusOutEvent {
                        // lint: expect(module_cycle)
                        blurred: WeakFocusHandle { id: blurred_id, handles: Arc::downgrade(&cx.focus_handles) },
                    };
                    listener(view, event, window, cx);
                }
            })
            .is_ok()
        }));
        self.defer(|_| activate());
        subscription
    }

    /// Schedule a future to be run asynchronously.
    /// The given callback is invoked with a [`WeakEntity<V>`] to avoid leaking the entity for a long-running process.
    /// It's also given an [`AsyncWindowContext`], which can be used to access the state of the entity across await points.
    /// The returned future will be polled on the main thread.
    #[track_caller]
    #[inline(always)]
    // lint: expect(module_cycle)
    pub fn spawn_in<AsyncFn, R>(&self, window: &Window, f: AsyncFn) -> Task<R>
    where
        R: 'static,
        // lint: expect(module_cycle) spawned futures get the async form of this context
        AsyncFn: AsyncFnOnce(WeakEntity<T>, &mut AsyncWindowContext) -> R + 'static,
    {
        let view = self.weak_entity();
        // lint: expect(module_cycle)
        window.spawn(self, async move |cx| f(view, cx).await)
    }

    /// Register a callback to be invoked when the given global state changes.
    pub fn observe_global_in<G: Global>(
        &mut self,
        // lint: expect(module_cycle)
        window: &Window,
        // lint: expect(module_cycle)
        mut f: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
    ) -> Subscription {
        // lint: expect(module_cycle)
        let window_handle = window.handle;
        let view = self.weak_entity();
        let (subscription, activate) = self.global_observers.insert_pending(
            TypeId::of::<G>(),
            Box::new(move |cx| {
                // If the entity has been dropped, remove this observer.
                if view.upgrade().is_none() {
                    return false;
                }
                // If the window is unavailable (e.g. temporarily taken during a
                // nested update, or already closed), skip this notification but
                // keep the observer alive so it can fire on future changes.
                let Ok(entity_alive) =
                    // lint: expect(module_cycle)
                    window_handle.update(cx, |_, window, cx| view.update(cx, |view, cx| f(view, window, cx)).is_ok())
                else {
                    return true;
                };
                entity_alive
            }),
        );
        self.defer(move |_| activate());
        subscription
    }

    /// Move focus to the current view, assuming it implements [`Focusable`].
    // lint: expect(module_cycle)
    pub fn focus_self(&mut self, window: &mut Window)
    where
        // lint: expect(module_cycle)
        T: Focusable,
    {
        let view = self.entity();
        // lint: expect(module_cycle)
        window.defer(self, move |window, cx| view.read(cx).focus_handle(cx).focus(window, cx));
    }
}

impl<T> Context<'_, T> {
    /// Emit an event of the specified type, which can be handled by other entities that have subscribed via `subscribe` methods on their respective contexts.
    pub fn emit<Evt>(&mut self, event: Evt)
    where
        T: EventEmitter<Evt>,
        Evt: 'static,
    {
        let event = self.event_arena.alloc(|| event).map(|it| it as &mut dyn Any);
        self.app.pending_effects.push_back(Effect::Emit {
            emitter: self.entity_state.entity_id,
            event_type: TypeId::of::<Evt>(),
            event,
        });
    }
}

impl<T> AppContext for Context<'_, T> {
    #[inline]
    fn new<U: 'static>(&mut self, build_entity: impl FnOnce(&mut Context<U>) -> U) -> Entity<U> {
        self.app.new(build_entity)
    }

    #[inline]
    fn reserve_entity<U: 'static>(&mut self) -> Reservation<U> {
        self.app.reserve_entity()
    }

    #[inline]
    fn insert_entity<U: 'static>(
        &mut self,
        reservation: Reservation<U>,
        build_entity: impl FnOnce(&mut Context<U>) -> U,
    ) -> Entity<U> {
        self.app.insert_entity(reservation, build_entity)
    }

    #[inline]
    fn update_entity<U: 'static, R>(
        &mut self,
        handle: &Entity<U>,
        update: impl FnOnce(&mut U, &mut Context<U>) -> R,
    ) -> R {
        self.app.update_entity(handle, update)
    }

    #[inline]
    fn as_mut<'a, E>(&'a mut self, handle: &Entity<E>) -> super::GpuiBorrow<'a, E>
    where
        E: 'static,
    {
        self.app.as_mut(handle)
    }

    #[inline]
    fn read_entity<U, R>(&self, handle: &Entity<U>, read: impl FnOnce(&U, &App) -> R) -> R
    where
        U: 'static,
    {
        self.app.read_entity(handle, read)
    }

    #[inline]
    // lint: expect(module_cycle)
    fn update_window<R, F>(&mut self, window: AnyWindowHandle, update: F) -> Result<R>
    where
        // lint: expect(module_cycle)
        F: FnOnce(AnyView, &mut Window, &mut App) -> R,
    {
        self.app.update_window(window, update)
    }

    #[inline]
    // lint: expect(module_cycle)
    fn with_window<R>(&mut self, entity_id: EntityId, f: impl FnOnce(&mut Window, &mut App) -> R) -> Option<R> {
        self.app.with_window(entity_id, f)
    }

    #[inline]
    // lint: expect(module_cycle)
    fn read_window<U, R>(&self, window: &WindowHandle<U>, read: impl FnOnce(Entity<U>, &App) -> R) -> Result<R>
    where
        U: 'static,
    {
        self.app.read_window(window, read)
    }

    #[inline]
    fn background_spawn<R>(&self, future: impl Future<Output = R> + Send + 'static) -> Task<R>
    where
        R: Send + 'static,
    {
        self.app.background_executor.spawn(future)
    }

    #[inline]
    fn read_global<G, R>(&self, callback: impl FnOnce(&G, &App) -> R) -> R
    where
        G: Global,
    {
        self.app.read_global(callback)
    }
}

impl<T> Borrow<App> for Context<'_, T> {
    fn borrow(&self) -> &App {
        self.app
    }
}

impl<T> BorrowMut<App> for Context<'_, T> {
    fn borrow_mut(&mut self) -> &mut App {
        self.app
    }
}

#[inline(never)]
fn invoke_observer<T: 'static, W: 'static>(
    observer: &WeakEntity<T>,
    observed: Entity<W>,
    cx: &mut App,
    on_notify: &mut dyn FnMut(&mut T, Entity<W>, &mut Context<T>),
) -> bool {
    if let Some(observer) = observer.upgrade() {
        observer.update(cx, |observer, cx| on_notify(observer, observed, cx));
        true
    } else {
        false
    }
}

#[inline(never)]
fn invoke_subscriber<T: 'static, Emitter: 'static, Event: 'static>(
    subscriber: &WeakEntity<T>,
    emitter: Entity<Emitter>,
    event: &Event,
    cx: &mut App,
    on_event: &mut dyn FnMut(&mut T, Entity<Emitter>, &Event, &mut Context<T>),
) -> bool {
    if let Some(subscriber) = subscriber.upgrade() {
        subscriber.update(cx, |subscriber, cx| on_event(subscriber, emitter, event, cx));
        true
    } else {
        false
    }
}

#[inline(never)]
fn invoke_observer_in<T: 'static, W: 'static>(
    observer: &WeakEntity<T>,
    observed: &WeakEntity<W>,
    cx: &mut App,
    // lint: expect(module_cycle)
    on_notify: &mut dyn FnMut(&mut T, Entity<W>, &mut Window, &mut Context<T>),
) -> bool {
    let Some((observer, observed)) = observer.upgrade().zip(observed.upgrade()) else {
        return false;
    };
    cx.with_window(observer.entity_id(), |window, cx| {
        observer.update(cx, |observer, cx| {
            on_notify(observer, observed, window, cx);
        });
    });
    true
}

#[inline(never)]
fn invoke_subscriber_in<T: 'static, Emitter: 'static, Event: 'static>(
    subscriber: &WeakEntity<T>,
    emitter: &WeakEntity<Emitter>,
    event: &dyn Any,
    cx: &mut App,
    // lint: expect(module_cycle)
    on_event: &mut dyn FnMut(&mut T, &Entity<Emitter>, &Event, &mut Window, &mut Context<T>),
) -> bool {
    let Some((subscriber, emitter)) = subscriber.upgrade().zip(emitter.upgrade()) else {
        return false;
    };
    let event = event.downcast_ref().expect("invalid event type");
    cx.with_window(subscriber.entity_id(), |window, cx| {
        subscriber.update(cx, |subscriber, cx| {
            on_event(subscriber, &emitter, event, window, cx);
        });
    });
    true
}

#[inline(never)]
fn invoke_listener<T: 'static>(
    view: &WeakEntity<T>,
    // lint: expect(module_cycle)
    window: &mut Window,
    cx: &mut App,
    // lint: expect(module_cycle)
    listener: &dyn Fn(&mut T, &mut Window, &mut Context<T>),
) {
    view.update(cx, |view, cx| listener(view, window, cx)).ok();
}
