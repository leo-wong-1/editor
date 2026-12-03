use std::any::Any;
use std::any::TypeId;
use std::ops::Range;

use crate::Action;
use crate::AnyEntity;
use crate::App;
use crate::Context;
use crate::Entity;
// lint: expect(module_cycle)
use crate::Window;

// lint: expect(module_cycle)
type Handler<V> = Box<dyn Fn(&mut V, &dyn Any, &mut Window, &mut Context<V>) + Send + Sync>;
type Condition<V> = fn(&V, &App) -> bool;

/// Action handlers for views of type `V`. A table is built once, kept in a `static`,
/// and attached to the view's dispatch node each frame (`Window::on_action_table`,
/// `InteractiveElement::action_table`), instead of registering one listener per action per frame.
/// Handlers therefore cannot hold per-view state; they get the view as an argument.
///
/// A handler added with a condition (`add_if`) is skipped while the condition is false, exactly as
/// if it were not registered: the keystroke falls through to other handlers and the action is not
/// reported as available. The table's distinct conditions are evaluated once each time the table
/// is attached, so they read the view as of its last paint. Dispatch and availability queries
/// only test what the frame recorded; they never read the view.
pub struct ActionTable<V> {
    /// Sorted; handlers for the same type keep registration order.
    types: Vec<TypeId>,
    entries: Vec<Entry<V>>,
    /// The distinct conditions of the entries, at most [`MAX_CONDITIONS`].
    conditions: Vec<Condition<V>>,
}

const MAX_CONDITIONS: usize = u64::BITS as usize;

struct Entry<V> {
    /// Index into the table's conditions.
    condition: Option<u8>,
    handler: Handler<V>,
}

impl<V> Default for ActionTable<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> ActionTable<V> {
    /// An empty table. `const`, so a table can be filled in a `static` before it is frozen.
    pub const fn new() -> Self {
        Self { types: Vec::new(), entries: Vec::new(), conditions: Vec::new() }
    }
}

impl<V: 'static> ActionTable<V> {
    /// Handle `A` on every view the table is attached to.
    pub fn add<A: Action>(
        &mut self,
        // lint: expect(module_cycle)
        handler: impl Fn(&mut V, &A, &mut Window, &mut Context<V>) + Send + Sync + 'static,
    ) {
        self.insert(None, handler);
    }

    /// Handle `A` only while `condition` held for the view when the table was last attached.
    /// Entries sharing a condition (the same `fn`) share one evaluation per frame.
    pub fn add_if<A: Action>(
        &mut self,
        condition: Condition<V>,
        // lint: expect(module_cycle)
        handler: impl Fn(&mut V, &A, &mut Window, &mut Context<V>) + Send + Sync + 'static,
    ) {
        let ix = self.conditions.iter().position(|existing| std::ptr::fn_addr_eq(*existing, condition)).unwrap_or_else(
            || {
                assert!(self.conditions.len() < MAX_CONDITIONS, "an action table holds at most 64 distinct conditions");
                self.conditions.push(condition);
                self.conditions.len() - 1
            },
        );
        self.insert(Some(ix as u8), handler);
    }

    fn insert<A: Action>(
        &mut self,
        condition: Option<u8>,
        // lint: expect(module_cycle)
        handler: impl Fn(&mut V, &A, &mut Window, &mut Context<V>) + Send + Sync + 'static,
    ) {
        let action_type = TypeId::of::<A>();
        let ix = self.types.partition_point(|existing| *existing <= action_type);
        self.types.insert(ix, action_type);
        self.entries.insert(
            ix,
            Entry {
                condition,
                handler: Box::new(move |view, action, window, cx| {
                    handler(view, action.downcast_ref().expect("handlers are keyed by their action type"), window, cx);
                }),
            },
        );
    }
}

trait AnyActionTable {
    fn action_types(&self) -> &[TypeId];
    fn condition(&self, ix: usize) -> Option<u8>;
    /// One bit per condition that holds for the view. Reads the view if there are conditions.
    fn conditions(&self, entity: &AnyEntity, cx: &App) -> u64;
    // lint: expect(module_cycle)
    fn dispatch(&self, ix: usize, entity: &AnyEntity, action: &dyn Any, window: &mut Window, cx: &mut App);
}

impl<V: 'static> AnyActionTable for ActionTable<V> {
    fn action_types(&self) -> &[TypeId] {
        &self.types
    }

    fn condition(&self, ix: usize) -> Option<u8> {
        self.entries[ix].condition
    }

    fn conditions(&self, entity: &AnyEntity, cx: &App) -> u64 {
        if self.conditions.is_empty() {
            return 0;
        }
        let view = view::<V>(entity);
        let view = view.read(cx);
        self.conditions
            .iter()
            .enumerate()
            .fold(0, |mask, (ix, condition)| mask | (u64::from(condition(view, cx)) << ix))
    }

    // lint: expect(module_cycle)
    fn dispatch(&self, ix: usize, entity: &AnyEntity, action: &dyn Any, window: &mut Window, cx: &mut App) {
        let handler = &self.entries[ix].handler;
        view::<V>(entity).update(cx, |view, cx| handler(view, action, window, cx));
    }
}

fn view<V: 'static>(entity: &AnyEntity) -> Entity<V> {
    entity.clone().downcast().expect("a table is attached with a view of its own type")
}

/// An [`ActionTable`] attached to a dispatch node, with the view its handlers run on.
#[derive(Clone)]
pub(crate) struct DispatchActionTable {
    entity: AnyEntity,
    table: &'static dyn AnyActionTable,
    /// One bit per condition of the table that held when it was attached.
    pub(crate) conditions: u64,
}

impl DispatchActionTable {
    pub(crate) fn new<V: 'static>(entity: &Entity<V>, table: &'static ActionTable<V>) -> Self {
        Self { entity: entity.clone().into_any(), table, conditions: 0 }
    }

    /// Evaluate the table's conditions on the view, which must not be being updated.
    pub(crate) fn evaluate_conditions(&mut self, cx: &App) {
        self.conditions = self.table.conditions(&self.entity, cx);
    }

    pub(crate) fn action_types(&self) -> &[TypeId] {
        self.table.action_types()
    }

    /// Indices of the handlers for `action_type`, in registration order.
    pub(crate) fn handlers_for(&self, action_type: TypeId) -> Range<usize> {
        let types = self.table.action_types();
        let start = types.partition_point(|existing| *existing < action_type);
        let len = types[start..].iter().take_while(|existing| **existing == action_type).count();
        start..start + len
    }

    /// Whether handler `ix` applied to the view when the table was attached.
    pub(crate) fn applies(&self, ix: usize) -> bool {
        self.table.condition(ix).is_none_or(|condition| self.conditions & (1 << condition) != 0)
    }

    // lint: expect(module_cycle)
    pub(crate) fn dispatch(&self, ix: usize, action: &dyn Any, window: &mut Window, cx: &mut App) {
        self.table.dispatch(ix, &self.entity, action, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::EntityMap;
    actions!(action_table_test, [First, Second, Third]);

    fn noop<A: Action>(_: &mut (), _: &A, _: &mut Window, _: &mut Context<()>) {}

    fn attach(table: ActionTable<()>) -> DispatchActionTable {
        let mut entities = EntityMap::new();
        let slot = entities.reserve::<()>();
        DispatchActionTable::new(&entities.insert(slot, ()), Box::leak(Box::new(table)))
    }

    #[test]
    fn handlers_for_an_unhandled_type_is_empty() {
        let mut table = ActionTable::default();
        table.add(noop::<First>);
        table.add(noop::<Third>);
        let attached = attach(table);

        assert!(attached.handlers_for(TypeId::of::<Second>()).is_empty());
        assert!(attach(ActionTable::default()).handlers_for(TypeId::of::<First>()).is_empty());
    }

    #[test]
    fn attached_table_reports_the_tables_types() {
        let mut table = ActionTable::default();
        table.add(noop::<First>);
        table.add(noop::<Second>);
        let types = table.action_types().to_vec();

        assert_eq!(attach(table).action_types(), types);
    }

    #[test]
    fn add_if_shares_one_condition_per_fn() {
        let yes: Condition<()> = |(), _| true;
        let no: Condition<()> = |(), _| false;
        let mut table = ActionTable::default();
        table.add_if(yes, noop::<First>);
        table.add_if(no, noop::<Second>);
        table.add_if(yes, noop::<Third>);

        assert_eq!(table.conditions.len(), 2);
    }

    #[test]
    fn applies_follows_each_handlers_condition() {
        // Different bodies, so the two cannot be folded into one function.
        let first: Condition<()> = |(), _| true;
        let second: Condition<()> = |(), _| false;
        let mut table = ActionTable::default();
        table.add(noop::<First>);
        table.add_if(first, noop::<First>);
        table.add_if(second, noop::<First>);
        let mut attached = attach(table);
        let applies = |attached: &DispatchActionTable| {
            attached.handlers_for(TypeId::of::<First>()).map(|ix| attached.applies(ix)).collect::<Vec<_>>()
        };

        // Nothing evaluated: only the unconditional handler applies.
        assert_eq!(applies(&attached), [true, false, false]);
        // Stands in for `evaluate_conditions`, which needs an `App`: only `second` holds.
        attached.conditions = 0b10;
        assert_eq!(applies(&attached), [true, false, true]);
    }

    #[test]
    fn new_table_is_empty() {
        static TABLE: ActionTable<()> = ActionTable::new();

        assert!(TABLE.action_types().is_empty());
        assert!(ActionTable::<()>::default().action_types().is_empty());
    }
}
