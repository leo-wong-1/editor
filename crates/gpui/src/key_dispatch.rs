//! KeyDispatch is where GPUI deals with binding actions to key events.
//!
//! A view declares a key context (`.key_context("Editor")`) and attaches its action handlers
//! (`.action_table(&cx.entity(), &ACTIONS)`) on its root element. The keybindings
//! themselves are managed independently by calling cx.bind_keys().
//! (Though mostly when developing ed itself, you just need to add a new line to
//!  crates/ed/src/ed/keymap.rs).
//!
//! With `cmd-z` bound to `Undo` in the "Editor" context, GPUI will ensure that if
//! you have an Editor that contains the focus, hitting cmd-z will Undo.
//!
//! In real apps, it is a little more complicated than this, because typically you have
//! several nested views that each register keyboard handlers. In this case action matching
//! bubbles up from the bottom. For example in ed, the Workspace is the top-level view, which contains Pane's, which contain Editors. If there are conflicting keybindings defined
//! then the Editor's bindings take precedence over the Pane's bindings, which take precedence over the Workspace.
//!
//! In GPUI, keybindings are not limited to just single keystrokes, you can define
//! sequences by separating the keys with a space, e.g.
//! `"cmd-k left": "pane::SplitLeft"`.

use std::any::Any;
use std::cell::RefCell;
use std::iter;
use std::mem;
use std::ops::Range;
use std::rc::Rc;

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::Action;
use crate::ActionRegistry;
use crate::App;
use crate::DispatchActionTable;
// lint: expect(module_cycle)
use crate::DispatchPhase;
use crate::EntityId;
// lint: expect(module_cycle)
use crate::FocusId;
use crate::KeyBinding;
use crate::KeyContext;
use crate::Keymap;
use crate::Keystroke;
use crate::ModifiersChangedEvent;
// lint: expect(module_cycle)
use crate::Window;

/// ID of a node within `DispatchTree`. Note that these are **not** stable between frames, and so a
/// `DispatchNodeId` should only be used with the `DispatchTree` that provided it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct DispatchNodeId(usize);

pub(crate) struct DispatchTree {
    node_stack: Vec<DispatchNodeId>,
    pub(crate) context_stack: Vec<KeyContext>,
    view_stack: Vec<EntityId>,
    nodes: Vec<DispatchNode>,
    // lint: expect(module_cycle)
    focusable_node_ids: FxHashMap<FocusId, DispatchNodeId>,
    view_node_ids: FxHashMap<EntityId, DispatchNodeId>,
    keymap: Rc<RefCell<Keymap>>,
    action_registry: Rc<ActionRegistry>,
}

#[derive(Default)]
pub(crate) struct DispatchNode {
    // lint: expect(module_cycle)
    pub(crate) key_listeners: Vec<KeyListener>,
    pub(crate) action_tables: Vec<DispatchActionTable>,
    // lint: expect(module_cycle)
    pub(crate) modifiers_changed_listeners: Vec<ModifiersChangedListener>,
    pub(crate) context: Option<KeyContext>,
    // lint: expect(module_cycle)
    focus_id: Option<FocusId>,
    view_id: Option<EntityId>,
    parent: Option<DispatchNodeId>,
}

pub(crate) struct ReusedSubtree {
    old_range: Range<usize>,
    new_range: Range<usize>,
    contains_focus: bool,
}

impl ReusedSubtree {
    pub(crate) const fn refresh_node_id(&self, node_id: DispatchNodeId) -> DispatchNodeId {
        DispatchNodeId((node_id.0 - self.old_range.start) + self.new_range.start)
    }

    pub(crate) const fn contains_focus(&self) -> bool {
        self.contains_focus
    }
}

#[derive(Default, Debug)]
pub(crate) struct Replay {
    pub(crate) keystroke: Keystroke,
    pub(crate) bindings: SmallVec<[KeyBinding; 1]>,
}

#[derive(Default, Debug)]
pub(crate) struct DispatchResult {
    pub(crate) pending: SmallVec<[Keystroke; 1]>,
    pub(crate) pending_has_binding: bool,
    pub(crate) bindings: SmallVec<[KeyBinding; 1]>,
    pub(crate) to_replay: SmallVec<[Replay; 1]>,
}

// lint: expect(module_cycle)
type KeyListener = Rc<dyn Fn(&dyn Any, DispatchPhase, &mut Window, &mut App)>;
// lint: expect(module_cycle)
type ModifiersChangedListener = Rc<dyn Fn(&ModifiersChangedEvent, &mut Window, &mut App)>;

impl DispatchTree {
    pub(crate) fn new(keymap: Rc<RefCell<Keymap>>, action_registry: Rc<ActionRegistry>) -> Self {
        Self {
            node_stack: Vec::new(),
            context_stack: Vec::new(),
            view_stack: Vec::new(),
            nodes: Vec::new(),
            focusable_node_ids: FxHashMap::default(),
            view_node_ids: FxHashMap::default(),
            keymap,
            action_registry,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.node_stack.clear();
        self.context_stack.clear();
        self.view_stack.clear();
        self.nodes.clear();
        self.focusable_node_ids.clear();
        self.view_node_ids.clear();
    }

    pub(crate) const fn len(&self) -> usize {
        self.nodes.len()
    }

    pub(crate) fn push_node(&mut self) -> DispatchNodeId {
        let parent = self.node_stack.last().copied();
        let node_id = DispatchNodeId(self.nodes.len());

        self.nodes.push(DispatchNode { parent, ..Default::default() });
        self.node_stack.push(node_id);
        node_id
    }

    pub(crate) fn set_active_node(&mut self, node_id: DispatchNodeId) {
        let next_node_parent = self.nodes[node_id.0].parent;
        while self.node_stack.last().copied() != next_node_parent && !self.node_stack.is_empty() {
            self.pop_node();
        }

        if self.node_stack.last().copied() == next_node_parent {
            self.node_stack.push(node_id);
            let active_node = &self.nodes[node_id.0];
            if let Some(view_id) = active_node.view_id {
                self.view_stack.push(view_id);
            }
            if let Some(context) = active_node.context.clone() {
                self.context_stack.push(context);
            }
        } else {
            let mut current_node_id = Some(node_id);
            while let Some(node_id) = current_node_id {
                let node = &self.nodes[node_id.0];
                if let Some(context) = node.context.clone() {
                    self.context_stack.push(context);
                }
                if let Some(view_id) = node.view_id {
                    self.view_stack.push(view_id);
                }
                self.node_stack.push(node_id);
                current_node_id = node.parent;
            }

            self.context_stack.reverse();
            self.view_stack.reverse();
            self.node_stack.reverse();
        }
    }

    pub(crate) fn set_key_context(&mut self, context: KeyContext) {
        self.active_node().context = Some(context.clone());
        self.context_stack.push(context);
    }

    // lint: expect(module_cycle)
    pub(crate) fn set_focus_id(&mut self, focus_id: FocusId) {
        let node_id = *self.node_stack.last().expect("node stack is non-empty");
        self.nodes[node_id.0].focus_id = Some(focus_id);
        self.focusable_node_ids.insert(focus_id, node_id);
    }

    pub(crate) fn set_view_id(&mut self, view_id: EntityId) {
        if self.view_stack.last().copied() != Some(view_id) {
            let node_id = *self.node_stack.last().expect("node stack is non-empty");
            self.nodes[node_id.0].view_id = Some(view_id);
            self.view_node_ids.insert(view_id, node_id);
            self.view_stack.push(view_id);
        }
    }

    pub(crate) fn pop_node(&mut self) {
        let node = &self.nodes[self.active_node_id().expect("node stack is non-empty").0];
        if node.context.is_some() {
            self.context_stack.pop();
        }
        if node.view_id.is_some() {
            self.view_stack.pop();
        }
        self.node_stack.pop();
    }

    fn move_node(&mut self, source: &mut DispatchNode) {
        self.push_node();
        if let Some(context) = source.context.clone() {
            self.set_key_context(context);
        }
        if let Some(focus_id) = source.focus_id {
            self.set_focus_id(focus_id);
        }
        if let Some(view_id) = source.view_id {
            self.set_view_id(view_id);
        }

        let target = self.active_node();
        target.key_listeners = mem::take(&mut source.key_listeners);
        target.action_tables = mem::take(&mut source.action_tables);
        target.modifiers_changed_listeners = mem::take(&mut source.modifiers_changed_listeners);
    }

    pub(crate) fn reuse_subtree(
        &mut self,
        old_range: Range<usize>,
        source: &mut Self,
        // lint: expect(module_cycle)
        focus: Option<FocusId>,
    ) -> ReusedSubtree {
        let new_range = self.nodes.len()..self.nodes.len() + old_range.len();

        let mut contains_focus = false;
        let mut source_stack = vec![];
        for (source_node_id, source_node) in
            source.nodes.iter_mut().enumerate().skip(old_range.start).take(old_range.len())
        {
            let source_node_id = DispatchNodeId(source_node_id);
            while let Some(source_ancestor) = source_stack.last() {
                if source_node.parent == Some(*source_ancestor) {
                    break;
                }
                source_stack.pop();
                self.pop_node();
            }

            source_stack.push(source_node_id);
            if source_node.focus_id.is_some() && source_node.focus_id == focus {
                contains_focus = true;
            }
            self.move_node(source_node);
        }

        while !source_stack.is_empty() {
            source_stack.pop();
            self.pop_node();
        }

        ReusedSubtree { old_range, new_range, contains_focus }
    }

    pub(crate) fn truncate(&mut self, index: usize) {
        for node in &self.nodes[index..] {
            if let Some(focus_id) = node.focus_id {
                self.focusable_node_ids.remove(&focus_id);
            }

            if let Some(view_id) = node.view_id {
                self.view_node_ids.remove(&view_id);
            }
        }
        self.nodes.truncate(index);
    }

    // lint: expect(module_cycle)
    pub(crate) fn on_key_event(&mut self, listener: KeyListener) {
        self.active_node().key_listeners.push(listener);
    }

    // lint: expect(module_cycle)
    pub(crate) fn on_modifiers_changed(&mut self, listener: ModifiersChangedListener) {
        self.active_node().modifiers_changed_listeners.push(listener);
    }

    pub(crate) fn on_action_table(&mut self, table: DispatchActionTable) {
        self.active_node().action_tables.push(table);
    }

    // lint: expect(module_cycle)
    pub(crate) fn focus_contains(&self, parent: FocusId, child: FocusId) -> bool {
        if parent == child {
            return true;
        }

        if let Some(parent_node_id) = self.focusable_node_ids.get(&parent) {
            let mut current_node_id = self.focusable_node_ids.get(&child).copied();
            while let Some(node_id) = current_node_id {
                if node_id == *parent_node_id {
                    return true;
                }
                current_node_id = self.nodes[node_id.0].parent;
            }
        }
        false
    }

    /// The actions with a handler that applies on the path to `target`.
    pub(crate) fn available_actions(&self, target: DispatchNodeId) -> Vec<Box<dyn Action>> {
        let mut actions = Vec::<Box<dyn Action>>::new();
        for node_id in self.dispatch_path(target) {
            let node = &self.nodes[node_id.0];
            for table in &node.action_tables {
                for (ix, action_type) in table.action_types().iter().enumerate() {
                    if let Err(insert_ix) = actions.binary_search_by_key(action_type, |a| a.as_any().type_id())
                        && table.applies(ix)
                        // An action that cannot be built without input is not available.
                        && let Some(action) = self.action_registry.build_action_type(action_type)
                    {
                        actions.insert(insert_ix, action);
                    }
                }
            }
        }
        actions
    }

    /// Whether a handler on the path to `target` applies to `action`.
    pub(crate) fn is_action_available(&self, action: &dyn Action, target: DispatchNodeId) -> bool {
        let action_type = action.as_any().type_id();
        self.dispatch_path(target).into_iter().any(|node_id| {
            let node = &self.nodes[node_id.0];
            node.action_tables.iter().any(|table| table.handlers_for(action_type).any(|ix| table.applies(ix)))
        })
    }

    /// Returns the highest precedence binding for the given action and context stack. This is the
    /// same as the last result of `bindings_for_action`, but more efficient than getting all bindings.
    pub(crate) fn highest_precedence_binding_for_action(
        &self,
        action: &dyn Action,
        context_stack: &[KeyContext],
    ) -> Option<KeyBinding> {
        let keymap = self.keymap.borrow();
        keymap
            .bindings_for_action(action)
            .rev()
            .find(|binding| Self::binding_matches_predicate_and_not_shadowed(&keymap, binding, context_stack))
            .cloned()
    }

    fn binding_matches_predicate_and_not_shadowed(
        keymap: &Keymap,
        binding: &KeyBinding,
        context_stack: &[KeyContext],
    ) -> bool {
        let (bindings, _) = keymap.bindings_for_input(&binding.keystrokes, context_stack);
        if let Some(found) = bindings.iter().next() { found.action.partial_eq(binding.action.as_ref()) } else { false }
    }

    fn bindings_for_input(
        &self,
        input: &[Keystroke],
        dispatch_path: &SmallVec<[DispatchNodeId; 32]>,
    ) -> (SmallVec<[KeyBinding; 1]>, bool) {
        let context_stack: Vec<KeyContext> =
            dispatch_path.iter().filter_map(|node_id| self.node(*node_id).context.clone()).collect();

        self.keymap.borrow().bindings_for_input(input, &context_stack)
    }

    /// dispatch_key processes the keystroke
    /// input should be set to the value of `pending` from the previous call to dispatch_key.
    /// This returns three instructions to the input handler:
    /// - bindings: any bindings to execute before processing this keystroke
    /// - pending: the new set of pending keystrokes to store
    /// - to_replay: any keystroke that had been pushed to pending, but are no-longer matched,
    ///   these should be replayed first.
    pub(crate) fn dispatch_key(
        &mut self,
        mut input: SmallVec<[Keystroke; 1]>,
        keystroke: Keystroke,
        dispatch_path: &SmallVec<[DispatchNodeId; 32]>,
    ) -> DispatchResult {
        input.push(keystroke.clone());
        let (bindings, pending) = self.bindings_for_input(&input, dispatch_path);

        if pending {
            return DispatchResult { pending: input, pending_has_binding: !bindings.is_empty(), ..Default::default() };
        } else if !bindings.is_empty() {
            return DispatchResult { bindings, ..Default::default() };
        } else if input.len() == 1 {
            return DispatchResult::default();
        }
        input.pop();

        let (suffix, mut to_replay) = self.replay_prefix(input, dispatch_path);

        let mut result = self.dispatch_key(suffix, keystroke, dispatch_path);
        to_replay.extend(result.to_replay);
        result.to_replay = to_replay;
        result
    }

    /// If the user types a matching prefix of a binding and then waits for a timeout
    /// flush_dispatch() converts any previously pending input to replay events.
    pub(crate) fn flush_dispatch(
        &mut self,
        input: SmallVec<[Keystroke; 1]>,
        dispatch_path: &SmallVec<[DispatchNodeId; 32]>,
    ) -> SmallVec<[Replay; 1]> {
        let (suffix, mut to_replay) = self.replay_prefix(input, dispatch_path);

        if !suffix.is_empty() {
            to_replay.extend(self.flush_dispatch(suffix, dispatch_path));
        }

        to_replay
    }

    /// Converts the longest prefix of input to a replay event and returns the rest.
    fn replay_prefix(
        &self,
        mut input: SmallVec<[Keystroke; 1]>,
        dispatch_path: &SmallVec<[DispatchNodeId; 32]>,
    ) -> (SmallVec<[Keystroke; 1]>, SmallVec<[Replay; 1]>) {
        let mut to_replay: SmallVec<[Replay; 1]> = SmallVec::default();
        for last in (0..input.len()).rev() {
            let (bindings, _) = self.bindings_for_input(&input[0..=last], dispatch_path);
            if !bindings.is_empty() {
                to_replay.push(Replay {
                    keystroke: input.drain(0..=last).next_back().expect("drained range is non-empty"),
                    bindings,
                });
                break;
            }
        }
        if to_replay.is_empty() {
            to_replay.push(Replay { keystroke: input.remove(0), ..Default::default() });
        }
        (input, to_replay)
    }

    pub(crate) fn dispatch_path(&self, target: DispatchNodeId) -> SmallVec<[DispatchNodeId; 32]> {
        let mut dispatch_path: SmallVec<[DispatchNodeId; 32]> = SmallVec::new();
        let mut current_node_id = Some(target);
        while let Some(node_id) = current_node_id {
            dispatch_path.push(node_id);
            current_node_id = self.nodes.get(node_id.0).and_then(|node| node.parent);
        }
        dispatch_path.reverse(); // Reverse the path so it goes from the root to the focused node.
        dispatch_path
    }

    // lint: expect(module_cycle)
    pub(crate) fn focus_path(&self, focus_id: FocusId) -> SmallVec<[FocusId; 8]> {
        // lint: expect(module_cycle)
        let mut focus_path: SmallVec<[FocusId; 8]> = SmallVec::new();
        let mut current_node_id = self.focusable_node_ids.get(&focus_id).copied();
        while let Some(node_id) = current_node_id {
            let node = self.node(node_id);
            if let Some(focus_id) = node.focus_id {
                focus_path.push(focus_id);
            }
            current_node_id = node.parent;
        }
        focus_path.reverse(); // Reverse the path so it goes from the root to the focused node.
        focus_path
    }

    pub(crate) fn view_path_reversed(&self, view_id: EntityId) -> impl Iterator<Item = EntityId> {
        let current_node_id = self.view_node_ids.get(&view_id).copied();

        iter::successors(current_node_id.map(|node_id| self.node(node_id)), |node_id| Some(self.node(node_id.parent?)))
            .filter_map(|node| node.view_id)
    }

    pub(crate) fn node(&self, node_id: DispatchNodeId) -> &DispatchNode {
        &self.nodes[node_id.0]
    }

    fn active_node(&mut self) -> &mut DispatchNode {
        let active_node_id = self.active_node_id().expect("node stack is non-empty");
        &mut self.nodes[active_node_id.0]
    }

    // lint: expect(module_cycle)
    pub(crate) fn focusable_node_id(&self, target: FocusId) -> Option<DispatchNodeId> {
        self.focusable_node_ids.get(&target).copied()
    }

    pub(crate) const fn root_node_id(&self) -> DispatchNodeId {
        DispatchNodeId(0)
    }

    pub(crate) fn active_node_id(&self) -> Option<DispatchNodeId> {
        self.node_stack.last().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ActionTable;
    use crate::Context;
    use crate::app::EntityMap;
    actions!(dispatch_test, [Tabled, Conditional, Unhandled]);

    fn noop<A: Action>(_: &mut (), _: &A, _: &mut Window, _: &mut Context<()>) {}

    fn attach(table: ActionTable<()>) -> DispatchActionTable {
        let mut entities = EntityMap::new();
        let slot = entities.reserve::<()>();
        DispatchActionTable::new(&entities.insert(slot, ()), Box::leak(Box::new(table)))
    }

    /// A table handling `Tabled` always and `Conditional` under a condition that has not been
    /// evaluated (so does not hold).
    fn table() -> DispatchActionTable {
        let mut table = ActionTable::default();
        table.add(noop::<Tabled>);
        table.add_if(|(), _| true, noop::<Conditional>);
        attach(table)
    }

    /// `table()` as attached while its condition holds.
    fn table_with_condition() -> DispatchActionTable {
        let mut table = table();
        table.conditions = 1;
        table
    }

    fn tree() -> DispatchTree {
        DispatchTree::new(Rc::default(), Rc::new(ActionRegistry::default()))
    }

    fn names(actions: Vec<Box<dyn Action>>) -> Vec<&'static str> {
        let mut names: Vec<_> = actions.iter().map(|action| action.name()).collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn action_tables_make_their_actions_available() {
        let mut tree = tree();

        let node = tree.push_node();
        tree.on_action_table(table());
        tree.pop_node();

        assert!(tree.is_action_available(&Tabled, node));
        assert!(!tree.is_action_available(&Unhandled, node));
    }

    #[test]
    fn conditional_handlers_are_available_while_their_condition_held() {
        let mut tree = tree();
        let without = tree.push_node();
        tree.on_action_table(table());
        tree.pop_node();
        let with = tree.push_node();
        tree.on_action_table(table_with_condition());
        tree.pop_node();

        assert!(!tree.is_action_available(&Conditional, without));
        assert!(tree.is_action_available(&Conditional, with));
    }

    #[test]
    fn available_actions_lists_applicable_table_handlers_once() {
        let mut tree = tree();
        tree.push_node();
        tree.on_action_table(table());
        let child = tree.push_node();
        // A handler that applies on any node of the path makes the action available once.
        tree.on_action_table(table_with_condition());
        tree.pop_node();
        tree.pop_node();

        assert_eq!(names(tree.available_actions(child)), ["dispatch_test::Conditional", "dispatch_test::Tabled"]);
    }

    #[test]
    fn moved_nodes_keep_their_action_tables() {
        let mut source = DispatchNode::default();
        source.action_tables.push(table_with_condition());
        let mut tree = tree();

        tree.move_node(&mut source);
        let node = tree.active_node_id().expect("node was pushed");

        assert!(source.action_tables.is_empty());
        assert!(tree.is_action_available(&Tabled, node));
        assert!(tree.is_action_available(&Conditional, node));
    }
}
