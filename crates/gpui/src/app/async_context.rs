use std::ops::Deref;
use std::ops::DerefMut;
use std::rc::Rc;
use std::rc::Weak;

use exception::Exception;
use exception::exception;

use super::Context;
use super::WeakEntity;
// lint: expect(module_cycle)
use crate::AnyView;
// lint: expect(module_cycle)
use crate::AnyWindowHandle;
use crate::App;
use crate::AppCell;
use crate::AppContext;
use crate::BackgroundExecutor;
use crate::Entity;
use crate::EntityId;
// lint: expect(module_cycle)
use crate::ForegroundExecutor;
use crate::Global;
use crate::GpuiBorrow;
// lint: expect(module_cycle)
use crate::Render;
use crate::Reservation;
use crate::Task;
use crate::VisualContext;
// lint: expect(module_cycle)
use crate::Window;
// lint: expect(module_cycle)
use crate::WindowHandle;

/// A `'static` handle to [App] that can be held across `await` points; holds a weak reference, so methods panic
/// if the app is dropped (foreground tasks from `cx.spawn()` never see this: the executor checks liveness first).
#[derive(Clone)]
pub struct AsyncApp {
    pub(crate) app: Weak<AppCell>,
    pub(crate) background_executor: BackgroundExecutor,
    pub(crate) foreground_executor: ForegroundExecutor,
}

impl AsyncApp {
    fn app(&self) -> Rc<AppCell> {
        self.app.upgrade().expect("app was released before async operation completed")
    }

    /// Get an executor which can be used to spawn futures in the background.
    pub const fn background_executor(&self) -> &BackgroundExecutor {
        &self.background_executor
    }

    /// Get an executor which can be used to spawn futures in the foreground.
    pub const fn foreground_executor(&self) -> &ForegroundExecutor {
        &self.foreground_executor
    }

    /// Invoke the given function in the context of the app, then flush any effects produced during its invocation.
    #[inline(always)]
    pub fn update<R>(&self, f: impl FnOnce(&mut App) -> R) -> R {
        let app = self.app();
        let mut lock = app.borrow_mut();
        lock.update(f)
    }

    /// Open a window with the given options based on the root view returned by the given function.
    pub fn open_window<V>(
        &self,
        options: crate::WindowOptions,
        // lint: expect(module_cycle)
        build_root_view: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
        // lint: expect(module_cycle)
    ) -> Result<WindowHandle<V>, Exception>
    where
        // lint: expect(module_cycle)
        V: 'static + Render,
    {
        let app = self.app();
        let mut lock = app.borrow_mut();
        if lock.quitting {
            return Err(exception!("app is quitting"));
        }
        lock.open_window(options, build_root_view)
    }

    /// Schedule a future to be polled in the foreground.
    #[track_caller]
    #[inline(always)]
    pub fn spawn<AsyncFn, R>(&self, f: AsyncFn) -> Task<R>
    where
        AsyncFn: AsyncFnOnce(&mut AsyncApp) -> R + 'static,
        R: 'static,
    {
        let mut cx = self.clone();
        self.foreground_executor.spawn(async move { f(&mut cx).await })
    }

    /// Panics if no global of this type has been assigned.
    #[inline(always)]
    fn read_global<G: Global, R>(&self, read: impl FnOnce(&G, &App) -> R) -> R {
        let app = self.app();
        let app = app.borrow_mut();
        read(app.global(), &app)
    }

    /// Run something using this entity and cx, when the returned struct is dropped.
    pub fn on_drop<T: 'static, Callback: FnOnce(&mut T, &mut Context<T>) + 'static>(
        &self,
        entity: &WeakEntity<T>,
        f: Callback,
    ) -> crate::util::Deferred<impl FnOnce() + use<T, Callback>> {
        let entity = entity.clone();
        let mut cx = self.clone();
        crate::defer(move || {
            entity.update(&mut cx, f).ok();
        })
    }
}

impl AppContext for AsyncApp {
    fn new<T: 'static>(&mut self, build_entity: impl FnOnce(&mut Context<T>) -> T) -> Entity<T> {
        let app = self.app();
        let mut app = app.borrow_mut();
        app.new(build_entity)
    }

    fn reserve_entity<T: 'static>(&mut self) -> Reservation<T> {
        let app = self.app();
        let mut app = app.borrow_mut();
        app.reserve_entity()
    }

    fn insert_entity<T: 'static>(
        &mut self,
        reservation: Reservation<T>,
        build_entity: impl FnOnce(&mut Context<T>) -> T,
    ) -> Entity<T> {
        let app = self.app();
        let mut app = app.borrow_mut();
        app.insert_entity(reservation, build_entity)
    }

    #[inline(always)]
    fn update_entity<T: 'static, R>(
        &mut self,
        handle: &Entity<T>,
        update: impl FnOnce(&mut T, &mut Context<T>) -> R,
    ) -> R {
        let app = self.app();
        let mut app = app.borrow_mut();
        app.update_entity(handle, update)
    }

    fn as_mut<'a, T>(&'a mut self, _handle: &Entity<T>) -> GpuiBorrow<'a, T>
    where
        T: 'static,
    {
        panic!("Cannot as_mut with an async context. Try calling update() first")
    }

    #[inline(always)]
    fn read_entity<T, R>(&self, handle: &Entity<T>, callback: impl FnOnce(&T, &App) -> R) -> R
    where
        T: 'static,
    {
        let app = self.app();
        let lock = app.borrow();
        lock.read_entity(handle, callback)
    }

    #[inline(always)]
    // lint: expect(module_cycle)
    fn update_window<T, F>(&mut self, window: AnyWindowHandle, f: F) -> Result<T, Exception>
    where
        // lint: expect(module_cycle)
        F: FnOnce(AnyView, &mut Window, &mut App) -> T,
    {
        let app = self.app.upgrade().ok_or_else(|| exception!("app was released"))?;
        let mut lock = app.try_borrow_mut()?;
        if lock.quitting {
            return Err(exception!("app is quitting"));
        }
        lock.update_window(window, f)
    }

    #[inline(always)]
    // lint: expect(module_cycle)
    fn with_window<R>(&mut self, entity_id: EntityId, f: impl FnOnce(&mut Window, &mut App) -> R) -> Option<R> {
        let app = self.app.upgrade()?;
        let mut lock = app.try_borrow_mut().ok()?;
        if lock.quitting {
            return None;
        }
        lock.with_window(entity_id, f)
    }

    fn read_window<T, R>(
        &self,
        // lint: expect(module_cycle)
        window: &WindowHandle<T>,
        read: impl FnOnce(Entity<T>, &App) -> R,
    ) -> Result<R, Exception>
    where
        T: 'static,
    {
        let app = self.app.upgrade().ok_or_else(|| exception!("app was released"))?;
        let lock = app.borrow();
        if lock.quitting {
            return Err(exception!("app is quitting"));
        }
        lock.read_window(window, read)
    }

    fn background_spawn<R>(&self, future: impl Future<Output = R> + Send + 'static) -> Task<R>
    where
        R: Send + 'static,
    {
        self.background_executor.spawn(future)
    }

    fn read_global<G, R>(&self, callback: impl FnOnce(&G, &App) -> R) -> R
    where
        G: Global,
    {
        let app = self.app();
        let mut lock = app.borrow_mut();
        lock.update(|this| this.read_global(callback))
    }
}

/// A cloneable, owned handle to the application context,
/// composed with the window associated with the current task.
#[derive(Clone)]
pub struct AsyncWindowContext {
    app: AsyncApp,
    // lint: expect(module_cycle)
    window: AnyWindowHandle,
}

impl Deref for AsyncWindowContext {
    type Target = AsyncApp;

    fn deref(&self) -> &Self::Target {
        &self.app
    }
}

impl DerefMut for AsyncWindowContext {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.app
    }
}

impl AsyncWindowContext {
    // lint: expect(module_cycle)
    pub(crate) const fn new_context(app: AsyncApp, window: AnyWindowHandle) -> Self {
        Self { app, window }
    }

    /// Get the handle of the window this context is associated with.
    // lint: expect(module_cycle)
    pub const fn window_handle(&self) -> AnyWindowHandle {
        self.window
    }

    /// A convenience method for [`App::update_window`].
    #[inline(always)]
    // lint: expect(module_cycle)
    pub fn update<R>(&mut self, update: impl FnOnce(&mut Window, &mut App) -> R) -> Result<R, Exception> {
        self.app.update_window(self.window, |_, window, cx| update(window, cx))
    }

    /// Schedule a future to be executed on the main thread. This is used for collecting
    /// the results of background tasks and updating the UI.
    #[track_caller]
    #[inline(always)]
    pub fn spawn<AsyncFn, R>(&self, f: AsyncFn) -> Task<R>
    where
        AsyncFn: AsyncFnOnce(&mut AsyncWindowContext) -> R + 'static,
        R: 'static,
    {
        let mut cx = self.clone();
        self.foreground_executor.spawn(async move { f(&mut cx).await })
    }
}

impl AppContext for AsyncWindowContext {
    fn new<T>(&mut self, build_entity: impl FnOnce(&mut Context<T>) -> T) -> Entity<T>
    where
        T: 'static,
    {
        let mut build_entity = Some(build_entity);
        match self.app.update_window(self.window, |_, _, cx| {
            cx.new(build_entity.take().expect("build_entity is taken exactly once"))
        }) {
            Ok(entity) => entity,
            Err(_) => {
                self.app.new(build_entity.take().expect("update_window returned Err without invoking the closure"))
            }
        }
    }

    fn reserve_entity<T: 'static>(&mut self) -> Reservation<T> {
        self.app.reserve_entity()
    }

    fn insert_entity<T: 'static>(
        &mut self,
        reservation: Reservation<T>,
        build_entity: impl FnOnce(&mut Context<T>) -> T,
    ) -> Entity<T> {
        let mut args = Some((reservation, build_entity));
        if let Ok(entity) = self.app.update_window(self.window, |_, _, cx| {
            let (reservation, build_entity) = args.take().expect("args are taken exactly once");
            cx.insert_entity(reservation, build_entity)
        }) {
            entity
        } else {
            let (reservation, build_entity) =
                args.take().expect("update_window returned Err without invoking the closure");
            self.app.insert_entity(reservation, build_entity)
        }
    }

    #[inline(always)]
    fn update_entity<T: 'static, R>(
        &mut self,
        handle: &Entity<T>,
        update: impl FnOnce(&mut T, &mut Context<T>) -> R,
    ) -> R {
        self.app.update_entity(handle, update)
    }

    fn as_mut<'a, T>(&'a mut self, _: &Entity<T>) -> GpuiBorrow<'a, T>
    where
        T: 'static,
    {
        panic!("Cannot use as_mut() from an async context, call `update`")
    }

    #[inline(always)]
    fn read_entity<T, R>(&self, handle: &Entity<T>, read: impl FnOnce(&T, &App) -> R) -> R
    where
        T: 'static,
    {
        self.app.read_entity(handle, read)
    }

    #[inline(always)]
    // lint: expect(module_cycle)
    fn update_window<T, F>(&mut self, window: AnyWindowHandle, update: F) -> Result<T, Exception>
    where
        // lint: expect(module_cycle)
        F: FnOnce(AnyView, &mut Window, &mut App) -> T,
    {
        self.app.update_window(window, update)
    }

    #[inline(always)]
    // lint: expect(module_cycle)
    fn with_window<R>(&mut self, entity_id: EntityId, f: impl FnOnce(&mut Window, &mut App) -> R) -> Option<R> {
        self.app.with_window(entity_id, f)
    }

    fn read_window<T, R>(
        &self,
        // lint: expect(module_cycle)
        window: &WindowHandle<T>,
        read: impl FnOnce(Entity<T>, &App) -> R,
    ) -> Result<R, Exception>
    where
        T: 'static,
    {
        self.app.read_window(window, read)
    }

    fn background_spawn<R>(&self, future: impl Future<Output = R> + Send + 'static) -> Task<R>
    where
        R: Send + 'static,
    {
        self.app.background_executor.spawn(future)
    }

    fn read_global<G, R>(&self, callback: impl FnOnce(&G, &App) -> R) -> R
    where
        G: Global,
    {
        self.app.read_global(callback)
    }
}

impl VisualContext for AsyncWindowContext {
    type Result<T> = Result<T, Exception>;

    fn new_window_entity<T: 'static>(
        &mut self,
        // lint: expect(module_cycle)
        build_entity: impl FnOnce(&mut Window, &mut Context<T>) -> T,
    ) -> Result<Entity<T>, Exception> {
        self.app.update_window(self.window, |_, window, cx| cx.new(|cx| build_entity(window, cx)))
    }

    fn update_window_entity<T: 'static, R>(
        &mut self,
        view: &Entity<T>,
        // lint: expect(module_cycle)
        update: impl FnOnce(&mut T, &mut Window, &mut Context<T>) -> R,
    ) -> Result<R, Exception> {
        let view = view.clone();
        self.app
            .with_window(view.entity_id(), |window, app| view.update(app, |entity, cx| update(entity, window, cx)))
            .ok_or_else(|| exception!("entity has no current window"))
    }
}
