//! Layered (Sugiyama-style) layout, ranks down the y axis. Port of Pele's `src/layout/layered.ts`;
//! floating-point expressions keep Pele's operation order, since output depends on it.

#![expect(clippy::needless_range_loop, reason = "index loops mirror Pele's typed-array loops for side-by-side review")]

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::mem;

/// What a layout node stands for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A bend of an edge in a rank it passes.
    Dummy,
    /// A port on the end border of a group, which edges leave the group through.
    EndPort,
    /// The label of an edge, in a rank it passes.
    Label,
    /// A node the caller placed.
    #[default]
    Node,
    /// A port on the start border of a group, which edges enter the group through.
    StartPort,
}

/// A node of a layered layout. Mirrors Pele's `LNode`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LNode {
    /// Height along the flow.
    pub(crate) h: f64,
    /// A port's place across the flow outside its group; `NaN` if unknown. A first or last rank
    /// whose ports all have one keeps them in that order.
    pub(crate) hint: f64,
    /// A place across the flow to start the order from; `NaN` if unknown. Used only where every
    /// node of a rank has one.
    pub(crate) key: f64,
    /// What the node stands for.
    pub(crate) kind: Kind,
    /// Keeps the node first (negative) or last (positive) in its rank; 0 leaves it free.
    pub(crate) pin: f64,
    /// Rank after layout.
    pub(crate) rank: usize,
    /// How much of the side that edges meet may be shared out between them; 0 keeps them all
    /// at its middle.
    pub(crate) span: f64,
    /// Width across the flow.
    pub(crate) w: f64,
    /// Center x after layout.
    pub(crate) x: f64,
    /// Center y after layout.
    pub(crate) y: f64,
}

impl Default for LNode {
    fn default() -> Self {
        Self {
            h: 0.0,
            hint: f64::NAN,
            key: f64::NAN,
            kind: Kind::Node,
            pin: 0.0,
            rank: 0,
            span: 0.0,
            w: 0.0,
            x: 0.0,
            y: 0.0,
        }
    }
}

/// An edge of a layered layout. Mirrors Pele's `LEdge`.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LEdge {
    /// Index of the head node.
    pub(crate) head: usize,
    /// Offset of the head end from the middle of its node, across the flow.
    pub(crate) head_dx: f64,
    /// Whether the head end is held at its offset and takes no part in sharing out its side.
    pub(crate) head_fixed: bool,
    /// Label height.
    pub(crate) label_h: f64,
    /// Label width; 0 for no label.
    pub(crate) label_w: f64,
    /// Label center x after layout.
    pub(crate) label_x: f64,
    /// Label center y after layout.
    pub(crate) label_y: f64,
    /// Least number of ranks the edge spans; 0 counts as 1.
    pub(crate) minlen: u32,
    /// Route after layout, as `x, y` pairs from tail to head.
    pub(crate) points: Vec<f64>,
    /// Whether the edge runs against the flow, set by `orient`.
    pub(crate) reversed: bool,
    /// Index of the tail node.
    pub(crate) tail: usize,
    /// Offset of the tail end from the middle of its node, across the flow.
    pub(crate) tail_dx: f64,
    /// Whether the tail end is held at its offset and takes no part in sharing out its side.
    pub(crate) tail_fixed: bool,
}

/// Options of a layered layout. Mirrors Pele's `LayeredOptions`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LayeredOptions {
    /// The caller sets the ends of the edges on one side of a node apart itself, so twin edges
    /// need no bend to keep them from being drawn as one.
    pub(crate) apart: bool,
    /// Room between edges and bends.
    pub(crate) edge_sep: f64,
    /// The room the marker at the head of an edge takes. A rank of labels whose edges all head
    /// one way sits half of this nearer their tails.
    pub(crate) head_room: f64,
    /// Room between nodes in a rank.
    pub(crate) node_sep: f64,
    /// Room under a rank that holds only group border ports.
    pub(crate) port_sep: f64,
    /// Room between ranks.
    pub(crate) rank_sep: f64,
    /// Draw every edge straight from point to point: none is given a level to turn onto.
    pub(crate) straight: bool,
    /// Route edges at right angles, each on a track of its own across the gap between ranks.
    pub(crate) tracks: bool,
}

/// The size of a layered layout.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LayeredResult {
    /// With `order_only`: the crossings of the order found.
    pub(crate) crossings: u64,
    /// With `order_only`: the crossings of the order before groups or sweeps changed it.
    pub(crate) declared: u64,
    /// Height along the flow.
    pub(crate) height: f64,
    /// Width across the flow.
    pub(crate) width: f64,
}

/// Groups whose members are kept side by side within each rank. Mirrors Pele's `groups`
/// option.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Groups {
    /// The group of each of the caller's nodes, if any.
    pub(crate) of: Vec<Option<usize>>,
    /// The group that holds each group, if any.
    pub(crate) parent: Vec<Option<usize>>,
}

impl Groups {
    /// Whether the groups cover `real` nodes, name only groups there are, and hold no group in
    /// itself.
    fn valid(&self, real: usize) -> bool {
        let count = self.parent.len();
        let inside = |g: &Option<usize>| g.is_none_or(|g| g < count);
        if self.of.len() < real || !self.of.iter().all(inside) || !self.parent.iter().all(inside) {
            return false;
        }
        (0..count).all(|g| {
            let mut at = Some(g);
            let mut steps = 0;
            while let Some(p) = at {
                if steps > count {
                    return false;
                }
                steps += 1;
                at = self.parent[p];
            }
            true
        })
    }

    /// The parent of group `g`, if any.
    fn up(&self, g: Option<usize>) -> Option<usize> {
        let g = g?;
        self.parent[g]
    }

    /// How many groups hold `g`, itself included; 0 for none.
    fn depth(&self, mut g: Option<usize>) -> usize {
        let mut d = 0;
        while g.is_some() {
            d += 1;
            g = self.up(g);
        }
        d
    }

    /// The innermost group that holds both `x` and `y`, if any.
    fn common(&self, mut x: Option<usize>, mut y: Option<usize>) -> Option<usize> {
        let mut dx = self.depth(x);
        let mut dy = self.depth(y);
        while dx > dy {
            x = self.up(x);
            dx -= 1;
        }
        while dy > dx {
            y = self.up(y);
            dy -= 1;
        }
        while x != y {
            x = self.up(x);
            y = self.up(y);
        }
        x
    }
}

/// A node of the given size and kind, as Pele's `lnode` creates it.
// lint: expect(misplaced_item) this module's entry point, used by its own tests
pub(crate) fn lnode(w: f64, h: f64, kind: Kind) -> LNode {
    LNode { h, kind, w, ..LNode::default() }
}

/// An edge from `tail` to `head`, as Pele's `ledge` creates it.
// lint: expect(misplaced_item) this module's entry point, used by its own tests
pub(crate) fn ledge(tail: usize, head: usize, minlen: u32, label_w: f64, label_h: f64) -> LEdge {
    LEdge { head, label_h, label_w, minlen, tail, ..LEdge::default() }
}

/// The most crossing-reduction sweeps per attempt.
const MAX_SWEEPS: usize = 24;

/// Past this many bends, the longest edges are drawn as one direct curve instead.
const MAX_DUMMIES: usize = 20000;

/// The room between two edges that meet one side of a node.
const PORT_PITCH: f64 = 16.0;

/// The least room that keeps two arrowheads apart.
const MIN_PITCH: f64 = 8.0;

/// Where edges get no levels, a gap grows to keep its edges at least this steep.
const MIN_SLOPE: f64 = 0.125;

/// A gap grows to at most this many times its usual height.
const MAX_GAP: f64 = 3.0;

/// Room kept clear between a rank and the nearest track.
const TRACK_MARGIN: f64 = 18.0;

/// Room between two tracks when the gap has to grow to hold them.
const TRACK_PITCH: f64 = 10.0;

/// The most room between two tracks when the gap has room to spare.
const TRACK_SPREAD: f64 = 14.0;

/// A curve that runs more than this many times as far across as its gap is high is wide.
const LEVEL_WIDE: f64 = 2.0;

/// Room kept between a gap's levels and its ranks.
const LEVEL_MARGIN: f64 = 28.0;

/// Room between two levels.
const LEVEL_PITCH: f64 = 12.0;

/// The room a plain curve is taken to keep straight at each end of its gap.
const LEVEL_LEAD: f64 = 12.0;

/// Two curves, one of them wide, nearer than this turn at levels of their own.
const LEVEL_CLEAR: f64 = 8.0;

/// Two plain curves nearer than this turn at levels of their own.
const LEVEL_TOUCH: f64 = 4.0;

/// A gap whose curves mostly cross is this many times as tall as its widest curve runs across.
const CROSSED_SLOPE: f64 = 0.5;

/// How far out of line two points may be and still count as in line.
const IN_LINE: f64 = 0.5;

/// The farthest a node moves to bring one more of its edges into line.
const SNAP: f64 = 12.0;

/// The farthest bends with no node in line with them move to bring an edge into line.
const BEND_SNAP: f64 = 24.0;

/// How far apart two edges may be at both ends and still count as twins.
const TWIN: f64 = 1.0;

/// An end that leans keeps this far from the ends of the part of its side that edges spread
/// along.
const LEAN_CLEAR: f64 = 40.0;

/// Past this many edges across one gap, tracks are given out in a plain order.
const MAX_WEIGHED: usize = 400;

/// Points sampled along a curve to tell how near two curves pass.
const SAMPLES: usize = 16;

/// What a segment's end is to the node it meets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum End {
    /// The edge arrives at the node.
    Arrives,
    /// Held where its offset puts it.
    #[default]
    Held,
    /// The edge leaves the node.
    Leaves,
}

/// Whether a kind is a bend or label of an edge.
fn is_dummy(kind: Kind) -> bool {
    kind == Kind::Dummy || kind == Kind::Label
}

/// Orders two numbers as a JavaScript comparator returning `a - b` does: equal values, and
/// `NaN`, tie.
fn cmp(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

/// An index or count as a float.
#[expect(clippy::cast_precision_loss, reason = "indices and counts stay far below 2^52")]
const fn float(i: usize) -> f64 {
    i as f64
}

/// An index as a signed number, for arithmetic that may go below zero.
#[expect(clippy::cast_possible_wrap, reason = "indices stay below isize::MAX, since they index allocations")]
const fn signed(i: usize) -> isize {
    i as isize
}

/// `Math.max(lo, Math.min(hi, x))`, which returns `lo` when `lo > hi` where `f64::clamp`
/// panics.
const fn clamp(x: f64, lo: f64, hi: f64) -> f64 {
    lo.max(hi.min(x))
}

/// V8's `Math.hypot` for two values: a compensated sum of squares scaled by the larger value.
/// It differs from `f64::hypot` in the last bit, and the result feeds comparisons.
pub(crate) fn hypot(x: f64, y: f64) -> f64 {
    let x = x.abs();
    let y = y.abs();
    if x == f64::INFINITY || y == f64::INFINITY {
        return f64::INFINITY;
    }
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    let max = if y > x { y } else { x };
    if max == 0.0 {
        return 0.0;
    }

    let mut sum = 0.0;
    let mut compensation = 0.0;
    for value in [x, y] {
        let n = value / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}

/// Whether every edge endpoint names one of `count` nodes.
fn valid(count: usize, edges: &[LEdge]) -> bool {
    edges.iter().all(|e| e.tail < count && e.head < count)
}

/// Insertion-sorts `list[from..to]` by `key`, then by value.
fn sort_range(list: &mut [usize], from: usize, to: usize, key: &[usize]) {
    for i in from + 1..to {
        let item = list[i];
        let k = key[item];
        let mut j = i;
        while j > from && (key[list[j - 1]] > k || (key[list[j - 1]] == k && list[j - 1] > item)) {
            list[j] = list[j - 1];
            j -= 1;
        }
        list[j] = item;
    }
}

/// An edge whose endpoint names no node makes the whole layout empty, where Pele throws.
// lint: expect(misplaced_item) this module's entry point, used by its own tests
pub(crate) fn layered(nodes: &mut [LNode], edges: &mut [LEdge], opt: &LayeredOptions) -> LayeredResult {
    layered_with(nodes, edges, opt, None, false)
}

/// `groups` keeps each group's members side by side within every rank. `order_only` stops once
/// nodes are ordered: `x` is the place across, `points` are `rank, place` pairs, and no size.
#[expect(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "mirrors Pele's layered.ts for side-by-side review"
)]
pub(crate) fn layered_with(
    nodes: &mut [LNode],
    edges: &mut [LEdge],
    opt: &LayeredOptions,
    groups: Option<&Groups>,
    order_only: bool,
) -> LayeredResult {
    let real = nodes.len();
    if real == 0 || !valid(real, edges) {
        return LayeredResult::default();
    }
    let m = edges.len();
    if real == 1 && m == 0 && nodes[0].kind == Kind::Node {
        let node = &mut nodes[0];
        node.rank = 0;
        node.x = node.w / 2.0;
        node.y = node.h / 2.0;
        return LayeredResult { height: node.h, width: node.w, ..LayeredResult::default() };
    }
    let groups = groups.filter(|groups| groups.valid(real));

    // Every edge gets a middle rank of its own when labels or parallel edges need the room.
    let mut step = 1;
    if m > 0 {
        let mut seen = BTreeSet::new();
        for e in edges.iter() {
            let key = e.tail.min(e.head) as u64 * real as u64 + e.tail.max(e.head) as u64;
            if e.label_w > 0.0 || !seen.insert(key) {
                step = 2;
                break;
            }
        }
    }

    orient(nodes, edges);
    rank(nodes, edges, step);

    let span: Vec<usize> = edges.iter().map(|e| nodes[e.head].rank.abs_diff(nodes[e.tail].rank)).collect();
    let mut dummies: usize = span.iter().filter(|&&s| s > 1).map(|&s| s - 1).sum();
    let mut direct = vec![false; m];
    if dummies > MAX_DUMMIES {
        let mut longest: Vec<usize> = (0..m).filter(|&ei| span[ei] > 1).collect();
        longest.sort_by(|&a, &b| span[b].cmp(&span[a]).then(a.cmp(&b)));
        for ei in longest {
            if dummies <= MAX_DUMMIES {
                break;
            }
            direct[ei] = true;
            dummies -= span[ei] - 1;
        }
    }

    let n = real + dummies;
    let mut w = vec![0.0; n];
    let mut h = vec![0.0; n];
    let mut kind = vec![Kind::Node; n];
    let mut ranks = vec![0_usize; n];
    let mut max_rank = 0;
    for (i, node) in nodes.iter().enumerate() {
        w[i] = node.w;
        h[i] = node.h;
        kind[i] = node.kind;
        ranks[i] = node.rank;
        max_rank = max_rank.max(node.rank);
    }

    // An edge whose head ranks above its tail (only around a self-loop) counts bends it never gets,
    // as in Pele, and those slots stay zero.
    let segments: usize = (0..m).filter(|&ei| !direct[ei]).map(|ei| span[ei]).sum();
    let mut ef = vec![0_usize; segments];
    let mut et = vec![0_usize; segments];
    let mut efd = vec![0.0; segments];
    let mut etd = vec![0.0; segments];
    let mut first_dummy: Vec<Option<usize>> = vec![None; m];
    // Which way the edges with a label in each rank head: 1 down, 2 up, 3 both.
    let mut heads = vec![0_u8; max_rank + 1];
    let mut label_node: Vec<Option<usize>> = vec![None; m];
    let spans = nodes.iter().any(|v| v.span > 0.0 && v.kind == Kind::Node);
    // What each segment's end is to the node it meets, for the ends that may move along a side.
    let ends = if spans { segments } else { 0 };
    let mut efk = vec![End::Held; ends];
    let mut etk = vec![End::Held; ends];
    let mut first_seg = vec![0_usize; m];
    let mut last_seg = vec![0_usize; m];
    let mut key = vec![f64::NAN; n];
    for (i, node) in nodes.iter().enumerate() {
        key[i] = node.key;
    }
    let mut offsets = false;
    {
        let mut next = real;
        let mut ce = 0;
        for (ei, e) in edges.iter().enumerate() {
            if direct[ei] {
                continue;
            }
            let (a, b, a_dx, b_dx) = if e.reversed {
                (e.head, e.tail, e.head_dx, e.tail_dx)
            } else {
                (e.tail, e.head, e.tail_dx, e.head_dx)
            };
            if a_dx != 0.0 || b_dx != 0.0 {
                offsets = true;
            }
            let ra = ranks[a];
            let rb = ranks[b];
            // Halfway along: for a long edge, the nearer-the-start of the two middle ranks, else the
            // rank between two neighbouring ranks. Only an edge that gets bends can hold it.
            let label_rank = (e.label_w > 0.0 && rb > ra + 1).then(|| {
                let mut r = ra + ((rb - ra) >> 1);
                if step == 2 && rb - ra >= 4 {
                    if r & 1 == 1 {
                        r = if e.reversed { r + 1 } else { r - 1 };
                    }
                } else if step == 2 && r & 1 == 0 {
                    r = if e.reversed { r + 1 } else { r - 1 };
                }
                r
            });
            let mut prev = a;
            if rb > ra + 1 {
                first_dummy[ei] = Some(next);
            }
            first_seg[ei] = ce;
            if spans && !(if e.reversed { e.head_fixed } else { e.tail_fixed }) {
                efk[ce] = if e.reversed { End::Arrives } else { End::Leaves };
            }
            for r in ra + 1..rb {
                let d = next;
                next += 1;
                ranks[d] = r;
                key[d] = key[a] + ((key[b] - key[a]) * float(r - ra)) / float(rb - ra);
                if label_rank == Some(r) {
                    w[d] = e.label_w;
                    h[d] = e.label_h;
                    kind[d] = Kind::Label;
                    label_node[ei] = Some(d);
                    heads[r] |= if e.reversed { 2 } else { 1 };
                } else {
                    kind[d] = Kind::Dummy;
                }
                ef[ce] = prev;
                et[ce] = d;
                efd[ce] = if prev == a { a_dx } else { 0.0 };
                ce += 1;
                prev = d;
            }
            ef[ce] = prev;
            et[ce] = b;
            efd[ce] = if prev == a { a_dx } else { 0.0 };
            etd[ce] = b_dx;
            if spans && !(if e.reversed { e.tail_fixed } else { e.head_fixed }) {
                etk[ce] = if e.reversed { End::Leaves } else { End::Arrives };
            }
            last_seg[ei] = ce;
            ce += 1;
        }
    }

    // A bend belongs to the innermost group that holds both ends of its edge.
    let grp = groups.map(|groups| {
        let mut grp = vec![None; n];
        grp[..real].copy_from_slice(&groups.of[..real]);
        for (ei, e) in edges.iter().enumerate() {
            let Some(d0) = first_dummy[ei] else {
                continue;
            };
            let common = groups.common(groups.of[e.tail], groups.of[e.head]);
            for g in &mut grp[d0..d0 + span[ei] - 1] {
                *g = common;
            }
        }
        grp
    });

    let mut succ_start = vec![0_usize; n + 1];
    let mut pred_start = vec![0_usize; n + 1];
    for e in 0..segments {
        succ_start[ef[e] + 1] += 1;
        pred_start[et[e] + 1] += 1;
    }
    for i in 0..n {
        succ_start[i + 1] += succ_start[i];
        pred_start[i + 1] += pred_start[i];
    }
    let mut succ_e = vec![0_usize; segments];
    let mut pred_e = vec![0_usize; segments];
    {
        let mut sf = succ_start[..n].to_vec();
        let mut pf = pred_start[..n].to_vec();
        for e in 0..segments {
            succ_e[sf[ef[e]]] = e;
            sf[ef[e]] += 1;
            pred_e[pf[et[e]]] = e;
            pf[et[e]] += 1;
        }
    }

    let mut layer_start = vec![0_usize; max_rank + 2];
    for &r in &ranks {
        layer_start[r + 1] += 1;
    }
    for r in 0..=max_rank {
        layer_start[r + 1] += layer_start[r];
    }
    let mut order = vec![0_usize; n];

    // Initial order: depth-first from the top so that subtrees start out contiguous.
    {
        let mut by_rank = vec![0_usize; n];
        let mut fill = layer_start[..=max_rank].to_vec();
        for i in 0..n {
            by_rank[fill[ranks[i]]] = i;
            fill[ranks[i]] += 1;
        }
        fill.copy_from_slice(&layer_start[..=max_rank]);
        let mut visited = vec![false; n];
        let mut stack = Vec::new();
        for &first in &by_rank {
            if visited[first] {
                continue;
            }
            stack.push(first);
            while let Some(v) = stack.pop() {
                if visited[v] {
                    continue;
                }
                visited[v] = true;
                order[fill[ranks[v]]] = v;
                fill[ranks[v]] += 1;
                for j in (succ_start[v]..succ_start[v + 1]).rev() {
                    let w = et[succ_e[j]];
                    if !visited[w] {
                        stack.push(w);
                    }
                }
            }
        }
    }

    // Sorts a rank by `key`, keeping the order of ties, if it has two nodes or more and every one
    // has a key.
    let sort_rank = |order: &mut [usize], r: usize, key: &dyn Fn(usize) -> f64| {
        let layer = &mut order[layer_start[r]..layer_start[r + 1]];
        if layer.len() < 2 || layer.iter().any(|&v| key(v).is_nan()) {
            return false;
        }
        layer.sort_by(|&a, &b| cmp(key(a), key(b)));
        true
    };
    for r in 0..=max_rank {
        sort_rank(&mut order, r, &|v| key[v]);
    }

    if nodes.iter().any(|v| v.pin != 0.0) {
        for r in 0..=max_rank {
            let pin = |v: usize| if v < real { nodes[v].pin } else { 0.0 };
            order[layer_start[r]..layer_start[r + 1]].sort_by(|&a, &b| cmp(pin(a), pin(b)));
        }
    }
    // Ports keep the order of where their edges go outside the group, so that they do not cross
    // there.
    let mut fixed = vec![false; max_rank + 1];
    let hint = |v: usize| {
        if v < real && matches!(nodes[v].kind, Kind::StartPort | Kind::EndPort) { nodes[v].hint } else { f64::NAN }
    };
    for r in [0, max_rank] {
        if sort_rank(&mut order, r, &hint) {
            fixed[r] = true;
        }
    }

    let mut g = Graph {
        ef,
        efd,
        et,
        etd,
        fixed,
        grp,
        group_parent: groups.map_or_else(Vec::new, |groups| groups.parent.clone()),
        kind,
        layer_start,
        max_rank,
        n,
        offsets,
        order,
        pos: vec![0; n],
        pred_e,
        pred_start,
        rank: ranks,
        real,
        succ_e,
        succ_start,
        w,
    };
    g.set_positions();

    let mut crossings = 0;
    let mut declared = 0;
    if segments > 0 && max_rank > 0 {
        (crossings, declared) = reduce_crossings(&mut g, nodes);
        g.set_positions();
    }
    if order_only {
        let at = position(&mut g, opt);
        for (i, node) in nodes.iter_mut().enumerate() {
            node.x = at[i];
        }
        for (ei, e) in edges.iter_mut().enumerate() {
            let (a, b) = if e.reversed { (e.head, e.tail) } else { (e.tail, e.head) };
            let mut pts = vec![float(g.rank[a]), at[a]];
            if !direct[ei]
                && let Some(d0) = first_dummy[ei]
            {
                for d in d0..d0 + span[ei] - 1 {
                    pts.extend([float(g.rank[d]), at[d]]);
                }
            }
            pts.extend([float(g.rank[b]), at[b]]);
            e.points = pts;
        }
        return LayeredResult { crossings, declared, ..LayeredResult::default() };
    }

    if spans {
        spread(&mut g, nodes, &efk, &etk);
    }

    let mut xs = position(&mut g, opt);

    let empty = empty_ranks(&g);
    let empty = empty.as_deref();
    if spans {
        let free = free_ends(&g, &efk, &etk);
        align_labels(&g, nodes, &mut xs, &free, opt, empty);
        settle(&mut g, nodes, &xs, &efk, &etk, &free, empty);
        snap(&g, &mut xs, empty, opt);
        for (ei, e) in edges.iter_mut().enumerate() {
            if direct[ei] {
                continue;
            }
            let a_dx = g.efd[first_seg[ei]];
            let b_dx = g.etd[last_seg[ei]];
            e.tail_dx = if e.reversed { b_dx } else { a_dx };
            e.head_dx = if e.reversed { a_dx } else { b_dx };
        }
    }

    align_ports(&g, &mut xs, empty);

    // A bends-only rank exists only for another edge's label or twin, so its bends move onto
    // their edge's straight line, and those that get there leave the route.
    let mut on_line = vec![false; n];
    if let Some(empty) = empty
        && !opt.tracks
    {
        let sep = if opt.apart { 0.0 } else { opt.edge_sep };
        straighten(&g, &mut xs, empty, &first_dummy, &span, sep, &mut on_line);
    }
    if !opt.tracks {
        past_labels(&g, &mut xs, &first_dummy, &span, opt.edge_sep, &mut on_line);
    }

    let is_empty = |r: usize| empty.is_some_and(|empty| empty[r]);
    // With `tracks`, every non-straight piece gets a track; otherwise, where edges spread along
    // their nodes, only pieces needing a level to turn onto get one.
    let mut piece_start = vec![0_usize; m + 1];
    let mut pieces = (opt.tracks || (spans && !opt.straight)).then(Pieces::default);
    let mut track_count = vec![0_usize; max_rank + 1];
    if let Some(pieces) = pieces.as_mut() {
        for ei in 0..m {
            piece_start[ei] = pieces.from.len();
            if direct[ei] {
                continue;
            }
            let bends = first_dummy[ei].map_or(0..0, |d0| d0..d0 + span[ei] - 1);
            // An edge that keeps a bend to stay clear of its twin is drawn through the bend, as
            // it is, and so is one that has a bend left out in a rank of labels.
            let twin = !opt.tracks && bends.clone().any(|d| is_empty(g.rank[d]) != on_line[d]);
            if twin {
                continue;
            }
            let first = first_seg[ei];
            let mut x = xs[g.ef[first]] + g.efd[first];
            let mut rank = g.rank[g.ef[first]];
            for d in bends {
                if is_empty(g.rank[d]) {
                    continue;
                }
                pieces.from.push(x);
                pieces.to.push(xs[d]);
                pieces.rank.push(rank);
                pieces.lower.push(Some(d));
                x = xs[d];
                rank = g.rank[d];
            }
            let last = last_seg[ei];
            pieces.from.push(x);
            pieces.to.push(xs[g.et[last]] + g.etd[last]);
            pieces.rank.push(rank);
            pieces.lower.push(None);
        }
        piece_start[m] = pieces.from.len();
    }

    // Ranks that hold only border ports or their pass-through dummies need little room.
    let port_only = |r: usize, port: Kind| {
        let mut found = false;
        for &v in &g.order[g.layer_start[r]..g.layer_start[r + 1]] {
            if g.kind[v] == port {
                found = true;
            } else if g.kind[v] != Kind::Dummy {
                return false;
            }
        }
        found
    };
    let start_ranks = if port_only(0, Kind::StartPort) { step } else { 0 };
    let end_ranks = if port_only(max_rank, Kind::EndPort) { step } else { 0 };
    // The longest way across that any edge travels in the gap below each rank.
    let mut run = vec![0.0; max_rank + 1];
    for e in 0..segments {
        let across = (xs[g.ef[e]] + g.efd[e] - xs[g.et[e]] - g.etd[e]).abs();
        let r = g.rank[g.ef[e]];
        if across > run[r] {
            run[r] = across;
        }
    }
    let step_f = float(step);
    let usual = |r: usize| {
        let sep = if r < start_ranks || r + end_ranks >= max_rank { opt.port_sep } else { opt.rank_sep };
        sep / step_f
    };
    // The room under each rank. Edges that are not cut into pieces need more where they run
    // far across.
    let mut gap_under = vec![0.0; max_rank + 1];
    for r in 0..max_rank {
        gap_under[r] = if pieces.is_some() {
            usual(r)
        } else {
            usual(r).max(((MAX_GAP * opt.rank_sep) / step_f).min(run[r] * MIN_SLOPE))
        };
    }
    // A rank between two ranks of nodes, which holds labels and bends only.
    let mut between = vec![true; max_rank + 1];
    for &r in &g.rank[..real] {
        between[r] = false;
    }
    for r in 1..max_rank {
        if opt.tracks || !between[r] || (heads[r] != 1 && heads[r] != 2) {
            continue;
        }
        let down = heads[r] == 1;
        let shift = (opt.head_room / 2.0).min(gap_under[if down { r - 1 } else { r }] / 2.0);
        gap_under[r - 1] += if down { -shift } else { shift };
        gap_under[r] += if down { shift } else { -shift };
    }
    // The rank that the pieces leaving each rank arrive at, past any that hold only bends, and
    // the room between the two, which grows to hold the gap's tracks or levels.
    let margin = if opt.tracks { TRACK_MARGIN } else { LEVEL_MARGIN };
    let least_pitch = if opt.tracks { TRACK_PITCH } else { LEVEL_PITCH };
    let most_pitch = if opt.tracks { TRACK_SPREAD } else { LEVEL_PITCH };
    let mut below = vec![0_usize; max_rank + 1];
    if let Some(pieces) = pieces.as_mut() {
        let mut room = vec![0.0; max_rank + 1];
        for r in 0..max_rank {
            if is_empty(r) {
                continue;
            }
            let mut next = r + 1;
            room[r] = gap_under[r];
            while next < max_rank && is_empty(next) {
                room[r] += gap_under[next];
                next += 1;
            }
            below[r] = next;
        }
        for k in 0..pieces.from.len() {
            let wide = (pieces.from[k] - pieces.to[k]).abs() > LEVEL_WIDE * room[pieces.rank[k]];
            pieces.wide.push(wide);
        }
        let mut tall = vec![0.0; max_rank + 1];
        assign_tracks(pieces, &mut track_count, !opt.tracks, &room, &mut tall);
        for r in 0..max_rank {
            if track_count[r] > 0 {
                let need = 2.0 * margin + float(track_count[r] - 1) * least_pitch - room[r];
                gap_under[r] += need.max(0.0);
            } else if tall[r] > 0.0 {
                gap_under[r] += ((MAX_GAP * opt.rank_sep).min(tall[r]) - room[r]).max(0.0);
            }
        }
    }
    let mut band_top = vec![0.0; max_rank + 1];
    let mut band_bottom = vec![0.0; max_rank + 1];
    let mut y = 0.0;
    for r in 0..=max_rank {
        let mut tallest = 0.0;
        for &v in &g.order[g.layer_start[r]..g.layer_start[r + 1]] {
            if h[v] > tallest {
                tallest = h[v];
            }
        }
        band_top[r] = y;
        band_bottom[r] = y + tallest;
        y += tallest + gap_under[r];
    }
    let height = y;
    // The part of its rank that an edge runs straight through at a bend or label. A bare bend
    // beside labels keeps to the middle half.
    let inset = |d: usize| {
        let r = g.rank[d];
        if g.kind[d] == Kind::Dummy && between[r] && !opt.tracks { (band_bottom[r] - band_top[r]) / 4.0 } else { 0.0 }
    };
    // Where a piece runs across its gap on a track of its group: its tracks sit in the middle
    // of the gap, the first at the top.
    let track_y = |pieces: &Pieces, piece: usize, on_track: isize| {
        let r = pieces.rank[piece];
        let top = band_bottom[r];
        let bottom = band_top[below[r]];
        let count = if opt.tracks { track_count[r] } else { pieces.levels[piece] };
        let pitch = if count > 1 { most_pitch.min((bottom - top - 2.0 * margin) / float(count - 1)) } else { 0.0 };
        let on_track = float(usize::try_from(on_track).unwrap_or(0));
        f64::midpoint(top, bottom) + (on_track - float(count.saturating_sub(1)) / 2.0) * pitch
    };

    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    for i in 0..n {
        let half = g.w[i] / 2.0;
        if xs[i] - half < min_x {
            min_x = xs[i] - half;
        }
        if xs[i] + half > max_x {
            max_x = xs[i] + half;
        }
    }
    // Where edges spread along their nodes, a rank whose nodes only send edges on stands on one
    // line, and a rank whose nodes only receive them hangs from one. Other ranks are centered.
    let mut arrives = vec![false; max_rank + 1];
    let mut leaves = vec![false; max_rank + 1];
    for i in 0..real {
        if g.kind[i] != Kind::Node || !spans {
            continue;
        }
        if g.pred_start[i + 1] > g.pred_start[i] {
            arrives[g.rank[i]] = true;
        }
        if g.succ_start[i + 1] > g.succ_start[i] {
            leaves[g.rank[i]] = true;
        }
    }
    for (i, node) in nodes.iter_mut().enumerate() {
        let r = node.rank;
        node.x = xs[i] - min_x;
        node.y = if g.kind[i] == Kind::Node && leaves[r] && !arrives[r] {
            band_bottom[r] - node.h / 2.0
        } else if g.kind[i] == Kind::Node && arrives[r] && !leaves[r] {
            band_top[r] + node.h / 2.0
        } else {
            f64::midpoint(band_top[r], band_bottom[r])
        };
    }

    for (ei, e) in edges.iter_mut().enumerate() {
        let first = &nodes[if e.reversed { e.head } else { e.tail }];
        let last = &nodes[if e.reversed { e.tail } else { e.head }];
        let first_dx = if e.reversed { e.head_dx } else { e.tail_dx };
        let mut pts = vec![first.x + first_dx, first.y + first.h / 2.0];
        match (pieces.as_ref(), first_dummy[ei]) {
            (Some(pieces), _) if piece_start[ei + 1] > piece_start[ei] => {
                for k in piece_start[ei]..piece_start[ei + 1] {
                    let track = pieces.track[k];
                    if track >= 0 && (opt.tracks || pieces.wide[k]) {
                        let across = track_y(pieces, k, track);
                        pts.extend([pieces.from[k] - min_x, across, pieces.to[k] - min_x, across]);
                    } else if track > 0 {
                        // A short piece among levels runs straight until it is past the level
                        // before its own, and turns in one S from there.
                        pts.extend([pieces.from[k] - min_x, track_y(pieces, k, track - 1)]);
                    }
                    let Some(d) = pieces.lower[k] else {
                        continue;
                    };
                    let r = g.rank[d];
                    pts.extend([xs[d] - min_x, band_top[r] + inset(d)]);
                    if band_bottom[r] > band_top[r] {
                        pts.extend([xs[d] - min_x, band_bottom[r] - inset(d)]);
                    }
                }
            }
            (_, Some(d0)) => {
                for d in d0..d0 + span[ei] - 1 {
                    if on_line[d] {
                        continue;
                    }
                    let x = xs[d] - min_x;
                    let top = band_top[g.rank[d]];
                    let bottom = band_bottom[g.rank[d]];
                    pts.extend([x, top + inset(d)]);
                    if bottom > top {
                        pts.extend([x, bottom - inset(d)]);
                    }
                }
            }
            _ => {}
        }
        let last_dx = if e.reversed { e.tail_dx } else { e.head_dx };
        pts.extend([last.x + last_dx, last.y - last.h / 2.0]);
        if e.reversed {
            let pairs = pts.len() / 2;
            for i in 0..pairs / 2 {
                let j = pairs - 1 - i;
                pts.swap(2 * i, 2 * j);
                pts.swap(2 * i + 1, 2 * j + 1);
            }
        }
        if let Some(ln) = label_node[ei] {
            e.label_x = xs[ln] - min_x;
            e.label_y = f64::midpoint(band_top[g.rank[ln]], band_bottom[g.rank[ln]]);
        } else if e.label_w > 0.0 {
            let len = pts.len();
            e.label_x = f64::midpoint(pts[0], pts[len - 2]);
            e.label_y = f64::midpoint(pts[1], pts[len - 1]);
        }
        e.points = pts;
    }

    LayeredResult { height, width: max_x - min_x, ..LayeredResult::default() }
}

/// Pieces each crossing one gap. `wide` marks pieces running far across, `levels` the tracks their
/// group takes (0 for none), and each track counts from its group's first.
#[derive(Default)]
struct Pieces {
    /// Where each piece leaves the rank above.
    from: Vec<f64>,
    /// How many tracks each piece's group takes.
    levels: Vec<usize>,
    /// The bend each piece ends at, or `None` at the edge's last node.
    lower: Vec<Option<usize>>,
    /// The rank above each piece.
    rank: Vec<usize>,
    /// Where each piece reaches the rank below.
    to: Vec<f64>,
    /// The track each piece runs across on, or -1.
    track: Vec<isize>,
    /// Whether each piece runs far across its gap.
    wide: Vec<bool>,
}

/// The graph that gets ordered and positioned. Mirrors Pele's `Graph`.
struct Graph {
    /// Segment tails.
    ef: Vec<usize>,
    /// Where each segment attaches on its tail, from the middle.
    efd: Vec<f64>,
    /// Segment heads.
    et: Vec<usize>,
    /// Where each segment attaches on its head, from the middle.
    etd: Vec<f64>,
    /// Ranks whose order stays as it is.
    fixed: Vec<bool>,
    /// With groups, the group of each node, bends included.
    grp: Option<Vec<Option<usize>>>,
    /// With groups, the group that holds each group.
    group_parent: Vec<Option<usize>>,
    /// Each node's kind.
    kind: Vec<Kind>,
    /// Where each rank starts in `order`, with one more entry for the end.
    layer_start: Vec<usize>,
    /// The last rank.
    max_rank: usize,
    /// Node count, bends and labels included.
    n: usize,
    /// Whether any edge end is offset from the middle of its node.
    offsets: bool,
    /// Nodes rank by rank, each rank in order across.
    order: Vec<usize>,
    /// Each node's place within its rank.
    pos: Vec<usize>,
    /// Segments into each node, grouped by `pred_start`.
    pred_e: Vec<usize>,
    /// Where each node's incoming segments start in `pred_e`.
    pred_start: Vec<usize>,
    /// Each node's rank.
    rank: Vec<usize>,
    /// Count of the caller's nodes, which come first.
    real: usize,
    /// Segments out of each node, grouped by `succ_start`.
    succ_e: Vec<usize>,
    /// Where each node's outgoing segments start in `succ_e`.
    succ_start: Vec<usize>,
    /// Each node's width.
    w: Vec<f64>,
}

impl Graph {
    /// Sets `pos` from `order`.
    fn set_positions(&mut self) {
        for r in 0..=self.max_rank {
            let s = self.layer_start[r];
            for i in s..self.layer_start[r + 1] {
                self.pos[self.order[i]] = i - s;
            }
        }
    }
}

/// Reverses the edges that close a cycle, found by depth-first search in declaration order.
/// Edges into a start port or out of an end port are reversed outright.
pub(crate) fn orient(nodes: &[LNode], edges: &mut [LEdge]) {
    let n = nodes.len();
    if !valid(n, edges) {
        return;
    }
    let mut start = vec![0_usize; n + 1];
    for e in edges.iter_mut() {
        e.reversed = nodes[e.head].kind == Kind::StartPort || nodes[e.tail].kind == Kind::EndPort;
        if !e.reversed {
            start[e.tail + 1] += 1;
        }
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut out = vec![0_usize; start[n]];
    {
        let mut fill = start[..n].to_vec();
        for (i, e) in edges.iter().enumerate() {
            if !e.reversed {
                out[fill[e.tail]] = i;
                fill[e.tail] += 1;
            }
        }
    }
    let mut state = vec![0_u8; n];
    let mut cursor = start[..n].to_vec();
    let mut stack = Vec::new();
    for root in 0..n {
        if state[root] != 0 {
            continue;
        }
        stack.push(root);
        state[root] = 1;
        while let Some(&v) = stack.last() {
            if cursor[v] < start[v + 1] {
                let e = &mut edges[out[cursor[v]]];
                cursor[v] += 1;
                let w = e.head;
                if state[w] == 1 {
                    e.reversed = true;
                } else if state[w] == 0 {
                    state[w] = 1;
                    stack.push(w);
                }
            } else {
                state[v] = 2;
                stack.pop();
            }
        }
    }
}

/// Longest path with each edge spanning at least `minlen * step`, then loose nodes pulled toward
/// the side with more edges. Start ports go a step above every node, end ports a step below.
#[expect(clippy::many_single_char_names, reason = "names mirror Pele's layered.ts for side-by-side review")]
pub(crate) fn rank(nodes: &mut [LNode], edges: &[LEdge], step: usize) {
    let n = nodes.len();
    if !valid(n, edges) {
        return;
    }
    let m = edges.len();
    let step = i64::from(u32::try_from(step).unwrap_or(u32::MAX));
    let mut from = vec![0_usize; m];
    let mut to = vec![0_usize; m];
    let mut len = vec![0_i64; m];
    let mut out_start = vec![0_usize; n + 1];
    let mut in_start = vec![0_usize; n + 1];
    for (i, e) in edges.iter().enumerate() {
        let (a, b) = if e.reversed { (e.head, e.tail) } else { (e.tail, e.head) };
        from[i] = a;
        to[i] = b;
        len[i] = i64::from(e.minlen.max(1)) * step;
        out_start[a + 1] += 1;
        in_start[b + 1] += 1;
    }
    for i in 0..n {
        out_start[i + 1] += out_start[i];
        in_start[i + 1] += in_start[i];
    }
    let mut out_e = vec![0_usize; m];
    let mut in_e = vec![0_usize; m];
    {
        let mut of = out_start[..n].to_vec();
        let mut inf = in_start[..n].to_vec();
        for i in 0..m {
            out_e[of[from[i]]] = i;
            of[from[i]] += 1;
            in_e[inf[to[i]]] = i;
            inf[to[i]] += 1;
        }
    }

    let mut r = vec![0_i64; n];
    // Start ports go above every node later, so they don't push their targets down a rank.
    for (i, node) in nodes.iter().enumerate() {
        if node.kind == Kind::StartPort {
            r[i] = -step;
        }
    }
    let mut indeg: Vec<usize> = (0..n).map(|i| in_start[i + 1] - in_start[i]).collect();
    let mut topo = Vec::with_capacity(n);
    topo.extend((0..n).filter(|&i| indeg[i] == 0));
    let mut q = 0;
    while q < topo.len() {
        let v = topo[q];
        q += 1;
        for &ei in &out_e[out_start[v]..out_start[v + 1]] {
            let w = to[ei];
            if r[v] + len[ei] > r[w] {
                r[w] = r[v] + len[ei];
            }
            indeg[w] -= 1;
            if indeg[w] == 0 {
                topo.push(w);
            }
        }
    }

    // Longest-path ranking leaves loosely attached nodes far from their neighbours. Move each
    // node toward the side that has more edges.
    for _ in 0..8 {
        let mut changed = false;
        for &v in topo.iter().rev() {
            let ins = in_start[v + 1] - in_start[v];
            let outs = out_start[v + 1] - out_start[v];
            if ins == 0 && outs == 0 {
                continue;
            }
            let lo = in_e[in_start[v]..in_start[v + 1]].iter().map(|&ei| r[from[ei]] + len[ei]).max();
            let hi = out_e[out_start[v]..out_start[v + 1]].iter().map(|&ei| r[to[ei]] - len[ei]).min();
            let next = match (lo, hi) {
                (_, Some(hi)) if outs > ins => hi,
                (Some(lo), _) if ins > outs => lo,
                _ => r[v],
            };
            if next != r[v] {
                r[v] = next;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut min = None::<i64>;
    let mut max = None::<i64>;
    let mut start_ports = false;
    for (i, node) in nodes.iter().enumerate() {
        if node.kind == Kind::StartPort {
            start_ports = true;
        }
        if node.kind == Kind::StartPort || node.kind == Kind::EndPort {
            continue;
        }
        min = Some(min.map_or(r[i], |min| min.min(r[i])));
        max = Some(max.map_or(r[i], |max| max.max(r[i])));
    }
    let mut min = min.unwrap_or(0);
    let max = max.unwrap_or(0);
    for (i, node) in nodes.iter().enumerate() {
        if node.kind == Kind::StartPort {
            r[i] = min - step;
        } else if node.kind == Kind::EndPort {
            r[i] = max + step;
        }
    }
    if start_ports {
        min -= step;
    }
    for (i, node) in nodes.iter_mut().enumerate() {
        node.rank = usize::try_from(r[i] - min).unwrap_or(0);
    }
}

/// Side 0 is where edges arrive. `room` gets the least gap before each end, summed in the result;
/// with too little room, side-by-side ends move closer, then same-way neighbours share a place.
fn side_ends(
    g: &Graph,
    v: usize,
    side: usize,
    span: f64,
    kinds: &[End],
    ids: &mut Vec<usize>,
    room: &mut Vec<f64>,
) -> f64 {
    let (start, list, other) =
        if side == 0 { (&g.pred_start, &g.pred_e, &g.ef) } else { (&g.succ_start, &g.succ_e, &g.et) };
    ids.clear();
    ids.extend(list[start[v]..start[v + 1]].iter().copied().filter(|&k| kinds[k] != End::Held));
    if ids.len() < 2 {
        return 0.0;
    }
    ids.sort_by(|&a, &b| g.pos[other[a]].cmp(&g.pos[other[b]]).then(a.cmp(&b)));
    let fill = |room: &mut Vec<f64>, mode: u8| {
        let mut total = 0.0;
        room.clear();
        room.push(0.0);
        for k in 1..ids.len() {
            let same = kinds[ids[k]] == kinds[ids[k - 1]];
            let share = match mode {
                1 if same && kinds[ids[k]] == End::Leaves => 0.5,
                2 if same => 0.0,
                _ => 1.0,
            };
            room.push(share);
            total += share;
        }
        total
    };
    let mut total = fill(room, 0);
    if span / total < MIN_PITCH {
        total = fill(room, 1);
    }
    if span / total < MIN_PITCH {
        total = fill(room, 2);
    }
    if total == 0.0 {
        return 0.0;
    }
    let pitch = PORT_PITCH.min(span / total);
    for value in room.iter_mut().skip(1) {
        *value *= pitch;
    }
    total * pitch
}

/// Gives the edges that meet one side of a node places of their own along it, around its
/// middle.
fn spread(g: &mut Graph, nodes: &[LNode], efk: &[End], etk: &[End]) {
    let mut ids = Vec::new();
    let mut room = Vec::new();
    for v in 0..g.real {
        let span = nodes[v].span.min(g.w[v]);
        if span <= 0.0 || nodes[v].kind != Kind::Node {
            continue;
        }
        for side in 0..2 {
            let kinds = if side == 0 { etk } else { efk };
            let total = side_ends(g, v, side, span, kinds, &mut ids, &mut room);
            if total == 0.0 {
                continue;
            }
            let dx = if side == 0 { &mut g.etd } else { &mut g.efd };
            let mut at = -total / 2.0;
            for (k, &id) in ids.iter().enumerate() {
                at += room[k];
                dx[id] = at;
            }
        }
    }
}

/// The segment of an edge that reaches the next point held in place, on the way up from
/// segment `e` (side 0) or down: past the bends in ranks that hold nothing else.
fn follow(g: &Graph, empty: Option<&[bool]>, mut e: usize, side: usize) -> usize {
    let Some(empty) = empty else {
        return e;
    };
    for _ in 0..100_000 {
        let u = if side == 0 { g.ef[e] } else { g.et[e] };
        if g.kind[u] != Kind::Dummy || !empty[g.rank[u]] {
            break;
        }
        e = if side == 0 { g.pred_e[g.pred_start[u]] } else { g.succ_e[g.succ_start[u]] };
    }
    e
}

/// Ports are kept `edge_sep` apart, more than ends get, so an edge would turn twice; a rank moves
/// only if every port can move without passing or meeting its neighbours.
fn align_ports(g: &Graph, xs: &mut [f64], empty: Option<&[bool]>) {
    let mut to = Vec::new();
    for (r, kind) in [(0, Kind::StartPort), (g.max_rank, Kind::EndPort)] {
        let s = g.layer_start[r];
        let end = g.layer_start[r + 1];
        let start = kind == Kind::StartPort;
        to.clear();
        for &v in &g.order[s..end] {
            let degree =
                if start { g.succ_start[v + 1] - g.succ_start[v] } else { g.pred_start[v + 1] - g.pred_start[v] };
            if g.kind[v] != kind || degree != 1 {
                break;
            }
            let e = if start { g.succ_e[g.succ_start[v]] } else { g.pred_e[g.pred_start[v]] };
            let e = follow(g, empty, e, usize::from(start));
            let at = if start { xs[g.et[e]] + g.etd[e] } else { xs[g.ef[e]] + g.efd[e] };
            if to.last().is_some_and(|&last| at < last + TWIN) {
                break;
            }
            to.push(at);
        }
        if to.is_empty() || to.len() != end - s {
            continue;
        }
        for (i, &x) in to.iter().enumerate() {
            xs[g.order[s + i]] = x;
        }
    }
}

/// How many ends that may move along it each node has on the side its edges arrive at, and on
/// the other.
fn free_ends(g: &Graph, efk: &[End], etk: &[End]) -> [Vec<u32>; 2] {
    let mut free = [vec![0_u32; g.n], vec![0_u32; g.n]];
    for e in 0..g.ef.len() {
        if etk[e] != End::Held {
            free[0][g.et[e]] += 1;
        }
        if efk[e] != End::Held {
            free[1][g.ef[e]] += 1;
        }
    }
    free
}

/// Handle reach as a share of the travel along the flow: half for an even S, down to a quarter for
/// one running far across. Layout uses it to tell how near curves pass, drawing to draw them.
pub(crate) fn ease(across: f64, along: f64) -> f64 {
    // `Math.abs(across) || 1` also replaces NaN.
    let across = if across == 0.0 || across.is_nan() { 1.0 } else { across.abs() };
    (4.0 * along.abs() / across).clamp(0.25, 0.5)
}

/// Where segment `e` ends on the way up (side 0) or down, and how many ends share that side
/// of the node there: none for a point that is not on a node.
fn segment_end(g: &Graph, nodes: &[LNode], xs: &[f64], free: &[Vec<u32>; 2], e: usize, side: usize) -> (f64, u32) {
    let (u, x) = if side == 0 { (g.ef[e], xs[g.ef[e]] + g.efd[e]) } else { (g.et[e], xs[g.et[e]] + g.etd[e]) };
    let shared = if u < g.real && nodes[u].kind == Kind::Node { free[1 - side][u] } else { 0 };
    (x, shared)
}

/// The room the neighbours in its rank leave a label or bend: a full gap from a node or
/// between two labels, half of one between a label and a line that passes it.
fn label_room(g: &Graph, xs: &[f64], opt: &LayeredOptions, v: usize) -> (f64, f64) {
    let sep = opt.edge_sep;
    let s = g.layer_start[g.rank[v]];
    let i = s + g.pos[v];
    let clear = |other: usize| {
        let extra = if g.kind[other] == Kind::Node {
            opt.node_sep / 2.0 + sep / 2.0
        } else if g.kind[other] == g.kind[v] {
            sep
        } else {
            sep / 2.0
        };
        g.w[other] / 2.0 + g.w[v] / 2.0 + extra
    };
    let lo = if i > s { xs[g.order[i - 1]] + clear(g.order[i - 1]) } else { f64::NEG_INFINITY };
    let hi =
        if i + 1 < g.layer_start[g.rank[v] + 1] { xs[g.order[i + 1]] - clear(g.order[i + 1]) } else { f64::INFINITY };
    (lo, hi)
}

/// The place between `lo` and `hi` that is in line with one of two ends, or else nearest the
/// first choice.
fn choose(x: f64, up: (f64, u32), down: (f64, u32), lo: f64, hi: f64) -> f64 {
    let up_first = if up.1 == down.1 { (up.0 - x).abs() <= (down.0 - x).abs() } else { up.1 < down.1 };
    let choices = if up_first { [up.0, down.0] } else { [down.0, up.0] };
    choices.into_iter().find(|&choice| choice >= lo && choice <= hi).unwrap_or_else(|| clamp(choices[0], lo, hi))
}

/// Lines an edge up with the end that has fewer edges beside it, so it turns once at the other;
/// bends in bends-only ranks are left to `straighten`.
fn align_labels(
    g: &Graph,
    nodes: &[LNode],
    xs: &mut [f64],
    free: &[Vec<u32>; 2],
    opt: &LayeredOptions,
    empty: Option<&[bool]>,
) {
    let placed = |v: usize| {
        g.kind[v] == Kind::Label || (g.kind[v] == Kind::Dummy && !empty.is_some_and(|empty| empty[g.rank[v]]))
    };
    let first_pred = |v: usize| g.pred_e[g.pred_start[v]];
    let first_succ = |v: usize| g.succ_e[g.succ_start[v]];
    let mut done = vec![false; g.n];
    let mut chain = Vec::new();
    for r in 1..g.max_rank {
        for i in g.layer_start[r]..g.layer_start[r + 1] {
            let v = g.order[i];
            if !placed(v) || done[v] {
                continue;
            }
            // The edge's labels and bends from its first node to its last, and the room they
            // share.
            let mut top = v;
            while is_dummy(g.kind[g.ef[first_pred(top)]]) {
                top = g.ef[first_pred(top)];
            }
            let mut bottom = top;
            let mut lo = f64::NEG_INFINITY;
            let mut hi = f64::INFINITY;
            chain.clear();
            let mut d = top;
            while is_dummy(g.kind[d]) {
                bottom = d;
                d = g.et[first_succ(bottom)];
                if !placed(bottom) {
                    continue;
                }
                done[bottom] = true;
                chain.push(bottom);
                let (least, most) = label_room(g, xs, opt, bottom);
                if least > lo {
                    lo = least;
                }
                if most < hi {
                    hi = most;
                }
            }
            if lo <= hi {
                let up = segment_end(g, nodes, xs, free, first_pred(top), 0);
                let down = segment_end(g, nodes, xs, free, first_succ(bottom), 1);
                let x = choose(xs[chain[0]], up, down, lo, hi);
                for &d in &chain {
                    xs[d] = x;
                }
                continue;
            }
            for &d in &chain {
                let (least, most) = label_room(g, xs, opt, d);
                if least > most {
                    continue;
                }
                let up = segment_end(g, nodes, xs, free, follow(g, empty, first_pred(d), 0), 0);
                let down = segment_end(g, nodes, xs, free, follow(g, empty, first_succ(d), 1), 1);
                xs[d] = choose(xs[d], up, down, least, most);
            }
        }
    }
}

/// Follows the edge past bends in bends-only ranks to the next held point or node side.
fn wanted(
    g: &Graph,
    nodes: &[LNode],
    xs: &[f64],
    kinds: (&[End], &[End]),
    free: &[Vec<u32>; 2],
    empty: Option<&[bool]>,
    e: usize,
    side: usize,
    v: usize,
    span: f64,
    again: bool,
) -> f64 {
    if free[side][v] < 2 {
        return 0.0;
    }
    let e = follow(g, empty, e, side);
    let (u, point) = if side == 0 { (g.ef[e], xs[g.ef[e]] + g.efd[e]) } else { (g.et[e], xs[g.et[e]] + g.etd[e]) };
    // Once the other end has its place, this one comes into line with it if it can.
    if again && (point - xs[v]).abs() <= span / 2.0 + IN_LINE {
        return (-span / 2.0).max((span / 2.0).min(point - xs[v]));
    }
    // The part of the other side that its end may move along, if it may move.
    let mut middle = point;
    let mut width = 0.0;
    let other = if side == 0 { kinds.0 } else { kinds.1 };
    if u < g.real && nodes[u].kind == Kind::Node && other[e] != End::Held && free[1 - side][u] >= 2 {
        width = nodes[u].span.min(g.w[u]).max(0.0);
        if width > 0.0 {
            middle = xs[u];
        }
    }
    let lo = (xs[v] - span / 2.0).max(middle - width / 2.0);
    let hi = (xs[v] + span / 2.0).min(middle + width / 2.0);
    // Two sides with no part in line: the end leans towards the other, if its side is long
    // enough.
    if lo > hi + IN_LINE {
        let lean = (span / 2.0 - LEAN_CLEAR).max(0.0);
        return (-lean).max(lean.min(point - xs[v]));
    }
    // Both ends settle on one place in the part the two sides share: nearer the middle of the
    // narrower.
    let place = (xs[v] * width + middle * span) / (width + span);
    clamp(place, lo, hi) - xs[v]
}

/// Moves ends along their side when that lets the edge run straight, otherwise leaning toward its
/// target; a lone end stays centered, and on a group ends keep clear of held ends.
fn settle(
    g: &mut Graph,
    nodes: &[LNode],
    xs: &[f64],
    efk: &[End],
    etk: &[End],
    free: &[Vec<u32>; 2],
    empty: Option<&[bool]>,
) {
    // The order of the ends and the room between them stay the same from pass to pass. Every end
    // on a side, in order: the held ones divide the rest into runs.
    let mut sides = Vec::new();
    for v in 0..g.real {
        let span = nodes[v].span.min(g.w[v]);
        if span <= 0.0 || nodes[v].kind != Kind::Node {
            continue;
        }
        for side in 0..2 {
            let mut ids = Vec::new();
            let mut room = Vec::new();
            side_ends(g, v, side, span, if side == 0 { etk } else { efk }, &mut ids, &mut room);
            if ids.is_empty() {
                continue;
            }
            if room.len() < ids.len() {
                room.resize(ids.len(), 0.0);
            }
            if ids.len() == 1 {
                room[0] = 0.0;
            }
            let (start, list, other) =
                if side == 0 { (&g.pred_start, &g.pred_e, &g.ef) } else { (&g.succ_start, &g.succ_e, &g.et) };
            let mut all = list[start[v]..start[v + 1]].to_vec();
            all.sort_by(|&a: &usize, &b: &usize| g.pos[other[a]].cmp(&g.pos[other[b]]).then(a.cmp(&b)));
            sides.push((v, side, span, ids, room, all));
        }
    }
    let mut sum: Vec<f64> = Vec::new();
    let mut count: Vec<usize> = Vec::new();
    // The ends of an edge follow each other, so the nodes are gone over until none moves.
    let mut moved = true;
    let mut pass = 0;
    while moved && pass < 6 {
        moved = false;
        for (v, side, span, ids, room, all) in &sides {
            let (v, side, span) = (*v, *side, *span);
            {
                let kinds = if side == 0 { etk } else { efk };
                let dx = |g: &Graph, k: usize| if side == 0 { g.etd[k] } else { g.efd[k] };
                let mut k = 0;
                let mut lo = -span / 2.0;
                for i in 0..=all.len() {
                    let held = i < all.len() && kinds[all[i]] == End::Held;
                    if i < all.len() && !held {
                        continue;
                    }
                    // The run of free ends before this point is ids[k..], as many as were passed
                    // since the last held end.
                    let size = all[..i].iter().rev().take_while(|&&a| kinds[a] != End::Held).count();
                    let hi = if held { dx(g, all[i]) - PORT_PITCH } else { span / 2.0 };
                    if size > 0 {
                        let run = k..k + size;
                        moved |= fit_run(
                            g,
                            nodes,
                            xs,
                            (efk, etk),
                            free,
                            empty,
                            &ids[run.clone()],
                            &room[run],
                            side,
                            v,
                            span,
                            pass > 0,
                            lo,
                            hi,
                            &mut sum,
                            &mut count,
                        );
                        k += size;
                    }
                    if held {
                        lo = dx(g, all[i]) + PORT_PITCH;
                    }
                }
            }
        }
        pass += 1;
    }
}

/// Places a run of free ends between `lo` and `hi` nearest their wanted places, keeping order and
/// room (an isotonic fit). Returns whether any end moved.
fn fit_run(
    g: &mut Graph,
    nodes: &[LNode],
    xs: &[f64],
    kinds: (&[End], &[End]),
    free: &[Vec<u32>; 2],
    empty: Option<&[bool]>,
    ids: &[usize],
    room: &[f64],
    side: usize,
    v: usize,
    span: f64,
    again: bool,
    lo: f64,
    hi: f64,
    sum: &mut Vec<f64>,
    count: &mut Vec<usize>,
) -> bool {
    let dx = |g: &Graph, k: usize| if side == 0 { g.etd[k] } else { g.efd[k] };
    let mut moved = false;
    sum.clear();
    count.clear();
    let mut before = 0.0;
    for j in 0..ids.len() {
        if j > 0 {
            before += room[j];
        }
        let want = wanted(g, nodes, xs, kinds, free, empty, ids[j], side, v, span, again);
        sum.push(want - before);
        count.push(1);
        // Ends that share a place for want of room stay together.
        let mut together = j > 0 && room[j] == 0.0;
        while let [.., s2, s1] = sum[..]
            && let [.., c2, c1] = count[..]
            && (together || s2 / float(c2) > s1 / float(c1))
        {
            together = false;
            sum.pop();
            count.pop();
            if let (Some(s), Some(c)) = (sum.last_mut(), count.last_mut()) {
                *s += s1;
                *c += c1;
            }
        }
    }
    let total = before;
    let mut j = 0;
    before = 0.0;
    for b in 0..sum.len() {
        // With too little room between two held ends, the run sits in the middle of what there is.
        let level =
            if hi - total < lo { (lo + hi - total) / 2.0 } else { lo.max((hi - total).min(sum[b] / float(count[b]))) };
        for _ in 0..count[b] {
            if j > 0 {
                before += room[j];
            }
            let id = ids[j];
            if (dx(g, id) - level - before).abs() > 0.01 {
                moved = true;
            }
            if side == 0 {
                g.etd[id] = level + before;
            } else {
                g.efd[id] = level + before;
            }
            j += 1;
        }
    }
    moved
}

/// Brings edges that are nearly straight into line, by moving a node or bend a little across the flow
/// along with everything already in line with it, where the nodes beside them leave room.
#[expect(clippy::many_single_char_names, reason = "names mirror Pele's layered.ts for side-by-side review")]
fn snap(g: &Graph, xs: &mut [f64], empty: Option<&[bool]>, opt: &LayeredOptions) {
    let passed = |u: usize| g.kind[u] == Kind::Dummy && empty.is_some_and(|empty| empty[g.rank[u]]);
    // Each edge from one held point to the next, past the bends in ranks that hold nothing
    // else.
    let mut a = Vec::new();
    let mut b = Vec::new();
    let mut da = Vec::new();
    let mut db = Vec::new();
    for e in 0..g.ef.len() {
        if passed(g.ef[e]) {
            continue;
        }
        let f = follow(g, empty, e, 1);
        a.push(g.ef[e]);
        b.push(g.et[f]);
        da.push(g.efd[e]);
        db.push(g.etd[f]);
    }
    let off = |xs: &[f64], k: usize| xs[b[k]] + db[k] - xs[a[k]] - da[k];
    // The nodes in line with each other move as one.
    let mut block: Vec<usize> = (0..g.n).collect();
    let mut members: Vec<Vec<usize>> = (0..g.n).map(|i| vec![i]).collect();
    let join = |block: &mut Vec<usize>, members: &mut Vec<Vec<usize>>, x: usize, y: usize| {
        let mut keep = block[x];
        let mut drop = block[y];
        if keep == drop {
            return;
        }
        if members[keep].len() < members[drop].len() {
            mem::swap(&mut keep, &mut drop);
        }
        let moving = mem::take(&mut members[drop]);
        for &v in &moving {
            block[v] = keep;
        }
        members[keep].extend(moving);
    };
    let mut near = Vec::new();
    for k in 0..a.len() {
        let d = off(xs, k).abs();
        if d < 0.01 {
            join(&mut block, &mut members, a[k], b[k]);
        } else if d <= BEND_SNAP {
            near.push(k);
        }
    }
    if near.is_empty() {
        return;
    }
    near.sort_by(|&x, &y| cmp(off(xs, x).abs(), off(xs, y).abs()).then(x.cmp(&y)));
    let gap = |v: usize| half_room(g, opt, v);
    // Whether every node of a block can move by `shift` and keep its room from those beside it.
    let free = |xs: &[f64], block: &[usize], members: &[Vec<usize>], id: usize, shift: f64| {
        for &v in &members[id] {
            let s = g.layer_start[g.rank[v]];
            let end = g.layer_start[g.rank[v] + 1];
            let i = s + g.pos[v];
            if i > s {
                let left = g.order[i - 1];
                if block[left] != id && xs[v] + shift - xs[left] < gap(v) + gap(left) - 0.01 {
                    return false;
                }
            }
            if i + 1 < end {
                let right = g.order[i + 1];
                if block[right] != id && xs[right] - xs[v] - shift < gap(v) + gap(right) - 0.01 {
                    return false;
                }
            }
        }
        true
    };
    for k in near {
        let d = off(xs, k);
        if d.abs() < 0.01 {
            join(&mut block, &mut members, a[k], b[k]);
            continue;
        }
        if d.abs() > BEND_SNAP || block[a[k]] == block[b[k]] {
            continue;
        }
        // The smaller of the two blocks moves, if it can; else the other.
        let upper = block[a[k]];
        let lower = block[b[k]];
        let first = if members[upper].len() <= members[lower].len() { upper } else { lower };
        let second = if first == upper { lower } else { upper };
        for id in [first, second] {
            let shift = if id == upper { d } else { -d };
            if d.abs() > SNAP && !members[id].iter().all(|&v| g.kind[v] == Kind::Dummy) {
                continue;
            }
            if !free(xs, &block, &members, id, shift) {
                continue;
            }
            for &v in &members[id] {
                xs[v] += shift;
            }
            join(&mut block, &mut members, a[k], b[k]);
            break;
        }
    }
}

/// Marks the ranks that hold nothing but the bends of edges, if there are any.
fn empty_ranks(g: &Graph) -> Option<Vec<bool>> {
    let mut empty = vec![false; g.max_rank + 1];
    let mut any = false;
    for r in 1..g.max_rank {
        let layer = &g.order[g.layer_start[r]..g.layer_start[r + 1]];
        if !layer.is_empty() && layer.iter().all(|&v| g.kind[v] == Kind::Dummy) {
            empty[r] = true;
            any = true;
        }
    }
    any.then_some(empty)
}

/// Where the pieces of one gap begin and end across the flow, worked out once since they are
/// compared pair by pair.
struct Bounds<'a> {
    /// Where each piece leaves the rank above.
    from: &'a [f64],
    /// The right end of each piece.
    hi: Vec<f64>,
    /// The left end of each piece.
    lo: Vec<f64>,
    /// Where each piece reaches the rank below.
    to: &'a [f64],
}

impl Bounds<'_> {
    /// 1 when `x` lies across piece `k`, else 0.
    fn within(&self, x: f64, k: usize) -> usize {
        usize::from(x >= self.lo[k] - IN_LINE && x <= self.hi[k] + IN_LINE)
    }

    /// Whether `a` and `b` leave from or arrive at the same point.
    fn mates(&self, a: usize, b: usize) -> bool {
        (self.from[a] - self.from[b]).abs() < IN_LINE || (self.to[a] - self.to[b]).abs() < IN_LINE
    }

    /// Whether `a` and `b` overlap across the flow.
    fn overlap(&self, a: usize, b: usize) -> bool {
        self.lo[a] < self.hi[b] - IN_LINE && self.lo[b] < self.hi[a] - IN_LINE
    }

    /// Whether `a` and `b` need tracks of their own.
    fn clash(&self, a: usize, b: usize) -> bool {
        self.overlap(a, b) && !self.mates(a, b)
    }

    /// Whether one of `a` and `b` could cross the other, depending on which is above.
    fn meet(&self, a: usize, b: usize) -> bool {
        self.overlap(a, b)
            || self.within(self.to[a], b)
                + self.within(self.from[b], a)
                + self.within(self.to[b], a)
                + self.within(self.from[a], b)
                > 0
    }

    /// How often `a` and `b` cross with `a` on the higher track.
    fn crossings(&self, a: usize, b: usize) -> usize {
        self.within(self.to[a], b) + self.within(self.from[b], a)
    }

    /// Points along piece `k` as a plain curve across a gap of height `h`, into `out`.
    #[expect(clippy::many_single_char_names, reason = "names mirror Pele's layered.ts for side-by-side review")]
    fn sample(&self, k: usize, h: f64, out: &mut [f64; 2 * SAMPLES + 2]) {
        let c = ease(self.to[k] - self.from[k], h);
        for i in 0..=SAMPLES {
            let t = float(i) / float(SAMPLES);
            let u = 1.0 - t;
            out[2 * i] = self.from[k] + (self.to[k] - self.from[k]) * t * t * (3.0 - 2.0 * t);
            out[2 * i + 1] = h * (3.0 * c * t * u * u + 3.0 * (1.0 - c) * t * t * u + t * t * t);
        }
    }
}

/// The pairs of places in `list` whose pieces lie near enough across the flow to meet or clash,
/// smaller place first. No pair left out can.
fn near_pairs(bounds: &Bounds<'_>, list: &[usize]) -> Vec<(usize, usize)> {
    let (lo, hi) = (&bounds.lo, &bounds.hi);
    let mut by_lo: Vec<usize> = (0..list.len()).collect();
    by_lo.sort_by(|&a, &b| cmp(lo[list[a]], lo[list[b]]));
    let mut pairs = Vec::new();
    for (x, &i) in by_lo.iter().enumerate() {
        let reach = hi[list[i]] + 4.0 * IN_LINE;
        for &j in by_lo[x + 1..].iter().take_while(|&&j| lo[list[j]] <= reach) {
            pairs.push((i.min(j), i.max(j)));
        }
    }
    pairs
}

/// Whether a point of one sampled curve comes within `limit` of the polyline of another.
fn reaches(points: &[f64; 2 * SAMPLES + 2], line: &[f64; 2 * SAMPLES + 2], limit: f64) -> bool {
    // The cheap check on the square allows for its rounding before `hypot` settles it.
    let bound = limit * limit * (1.0 + 1e-9);
    for i in 0..=SAMPLES {
        let px = points[2 * i];
        let py = points[2 * i + 1];
        for j in 0..SAMPLES {
            let dx = line[2 * j + 2] - line[2 * j];
            let dy = line[2 * j + 3] - line[2 * j + 1];
            let mut den = dx * dx + dy * dy;
            if den == 0.0 || den.is_nan() {
                den = 1.0;
            }
            let t = clamp(((px - line[2 * j]) * dx + (py - line[2 * j + 1]) * dy) / den, 0.0, 1.0);
            let ex = px - line[2 * j] - t * dx;
            let ey = py - line[2 * j + 1] - t * dy;
            if ex * ex + ey * ey < bound && hypot(ex, ey) < limit {
                return true;
            }
        }
    }
    false
}

/// `levels` receives the tracks taken by the pieces each one interacts with, own track counted from
/// their first when `curved`. Pieces arrive without tracks.
fn lay(bounds: &Bounds<'_>, track: &mut [isize], levels: &mut [usize], list: &mut [usize], curved: bool) -> usize {
    let (lo, hi) = (&bounds.lo, &bounds.hi);
    // A plain order to start from: the pieces that reach furthest go first, so that those of one
    // fan nest.
    list.sort_by(|&a, &b| cmp(hi[b] - lo[b], hi[a] - lo[a]).then(cmp(lo[a], lo[b])).then(a.cmp(&b)));
    let count = list.len();
    let mut above: Vec<Vec<usize>> = Vec::new();
    let mut group: Vec<usize> = (0..count).collect();
    let find = |group: &mut Vec<usize>, mut i: usize| {
        while group[i] != i {
            group[i] = group[group[i]];
            i = group[i];
        }
        i
    };
    let weighed = count <= MAX_WEIGHED;
    // Only pieces near each other are paired, so that a crowded gap stores no pair for each two.
    let pairs = if weighed { near_pairs(bounds, list) } else { Vec::new() };
    let mut clashes: Vec<Vec<usize>> = if weighed { vec![Vec::new(); count] } else { Vec::new() };
    for &(i, j) in &pairs {
        if bounds.clash(list[i], list[j]) {
            clashes[i].push(j);
            clashes[j].push(i);
        }
    }
    let mut sequence: Vec<usize> = (0..count).collect();
    if weighed {
        // above[j] lists the pieces that should be above list[j]. A piece is placed once all
        // that should be above it are, and when none is free, the one with the fewest waiting.
        let mut waiting = vec![0_usize; count];
        let mut after: Vec<Vec<usize>> = vec![Vec::new(); count];
        above = vec![Vec::new(); count];
        for &(i, j) in &pairs {
            let a = list[i];
            let b = list[j];
            if !bounds.meet(a, b) {
                continue;
            }
            let root = find(&mut group, i);
            group[root] = find(&mut group, j);
            let ab = bounds.crossings(a, b);
            let ba = bounds.crossings(b, a);
            if ab == ba {
                continue;
            }
            let (first, second) = if ab < ba { (i, j) } else { (j, i) };
            above[second].push(first);
            after[first].push(second);
            waiting[second] += 1;
        }
        let mut placed = vec![false; count];
        sequence.clear();
        for _ in 0..count {
            let mut pick = None::<usize>;
            for i in 0..count {
                if placed[i] {
                    continue;
                }
                if pick.is_none_or(|p| waiting[i] < waiting[p]) {
                    pick = Some(i);
                }
                if waiting[i] == 0 {
                    break;
                }
            }
            let Some(pick) = pick else {
                break;
            };
            placed[pick] = true;
            sequence.push(pick);
            for &j in &after[pick] {
                waiting[j] -= 1;
            }
        }
    }
    // Each piece takes the first track below those it should be under that has room for it.
    // `sequence` holds places in `list`.
    let mut taken = BTreeSet::new();
    let mut on_track: Vec<Vec<usize>> = Vec::new();
    let mut rows: isize = 0;
    for &i in &sequence {
        let k = list[i];
        let mut t: isize = 0;
        if let Some(over) = above.get(i) {
            for &o in over {
                if track[list[o]] >= t {
                    t = track[list[o]] + 1;
                }
            }
        }
        if weighed {
            taken.clear();
            taken.extend(clashes[i].iter().map(|&o| track[list[o]]));
            while taken.contains(&t) {
                t += 1;
            }
        } else {
            loop {
                let slot = usize::try_from(t).unwrap_or(0);
                if on_track.len() <= slot {
                    on_track.resize(slot + 1, Vec::new());
                }
                if on_track[slot].iter().all(|&other| !bounds.clash(k, other)) {
                    on_track[slot].push(k);
                    break;
                }
                t += 1;
            }
        }
        track[k] = t;
        if t >= rows {
            rows = t + 1;
        }
    }
    let mut first = vec![rows; count];
    let mut last = vec![-1; count];
    for (i, &k) in list.iter().enumerate() {
        let root = find(&mut group, i);
        first[root] = first[root].min(track[k]);
        last[root] = last[root].max(track[k]);
    }
    for (i, &k) in list.iter().enumerate() {
        let root = find(&mut group, i);
        levels[k] = usize::try_from(last[root] - first[root] + 1).unwrap_or(0);
        if curved {
            track[k] -= first[root];
        }
    }
    usize::try_from(rows).unwrap_or(0)
}

/// Pieces share a track only where they can't be mistaken for each other, stacked to cross least.
/// With `curved`, tracks go only to pieces too near another; `tall` gets heights for crossing gaps.
fn assign_tracks(pieces: &mut Pieces, track_count: &mut [usize], curved: bool, room: &[f64], tall: &mut [f64]) {
    let Pieces { from, levels, rank, to, track, wide, .. } = pieces;
    let total = from.len();
    // Pieces by rank, ranks in order of their first piece.
    let mut slot: Vec<Option<usize>> = vec![None; track_count.len()];
    let mut by_rank: Vec<(usize, Vec<usize>)> = Vec::new();
    for k in 0..total {
        track.push(-1);
        levels.push(0);
        if (from[k] - to[k]).abs() < IN_LINE {
            continue;
        }
        let r = rank[k];
        if let Some(s) = slot[r] {
            by_rank[s].1.push(k);
        } else {
            slot[r] = Some(by_rank.len());
            by_rank.push((r, vec![k]));
        }
    }
    if by_rank.is_empty() {
        return;
    }
    let bounds = Bounds {
        from,
        hi: (0..total).map(|k| from[k].max(to[k])).collect(),
        lo: (0..total).map(|k| from[k].min(to[k])).collect(),
        to,
    };
    let mut line_a = [0.0; 2 * SAMPLES + 2];
    let mut line_b = [0.0; 2 * SAMPLES + 2];
    // Whether a and b come within `limit` of each other as plain curves across a gap that leaves
    // them `height` to turn in.
    let mut near = |a: usize, b: usize, height: f64, limit: f64| {
        let h = (height / 2.0).max(height - 2.0 * LEVEL_LEAD);
        bounds.sample(a, h, &mut line_a);
        bounds.sample(b, h, &mut line_b);
        reaches(&line_a, &line_b, limit) || reaches(&line_b, &line_a, limit)
    };
    let mut in_level = vec![false; total];
    let mut beside = vec![false; total];
    let mut turning = Vec::new();

    for (r, mut all) in by_rank {
        if !curved {
            track_count[r] = lay(&bounds, track, levels, &mut all, curved);
            continue;
        }
        if all.len() > MAX_WEIGHED {
            continue;
        }
        // The pieces that turn onto levels: first those that run far across and have another
        // such piece to be told apart from, then any two that would pass too near each other.
        let mut far: Vec<usize> = all.iter().copied().filter(|&k| wide[k]).collect();
        lay(&bounds, track, levels, &mut far, curved);
        turning.clear();
        for &k in &far {
            if levels[k] > 1 {
                in_level[k] = true;
                turning.push(k);
            }
        }
        let pairs = near_pairs(&bounds, &all);
        for &(i, j) in &pairs {
            let a = all[i];
            let b = all[j];
            if (in_level[a] && in_level[b]) || !bounds.clash(a, b) || (from[a] < to[a]) != (from[b] < to[b]) {
                continue;
            }
            let limit = if wide[a] || wide[b] { LEVEL_CLEAR } else { LEVEL_TOUCH };
            if !near(a, b, room[r], limit) {
                continue;
            }
            for k in [a, b] {
                if !in_level[k] {
                    in_level[k] = true;
                    turning.push(k);
                }
            }
        }
        for &k in &far {
            track[k] = -1;
            levels[k] = 0;
        }
        if turning.is_empty() {
            continue;
        }
        let mut crossing = 0;
        let mut alongside = 0;
        for &(i, j) in &pairs {
            let a = all[i];
            let b = all[j];
            if in_level[a] && in_level[b] {
                if !bounds.overlap(a, b) {
                    continue;
                }
                if (from[a] < to[a]) != (from[b] < to[b]) {
                    crossing += 1;
                } else if !bounds.mates(a, b) {
                    alongside += 1;
                }
            } else if (in_level[a] || in_level[b]) && bounds.meet(a, b) {
                beside[a] = true;
                beside[b] = true;
            }
        }
        if crossing > alongside {
            for &k in &all {
                let height = (bounds.hi[k] - bounds.lo[k]) * CROSSED_SLOPE;
                if height > tall[r] {
                    tall[r] = height;
                }
            }
        } else {
            // With them go the short pieces that could cross one of them, so that each has its
            // place among the levels and crosses none.
            let mut members: Vec<usize> =
                all.iter().copied().filter(|&k| in_level[k] || (!wide[k] && beside[k])).collect();
            lay(&bounds, track, levels, &mut members, curved);
            track_count[r] = members.iter().map(|&k| levels[k]).max().unwrap_or(0);
        }
        for &k in &all {
            in_level[k] = false;
            beside[k] = false;
        }
    }
}

/// `sep` is the room kept between bends of twin edges, or 0 to drop those as well.
fn straighten(
    g: &Graph,
    xs: &mut [f64],
    empty: &[bool],
    first_dummy: &[Option<usize>],
    span: &[usize],
    sep: f64,
    on_line: &mut [bool],
) {
    let mut want = vec![0.0; xs.len()];
    // The points that each bend's edge runs between, across the ranks that hold only bends.
    let mut from = vec![0.0; xs.len()];
    let mut to = vec![0.0; xs.len()];
    for (ei, d0) in first_dummy.iter().enumerate() {
        let Some(d0) = *d0 else {
            continue;
        };
        let end = d0 + span[ei] - 1;
        // A bend's rank is its place in the run, counted from the rank after the edge's first
        // node.
        let base = g.rank[d0];
        let mut d = d0;
        while d < end {
            if !empty[base + d - d0] {
                d += 1;
                continue;
            }
            let mut last = d;
            while last + 1 < end && empty[base + last + 1 - d0] {
                last += 1;
            }
            let above = g.pred_e[g.pred_start[d]];
            let below = g.succ_e[g.succ_start[last]];
            let x0 = xs[g.ef[above]] + g.efd[above];
            let x1 = xs[g.et[below]] + g.etd[below];
            let steps = float(last - d + 2);
            for k in d..=last {
                want[k] = x0 + ((x1 - x0) * float(k - d + 1)) / steps;
                from[k] = x0;
                to[k] = x1;
            }
            d = last + 1;
        }
    }

    // Nothing in such a rank is in a bend's way, so each one goes onto its line and out of the
    // route. Only twins stay, a little apart around the line.
    let mut twins = Vec::new();
    let mut row = Vec::new();
    for r in 1..g.max_rank {
        if !empty[r] {
            continue;
        }
        row.clear();
        row.extend_from_slice(&g.order[g.layer_start[r]..g.layer_start[r + 1]]);
        row.sort_by(|&a, &b| cmp(from[a], from[b]).then(cmp(to[a], to[b])).then(a.cmp(&b)));
        let mut i = 0;
        while i < row.len() {
            twins.clear();
            let mut j = i;
            while j < row.len() && (from[row[j]] - from[row[i]]).abs() < TWIN && (to[row[j]] - to[row[i]]).abs() < TWIN
            {
                twins.push(row[j]);
                j += 1;
            }
            // The twins keep the order the rank gave them, so two edges do not swap sides.
            twins.sort_by_key(|&d| g.pos[d]);
            let middle = float(twins.len() - 1) / 2.0;
            for (k, &d) in twins.iter().enumerate() {
                xs[d] = want[d] + (float(k) - middle) * sep;
                if twins.len() == 1 || sep == 0.0 {
                    on_line[d] = true;
                }
            }
            i = j;
        }
    }
}

/// Drops bends whose edge clears every label anyway, so the edge turns in the whole height between
/// the neighbouring ranks.
fn past_labels(
    g: &Graph,
    xs: &mut [f64],
    first_dummy: &[Option<usize>],
    span: &[usize],
    clear: f64,
    on_line: &mut [bool],
) {
    let mut labelled = vec![false; g.max_rank + 1];
    let mut any = false;
    for r in 1..g.max_rank {
        let mut labels = false;
        let mut others = false;
        for &v in &g.order[g.layer_start[r]..g.layer_start[r + 1]] {
            if g.kind[v] == Kind::Label {
                labels = true;
            } else if g.kind[v] != Kind::Dummy {
                others = true;
            }
        }
        if labels && !others {
            labelled[r] = true;
            any = true;
        }
    }
    if !any {
        return;
    }
    for (ei, d0) in first_dummy.iter().enumerate() {
        let Some(d0) = *d0 else {
            continue;
        };
        let end = d0 + span[ei] - 1;
        for d in d0..end {
            if g.kind[d] != Kind::Dummy || !labelled[g.rank[d]] {
                continue;
            }
            // The points on either side that the edge is held at, past bends already left out.
            let mut first = d;
            let mut last = d;
            while first > d0 && on_line[first - 1] {
                first -= 1;
            }
            while last + 1 < end && on_line[last + 1] {
                last += 1;
            }
            let above = g.pred_e[g.pred_start[first]];
            let below = g.succ_e[g.succ_start[last]];
            let from = xs[g.ef[above]] + g.efd[above];
            let to = xs[g.et[below]] + g.etd[below];
            let lo = from.min(to) - clear;
            let hi = from.max(to) + clear;
            let r = g.rank[d];
            let free = g.order[g.layer_start[r]..g.layer_start[r + 1]].iter().all(|&label| {
                g.kind[label] != Kind::Label || xs[label] + g.w[label] / 2.0 <= lo || xs[label] - g.w[label] / 2.0 >= hi
            });
            if !free {
                continue;
            }
            on_line[d] = true;
            // The bends left out between the two points lie on the line between them.
            let steps = float(last - first + 2);
            for k in first..=last {
                xs[k] = from + ((to - from) * float(k - first + 1)) / steps;
            }
        }
    }
}

/// Reusable buffers for counting crossings.
struct Counter {
    /// With offsets, each node's segments out in the order of their offsets.
    leaving: Vec<usize>,
    /// With offsets, whether a node's segments out leave it at more than one offset.
    mixed: Vec<bool>,
    /// With offsets, each segment's place along its head's side, set rank by rank.
    place: Option<Vec<usize>>,
    /// With offsets, each segment's place among the offsets that its head's segments in arrive
    /// at.
    place_in: Vec<usize>,
    /// With offsets, how many offsets each node's segments in arrive at.
    places: Vec<usize>,
    /// Each segment's head place, rank by rank.
    targets: Vec<usize>,
    /// Accumulation tree.
    tree: Vec<u32>,
}

impl Counter {
    /// Places for edges reaching a node at different offsets don't depend on node order, so they
    /// are worked out once.
    #[expect(clippy::float_cmp, reason = "Pele compares offsets exactly")]
    fn new(g: &Graph, widest: usize) -> Self {
        let segments = g.ef.len();
        let mut counter = Counter {
            leaving: Vec::new(),
            mixed: Vec::new(),
            place: None,
            place_in: Vec::new(),
            places: Vec::new(),
            targets: vec![0; segments],
            tree: Vec::new(),
        };
        if g.offsets {
            let mut arriving = g.pred_e.clone();
            let mut leaving = g.succ_e.clone();
            let mut place_in = vec![0; segments];
            let mut places = vec![0; g.n];
            let mut mixed = vec![false; g.n];
            for v in 0..g.n {
                places[v] = 1;
                let (from, to) = (g.pred_start[v], g.pred_start[v + 1]);
                if by_offset(&mut arriving[from..to], &g.etd) {
                    for k in from + 1..to {
                        places[v] += usize::from(g.etd[arriving[k]] != g.etd[arriving[k - 1]]);
                        place_in[arriving[k]] = places[v] - 1;
                    }
                }
                if by_offset(&mut leaving[g.succ_start[v]..g.succ_start[v + 1]], &g.efd) {
                    mixed[v] = true;
                }
            }
            counter.leaving = leaving;
            counter.mixed = mixed;
            counter.place = Some(vec![0; segments]);
            counter.place_in = place_in;
            counter.places = places;
        }
        let size = if g.offsets { widest + segments } else { widest }.next_power_of_two();
        counter.tree = vec![0; 2 * size];
        counter
    }
}

/// Sorts `list` by `dx` if its segments do not all have the same offset, and says whether it did.
#[expect(clippy::float_cmp, reason = "Pele compares offsets exactly")]
fn by_offset(list: &mut [usize], dx: &[f64]) -> bool {
    let Some(&first) = list.first() else {
        return false;
    };
    if list.iter().all(|&k| dx[k] == dx[first]) {
        return false;
    }
    list.sort_by(|&a, &b| cmp(dx[a], dx[b]));
    true
}

/// Sorts `targets` by insertion within each run of `leaving` segments that share an offset in `dx`.
#[expect(clippy::float_cmp, reason = "Pele compares offsets exactly")]
fn sort_within_offsets(targets: &mut [usize], leaving: &[usize], dx: &[f64]) {
    for a in 1..targets.len() {
        let item = targets[a];
        let offset = dx[leaving[a]];
        let mut b = a;
        while b > 0 && dx[leaving[b - 1]] == offset && targets[b - 1] > item {
            targets[b] = targets[b - 1];
            b -= 1;
        }
        targets[b] = item;
    }
}

/// Counts the crossings between every two neighbouring ranks.
fn count_crossings(g: &Graph, c: &mut Counter) -> u64 {
    let Counter { leaving, mixed, place, place_in, places, targets, tree } = c;
    let ls = &g.layer_start;
    let mut total = 0_u64;
    for r in 0..g.max_rank {
        let south_len = if let Some(place) = place.as_mut() {
            let mut next = 0;
            for &v in &g.order[ls[r + 1]..ls[r + 2]] {
                for &e in &g.pred_e[g.pred_start[v]..g.pred_start[v + 1]] {
                    place[e] = next + place_in[e];
                }
                next += places[v];
            }
            next
        } else {
            ls[r + 2] - ls[r + 1]
        };
        if south_len < 2 {
            continue;
        }
        let mut t = 0;
        for &v in &g.order[ls[r]..ls[r + 1]] {
            let from = g.succ_start[v];
            let to = g.succ_start[v + 1];
            let t0 = t;
            for k in from..to {
                targets[t] = place.as_ref().map_or(g.pos[g.et[g.succ_e[k]]], |place| place[leaving[k]]);
                t += 1;
            }
            if t - t0 < 2 {
                continue;
            }
            if place.is_some() && mixed[v] {
                // Edges that leave at one offset are sorted by where they go, so that ends they
                // share do not count as crossings.
                sort_within_offsets(&mut targets[t0..t], &leaving[from..to], &g.efd);
            } else {
                targets[t0..t].sort_unstable();
            }
        }
        if t < 2 {
            continue;
        }
        let leaves = south_len.next_power_of_two();
        tree[..2 * leaves].fill(0);
        for &target in &targets[..t] {
            let mut i = target + leaves;
            tree[i] += 1;
            while i > 1 {
                if i & 1 == 0 {
                    total += u64::from(tree[i + 1]);
                }
                i >>= 1;
                tree[i] += 1;
            }
        }
    }
    total
}

/// Buffers for keeping the members of each group side by side within a rank.
struct Arrange {
    /// How many groups hold each group, itself included.
    depth: Vec<usize>,
    /// Where in `order` each group's first member in the rank is.
    first: Vec<usize>,
    /// How many members of each group the rank holds.
    count: Vec<usize>,
    /// The sum of the keys of each group's members in the rank.
    sum: Vec<f64>,
}

impl Arrange {
    /// Buffers for the groups of `g`.
    fn new(g: &Graph) -> Self {
        let groups = g.group_parent.len();
        let mut depth = vec![0; groups];
        for (gr, d) in depth.iter_mut().enumerate() {
            let mut p = Some(gr);
            while let Some(at) = p {
                *d += 1;
                p = g.group_parent[at];
            }
        }
        Arrange { depth, first: vec![0; groups], count: vec![0; groups], sum: vec![0.0; groups] }
    }
}

/// Two nodes order as their holders inside the innermost group holding both; a group by its
/// members' mean key, ties by which comes first.
#[expect(clippy::many_single_char_names, reason = "names mirror Pele's layered.ts for side-by-side review")]
fn arrange(g: &mut Graph, a: &mut Arrange, r: usize, key: &[f64]) {
    let Some(grp) = g.grp.as_ref() else {
        return;
    };
    let parent = &g.group_parent;
    let n = g.n;
    let s = g.layer_start[r];
    let e = g.layer_start[r + 1];
    for &v in &g.order[s..e] {
        let mut gr = grp[v];
        while let Some(at) = gr {
            a.sum[at] = 0.0;
            a.count[at] = 0;
            gr = parent[at];
        }
    }
    for i in s..e {
        let v = g.order[i];
        let mut gr = grp[v];
        while let Some(at) = gr {
            if a.count[at] == 0 {
                a.first[at] = i;
            }
            a.sum[at] += key[v];
            a.count[at] += 1;
            gr = parent[at];
        }
    }
    // Groups take the items from `n` on, one for each.
    let value = |item: usize| if item >= n { a.sum[item - n] / float(a.count[item - n]) } else { key[item] };
    let first = |item: usize| if item >= n { a.first[item - n] } else { s + g.pos[item] };
    let depth = |gr: Option<usize>| gr.map_or(0, |gr| a.depth[gr]);
    let compare = |&x: &usize, &y: &usize| {
        let (mut ix, mut iy) = (x, y);
        let (mut cx, mut cy) = (grp[x], grp[y]);
        let (mut dx, mut dy) = (depth(cx), depth(cy));
        while dx > dy
            && let Some(at) = cx
        {
            ix = n + at;
            cx = parent[at];
            dx -= 1;
        }
        while dy > dx
            && let Some(at) = cy
        {
            iy = n + at;
            cy = parent[at];
            dy -= 1;
        }
        while cx != cy
            && let (Some(ax), Some(ay)) = (cx, cy)
        {
            ix = n + ax;
            cx = parent[ax];
            iy = n + ay;
            cy = parent[ay];
        }
        cmp(value(ix), value(iy)).then(first(ix).cmp(&first(iy)))
    };
    let mut row = g.order[s..e].to_vec();
    row.sort_by(compare);
    g.order[s..e].copy_from_slice(&row);
    for i in s..e {
        g.pos[g.order[i]] = i - s;
    }
}

/// With groups, a node without neighbours in the rank it looks to keeps its relative place in its
/// own rank.
#[expect(clippy::many_single_char_names, reason = "names mirror Pele's layered.ts for side-by-side review")]
#[expect(clippy::float_cmp, reason = "Pele marks nodes without neighbours with exactly -1")]
fn sweep(
    g: &mut Graph,
    nodes: &[LNode],
    bary: &mut [f64],
    moving: &mut [usize],
    groups: &mut Arrange,
    down: bool,
    bias_right: bool,
) {
    for step in 1..=g.max_rank {
        let r = if down { step } else { g.max_rank - step };
        if g.fixed[r] {
            continue;
        }
        let s = g.layer_start[r];
        let e = g.layer_start[r + 1];
        let mut movable = 0;
        for i in s..e {
            let v = g.order[i];
            let pin = if v < g.real { nodes[v].pin } else { 0.0 };
            if pin != 0.0 {
                bary[v] = pin * 1e9;
                moving[movable] = v;
                movable += 1;
                continue;
            }
            let (start, list, other, other_dx) = if down {
                (&g.pred_start, &g.pred_e, &g.ef, &g.efd)
            } else {
                (&g.succ_start, &g.succ_e, &g.et, &g.etd)
            };
            let from = start[v];
            let to = start[v + 1];
            if from == to && g.grp.is_some() {
                let ls = &g.layer_start;
                let across = if down { ls[r] - ls[r - 1] } else { ls[r + 2] - ls[r + 1] };
                bary[v] = float((i - s) * across) / float(e - s);
                continue;
            }
            if from == to {
                bary[v] = -1.0;
                continue;
            }
            let mut sum = 0.0;
            for &k in &list[from..to] {
                let u = other[k];
                sum += float(g.pos[u]);
                if g.offsets && g.w[u] > 0.0 {
                    sum += other_dx[k] / g.w[u];
                }
            }
            bary[v] = sum / float(to - from);
            moving[movable] = v;
            movable += 1;
        }
        if g.grp.is_some() {
            arrange(g, groups, r, bary);
            continue;
        }
        if movable < 2 {
            continue;
        }
        let pos = &g.pos;
        moving[..movable].sort_by(|&a, &b| {
            let tie = if bias_right { pos[b].cmp(&pos[a]) } else { pos[a].cmp(&pos[b]) };
            cmp(bary[a], bary[b]).then(tie)
        });
        let mut k = 0;
        for i in s..e {
            if bary[g.order[i]] != -1.0 {
                g.order[i] = moving[k];
                k += 1;
            }
        }
        for i in s..e {
            g.pos[g.order[i]] = i - s;
        }
    }
}

/// Where segment `e` meets the rank above (`up`) or below, counted in places along it.
fn place_at(g: &Graph, e: usize, up: bool) -> f64 {
    let u = if up { g.ef[e] } else { g.et[e] };
    let dx = if up { g.efd[e] } else { g.etd[e] };
    if g.offsets && g.w[u] > 0.0 { float(g.pos[u]) + dx / g.w[u] } else { float(g.pos[u]) }
}

/// How often the edges of `a` and `b` cross, with `a` to the left of `b`.
#[expect(clippy::many_single_char_names, reason = "names mirror Pele's layered.ts for side-by-side review")]
fn crossings_between(g: &Graph, a: usize, b: usize) -> usize {
    let mut c = 0;
    for (start, list, up) in [(&g.pred_start, &g.pred_e, true), (&g.succ_start, &g.succ_e, false)] {
        for &k in &list[start[a]..start[a + 1]] {
            let x = place_at(g, k, up);
            c += list[start[b]..start[b + 1]].iter().filter(|&&j| x > place_at(g, j, up)).count();
        }
    }
    c
}

/// Swaps neighbouring nodes where that crosses less, which the barycenter sweeps can miss.
#[expect(clippy::float_cmp, reason = "Pele compares pins exactly")]
fn transpose(g: &mut Graph, nodes: &[LNode]) {
    let real = g.real;
    let pin = |v: usize| if v < real { nodes[v].pin } else { 0.0 };
    for _ in 0..8 {
        let mut improved = false;
        for r in 0..=g.max_rank {
            if g.fixed[r] {
                continue;
            }
            let s = g.layer_start[r];
            for i in s..g.layer_start[r + 1].saturating_sub(1) {
                let a = g.order[i];
                let b = g.order[i + 1];
                if pin(a) != pin(b) || g.grp.as_ref().is_some_and(|grp| grp[a] != grp[b]) {
                    continue;
                }
                if crossings_between(g, b, a) >= crossings_between(g, a, b) {
                    continue;
                }
                g.order[i] = b;
                g.order[i + 1] = a;
                g.pos[b] = i - s;
                g.pos[a] = i + 1 - s;
                improved = true;
            }
        }
        if !improved {
            break;
        }
    }
}

/// How many pairs of nodes in one rank are not in the order they were given.
fn out_of_order(g: &Graph) -> usize {
    let mut total = 0;
    for r in 0..=g.max_rank {
        let end = g.layer_start[r + 1];
        for i in g.layer_start[r]..end {
            if g.order[i] >= g.real {
                continue;
            }
            total += g.order[i + 1..end].iter().filter(|&&o| o < g.order[i]).count();
        }
    }
    total
}

/// Small graphs also try two sweep orders and a mirror image, keeping, among the fewest crossings,
/// the order closest to the given one. Returns crossings of the kept and the given order.
fn reduce_crossings(g: &mut Graph, nodes: &[LNode]) -> (u64, u64) {
    let widest = (0..=g.max_rank).map(|r| g.layer_start[r + 1] - g.layer_start[r]).max().unwrap_or(0);
    if widest < 2 {
        return (0, 0);
    }
    let mut counter = Counter::new(g, widest);

    let declared = count_crossings(g, &mut counter);
    let mut bary = vec![0.0; g.n];
    let mut moving = vec![0_usize; widest];
    let mut groups = Arrange::new(g);
    if g.grp.is_some() {
        let mut at = vec![0.0; g.n];
        for r in 0..=g.max_rank {
            let s = g.layer_start[r];
            for i in s..g.layer_start[r + 1] {
                at[g.order[i]] = float(i - s);
            }
            arrange(g, &mut groups, r, &at);
        }
    }
    let mut best = if g.grp.is_some() { count_crossings(g, &mut counter) } else { declared };
    if best == 0 {
        return (0, declared);
    }
    let mut best_order = g.order.clone();
    // An order has to cross less than both the grouped start and the order given.
    let start = best.min(declared);

    // The sweeps run twice from the same start, going down first and going up first. When both
    // cross as little, the one that keeps more nodes in their given order wins.
    let initial = g.order.clone();
    let small = g.n <= 600;
    let mut chosen = best_order.clone();
    let mut chosen_out = usize::MAX;
    for attempt in 0..if small { 2 } else { 1 } {
        if attempt > 0 {
            g.order.copy_from_slice(&initial);
            g.set_positions();
        }
        let mut found = start;
        let mut found_order = initial.clone();
        let mut stale = 0;
        let mut i = 0;
        while stale < 4 && i < MAX_SWEEPS {
            sweep(g, nodes, &mut bary, &mut moving, &mut groups, (i + attempt).is_multiple_of(2), i % 4 >= 2);
            let c = count_crossings(g, &mut counter);
            if c < found {
                found = c;
                found_order.copy_from_slice(&g.order);
                stale = 0;
                if c == 0 {
                    break;
                }
            }
            i += 1;
            stale += 1;
        }
        g.order.copy_from_slice(&found_order);
        if small && found > 0 {
            g.set_positions();
            transpose(g, nodes);
            let c = count_crossings(g, &mut counter);
            if c < found {
                found = c;
                found_order.copy_from_slice(&g.order);
            }
        }
        let out = if small { out_of_order(g) } else { 0 };
        if attempt == 0 || found < best || (found == best && out < chosen_out) {
            best = found;
            chosen = found_order;
            chosen_out = out;
        }
    }
    g.order.copy_from_slice(&chosen);
    g.set_positions();
    best_order.copy_from_slice(&chosen);
    // The grouped start may have been kept with more crossings than the order given.
    if g.grp.is_some() {
        best = count_crossings(g, &mut counter);
    }

    // A drawing and its mirror image cross as often too. Of those two, likewise.
    if !small || nodes.iter().any(|v| v.pin != 0.0) || chosen_out == 0 || g.fixed[0] || g.fixed[g.max_rank] {
        return (best, declared);
    }
    for r in 0..=g.max_rank {
        g.order[g.layer_start[r]..g.layer_start[r + 1]].reverse();
    }
    g.set_positions();
    if count_crossings(g, &mut counter) > best || out_of_order(g) >= chosen_out {
        g.order.copy_from_slice(&best_order);
    }
    (best, declared)
}

/// Half the room a node, bend, or port takes across the flow, with its share of the gap beside
/// it.
fn half_room(g: &Graph, opt: &LayeredOptions, v: usize) -> f64 {
    let sep = if g.kind[v] == Kind::Node { opt.node_sep } else { opt.edge_sep };
    g.w[v] / 2.0 + sep / 2.0
}

/// Marks the segments into `nodes` whose upper end lies outside `k0..=k1`, except those between two
/// bends.
fn mark_conflicts(g: &Graph, nodes: &[usize], k0: usize, k1: usize, conflict: &mut [bool]) {
    for &w in nodes {
        let w_dummy = is_dummy(g.kind[w]);
        for &e in &g.pred_e[g.pred_start[w]..g.pred_start[w + 1]] {
            let up = g.pos[g.ef[e]];
            if (up < k0 || k1 < up) && !(w_dummy && is_dummy(g.kind[g.ef[e]])) {
                conflict[e] = true;
            }
        }
    }
}

/// Brandes-Köpf horizontal coordinate assignment: four aligned layouts, balanced. Sorts each
/// node's segments by the place of their other ends, which later passes rely on.
#[expect(clippy::many_single_char_names, reason = "names mirror Pele's layered.ts for side-by-side review")]
fn position(g: &mut Graph, opt: &LayeredOptions) -> Vec<f64> {
    let n = g.n;
    let max_rank = g.max_rank;
    let segments = g.ef.len();
    let gap: Vec<f64> = (0..n).map(|i| half_room(g, opt, i)).collect();

    // Neighbours in left-to-right order, so the medians can be read off directly.
    let mut key = vec![0_usize; segments];
    for e in 0..segments {
        key[e] = g.pos[g.et[e]];
    }
    for v in 0..n {
        if g.succ_start[v + 1] - g.succ_start[v] > 1 {
            sort_range(&mut g.succ_e, g.succ_start[v], g.succ_start[v + 1], &key);
        }
    }
    for e in 0..segments {
        key[e] = g.pos[g.ef[e]];
    }
    for v in 0..n {
        if g.pred_start[v + 1] - g.pred_start[v] > 1 {
            sort_range(&mut g.pred_e, g.pred_start[v], g.pred_start[v + 1], &key);
        }
    }
    let g = &*g;

    // An edge between two real nodes may not cross a dummy-to-dummy segment; mark those that
    // would.
    let mut conflict = vec![false; segments];
    for r in 1..=max_rank {
        let prev_len = g.layer_start[r] - g.layer_start[r - 1];
        let s = g.layer_start[r];
        let end = g.layer_start[r + 1];
        let mut k0 = 0;
        let mut scan = s;
        for i in s..end {
            let v = g.order[i];
            let mut inner = None;
            if is_dummy(g.kind[v]) {
                let u = g.ef[g.pred_e[g.pred_start[v]]];
                if is_dummy(g.kind[u]) {
                    inner = Some(u);
                }
            }
            let k1 = inner.map_or(prev_len, |u| g.pos[u]);
            if inner.is_some() || i == end - 1 {
                mark_conflicts(g, &g.order[scan..=i], k0, k1, &mut conflict);
                scan = i + 1;
                k0 = k1;
            }
        }
    }

    let mut results: Vec<Vec<f64>> = Vec::with_capacity(4);
    let mut root = vec![0_usize; n];
    let mut align = vec![0_usize; n];
    // Offset of each node from its block's root, so that aligned edges meet at their
    // attachment points.
    let mut shift = vec![0.0; n];
    let mut e_from = vec![0_usize; n];
    let mut e_to = vec![0_usize; n];
    let mut e_w = vec![0.0; n];
    let mut indeg = vec![0_usize; n];
    let mut out_start = vec![0_usize; n + 1];
    let mut out_e = vec![0_usize; n];
    let mut fill = vec![0_usize; n];
    let mut topo = vec![0_usize; n];

    for variant in 0..4 {
        let up = variant < 2;
        let right = variant & 1 == 1;
        let (start, list, other, own_dx, other_dx) = if up {
            (&g.pred_start, &g.pred_e, &g.ef, &g.etd, &g.efd)
        } else {
            (&g.succ_start, &g.succ_e, &g.et, &g.efd, &g.etd)
        };
        for i in 0..n {
            root[i] = i;
            align[i] = i;
            shift[i] = 0.0;
        }

        for step in 0..=max_rank {
            let r = if up { step } else { max_rank - step };
            let s = g.layer_start[r];
            let end = g.layer_start[r + 1];
            let adjacent = if up { r.checked_sub(1) } else { Some(r + 1).filter(|&a| a <= max_rank) };
            let adjacent_last = adjacent.map_or(0, |a| signed(g.layer_start[a + 1] - g.layer_start[a]) - 1);
            let idx_of = |w: usize| if right { adjacent_last - signed(g.pos[w]) } else { signed(g.pos[w]) };
            let mut prev_idx: isize = -1;
            for o in 0..end - s {
                let i = if right { end - 1 - o } else { s + o };
                let v = g.order[i];
                let from = start[v];
                let d = start[v + 1] - from;
                if d == 0 || align[v] != v {
                    continue;
                }
                let lo = from + ((d - 1) >> 1);
                let hi = from + (d >> 1);
                let medians = if right { [hi, lo] } else { [lo, hi] };
                let count = if lo == hi { 1 } else { 2 };
                let found =
                    medians[..count].iter().map(|&k| list[k]).find(|&e| prev_idx < idx_of(other[e]) && !conflict[e]);
                let Some(e) = found else {
                    continue;
                };
                let w = other[e];
                align[w] = v;
                root[v] = root[w];
                align[v] = root[v];
                shift[v] = shift[w] + other_dx[e] - own_dx[e];
                prev_idx = idx_of(w);
            }
        }

        let mut block_edges = 0;
        indeg.fill(0);
        out_start.fill(0);
        for r in 0..=max_rank {
            let s = g.layer_start[r];
            let end = g.layer_start[r + 1];
            for i in s + 1..end {
                let (a, b) = if right { (g.order[i], g.order[i - 1]) } else { (g.order[i - 1], g.order[i]) };
                let sep = gap[a] + gap[b];
                e_from[block_edges] = root[a];
                e_to[block_edges] = root[b];
                e_w[block_edges] = if right { sep - shift[a] + shift[b] } else { sep + shift[a] - shift[b] };
                indeg[root[b]] += 1;
                out_start[root[a] + 1] += 1;
                block_edges += 1;
            }
        }
        for i in 0..n {
            out_start[i + 1] += out_start[i];
        }
        fill.copy_from_slice(&out_start[..n]);
        for e in 0..block_edges {
            out_e[fill[e_from[e]]] = e;
            fill[e_from[e]] += 1;
        }

        let mut x = vec![0.0; n];
        let mut count = 0;
        for i in 0..n {
            if root[i] == i && indeg[i] == 0 {
                topo[count] = i;
                count += 1;
            }
        }
        let mut q = 0;
        while q < count {
            let v = topo[q];
            q += 1;
            for &e in &out_e[out_start[v]..out_start[v + 1]] {
                let w = e_to[e];
                if x[v] + e_w[e] > x[w] {
                    x[w] = x[v] + e_w[e];
                }
                indeg[w] -= 1;
                if indeg[w] == 0 {
                    topo[count] = w;
                    count += 1;
                }
            }
        }
        for &v in topo[..count].iter().rev() {
            let mut min = f64::INFINITY;
            for &e in &out_e[out_start[v]..out_start[v + 1]] {
                let cand = x[e_to[e]] - e_w[e];
                if cand < min {
                    min = cand;
                }
            }
            if min != f64::INFINITY && min > x[v] {
                x[v] = min;
            }
        }
        results.push((0..n).map(|i| (if right { -x[root[i]] } else { x[root[i]] }) + shift[i]).collect());
    }

    let mut narrowest = 0;
    let mut best_width = f64::INFINITY;
    let mut mins = [0.0; 4];
    let mut maxs = [0.0; 4];
    for (k, xs) in results.iter().enumerate() {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for i in 0..n {
            let half = g.w[i] / 2.0;
            if xs[i] - half < lo {
                lo = xs[i] - half;
            }
            if xs[i] + half > hi {
                hi = xs[i] + half;
            }
        }
        mins[k] = lo;
        maxs[k] = hi;
        if hi - lo < best_width {
            best_width = hi - lo;
            narrowest = k;
        }
    }
    for (k, xs) in results.iter_mut().enumerate() {
        let delta = if k & 1 == 0 { mins[narrowest] - mins[k] } else { maxs[narrowest] - maxs[k] };
        if delta != 0.0 {
            for x in xs.iter_mut() {
                *x += delta;
            }
        }
    }

    (0..n)
        .map(|i| {
            let mut a = results[0][i];
            let mut b = results[1][i];
            let mut c = results[2][i];
            let mut d = results[3][i];
            if a > b {
                mem::swap(&mut a, &mut b);
            }
            if c > d {
                mem::swap(&mut c, &mut d);
            }
            if a > c {
                mem::swap(&mut a, &mut c);
            }
            if b > d {
                mem::swap(&mut b, &mut d);
            }
            if b > c {
                mem::swap(&mut b, &mut c);
            }
            f64::midpoint(b, c)
        })
        .collect()
}

#[cfg(test)]
mod tests {

    use super::Groups;
    use super::Kind;
    use super::LNode;
    use super::LayeredOptions;
    use super::layered;
    use super::layered_with;
    use super::ledge;
    use super::lnode;
    use super::sort_within_offsets;

    #[test]
    fn sorts_targets_only_within_runs_of_one_offset() {
        let mut targets = vec![5, 2, 9, 1, 0, 7];
        let leaving = [3, 2, 1, 0, 4, 5];
        let dx = [10.0, 0.0, 0.0, 0.0, 10.0, 10.0];
        sort_within_offsets(&mut targets, &leaving, &dx);
        assert_eq!(targets, [2, 5, 9, 0, 1, 7]);
    }

    fn options() -> LayeredOptions {
        LayeredOptions { edge_sep: 16.0, node_sep: 40.0, port_sep: 20.0, rank_sep: 48.0, ..LayeredOptions::default() }
    }

    #[test]
    #[expect(clippy::float_cmp, reason = "ranks are whole numbers")]
    fn orders_groups_side_by_side_and_counts_the_crossings_of_that_order() {
        let mut nodes = vec![lnode(40.0, 40.0, Kind::Node); 6];
        let of = vec![Some(0), Some(1), Some(0), None, Some(0), None];
        let mut edges = vec![
            ledge(0, 4, 1, 0.0, 0.0),
            ledge(1, 4, 1, 0.0, 0.0),
            ledge(2, 5, 1, 0.0, 0.0),
            ledge(3, 4, 1, 0.0, 0.0),
            ledge(3, 5, 1, 0.0, 0.0),
        ];
        let groups = Groups { of: of.clone(), parent: vec![None, None] };
        let result = layered_with(&mut nodes, &mut edges, &options(), Some(&groups), true);
        // Points are `rank, place` pairs.
        let mut pieces = Vec::new();
        for e in &edges {
            for k in (2..e.points.len()).step_by(2) {
                pieces.push((e.points[k - 2], e.points[k - 1], e.points[k + 1]));
            }
        }
        let mut crossed = 0;
        for i in 0..pieces.len() {
            for j in i + 1..pieces.len() {
                let (r, a0, a1) = pieces[i];
                let (s, b0, b1) = pieces[j];
                if r == s && (a0 - b0) * (a1 - b1) < 0.0 {
                    crossed += 1;
                }
            }
        }
        assert_eq!(result.crossings, crossed);
        for i in 0..nodes.len() {
            for j in 0..nodes.len() {
                if of[i].is_none() || of[j] != of[i] || nodes[i].rank != nodes[j].rank || nodes[i].x >= nodes[j].x {
                    continue;
                }
                for k in 0..nodes.len() {
                    let between = nodes[k].rank == nodes[i].rank && nodes[k].x > nodes[i].x && nodes[k].x < nodes[j].x;
                    assert!(!(between && of[k] != of[i]), "node {k} between {i} and {j}");
                }
            }
        }
    }

    #[test]
    fn lays_out_a_single_node_at_its_own_size() {
        let mut nodes = vec![lnode(30.0, 20.0, Kind::Node)];
        let result = layered(&mut nodes, &mut [], &options());
        assert_eq!((result.width, result.height), (30.0, 20.0));
        assert_eq!((nodes[0].x, nodes[0].y, nodes[0].rank), (15.0, 10.0, 0));
    }

    #[test]
    fn ignores_groups_that_hold_themselves() {
        let mut nodes = vec![lnode(40.0, 40.0, Kind::Node); 3];
        let mut edges = vec![ledge(0, 1, 1, 0.0, 0.0), ledge(0, 2, 1, 0.0, 0.0)];
        let groups = Groups { of: vec![Some(0), Some(1), Some(0)], parent: vec![Some(1), Some(0)] };
        let result = layered_with(&mut nodes, &mut edges, &options(), Some(&groups), true);
        assert_eq!(result.crossings, 0);
        assert!(nodes.iter().all(|v| v.x.is_finite()));
    }

    #[test]
    fn keeps_the_order_of_fully_hinted_ports() {
        // Three start ports whose hints reverse the order their edges were declared in.
        let mut nodes = vec![lnode(40.0, 40.0, Kind::Node); 3];
        for hint in [3.0, 2.0, 1.0] {
            nodes.push(LNode { hint, ..lnode(0.0, 0.0, Kind::StartPort) });
        }
        let mut edges = (0..3).map(|i| ledge(i + 3, i, 1, 0.0, 0.0)).collect::<Vec<_>>();
        layered(&mut nodes, &mut edges, &options());
        assert!(nodes[5].x < nodes[4].x && nodes[4].x < nodes[3].x);
    }
}
