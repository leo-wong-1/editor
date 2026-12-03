use core::ops;
use std::any::Any;
use std::any::TypeId;
use std::any::type_name;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::fmt;
use std::fmt::Display;
use std::hash::Hash;
use std::hash::Hasher;
use std::marker::PhantomData;
use std::mem;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::sync::Weak;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::SeqCst;
use std::thread::panicking;

use anyhow::Context as _;
use anyhow::Result;
use derive_more::Deref;
use derive_more::DerefMut;
use parking_lot::RwLock;
use parking_lot::RwLockUpgradableReadGuard;
use rustc_hash::FxHashSet;
use slotmap::KeyData;
use slotmap::SecondaryMap;
use slotmap::SlotMap;

// lint: expect(module_cycle) an entity is updated through its context
use super::Context;
use crate::App;
use crate::AppContext;
use crate::VisualContext;
// lint: expect(module_cycle)
use crate::Window;
use crate::util::atomic_incr_if_not_zero;

slotmap::new_key_type! {
    /// A unique identifier for a entity across the application.
    pub struct EntityId;
}

impl From<u64> for EntityId {
    fn from(value: u64) -> Self {
        Self(KeyData::from_ffi(value))
    }
}

impl EntityId {
    /// Converts this entity id to a [NonZeroU64].
    pub fn as_non_zero_u64(self) -> NonZeroU64 {
        NonZeroU64::new(self.0.as_ffi()).expect("entity ids are never zero")
    }

    /// Converts this entity id to a [u64].
    pub fn as_u64(self) -> u64 {
        self.0.as_ffi()
    }
}

impl Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.as_u64())
    }
}

pub(crate) struct EntityMap {
    entities: SecondaryMap<EntityId, Box<dyn Any>>,
    accessed_entities: RefCell<AccessedEntities>,
    ref_counts: Arc<RwLock<EntityRefCounts>>,
}

/// The entities accessed during the current draw. An access is recorded only
/// in the innermost open scope, or in `frame` outside any scope, and a scope's
/// accesses are added to the one around it when it ends. Each scope therefore
/// collects exactly what was accessed inside it, without copying what the
/// draw accessed before it began, and `frame` ends up with every access.
#[derive(Default)]
struct AccessedEntities {
    /// Every entity accessed during the draw: the window subscribes to exactly
    /// this set when the draw ends. It is the innermost set only while no
    /// scope is open, and unlike a scope it is never ended.
    frame: FxHashSet<EntityId>,
    /// The scopes currently recording, innermost last.
    scopes: Vec<FxHashSet<EntityId>>,
}

impl AccessedEntities {
    fn innermost(&mut self) -> &mut FxHashSet<EntityId> {
        self.scopes.last_mut().unwrap_or(&mut self.frame)
    }
}

struct EntityRefCounts {
    counts: SlotMap<EntityId, AtomicUsize>,
    dropped_entity_ids: Vec<EntityId>,
}

pub(super) struct LeaseInner {
    pub(super) entity: Option<Box<dyn Any>>,
}

impl EntityMap {
    pub(crate) fn new() -> Self {
        Self {
            entities: SecondaryMap::new(),
            accessed_entities: RefCell::default(),
            ref_counts: Arc::new(RwLock::new(EntityRefCounts {
                counts: SlotMap::with_key(),
                dropped_entity_ids: Vec::new(),
            })),
        }
    }

    /// Reserve a slot for an entity, which you can subsequently use with `insert`.
    pub(crate) fn reserve<T: 'static>(&self) -> Slot<T> {
        let id = self.ref_counts.write().counts.insert(1.into());
        Slot(Entity::new(id, Arc::downgrade(&self.ref_counts)))
    }

    /// Insert an entity into a slot obtained by calling `reserve`.
    pub(crate) fn insert<T>(&mut self, slot: Slot<T>, entity: T) -> Entity<T>
    where
        T: 'static,
    {
        self.accessed_entities.get_mut().innermost().insert(slot.entity_id);

        let handle = slot.0;
        self.entities.insert(handle.entity_id, Box::new(entity));
        handle
    }

    /// Move an entity to the stack.
    #[track_caller]
    pub(crate) fn lease<T>(&mut self, pointer: &Entity<T>) -> Lease<T> {
        Lease { inner: self.lease_erased(pointer, type_name::<T>()), id: pointer.entity_id, entity_type: PhantomData }
    }

    /// Returns an entity after moving it to the stack.
    pub(crate) fn end_lease<T>(&mut self, lease: Lease<T>) {
        self.end_lease_erased(lease.id, lease.inner);
    }

    #[inline(always)]
    pub(crate) fn read<T: 'static>(&self, entity: &Entity<T>) -> &T {
        self.read_inner(entity.entity_id)
            .and_then(|entity| entity.downcast_ref())
            .unwrap_or_else(|| double_lease_panic("read", type_name::<T>()))
    }

    #[track_caller]
    pub(super) fn lease_erased(&mut self, pointer: &AnyEntity, entity_type: &str) -> LeaseInner {
        let entity =
            Some(self.lease_inner(pointer.entity_id).unwrap_or_else(|| double_lease_panic("update", entity_type)));
        LeaseInner { entity }
    }

    pub(super) fn end_lease_erased(&mut self, entity_id: EntityId, mut lease: LeaseInner) {
        self.end_lease_inner(entity_id, lease.entity.take().expect("entity is leased"));
    }

    /// Records entities accessed by a reused draw. Entities released since it
    /// recorded them are skipped, because the window would otherwise subscribe
    /// to them again after `App` has cleaned up their subscriptions, and
    /// nothing would clean those up.
    pub(crate) fn extend_accessed(&mut self, entities: impl IntoIterator<Item = EntityId>) {
        let ref_counts = self.ref_counts.read();
        self.accessed_entities
            .get_mut()
            .innermost()
            .extend(entities.into_iter().filter(|entity_id| ref_counts.counts.contains_key(*entity_id)));
    }

    /// Clears the accessed entities and ends any scope left open.
    pub(crate) fn clear_accessed(&mut self) {
        let accessed_entities = self.accessed_entities.get_mut();
        accessed_entities.scopes.clear();
        accessed_entities.frame.clear();
    }

    pub(crate) fn push_access_scope(&mut self) {
        self.accessed_entities.get_mut().scopes.push(FxHashSet::default());
    }

    /// Ends the innermost scope, adds its accessed entities to the scope
    /// around it, and returns them.
    pub(crate) fn pop_access_scope(&mut self) -> FxHashSet<EntityId> {
        let accessed_entities = self.accessed_entities.get_mut();
        let Some(scope) = accessed_entities.scopes.pop() else {
            return FxHashSet::default();
        };
        accessed_entities.innermost().extend(scope.iter().copied());
        scope
    }

    /// Takes every entity accessed during the draw, to be handed back with
    /// [`Self::restore_accessed`].
    pub(crate) fn take_accessed(&mut self) -> FxHashSet<EntityId> {
        let accessed_entities = self.accessed_entities.get_mut();
        mem::take(&mut accessed_entities.frame)
    }

    pub(crate) fn restore_accessed(&mut self, entities: FxHashSet<EntityId>) {
        self.accessed_entities.get_mut().frame = entities;
    }

    pub(crate) fn take_dropped(&mut self) -> Vec<(EntityId, Box<dyn Any>)> {
        let ref_counts = &mut *self.ref_counts.write();
        let dropped_entity_ids = ref_counts.dropped_entity_ids.drain(..);
        let accessed_entities = self.accessed_entities.get_mut();

        dropped_entity_ids
            .filter_map(|entity_id| {
                ref_counts.counts.remove(entity_id).expect("dropped entity has a ref count");
                accessed_entities.frame.remove(&entity_id);
                for scope in &mut accessed_entities.scopes {
                    scope.remove(&entity_id);
                }
                // If the EntityId was allocated with `Context::reserve`,
                // the entity may not have been inserted.
                Some((entity_id, self.entities.remove(entity_id)?))
            })
            .collect()
    }

    #[inline(never)]
    fn read_inner(&self, entity_id: EntityId) -> Option<&dyn Any> {
        self.accessed_entities.borrow_mut().innermost().insert(entity_id);
        self.entities.get(entity_id).map(Box::as_ref)
    }

    #[inline(never)]
    fn lease_inner(&mut self, entity_id: EntityId) -> Option<Box<dyn Any>> {
        self.accessed_entities.get_mut().innermost().insert(entity_id);
        self.entities.remove(entity_id)
    }

    #[inline(never)]
    fn end_lease_inner(&mut self, entity_id: EntityId, entity: Box<dyn Any>) {
        self.entities.insert(entity_id, entity);
    }
}

#[track_caller]
fn double_lease_panic(operation: &str, entity_type: &str) -> ! {
    panic!("cannot {operation} {entity_type} while it is already being updated")
}

pub(crate) struct Lease<T> {
    pub(crate) id: EntityId,
    inner: LeaseInner,
    entity_type: PhantomData<T>,
}

impl<T: 'static> ops::Deref for Lease<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.inner.entity.as_ref().expect("entity is leased").downcast_ref().expect("entity type matches its handle")
    }
}

impl<T: 'static> ops::DerefMut for Lease<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.inner.entity.as_mut().expect("entity is leased").downcast_mut().expect("entity type matches its handle")
    }
}

impl Drop for LeaseInner {
    fn drop(&mut self) {
        assert!(!(self.entity.is_some() && !panicking()), "Leases must be ended with EntityMap::end_lease");
    }
}

#[derive(Deref, DerefMut)]
pub(crate) struct Slot<T>(Entity<T>);

/// A dynamically typed reference to a entity, which can be downcast into a `Entity<T>`.
pub struct AnyEntity {
    pub(crate) entity_id: EntityId,
    pub(crate) entity_type: TypeId,
    entity_map: Weak<RwLock<EntityRefCounts>>,
}

impl AnyEntity {
    const fn new(id: EntityId, entity_type: TypeId, entity_map: Weak<RwLock<EntityRefCounts>>) -> Self {
        Self { entity_id: id, entity_type, entity_map }
    }

    /// Returns the id associated with this entity.
    #[inline]
    pub(crate) const fn entity_id(&self) -> EntityId {
        self.entity_id
    }

    /// Converts this entity handle into a weak variant, which does not prevent it from being released.
    pub(crate) fn downgrade(&self) -> AnyWeakEntity {
        AnyWeakEntity {
            entity_id: self.entity_id,
            entity_type: self.entity_type,
            entity_ref_counts: Weak::clone(&self.entity_map),
        }
    }

    /// Converts this entity handle into a strongly-typed entity handle of the given type.
    /// If this entity handle is not of the specified type, returns itself as an error variant.
    pub fn downcast<T: 'static>(self) -> Result<Entity<T>, AnyEntity> {
        if TypeId::of::<T>() == self.entity_type {
            Ok(Entity { any_entity: self, entity_type: PhantomData })
        } else {
            Err(self)
        }
    }
}

impl Clone for AnyEntity {
    fn clone(&self) -> Self {
        if let Some(entity_map) = self.entity_map.upgrade() {
            let entity_map = entity_map.read();
            let count = entity_map.counts.get(self.entity_id).expect("detected over-release of a entity");
            let prev_count = count.fetch_add(1, SeqCst);
            assert_ne!(prev_count, 0, "Detected over-release of a entity.");
        }

        Self { entity_id: self.entity_id, entity_type: self.entity_type, entity_map: Weak::clone(&self.entity_map) }
    }
}

impl Drop for AnyEntity {
    fn drop(&mut self) {
        if let Some(entity_map) = self.entity_map.upgrade() {
            let entity_map = entity_map.upgradable_read();
            let count = entity_map.counts.get(self.entity_id).expect("detected over-release of a handle.");
            let prev_count = count.fetch_sub(1, SeqCst);
            assert_ne!(prev_count, 0, "Detected over-release of a entity.");
            if prev_count == 1 {
                // We were the last reference to this entity, so we can remove it.
                let mut entity_map = RwLockUpgradableReadGuard::upgrade(entity_map);
                entity_map.dropped_entity_ids.push(self.entity_id);
            }
        }
    }
}

impl<T> From<Entity<T>> for AnyEntity {
    #[inline]
    fn from(entity: Entity<T>) -> Self {
        entity.any_entity
    }
}

impl Hash for AnyEntity {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.entity_id.hash(state);
    }
}

impl PartialEq for AnyEntity {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.entity_id == other.entity_id
    }
}

impl Eq for AnyEntity {}

impl Ord for AnyEntity {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.entity_id.cmp(&other.entity_id)
    }
}

impl PartialOrd for AnyEntity {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Debug for AnyEntity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnyEntity").field("entity_id", &self.entity_id.as_u64()).finish()
    }
}

/// A strong, well-typed reference to a struct which is managed
/// by GPUI.
#[derive(Deref, DerefMut)]
pub struct Entity<T> {
    #[deref]
    #[deref_mut]
    any_entity: AnyEntity,
    entity_type: PhantomData<fn(T) -> T>,
}

impl<T: 'static> Entity<T> {
    #[inline]
    fn new(id: EntityId, entity_map: Weak<RwLock<EntityRefCounts>>) -> Self
    where
        T: 'static,
    {
        Self { any_entity: AnyEntity::new(id, TypeId::of::<T>(), entity_map), entity_type: PhantomData }
    }

    /// Get the entity ID associated with this entity.
    #[inline]
    pub const fn entity_id(&self) -> EntityId {
        self.any_entity.entity_id
    }

    /// Downgrade this entity pointer to a non-retaining weak pointer.
    #[inline]
    pub fn downgrade(&self) -> WeakEntity<T> {
        WeakEntity { any_entity: self.any_entity.downgrade(), entity_type: self.entity_type }
    }

    /// Convert this into a dynamically typed entity.
    #[inline]
    pub(crate) fn into_any(self) -> AnyEntity {
        self.any_entity
    }

    /// Grab a reference to this entity from the context.
    #[inline]
    pub fn read<'a>(&self, cx: &'a App) -> &'a T {
        cx.entities.read(self)
    }

    /// Read the entity referenced by this handle with the given function.
    #[inline]
    pub fn read_with<R, C: AppContext>(&self, cx: &C, f: impl FnOnce(&T, &App) -> R) -> R {
        cx.read_entity(self, f)
    }

    /// Updates the entity referenced by this handle with the given function.
    #[inline]
    // lint: expect(module_cycle) an entity is updated through its context
    pub fn update<R, C: AppContext>(&self, cx: &mut C, update: impl FnOnce(&mut T, &mut Context<T>) -> R) -> R {
        cx.update_entity(self, update)
    }

    /// Updates the entity referenced by this handle with the given function.
    pub fn write<C: AppContext>(&self, cx: &mut C, value: T) {
        self.update(cx, |entity, cx| {
            *entity = value;
            // lint: expect(module_cycle) an entity is updated through its context
            cx.notify();
        });
    }

    /// Updates the entity referenced by this handle with the given function if
    /// the referenced entity still exists, within a visual context that has a window.
    /// Returns an error if the window has been closed.
    #[inline]
    pub fn update_in<R, C: VisualContext>(
        &self,
        cx: &mut C,
        // lint: expect(module_cycle) an entity is updated through its context
        update: impl FnOnce(&mut T, &mut Window, &mut Context<T>) -> R,
    ) -> C::Result<R> {
        cx.update_window_entity(self, update)
    }
}

impl<T> Clone for Entity<T> {
    #[inline]
    fn clone(&self) -> Self {
        Self { any_entity: self.any_entity.clone(), entity_type: self.entity_type }
    }
}

impl<T> fmt::Debug for Entity<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entity")
            .field("entity_id", &self.any_entity.entity_id)
            .field("entity_type", &type_name::<T>())
            .finish()
    }
}

impl<T> Hash for Entity<T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.any_entity.hash(state);
    }
}

impl<T> PartialEq for Entity<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.any_entity == other.any_entity
    }
}

impl<T> Eq for Entity<T> {}

impl<T> PartialEq<WeakEntity<T>> for Entity<T> {
    #[inline]
    fn eq(&self, other: &WeakEntity<T>) -> bool {
        self.any_entity.entity_id() == other.entity_id()
    }
}

impl<T: 'static> Ord for Entity<T> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.entity_id().cmp(&other.entity_id())
    }
}

impl<T: 'static> PartialOrd for Entity<T> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A type erased, weak reference to a entity.
#[derive(Clone)]
pub struct AnyWeakEntity {
    pub(crate) entity_id: EntityId,
    entity_type: TypeId,
    entity_ref_counts: Weak<RwLock<EntityRefCounts>>,
}

impl AnyWeakEntity {
    /// Get the entity ID associated with this weak reference.
    #[inline]
    pub const fn entity_id(&self) -> EntityId {
        self.entity_id
    }

    /// Check if this weak handle can be upgraded, or if the entity has already been dropped.
    pub fn is_upgradable(&self) -> bool {
        let ref_count = self
            .entity_ref_counts
            .upgrade()
            .and_then(|ref_counts| Some(ref_counts.read().counts.get(self.entity_id)?.load(SeqCst)))
            .unwrap_or(0);
        ref_count > 0
    }

    /// Upgrade this weak entity reference to a strong reference.
    pub(crate) fn upgrade(&self) -> Option<AnyEntity> {
        let ref_counts = &self.entity_ref_counts.upgrade()?;
        let ref_counts = ref_counts.read();
        let ref_count = ref_counts.counts.get(self.entity_id)?;

        if atomic_incr_if_not_zero(ref_count) == 0 {
            // entity_id is in dropped_entity_ids
            return None;
        }
        drop(ref_counts);

        Some(AnyEntity {
            entity_id: self.entity_id,
            entity_type: self.entity_type,
            entity_map: Weak::clone(&self.entity_ref_counts),
        })
    }

    /// Creates a weak entity that can never be upgraded.
    fn new_invalid() -> Self {
        /// To hold the invariant that all ids are unique, and considering that slotmap
        /// increases their IDs from `0`, we can decrease ours from `u64::MAX` so these
        /// two will never conflict (u64 is way too large).
        static UNIQUE_NON_CONFLICTING_ID_GENERATOR: AtomicU64 = AtomicU64::new(u64::MAX);
        let entity_id = UNIQUE_NON_CONFLICTING_ID_GENERATOR.fetch_sub(1, SeqCst);

        Self {
            // Safety:
            //   Docs say this is safe but can be unspecified if slotmap changes the representation
            //   after `1.0.7`, that said, providing a valid entity_id here is not necessary as long
            //   as we guarantee that `entity_id` is never used if `entity_ref_counts` equals
            //   to `Weak::new()` (that is, it's unable to upgrade), that is the invariant that
            //   actually needs to be hold true.
            //
            //   And there is no sane reason to read an entity slot if `entity_ref_counts` can't be
            //   read in the first place, so we're good!
            entity_id: entity_id.into(),
            entity_type: TypeId::of::<()>(),
            entity_ref_counts: Weak::new(),
        }
    }
}

impl fmt::Debug for AnyWeakEntity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(type_name::<Self>())
            .field("entity_id", &self.entity_id)
            .field("entity_type", &self.entity_type)
            .finish()
    }
}

impl<T> From<WeakEntity<T>> for AnyWeakEntity {
    #[inline]
    fn from(entity: WeakEntity<T>) -> Self {
        entity.any_entity
    }
}

impl Hash for AnyWeakEntity {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.entity_id.hash(state);
    }
}

impl PartialEq for AnyWeakEntity {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.entity_id == other.entity_id
    }
}

impl Eq for AnyWeakEntity {}

impl Ord for AnyWeakEntity {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.entity_id.cmp(&other.entity_id)
    }
}

impl PartialOrd for AnyWeakEntity {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A weak reference to a entity of the given type.
#[derive(Deref, DerefMut)]
pub struct WeakEntity<T> {
    #[deref]
    #[deref_mut]
    any_entity: AnyWeakEntity,
    entity_type: PhantomData<fn(T) -> T>,
}

impl<T> fmt::Debug for WeakEntity<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct(type_name::<Self>())
            .field("entity_id", &self.any_entity.entity_id)
            .field("entity_type", &type_name::<T>())
            .finish()
    }
}

impl<T> Clone for WeakEntity<T> {
    fn clone(&self) -> Self {
        Self { any_entity: self.any_entity.clone(), entity_type: self.entity_type }
    }
}

impl<T: 'static> WeakEntity<T> {
    /// Upgrade this weak entity reference into a strong entity reference.
    pub fn upgrade(&self) -> Option<Entity<T>> {
        Some(Entity { any_entity: self.any_entity.upgrade()?, entity_type: self.entity_type })
    }

    /// Updates the entity referenced by this handle with the given function if
    /// the referenced entity still exists. Returns an error if the entity has
    /// been released.
    #[inline(always)]
    // lint: expect(module_cycle) an entity is updated through its context
    pub fn update<C, R>(&self, cx: &mut C, update: impl FnOnce(&mut T, &mut Context<T>) -> R) -> Result<R>
    where
        C: AppContext,
    {
        let entity = self.upgrade().context("entity released")?;
        Ok(cx.update_entity(&entity, update))
    }

    /// Updates the entity referenced by this handle with the given function if
    /// the referenced entity still exists, within a visual context that has a window.
    /// Returns an error if the entity has been released.
    #[inline(always)]
    pub fn update_in<C, R>(
        &self,
        cx: &mut C,
        // lint: expect(module_cycle) an entity is updated through its context
        update: impl FnOnce(&mut T, &mut Window, &mut Context<T>) -> R,
    ) -> Result<R>
    where
        C: AppContext,
    {
        let entity = self.upgrade().context("entity released")?;
        cx.with_window(entity.entity_id(), |window, app| entity.update(app, |entity, cx| update(entity, window, cx)))
            .context("entity has no current window")
    }

    /// Reads the entity referenced by this handle with the given function if
    /// the referenced entity still exists. Returns an error if the entity has
    /// been released.
    #[inline(always)]
    pub fn read_with<C, R>(&self, cx: &C, read: impl FnOnce(&T, &App) -> R) -> Result<R>
    where
        C: AppContext,
    {
        let entity = self.upgrade().context("entity released")?;
        Ok(cx.read_entity(&entity, read))
    }

    /// Create a new weak entity that can never be upgraded.
    #[inline]
    pub fn new_invalid() -> Self {
        Self { any_entity: AnyWeakEntity::new_invalid(), entity_type: PhantomData }
    }
}

impl<T> Hash for WeakEntity<T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.any_entity.hash(state);
    }
}

impl<T> PartialEq for WeakEntity<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.any_entity == other.any_entity
    }
}

impl<T> Eq for WeakEntity<T> {}

impl<T> PartialEq<Entity<T>> for WeakEntity<T> {
    #[inline]
    fn eq(&self, other: &Entity<T>) -> bool {
        self.entity_id() == other.any_entity.entity_id()
    }
}

impl<T: 'static> Ord for WeakEntity<T> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.entity_id().cmp(&other.entity_id())
    }
}

impl<T: 'static> PartialOrd for WeakEntity<T> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use rustc_hash::FxHashSet;

    use super::EntityMap;

    #[test]
    fn accessed_entity_scopes_collect_only_their_own_reads() {
        let mut entity_map = EntityMap::new();
        let slot = entity_map.reserve::<i32>();
        let first = entity_map.insert(slot, 1);
        let slot = entity_map.reserve::<i32>();
        let second = entity_map.insert(slot, 2);
        entity_map.clear_accessed();

        entity_map.read(&first);
        entity_map.push_access_scope();
        entity_map.read(&first);
        entity_map.push_access_scope();
        entity_map.read(&second);
        let inner = entity_map.pop_access_scope();
        let outer = entity_map.pop_access_scope();

        assert_eq!(inner, FxHashSet::from_iter([second.entity_id()]));
        let both = FxHashSet::from_iter([first.entity_id(), second.entity_id()]);
        assert_eq!(outer, both);
        assert_eq!(entity_map.take_accessed(), both);

        drop(second);
        entity_map.take_dropped();
        entity_map.extend_accessed(both);
        assert_eq!(
            entity_map.take_accessed(),
            FxHashSet::from_iter([first.entity_id()]),
            "a released entity shouldn't be recorded again"
        );
    }

    #[test]
    fn restore_accessed_replaces_the_frame_set() {
        let mut entity_map = EntityMap::new();
        let slot = entity_map.reserve::<i32>();
        let entity = entity_map.insert(slot, 1);
        let taken = entity_map.take_accessed();
        assert_eq!(taken, FxHashSet::from_iter([entity.entity_id()]));
        assert!(entity_map.take_accessed().is_empty());

        entity_map.restore_accessed(taken);
        entity_map.push_access_scope();
        entity_map.clear_accessed();
        assert!(entity_map.take_accessed().is_empty(), "clearing ends open scopes and empties the frame");
    }
}
