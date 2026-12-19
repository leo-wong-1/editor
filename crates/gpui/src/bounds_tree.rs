use std::cmp;
use std::fmt::Debug;
use std::ops::Add;
use std::ops::Sub;
use std::ptr::NonNull;

use crate::Bounds;
use crate::Half;

/// Maximum children per internal node (R-tree style branching factor).
/// Higher values = shorter tree = fewer cache misses, but more work per node.
const MAX_CHILDREN: usize = 12;

/// R-tree variant for assigning z-order to overlapping UI elements: tracks the global max-order leaf for an O(1)
/// fast path, keeps a high branching factor, and prunes search by `max_order`.
#[derive(Debug)]
pub(crate) struct BoundsTree<U>
where
    U: Clone + Debug + Default + PartialEq,
{
    /// All nodes stored contiguously for cache efficiency.
    nodes: Vec<Node<U>>,
    /// Index of the root node, if any.
    root: Option<usize>,
    /// Index of the leaf with the highest ordering (for fast-path lookups).
    max_leaf: Option<usize>,
    /// Reusable stack for tree traversal during insertion.
    insert_path: Vec<usize>,
    /// Reusable stack for search operations.
    search_stack: Vec<NonNull<Node<U>>>,
}

/// A node in the bounds tree.
#[derive(Debug, Clone)]
struct Node<U>
where
    U: Clone + Debug + Default + PartialEq,
{
    /// Bounding box containing this node and all descendants.
    bounds: Bounds<U>,
    /// Maximum ordering value in this subtree.
    max_order: u32,
    /// Node-specific data.
    kind: NodeKind,
}

#[derive(Debug, Clone)]
enum NodeKind {
    /// Leaf node containing actual bounds data.
    Leaf {
        /// The ordering assigned to this bounds.
        order: u32,
    },
    /// Internal node with children.
    Internal {
        /// Indices of child nodes (2 to MAX_CHILDREN).
        children: NodeChildren,
    },
}

/// Fixed-size array for child indices, avoiding heap allocation.
#[derive(Debug, Clone)]
struct NodeChildren {
    // Keeps an invariant where the max order child is always at the end
    indices: [usize; MAX_CHILDREN],
    len: u8,
}

impl NodeChildren {
    const fn new() -> Self {
        Self { indices: [0; MAX_CHILDREN], len: 0 }
    }

    const fn push(&mut self, index: usize) {
        self.indices[self.len as usize] = index;
        self.len += 1;
    }

    const fn len(&self) -> usize {
        self.len as usize
    }

    fn as_slice(&self) -> &[usize] {
        &self.indices[..self.len as usize]
    }
}

impl<U> BoundsTree<U>
where
    U: Clone + Debug + PartialEq + PartialOrd + Add<U, Output = U> + Sub<Output = U> + Half + Default,
{
    /// Clears all nodes from the tree.
    pub(crate) fn clear(&mut self) {
        self.nodes.clear();
        self.root = None;
        self.max_leaf = None;
        self.insert_path.clear();
        self.search_stack.clear();
    }

    /// Returns one more than the maximum ordering of any existing intersecting bounds.
    pub(crate) fn insert(&mut self, new_bounds: &Bounds<U>) -> u32 {
        self.insert_span(new_bounds, 0)
    }

    /// Inserts bounds that take `span` more orderings above the one returned, for a batch
    /// with a draw order of its own inside.
    pub(crate) fn insert_span(&mut self, new_bounds: &Bounds<U>, span: u32) -> u32 {
        // Find maximum ordering among intersecting bounds
        let max_intersecting = self.find_max_ordering(new_bounds);
        let first = max_intersecting + 1;
        let ordering = first + span;

        // Insert the new leaf
        let new_leaf_idx = self.insert_leaf(new_bounds, ordering);

        // Update max_leaf tracking
        self.max_leaf = match self.max_leaf {
            None => Some(new_leaf_idx),
            Some(old_idx) if self.nodes[old_idx].max_order < ordering => Some(new_leaf_idx),
            some => some,
        };

        first
    }

    /// Finds the maximum ordering among all bounds that intersect with the query.
    fn find_max_ordering(&mut self, query: &Bounds<U>) -> u32 {
        let Some(root_idx) = self.root else {
            return 0;
        };

        // Fast path: check if the max-ordering leaf intersects
        if let Some(max_idx) = self.max_leaf {
            let max_node = &self.nodes[max_idx];
            if query.intersects(&max_node.bounds) {
                return max_node.max_order;
            }
        }

        // Slow path: search the tree
        self.search_stack.clear();
        self.search_stack.push(NonNull::from(&self.nodes[root_idx]));

        let mut max_found = 0_u32;

        while let Some(node) = self.search_stack.pop() {
            // SAFETY: `node` is guaranteed to be valid as the `nodes` stack is unmodified in this function
            // and the `search_stack` only contains pointers from this function call.
            let node = unsafe { node.as_ref() };

            // Pruning: skip if this subtree can't improve our result
            if node.max_order <= max_found {
                continue;
            }

            // Spatial pruning: skip if bounds don't intersect
            if !query.intersects(&node.bounds) {
                continue;
            }

            match &node.kind {
                NodeKind::Leaf { order } => {
                    max_found = cmp::max(max_found, *order);
                }
                NodeKind::Internal { children } => {
                    // Children are maintained with highest max_order at the end.
                    // Push in forward order to highest (last) is popped first.
                    self.search_stack.extend(
                        children
                            .as_slice()
                            .iter()
                            .map(|&child_idx| &self.nodes[child_idx])
                            .filter(|node| node.max_order > max_found)
                            .map(NonNull::from),
                    );
                }
            }
        }

        max_found
    }

    /// Inserts a leaf node with the given bounds and ordering.
    /// Returns the index of the new leaf.
    fn insert_leaf(&mut self, bounds: &Bounds<U>, order: u32) -> usize {
        let new_leaf_idx = self.nodes.len();
        self.nodes.push(Node { bounds: bounds.clone(), max_order: order, kind: NodeKind::Leaf { order } });

        let Some(root_idx) = self.root else {
            // Tree is empty, new leaf becomes root
            self.root = Some(new_leaf_idx);
            return new_leaf_idx;
        };

        // If root is a leaf, create internal node with both
        if matches!(self.nodes[root_idx].kind, NodeKind::Leaf { .. }) {
            let root_bounds = self.nodes[root_idx].bounds.clone();
            let root_order = self.nodes[root_idx].max_order;

            let mut children = NodeChildren::new();
            // Max end invariant
            if order > root_order {
                children.push(root_idx);
                children.push(new_leaf_idx);
            } else {
                children.push(new_leaf_idx);
                children.push(root_idx);
            }

            let new_root_idx = self.nodes.len();
            self.nodes.push(Node {
                bounds: root_bounds.union(bounds),
                max_order: cmp::max(root_order, order),
                kind: NodeKind::Internal { children },
            });
            self.root = Some(new_root_idx);
            return new_leaf_idx;
        }

        // Descend to the node that holds leaves. A node's children are all leaves or all
        // internal nodes, so every leaf sits at the same depth.
        self.insert_path.clear();
        let mut current_idx = root_idx;
        loop {
            self.insert_path.push(current_idx);
            let NodeKind::Internal { children } = &self.nodes[current_idx].kind else {
                unreachable!("Should only traverse internal nodes");
            };
            let children = children.as_slice();
            if matches!(self.nodes[children[0]].kind, NodeKind::Leaf { .. }) {
                break;
            }
            current_idx = self.least_enlarged_child(children, bounds);
        }

        // Add the leaf, splitting full nodes on the way up.
        let mut pending_child = Some(new_leaf_idx);
        for path_ix in (0..self.insert_path.len()).rev() {
            let node_idx = self.insert_path[path_ix];
            let mut order_changed = self.nodes[node_idx].max_order < order;
            if let Some(child_idx) = pending_child.take() {
                let NodeKind::Internal { children } = &mut self.nodes[node_idx].kind else {
                    unreachable!("Should only traverse internal nodes");
                };
                if children.len() < MAX_CHILDREN {
                    children.push(child_idx);
                    order_changed = true;
                } else {
                    pending_child = Some(self.split(node_idx, child_idx));
                    continue;
                }
            }
            let node = &mut self.nodes[node_idx];
            node.bounds = node.bounds.union(bounds);
            node.max_order = cmp::max(node.max_order, order);
            if order_changed {
                self.move_max_child_last(node_idx);
            }
        }

        if let Some(sibling_idx) = pending_child {
            let mut children = NodeChildren::new();
            children.push(root_idx);
            children.push(sibling_idx);
            let new_root_idx = self.nodes.len();
            self.nodes.push(Node {
                bounds: self.nodes[root_idx].bounds.union(&self.nodes[sibling_idx].bounds),
                max_order: cmp::max(self.nodes[root_idx].max_order, self.nodes[sibling_idx].max_order),
                kind: NodeKind::Internal { children },
            });
            self.move_max_child_last(new_root_idx);
            self.root = Some(new_root_idx);
        }

        new_leaf_idx
    }

    /// The child whose bounds grow least by taking `bounds` in; ties go to the smaller child.
    fn least_enlarged_child(&self, children: &[usize], bounds: &Bounds<U>) -> usize {
        let cost = |child_idx: usize| {
            let child_bounds = &self.nodes[child_idx].bounds;
            let size = child_bounds.half_perimeter();
            (bounds.union(child_bounds).half_perimeter() - size.clone(), size)
        };
        let mut best_child_idx = children[0];
        let mut best_cost = cost(best_child_idx);
        for &child_idx in &children[1..] {
            let child_cost = cost(child_idx);
            if child_cost < best_cost {
                best_cost = child_cost;
                best_child_idx = child_idx;
            }
        }
        best_child_idx
    }

    /// The node keeps the children nearer the origin along its longer axis; the returned new node takes the rest.
    fn split(&mut self, node_idx: usize, extra_child_idx: usize) -> usize {
        let NodeKind::Internal { children } = &self.nodes[node_idx].kind else {
            unreachable!("Only internal nodes are split");
        };
        let mut entries = [extra_child_idx; MAX_CHILDREN + 1];
        entries[..MAX_CHILDREN].copy_from_slice(&children.indices);

        let node_size = &self.nodes[node_idx].bounds.union(&self.nodes[extra_child_idx].bounds).size;
        let horizontal = node_size.width >= node_size.height;
        // Twice the center, which orders the same.
        let center = |child_idx: usize| {
            let bounds = &self.nodes[child_idx].bounds;
            if horizontal {
                bounds.origin.x.clone() + bounds.origin.x.clone() + bounds.size.width.clone()
            } else {
                bounds.origin.y.clone() + bounds.origin.y.clone() + bounds.size.height.clone()
            }
        };
        entries.sort_unstable_by(|&a, &b| center(a).partial_cmp(&center(b)).unwrap_or(cmp::Ordering::Equal));

        let (kept, moved) = entries.split_at(entries.len() / 2 + 1);
        let sibling_idx = self.nodes.len();
        self.nodes.push(Node {
            bounds: Bounds::default(),
            max_order: 0,
            kind: NodeKind::Internal { children: NodeChildren::new() },
        });
        self.set_children(node_idx, kept);
        self.set_children(sibling_idx, moved);
        sibling_idx
    }

    /// Replaces a node's children, and with them its bounds and max order.
    fn set_children(&mut self, node_idx: usize, child_indices: &[usize]) {
        let mut children = NodeChildren::new();
        let mut bounds = self.nodes[child_indices[0]].bounds.clone();
        let mut max_order = 0;
        for &child_idx in child_indices {
            let child = &self.nodes[child_idx];
            bounds = bounds.union(&child.bounds);
            max_order = cmp::max(max_order, child.max_order);
            children.push(child_idx);
        }
        let node = &mut self.nodes[node_idx];
        node.bounds = bounds;
        node.max_order = max_order;
        node.kind = NodeKind::Internal { children };
        self.move_max_child_last(node_idx);
    }

    /// Restores the invariant that the child with the highest max order is last.
    fn move_max_child_last(&mut self, node_idx: usize) {
        let NodeKind::Internal { children } = &self.nodes[node_idx].kind else {
            return;
        };
        let last = children.len() - 1;
        let mut max_pos = last;
        for (pos, &child_idx) in children.as_slice().iter().enumerate() {
            if self.nodes[child_idx].max_order > self.nodes[children.indices[max_pos]].max_order {
                max_pos = pos;
            }
        }
        if max_pos != last
            && let NodeKind::Internal { children } = &mut self.nodes[node_idx].kind
        {
            children.indices.swap(max_pos, last);
        }
    }
}

impl<U> Default for BoundsTree<U>
where
    U: Clone + Debug + Default + PartialEq,
{
    fn default() -> Self {
        BoundsTree { nodes: Vec::new(), root: None, max_leaf: None, insert_path: Vec::new(), search_stack: Vec::new() }
    }
}

#[cfg(test)]
mod tests {

    use super::Bounds;
    use super::BoundsTree;
    use super::NodeKind;
    use crate::point;
    use crate::size;

    #[test]
    fn insert_leaf_preserves_ordering_when_full_nodes_split() {
        let mut tree = BoundsTree::<f32>::default();
        let mut inserted = Vec::<(Bounds<f32>, u32)>::new();
        for i in 0..96_u32 {
            let bounds = Bounds::new(point((i % 16) as f32 * 3.0, (i % 7) as f32 * 2.0), size(5.0, 5.0));
            let expected = inserted
                .iter()
                .filter(|(previous, _)| previous.intersects(&bounds))
                .map(|(_, order)| *order)
                .max()
                .unwrap_or(0)
                + 1;
            assert_eq!(tree.insert(&bounds), expected, "insertion {i}");
            inserted.push((bounds, expected));
        }
        for (bounds, _) in &inserted {
            let expected = inserted
                .iter()
                .filter(|(previous, _)| previous.intersects(bounds))
                .map(|(_, order)| *order)
                .max()
                .unwrap();
            assert_eq!(tree.find_max_ordering(bounds), expected);
        }
    }

    #[test]
    fn insert_span_takes_the_orders_above_the_one_returned() {
        let mut tree = BoundsTree::<f32>::default();
        let below = Bounds::new(point(0.0, 0.0), size(10.0, 10.0));
        let batch = Bounds::new(point(5.0, 0.0), size(10.0, 10.0));
        let apart = Bounds::new(point(40.0, 0.0), size(10.0, 10.0));
        assert_eq!(tree.insert(&below), 1);
        assert_eq!(tree.insert_span(&batch, 3), 2);
        assert_eq!(tree.insert(&apart), 1);
        assert_eq!(tree.insert(&batch), 6, "above the whole batch");
        assert_eq!(tree.insert_span(&apart, 0), 2, "no span is a plain insert");
    }

    fn brute_force_order(inserted: &[(Bounds<f32>, u32)], bounds: &Bounds<f32>) -> u32 {
        inserted.iter().filter(|(previous, _)| previous.intersects(bounds)).map(|(_, order)| *order).max().unwrap_or(0)
    }

    fn depth(tree: &BoundsTree<f32>, node_idx: usize) -> (usize, usize) {
        match &tree.nodes[node_idx].kind {
            NodeKind::Leaf { .. } => (0, 0),
            NodeKind::Internal { children } => {
                let depths = children.as_slice().iter().map(|&child| depth(tree, child));
                let (min, max) = depths.fold((usize::MAX, 0), |(min, max), (child_min, child_max)| {
                    (min.min(child_min), max.max(child_max))
                });
                (min + 1, max + 1)
            }
        }
    }

    #[test]
    fn insert_leaf_keeps_nested_and_overlapping_bounds_balanced() {
        let nested = (0..2048_u32).map(|i| {
            let inset = i as f32 * 0.25;
            Bounds::new(point(inset, inset), size(2048.0 - inset * 2.0, 2048.0 - inset * 2.0))
        });
        let overlapping = (0..2048_u32).map(|i| Bounds::new(point(i as f32, (i % 5) as f32), size(64.0, 64.0)));
        let disjoint =
            (0..2048_u32).map(|i| Bounds::new(point((i % 64) as f32 * 8.0, (i / 64) as f32 * 8.0), size(4.0, 4.0)));
        let cases: [Vec<Bounds<f32>>; 3] = [nested.collect(), overlapping.collect(), disjoint.collect()];
        for case in cases {
            let mut tree = BoundsTree::<f32>::default();
            let mut inserted = Vec::<(Bounds<f32>, u32)>::new();
            for bounds in case {
                let expected = brute_force_order(&inserted, &bounds) + 1;
                assert_eq!(tree.insert(&bounds), expected);
                inserted.push((bounds, expected));
            }
            let (min_depth, max_depth) = depth(&tree, tree.root.unwrap());
            assert_eq!(min_depth, max_depth);
            assert!(max_depth <= 5, "depth {max_depth}");
            for (bounds, _) in inserted.iter().step_by(37) {
                assert_eq!(tree.find_max_ordering(bounds), brute_force_order(&inserted, bounds));
            }
        }
    }

    #[test]
    fn least_enlarged_child_prefers_the_containing_child() {
        let mut tree = BoundsTree::<f32>::default();
        // A large child that already contains the query, and a small one next to it.
        tree.insert(&Bounds::new(point(0.0, 0.0), size(100.0, 100.0)));
        tree.insert(&Bounds::new(point(200.0, 0.0), size(10.0, 10.0)));
        let query = Bounds::new(point(80.0, 0.0), size(10.0, 10.0));
        assert_eq!(tree.least_enlarged_child(&[0, 1], &query), 0);
    }
}
