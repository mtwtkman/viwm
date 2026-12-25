use smithay::utils::{Logical, Rectangle};

pub(crate) type TileRect = Rectangle<i32, Logical>;

/// Keep the logical split tree intact. Trim only the trailing side of an
/// internal divider so the two windows share a single pixel of clearance.
pub(crate) fn inset_internal_edges(mut tile: TileRect, bounds: TileRect) -> TileRect {
    if tile.size.w > 1 && tile.loc.x + tile.size.w < bounds.loc.x + bounds.size.w {
        tile.size.w -= 1;
    }
    if tile.size.h > 1 && tile.loc.y + tile.size.h < bounds.loc.y + bounds.size.h {
        tile.size.h -= 1;
    }
    tile
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Direction {
    Left,
    Down,
    Up,
    Right,
}

impl Direction {
    fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::X,
            Self::Up | Self::Down => Axis::Y,
        }
    }

    fn before(self) -> bool {
        matches!(self, Self::Left | Self::Up)
    }

    pub(crate) fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Up => Self::Down,
            Self::Down => Self::Up,
        }
    }
}

pub(crate) fn neighbor<'a, T: PartialEq>(
    placements: &'a [(T, TileRect)],
    focused: Option<&T>,
    direction: Direction,
) -> Option<&'a T> {
    let Some((_, origin)) = placements.iter().find(|(tile, _)| Some(tile) == focused) else {
        return placements.first().map(|(tile, _)| tile);
    };
    rank_neighbors(placements, *origin, direction, 0, None, focused)
}

/// A directional target in another coordinate space, ranked from the
/// source tile rather than an arbitrary remembered target on that output.
pub(crate) fn neighbor_from<'a, T: PartialEq>(
    placements: &'a [(T, TileRect)],
    origin: TileRect,
    direction: Direction,
    preferred: Option<&T>,
) -> Option<&'a T> {
    rank_neighbors(placements, origin, direction, 0, preferred, None)
}

/// Choose an entry-edge tile on the destination output. The edge takes
/// priority over perpendicular alignment, then prefer the aligned tile
/// closest to the source center. Focus history must not affect a move.
pub(crate) fn entry_neighbor<T>(
    placements: &[(T, TileRect)],
    origin: TileRect,
    direction: Direction,
) -> Option<&T> {
    placements
        .iter()
        .min_by_key(|(_, tile)| {
            let (x, y) = (i64::from(tile.loc.x), i64::from(tile.loc.y));
            let (w, h) = (i64::from(tile.size.w), i64::from(tile.size.h));
            let edge = match direction {
                Direction::Right => x,
                Direction::Left => -(x + w),
                Direction::Down => y,
                Direction::Up => -(y + h),
            };
            let (a, b) = match direction.axis() {
                Axis::X => ((i64::from(origin.loc.y), i64::from(origin.size.h)), (y, h)),
                Axis::Y => ((i64::from(origin.loc.x), i64::from(origin.size.w)), (x, w)),
            };
            let off_axis = a.0.max(b.0) >= (a.0 + a.1).min(b.0 + b.1);
            let offset = (2 * a.0 + a.1 - 2 * b.0 - b.1).abs();
            (edge, off_axis, offset)
        })
        .map(|(tile, _)| tile)
}

fn rank_neighbors<'a, T: PartialEq>(
    placements: &'a [(T, TileRect)],
    origin: TileRect,
    direction: Direction,
    wrap_span: i64,
    preferred: Option<&T>,
    focused: Option<&T>,
) -> Option<&'a T> {
    placements
        .iter()
        .filter_map(|(tile, rect)| {
            neighbor_rank(origin, *rect, direction, wrap_span).map(|rank| (rank, tile))
        })
        // History resolves an ambiguous boundary, but never beats alignment
        // or the nearest edge. Without history, keep the geometric ranking.
        .min_by_key(|((off_axis, distance, offset), tile)| {
            (
                *off_axis,
                *distance,
                Some(*tile) != preferred,
                *offset,
                Some(*tile) != focused,
            )
        })
        .map(|(_, tile)| tile)
}

/// Focus advances normally first. At a boundary, rank tiles as if the
/// current page repeated immediately beyond that edge. Including the origin
/// prevents a full-width/height tile from jumping sideways across its own axis.
pub(crate) fn focus_neighbor<'a, T: PartialEq>(
    placements: &'a [(T, TileRect)],
    focused: Option<&T>,
    direction: Direction,
    preferred: Option<&T>,
) -> Option<&'a T> {
    let Some((_, origin)) = placements.iter().find(|(tile, _)| Some(tile) == focused) else {
        return placements.first().map(|(tile, _)| tile);
    };
    if let Some(next) = rank_neighbors(placements, *origin, direction, 0, preferred, focused) {
        return Some(next);
    }
    let interval = |rect: TileRect| {
        let (start, length) = match direction {
            Direction::Left | Direction::Right => (rect.loc.x, rect.size.w),
            Direction::Up | Direction::Down => (rect.loc.y, rect.size.h),
        };
        (i64::from(start), i64::from(start) + i64::from(length))
    };
    let (mut start, mut end) = interval(*origin);
    for (_, rect) in placements {
        let (lo, hi) = interval(*rect);
        start = start.min(lo);
        end = end.max(hi);
    }
    if end <= start {
        return None;
    }
    rank_neighbors(
        placements,
        *origin,
        direction,
        end - start,
        preferred,
        focused,
    )
    .filter(|tile| Some(*tile) != focused)
}

fn neighbor_rank(
    origin: TileRect,
    target: TileRect,
    direction: Direction,
    wrap_span: i64,
) -> Option<(bool, i64, i64)> {
    let intervals = |rect: TileRect| {
        let (x, y) = (i64::from(rect.loc.x), i64::from(rect.loc.y));
        (
            (x, x + i64::from(rect.size.w)),
            (y, y + i64::from(rect.size.h)),
        )
    };
    let (ox, oy) = intervals(origin);
    let (tx, ty) = intervals(target);
    let (distance, a, b) = match direction {
        Direction::Left => (ox.0 - tx.1, oy, ty),
        Direction::Right => (tx.0 - ox.1, oy, ty),
        Direction::Up => (oy.0 - ty.1, ox, tx),
        Direction::Down => (ty.0 - oy.1, ox, tx),
    };
    let distance = distance + wrap_span;
    if distance < 0 {
        return None;
    }
    let off_axis = a.0.max(b.0) >= a.1.min(b.1);
    let offset = ((a.0 + a.1) - (b.0 + b.1)).abs();
    Some((off_axis, distance, offset))
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Layout<T> {
    Empty,
    Leaf(T),
    Split {
        axis: Axis,
        first_ratio: SplitRatio,
        first: Box<Self>,
        second: Box<Self>,
    },
}

/// Exact fractions allow three or more parallel tiles to be equalized
/// without quantizing a third to 33 percent. Manual resizing still steps
/// by five percentage points of the affected parent split.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct SplitRatio {
    first: u32,
    total: u32,
}

impl SplitRatio {
    const HALF: Self = Self { first: 1, total: 2 };

    fn cut(self, length: i32) -> i32 {
        if length > 1 {
            ((i64::from(length) * i64::from(self.first) / i64::from(self.total)) as i32)
                .clamp(1, length - 1)
        } else {
            0
        }
    }

    fn nudge(&mut self, percentage_points: i32) -> bool {
        const SCALE: i64 = 10_000;
        let current = ((i64::from(self.first) * SCALE + i64::from(self.total) / 2)
            / i64::from(self.total)) as i32;
        // Equalizing a long row can legitimately produce a ratio below 20%.
        // Preserve it, allowing motion towards (not further away from) the
        // existing manual resize limits without a sudden snap.
        let next = (current + percentage_points * 100).clamp(current.min(2000), current.max(8000));
        if next == current {
            return false;
        }
        *self = Self {
            first: next as u32,
            total: SCALE as u32,
        };
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Axis {
    X,
    Y,
}

impl Axis {
    fn split(&self, rect: TileRect, first_ratio: SplitRatio) -> (TileRect, TileRect) {
        let mut first = rect;
        let mut second = rect;
        match self {
            Self::X => {
                let cut = first_ratio.cut(rect.size.w);
                first.size.w = cut.max(1);
                second.loc.x += cut;
                second.size.w -= cut;
            }
            Self::Y => {
                let cut = first_ratio.cut(rect.size.h);
                first.size.h = cut.max(1);
                second.loc.y += cut;
                second.size.h -= cut;
            }
        }
        (first, second)
    }
}

impl<T> Layout<T> {
    /// Preserve topology and exact divider ratios without retaining Window
    /// objects (and their renderer resources) in an on-demand snapshot.
    pub(crate) fn map<U>(&self, map: &mut impl FnMut(&T) -> U) -> Layout<U> {
        match self {
            Self::Empty => Layout::Empty,
            Self::Leaf(item) => Layout::Leaf(map(item)),
            Self::Split {
                axis,
                first_ratio,
                first,
                second,
            } => Layout::Split {
                axis: *axis,
                first_ratio: *first_ratio,
                first: Box::new(first.map(map)),
                second: Box::new(second.map(map)),
            },
        }
    }
}

impl<T: Clone + PartialEq> Layout<T> {
    pub(crate) fn find(&self, matches: &impl Fn(&T) -> bool) -> Option<&T> {
        match self {
            Self::Leaf(tile) => matches(tile).then_some(tile),
            Self::Split { first, second, .. } => {
                first.find(matches).or_else(|| second.find(matches))
            }
            Self::Empty => None,
        }
    }

    pub(crate) fn last(&self) -> Option<&T> {
        match self {
            Self::Empty => None,
            Self::Leaf(item) => Some(item),
            Self::Split { second, .. } => second.last(),
        }
    }

    fn first(&self) -> Option<&T> {
        match self {
            Self::Empty => None,
            Self::Leaf(item) => Some(item),
            Self::Split { first, .. } => first.first(),
        }
    }

    /// Focus a leaf at the edge of the branch that will fill the removed slot.
    pub(crate) fn close_neighbor(&self, item: &T) -> Option<&T> {
        let Self::Split { first, second, .. } = self else {
            return None;
        };
        if matches!(&**first, Self::Leaf(leaf) if leaf == item) {
            return second.first();
        }
        if matches!(&**second, Self::Leaf(leaf) if leaf == item) {
            return first.last();
        }
        first
            .close_neighbor(item)
            .or_else(|| second.close_neighbor(item))
    }

    pub(crate) fn insert(
        &mut self,
        item: T,
        focused: Option<&T>,
        bounds: TileRect,
        axis: Option<Axis>,
    ) {
        if focused.is_some_and(|target| self.split_leaf(target, &item, bounds, axis, false)) {
            return;
        }
        if let Some(last) = self.last().cloned() {
            self.split_leaf(&last, &item, bounds, axis, false);
        } else {
            *self = Self::Leaf(item);
        }
    }

    /// Insert on the specified edge of the target tile with an explicit
    /// axis. Unlike a new app, directional moves never infer a split axis
    /// from the destination aspect ratio or consume a pending launch split.
    pub(crate) fn insert_at_edge(
        &mut self,
        item: T,
        target: Option<&T>,
        bounds: TileRect,
        side: Direction,
    ) {
        if let Some(target) = target {
            if self.split_leaf(target, &item, bounds, Some(side.axis()), side.before()) {
                return;
            }
        }
        // Empty output, or a stale target: pick the actual entering edge.
        let fallback = entry_neighbor(&self.placements(bounds), bounds, side.opposite()).cloned();
        if let Some(target) = fallback {
            self.split_leaf(&target, &item, bounds, Some(side.axis()), side.before());
        } else {
            *self = Self::Leaf(item);
        }
    }

    /// Move across a local divider without exchanging tiles of different
    /// perpendicular spans. Exchanging such leaves moves an entire logical
    /// row/column into the wrong branch, so a subsequent removal can collapse
    /// an unrelated divider. Reparent only the moving leaf instead. Equal
    /// spans retain the existing swap semantics and their exact ratios.
    pub(crate) fn move_toward(
        &mut self,
        item: &T,
        target: &T,
        bounds: TileRect,
        origin: TileRect,
        destination: TileRect,
        direction: Direction,
    ) {
        if item == target {
            return;
        }
        let same_span = match direction.axis() {
            Axis::X => origin.loc.y == destination.loc.y && origin.size.h == destination.size.h,
            Axis::Y => origin.loc.x == destination.loc.x && origin.size.w == destination.size.w,
        };
        if same_span {
            self.swap_leaves(item, target);
        } else {
            self.remove(item);
            self.insert_at_edge(item.clone(), Some(target), bounds, direction);
        }
    }

    /// When there is no neighbor in the requested direction (on this
    /// output or another), promote the moving leaf to an outer row/column.
    /// The remaining tree becomes the opposite side of the new divider,
    /// retaining all its internal split axes, order and ratios.
    pub(crate) fn move_to_outer_edge(
        &mut self,
        item: &T,
        bounds: TileRect,
        origin: TileRect,
        direction: Direction,
    ) -> bool {
        if !matches!(self, Self::Split { .. }) || self.find(&|tile| tile == item).is_none() {
            return false;
        }
        let full_edge = match direction {
            Direction::Left => {
                origin.loc.x == bounds.loc.x
                    && origin.loc.y == bounds.loc.y
                    && origin.size.h == bounds.size.h
            }
            Direction::Right => {
                origin.loc.x + origin.size.w == bounds.loc.x + bounds.size.w
                    && origin.loc.y == bounds.loc.y
                    && origin.size.h == bounds.size.h
            }
            Direction::Up => {
                origin.loc.y == bounds.loc.y
                    && origin.loc.x == bounds.loc.x
                    && origin.size.w == bounds.size.w
            }
            Direction::Down => {
                origin.loc.y + origin.size.h == bounds.loc.y + bounds.size.h
                    && origin.loc.x == bounds.loc.x
                    && origin.size.w == bounds.size.w
            }
        };
        // Already spans that edge: repeating the move is a no-op, and
        // must not reset a manually adjusted split ratio.
        if full_edge {
            return false;
        }
        self.remove(item);
        let remainder = std::mem::replace(self, Self::Empty);
        let moved = Self::Leaf(item.clone());
        let (first, second) = if direction.before() {
            (moved, remainder)
        } else {
            (remainder, moved)
        };
        *self = Self::Split {
            axis: direction.axis(),
            first_ratio: SplitRatio::HALF,
            first: Box::new(first),
            second: Box::new(second),
        };
        true
    }

    fn split_leaf(
        &mut self,
        target: &T,
        item: &T,
        bounds: TileRect,
        axis: Option<Axis>,
        before: bool,
    ) -> bool {
        match self {
            Self::Leaf(current) if current == target => {
                let axis = axis.unwrap_or_else(|| {
                    if bounds.size.w >= bounds.size.h {
                        Axis::X
                    } else {
                        Axis::Y
                    }
                });
                let (first, second) = if before {
                    (item.clone(), current.clone())
                } else {
                    (current.clone(), item.clone())
                };
                *self = Self::Split {
                    axis,
                    first_ratio: SplitRatio::HALF,
                    first: Box::new(Self::Leaf(first)),
                    second: Box::new(Self::Leaf(second)),
                };
                true
            }
            Self::Split {
                axis: branch_axis,
                first_ratio,
                first,
                second,
            } => {
                let (a, b) = branch_axis.split(bounds, *first_ratio);
                first.split_leaf(target, item, a, axis, before)
                    || second.split_leaf(target, item, b, axis, before)
            }
            _ => false,
        }
    }

    pub(crate) fn remove(&mut self, item: &T) {
        *self = std::mem::replace(self, Self::Empty).without(item);
    }

    /// Grow/shrink the focused tile using the nearest divider on this axis.
    pub(crate) fn resize_size(&mut self, item: &T, axis: Axis, grow: bool) -> bool {
        let Some(Some((ratio, in_first))) = self.boundary_on_path(item, axis) else {
            return false;
        };
        ratio.nudge(if grow == in_first { 5 } else { -5 })
    }

    // Outer Option: the tile is in this subtree. Inner Option: its nearest
    // matching divider was found. Search deeper before using this divider.
    fn boundary_on_path(
        &mut self,
        item: &T,
        wanted_axis: Axis,
    ) -> Option<Option<(&mut SplitRatio, bool)>> {
        match self {
            Self::Leaf(tile) if tile == item => Some(None),
            Self::Split {
                axis,
                first_ratio,
                first,
                second,
            } => {
                let (divider, in_first) =
                    if let Some(found) = first.boundary_on_path(item, wanted_axis) {
                        (found, true)
                    } else {
                        (second.boundary_on_path(item, wanted_axis)?, false)
                    };
                Some(divider.or_else(|| (*axis == wanted_axis).then_some((first_ratio, in_first))))
            }
            _ => None,
        }
    }

    /// Equalize every contiguous run of parallel splits in this page.
    /// Perpendicular branches count as one row/column, preserving T-junctions.
    pub(crate) fn equalize(&mut self) {
        self.equalize_counts();
    }

    fn equalize_counts(&mut self) -> (u32, u32) {
        match self {
            Self::Empty => (0, 0),
            Self::Leaf(_) => (1, 1),
            Self::Split {
                axis,
                first_ratio,
                first,
                second,
            } => {
                let (ax, ay) = first.equalize_counts();
                let (bx, by) = second.equalize_counts();
                match axis {
                    Axis::X => {
                        *first_ratio = SplitRatio {
                            first: ax,
                            total: (ax + bx).max(1),
                        };
                        (ax + bx, 1)
                    }
                    Axis::Y => {
                        *first_ratio = SplitRatio {
                            first: ay,
                            total: (ay + by).max(1),
                        };
                        (1, ay + by)
                    }
                }
            }
        }
    }

    // Both tiles are selected from this layout's current placements.
    pub(crate) fn swap_leaves(&mut self, a: &T, b: &T) {
        match self {
            Self::Leaf(item) if item == a => *item = b.clone(),
            Self::Leaf(item) if item == b => *item = a.clone(),
            Self::Split { first, second, .. } => {
                first.swap_leaves(a, b);
                second.swap_leaves(a, b);
            }
            _ => (),
        }
    }

    fn without(self, item: &T) -> Self {
        match self {
            Self::Leaf(leaf) if &leaf == item => Self::Empty,
            Self::Split {
                axis,
                first_ratio,
                first,
                second,
            } => match (first.without(item), second.without(item)) {
                (Self::Empty, branch) | (branch, Self::Empty) => branch,
                (a, b) => Self::Split {
                    axis,
                    first_ratio,
                    first: Box::new(a),
                    second: Box::new(b),
                },
            },
            other => other,
        }
    }

    /// Honor client minimum sizes when the existing split topology can fit
    /// them. Aggregate each subtree's requirements before adjusting any
    /// divider, so a deeply nested split can borrow space from its ancestors.
    /// Leave impossible splits clipped as before; never overlap their tiles.
    pub(crate) fn constrain_minimums(
        &mut self,
        bounds: TileRect,
        minimum: &impl Fn(&T) -> (i32, i32),
    ) {
        if bounds.size.w <= 0 || bounds.size.h <= 0 {
            return;
        }
        let mut minima = Vec::new();
        self.collect_minimums(minimum, true, true, &mut minima);
        self.apply_minimums(bounds, &minima, 0);
    }

    fn collect_minimums(
        &self,
        minimum: &impl Fn(&T) -> (i32, i32),
        right_edge: bool,
        bottom_edge: bool,
        nodes: &mut Vec<MinimumNode>,
    ) -> (i32, i32) {
        let index = nodes.len();
        nodes.push(MinimumNode {
            size: (0, 0),
            end: 0,
        });
        let size = match self {
            Self::Empty => (0, 0),
            Self::Leaf(item) => {
                let (w, h) = minimum(item);
                (
                    w.max(1).saturating_add(if right_edge { 0 } else { 1 }),
                    h.max(1).saturating_add(if bottom_edge { 0 } else { 1 }),
                )
            }
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                let a = first.collect_minimums(
                    minimum,
                    right_edge && *axis != Axis::X,
                    bottom_edge && *axis != Axis::Y,
                    nodes,
                );
                let b = second.collect_minimums(minimum, right_edge, bottom_edge, nodes);
                match axis {
                    Axis::X => (a.0.saturating_add(b.0), a.1.max(b.1)),
                    Axis::Y => (a.0.max(b.0), a.1.saturating_add(b.1)),
                }
            }
        };
        nodes[index] = MinimumNode {
            size,
            end: nodes.len(),
        };
        size
    }

    fn apply_minimums(&mut self, bounds: TileRect, nodes: &[MinimumNode], index: usize) {
        if let Self::Split {
            axis,
            first_ratio,
            first,
            second,
        } = self
        {
            let first_index = index + 1;
            let second_index = nodes[first_index].end;
            let a = nodes[first_index].size;
            let b = nodes[second_index].size;
            let (length, min_a, min_b) = match axis {
                Axis::X => (bounds.size.w, a.0, b.0),
                Axis::Y => (bounds.size.h, a.1, b.1),
            };
            let min_a = min_a.max(1);
            let min_b = min_b.max(1);
            if length > 1 && min_a.saturating_add(min_b) <= length {
                let cut = first_ratio.cut(length);
                let constrained = cut.clamp(min_a, length - min_b);
                if constrained != cut {
                    *first_ratio = SplitRatio {
                        first: constrained as u32,
                        total: length as u32,
                    };
                }
            }
            let (first_bounds, second_bounds) = axis.split(bounds, *first_ratio);
            first.apply_minimums(first_bounds, nodes, first_index);
            second.apply_minimums(second_bounds, nodes, second_index);
        }
    }

    pub(crate) fn placements(&self, bounds: TileRect) -> Vec<(T, TileRect)> {
        let mut placed = Vec::new();
        if bounds.size.w > 0 && bounds.size.h > 0 {
            self.place(bounds, &mut placed);
        }
        placed
    }

    fn place(&self, bounds: TileRect, placed: &mut Vec<(T, TileRect)>) {
        match self {
            Self::Empty => (),
            Self::Leaf(item) => placed.push((item.clone(), bounds)),
            Self::Split {
                axis,
                first_ratio,
                first,
                second,
            } => {
                let (a, b) = axis.split(bounds, *first_ratio);
                first.place(a, placed);
                second.place(b, placed);
            }
        }
    }
}

struct MinimumNode {
    size: (i32, i32),
    end: usize,
}

#[cfg(test)]
mod tests {
    use super::{inset_internal_edges, Axis, Layout, TileRect};

    fn rect(x: i32, y: i32, w: i32, h: i32) -> TileRect {
        TileRect::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn minimum_sizes_borrow_space_from_ancestors_on_both_axes() {
        for axis in [Axis::X, Axis::Y] {
            let bounds = match axis {
                Axis::X => rect(0, 0, 1920, 1000),
                Axis::Y => rect(0, 0, 1000, 1920),
            };
            let mut layout = Layout::Empty;
            layout.insert(1, None, bounds, Some(axis));
            layout.insert(2, Some(&1), bounds, Some(axis));
            layout.insert(3, Some(&2), bounds, Some(axis));
            layout.constrain_minimums(bounds, &|_| (500, 500));
            let tiles: Vec<_> = layout
                .placements(bounds)
                .into_iter()
                .map(|(_, tile)| inset_internal_edges(tile, bounds))
                .collect();
            let lengths: Vec<_> = tiles
                .iter()
                .map(|tile| match axis {
                    Axis::X => tile.size.w,
                    Axis::Y => tile.size.h,
                })
                .collect();
            assert_eq!(lengths, vec![918, 500, 500]);
            let snapshot = layout.placements(bounds);
            layout.constrain_minimums(bounds, &|_| (500, 500));
            assert_eq!(layout.placements(bounds), snapshot);
        }
    }

    #[test]
    fn minimum_constraints_handle_mixed_axes_and_gaps() {
        let bounds = rect(100, 30, 1200, 900);
        let mut layout = Layout::Empty;
        layout.insert(1, None, bounds, Some(Axis::X));
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        layout.insert(3, Some(&2), bounds, Some(Axis::Y));
        layout.constrain_minimums(bounds, &|id| match id {
            1 => (700, 100),
            2 => (300, 500),
            _ => (400, 300),
        });
        let tiles: Vec<_> = layout
            .placements(bounds)
            .into_iter()
            .map(|(item, tile)| (item, inset_internal_edges(tile, bounds)))
            .collect();
        assert_eq!(
            tiles,
            vec![
                (1, rect(100, 30, 700, 900)),
                (2, rect(801, 30, 499, 500)),
                (3, rect(801, 531, 499, 399)),
            ]
        );
    }

    #[test]
    fn minimum_constraints_preserve_satisfied_and_impossible_ratios() {
        let bounds = rect(0, 0, 1280, 800);
        let mut layout = Layout::Empty;
        layout.insert(1, None, bounds, Some(Axis::X));
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        let existing = layout.placements(bounds);
        layout.constrain_minimums(bounds, &|_| (500, 120));
        assert_eq!(layout.placements(bounds), existing);

        layout.insert(3, Some(&2), bounds, Some(Axis::X));
        let existing = layout.placements(bounds);
        layout.constrain_minimums(bounds, &|_| (500, 120));
        assert_eq!(layout.placements(bounds), existing);
    }

    #[test]
    fn only_internal_dividers_get_a_single_pixel_gap() {
        use super::{inset_internal_edges, Axis};
        let bounds = rect(10, 24, 13, 9);
        let mut layout = Layout::Empty;
        layout.insert(1, None, bounds, None);
        assert_eq!(
            inset_internal_edges(layout.placements(bounds)[0].1, bounds),
            bounds
        );
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        layout.insert(3, Some(&1), bounds, Some(Axis::Y));
        let contents: Vec<_> = layout
            .placements(bounds)
            .into_iter()
            .map(|(item, tile)| (item, inset_internal_edges(tile, bounds)))
            .collect();
        assert_eq!(
            contents,
            vec![
                (1, rect(10, 24, 5, 3)),
                (3, rect(10, 28, 5, 5)),
                (2, rect(16, 24, 7, 9)),
            ]
        );
        assert_eq!(
            inset_internal_edges(rect(10, 24, 1, 1), bounds),
            rect(10, 24, 1, 1)
        );
    }

    #[test]
    fn swapping_non_sibling_tiles_keeps_the_split_tree() {
        let mut layout = Layout::Empty;
        let bounds = rect(10, 20, 13, 9);
        layout.insert(1, None, bounds, None);
        layout.insert(2, Some(&1), bounds, None);
        layout.insert(3, Some(&1), bounds, None);
        layout.swap_leaves(&3, &2);
        assert_eq!(
            layout.placements(bounds),
            vec![
                (1, rect(10, 20, 6, 4)),
                (2, rect(10, 24, 6, 5)),
                (3, rect(16, 20, 7, 9)),
            ]
        );
    }

    #[test]
    fn size_resize_uses_the_nearest_divider_and_preserves_ratios_on_reflow() {
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 200, 80);
        layout.insert(1, None, bounds, None);
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        layout.insert(3, Some(&1), bounds, Some(Axis::X));
        assert!(layout.resize_size(&3, Axis::X, true));
        assert_eq!(
            layout.placements(bounds),
            vec![
                (1, rect(0, 0, 45, 80)),
                (3, rect(45, 0, 55, 80)),
                (2, rect(100, 0, 100, 80))
            ]
        );
        assert_eq!(
            layout.placements(rect(0, 0, 400, 80)),
            vec![
                (1, rect(0, 0, 90, 80)),
                (3, rect(90, 0, 110, 80)),
                (2, rect(200, 0, 200, 80))
            ]
        );
        assert!(!layout.resize_size(&3, Axis::Y, true));
        assert!(!layout.resize_size(&99, Axis::X, true));
    }

    #[test]
    fn shrinking_clamps_the_focused_tile_at_the_manual_limit() {
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 100, 100);
        layout.insert(1, None, bounds, None);
        assert!(!layout.resize_size(&1, Axis::Y, false));
        layout.insert(2, Some(&1), bounds, Some(Axis::Y));
        for _ in 0..6 {
            assert!(layout.resize_size(&2, Axis::Y, false));
        }
        assert!(!layout.resize_size(&2, Axis::Y, false));
        assert_eq!(
            layout.placements(bounds),
            vec![(1, rect(0, 0, 100, 80)), (2, rect(0, 80, 100, 20))]
        );
        assert!(layout.resize_size(&2, Axis::Y, true));
        assert_eq!(layout.placements(bounds)[1], (2, rect(0, 75, 100, 25)));
    }

    #[test]
    fn equalization_balances_parallel_runs_preserving_a_t_junction() {
        use super::Axis;
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 1200, 900);
        layout.insert(1, None, bounds, None);
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        layout.insert(3, Some(&2), bounds, Some(Axis::Y));
        layout.insert(4, Some(&3), bounds, Some(Axis::Y));
        assert!(layout.resize_size(&1, Axis::X, true));
        assert!(layout.resize_size(&4, Axis::Y, true));
        layout.equalize();
        assert_eq!(
            layout.placements(bounds),
            vec![
                (1, rect(0, 0, 600, 900)),
                (2, rect(600, 0, 600, 300)),
                (3, rect(600, 300, 600, 300)),
                (4, rect(600, 600, 600, 300)),
            ]
        );
        // Closing a sibling reflows locally; equality is not automatic.
        layout.remove(&4);
        assert_eq!(layout.placements(bounds)[2], (3, rect(600, 300, 600, 600)));
    }

    #[test]
    fn equalization_handles_six_parallel_tiles_and_manual_limits() {
        use super::Axis;
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 1200, 100);
        layout.insert(1, None, bounds, None);
        for item in 2..=6 {
            layout.insert(item, Some(&(item - 1)), bounds, Some(Axis::X));
        }
        layout.equalize();
        for (i, (_, geometry)) in layout.placements(bounds).iter().enumerate() {
            assert_eq!(*geometry, rect(i as i32 * 200, 0, 200, 100));
        }
        assert!(!layout.resize_size(&1, Axis::X, false));
        assert!(layout.resize_size(&1, Axis::X, true));
        assert!(layout.placements(bounds)[0].1.size.w >= 259);
    }

    #[test]
    fn resize_size_adjusts_the_focused_side_and_nearest_axis() {
        use super::Axis;
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 200, 200);
        layout.insert(1, None, bounds, None);
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        layout.insert(3, Some(&2), bounds, Some(Axis::Y));
        assert!(layout.resize_size(&3, Axis::Y, true));
        assert_eq!(layout.placements(bounds)[2], (3, rect(100, 90, 100, 110)));
        assert!(layout.resize_size(&3, Axis::X, true));
        assert_eq!(layout.placements(bounds)[2], (3, rect(90, 90, 110, 110)));
        assert!(layout.resize_size(&3, Axis::X, false));
        assert!(layout.resize_size(&2, Axis::Y, true));
        assert_eq!(layout.placements(bounds)[1], (2, rect(100, 0, 100, 100)));
        assert!(!layout.resize_size(&1, Axis::Y, true));
    }

    #[test]
    fn split_the_focused_tile_along_its_longer_dimension() {
        let mut layout = Layout::Empty;
        let bounds = rect(10, 20, 13, 9);
        layout.insert(1, None, bounds, None);
        layout.insert(2, Some(&1), bounds, None);
        layout.insert(3, Some(&1), bounds, None);
        assert_eq!(
            layout.placements(bounds),
            vec![
                (1, rect(10, 20, 6, 4)),
                (3, rect(10, 24, 6, 5)),
                (2, rect(16, 20, 7, 9)),
            ]
        );
    }

    #[test]
    fn explicit_axis_overrides_only_that_split() {
        use super::Axis;
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 12, 8);
        layout.insert(1, None, bounds, None);
        layout.insert(2, Some(&1), bounds, Some(Axis::Y));
        layout.insert(3, Some(&2), bounds, None);
        assert_eq!(
            layout.placements(bounds),
            vec![
                (1, rect(0, 0, 12, 4)),
                (2, rect(0, 4, 6, 4)),
                (3, rect(6, 4, 6, 4)),
            ]
        );
        let tall = rect(0, 0, 8, 12);
        let mut layout = Layout::Empty;
        layout.insert(1, None, tall, None);
        layout.insert(2, Some(&1), tall, Some(Axis::X));
        assert_eq!(
            layout.placements(tall),
            vec![(1, rect(0, 0, 4, 12)), (2, rect(4, 0, 4, 12))]
        );
    }

    #[test]
    fn removal_collapses_parent_and_restore_fills_the_output() {
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 12, 8);
        layout.insert(1, None, bounds, None);
        layout.insert(2, Some(&1), bounds, None);
        layout.insert(3, Some(&2), bounds, None);
        layout.remove(&2);
        assert_eq!(
            layout.placements(bounds),
            vec![(1, rect(0, 0, 6, 8)), (3, rect(6, 0, 6, 8))]
        );
        layout.remove(&1);
        assert_eq!(layout.placements(bounds), vec![(3, bounds)]);
        layout.remove(&3);
        assert!(layout.placements(bounds).is_empty());
    }

    #[test]
    fn close_focus_prefers_the_promoted_branch_over_the_last_tile() {
        use super::Axis;
        let bounds = rect(0, 24, 1280, 776);
        let mut layout = Layout::Empty;
        assert_eq!(layout.close_neighbor(&1), None);
        layout.insert(1, None, bounds, None);
        assert_eq!(layout.close_neighbor(&1), None);
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        layout.insert(3, Some(&1), bounds, Some(Axis::Y));
        assert_eq!(layout.close_neighbor(&1), Some(&3));
        assert_eq!(layout.close_neighbor(&3), Some(&1));
        assert_eq!(layout.close_neighbor(&2), Some(&3));
        assert_eq!(layout.close_neighbor(&99), None);
        layout.remove(&3);
        assert_eq!(layout.close_neighbor(&1), Some(&2));
    }

    #[test]
    fn outer_edge_moves_rotate_a_two_tile_split_in_four_directions() {
        use super::{neighbor, Direction::*};
        let bounds = rect(-200, 24, 1000, 600);
        let mut layout = Layout::Leaf(1);
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        for (direction, expected) in [
            (
                Down,
                [
                    (1, rect(-200, 24, 1000, 300)),
                    (2, rect(-200, 324, 1000, 300)),
                ],
            ),
            (
                Left,
                [(2, rect(-200, 24, 500, 600)), (1, rect(300, 24, 500, 600))],
            ),
            (
                Up,
                [
                    (2, rect(-200, 24, 1000, 300)),
                    (1, rect(-200, 324, 1000, 300)),
                ],
            ),
            (
                Right,
                [(1, rect(-200, 24, 500, 600)), (2, rect(300, 24, 500, 600))],
            ),
        ] {
            let prior = layout.placements(bounds);
            assert_eq!(neighbor(&prior, Some(&2), direction), None);
            let origin = prior.iter().find(|(id, _)| *id == 2).unwrap().1;
            assert!(layout.move_to_outer_edge(&2, bounds, origin, direction));
            assert_eq!(layout.placements(bounds), expected);
            assert!(layout.resize_size(&2, direction.axis(), true));
            let resized = layout.placements(bounds);
            let origin = resized.iter().find(|(id, _)| *id == 2).unwrap().1;
            assert!(!layout.move_to_outer_edge(&2, bounds, origin, direction));
            assert_eq!(layout.placements(bounds), resized);
            layout.equalize();
        }
    }

    #[test]
    fn outer_edge_promotion_preserves_nested_remainder_and_resize_ratios() {
        use super::{neighbor, Direction::*};
        let bounds = rect(100, -50, 1000, 800);
        let mut layout = Layout::Leaf(1);
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        layout.insert(3, Some(&2), bounds, Some(Axis::Y));
        layout.insert(4, Some(&1), bounds, Some(Axis::Y));
        assert!(layout.resize_size(&1, Axis::X, true));
        assert!(layout.resize_size(&4, Axis::Y, true));
        let before = layout.placements(bounds);
        let origin = before.iter().find(|(id, _)| *id == 3).unwrap().1;
        assert_eq!(neighbor(&before, Some(&3), Down), None);
        let mut expected_remainder = layout.clone();
        expected_remainder.remove(&3);
        let mut expected = expected_remainder.placements(rect(100, -50, 1000, 400));
        expected.push((3, rect(100, 350, 1000, 400)));
        assert!(layout.move_to_outer_edge(&3, bounds, origin, Down));
        assert_eq!(layout.placements(bounds), expected);
        // Independent expected coordinates verify ancestor ratios and order.
        let placed = layout.placements(bounds);
        assert_eq!(placed[0], (1, rect(100, -50, 550, 180)));
        assert_eq!(placed[1], (4, rect(100, 130, 550, 220)));
        assert_eq!(placed[2], (2, rect(650, -50, 450, 400)));
    }

    #[test]
    fn outer_edge_move_does_not_duplicate_a_single_or_missing_tile() {
        use super::Direction::*;
        let bounds = rect(0, 0, 800, 600);
        for direction in [Left, Right, Up, Down] {
            let mut empty: Layout<u32> = Layout::Empty;
            assert!(!empty.move_to_outer_edge(&1, bounds, bounds, direction));
            let mut single = Layout::Leaf(1);
            assert!(!single.move_to_outer_edge(&1, bounds, bounds, direction));
            assert_eq!(single.placements(bounds), [(1, bounds)]);
            single.insert(2, Some(&1), bounds, Some(Axis::X));
            let original = single.placements(bounds);
            assert!(!single.move_to_outer_edge(&99, bounds, bounds, direction));
            assert_eq!(single.placements(bounds), original);
        }
    }

    #[test]
    fn entering_all_four_edges_of_portrait_and_landscape_outputs() {
        use super::{entry_neighbor, Direction::*};
        for bounds in [rect(-1000, 120, 1200, 600), rect(500, -200, 600, 1200)] {
            for direction in [Left, Right, Up, Down] {
                let mut layout = Layout::Leaf(1);
                let (x, y, w, h) = (bounds.loc.x, bounds.loc.y, bounds.size.w, bounds.size.h);
                let origin = match direction {
                    Right => rect(x - 100, y, 100, h),
                    Left => rect(x + w, y, 100, h),
                    Down => rect(x, y - 100, w, 100),
                    Up => rect(x, y + h, w, 100),
                };
                let target = entry_neighbor(&layout.placements(bounds), origin, direction).copied();
                layout.insert_at_edge(2, target.as_ref(), bounds, direction.opposite());
                let expected = match direction {
                    Right => [(2, rect(x, y, w / 2, h)), (1, rect(x + w / 2, y, w / 2, h))],
                    Left => [(1, rect(x, y, w / 2, h)), (2, rect(x + w / 2, y, w / 2, h))],
                    Down => [(2, rect(x, y, w, h / 2)), (1, rect(x, y + h / 2, w, h / 2))],
                    Up => [(1, rect(x, y, w, h / 2)), (2, rect(x, y + h / 2, w, h / 2))],
                };
                assert_eq!(layout.placements(bounds), expected, "{direction:?}");
                layout.remove(&2);
                assert_eq!(layout.placements(bounds), [(1, bounds)]);
                let mut empty = Layout::Empty;
                empty.insert_at_edge(2, None, bounds, direction.opposite());
                assert_eq!(empty.placements(bounds), [(2, bounds)]);
            }
        }
    }

    #[test]
    fn entering_edge_beats_interior_alignment_and_prefers_aligned_edge_tile() {
        use super::{entry_neighbor, Direction::*};
        let bounds = rect(1000, 100, 600, 800);
        let mut layout = Layout::Leaf(1);
        layout.insert(2, Some(&1), bounds, Some(Axis::Y));
        layout.insert(3, Some(&1), bounds, Some(Axis::X));
        // Top-left is the actual entry edge. The source aligns to the top,
        // and an offset source below the monitor aligns to the bottom.
        let placed = layout.placements(bounds);
        assert_eq!(
            entry_neighbor(&placed, rect(700, 120, 300, 150), Right),
            Some(&1)
        );
        assert_eq!(
            entry_neighbor(&placed, rect(700, 700, 300, 150), Right),
            Some(&2)
        );
        assert_eq!(
            entry_neighbor(&placed, rect(1600, 120, 300, 150), Left),
            Some(&3)
        );
        layout.insert_at_edge(4, Some(&1), bounds, Left);
        assert_eq!(
            layout.placements(bounds),
            [
                (4, rect(1000, 100, 150, 400)),
                (1, rect(1150, 100, 150, 400)),
                (3, rect(1300, 100, 300, 400)),
                (2, rect(1000, 500, 600, 400))
            ]
        );
        // An entering edge wins even if a hypothetical interior candidate
        // has better perpendicular alignment.
        let candidates = [(1, rect(1000, 0, 100, 100)), (2, rect(1100, 200, 100, 100))];
        assert_eq!(
            entry_neighbor(&candidates, rect(700, 200, 300, 100), Right),
            Some(&1)
        );
    }

    #[test]
    fn asymmetric_move_out_and_back_preserves_surviving_divider_in_all_directions() {
        use super::{entry_neighbor, neighbor, Direction::*};
        // Build the same T junction in each orientation, with a non-50/50
        // outer ratio. Move the short tile across the long tile, then out.
        // Previously this swapped the leaves and collapsed the outer axis.
        for direction in [Left, Right, Up, Down] {
            let b = rect(1000, 1000, 800, 800);
            let a = match direction {
                Left => rect(200, 1000, 800, 800),
                Right => rect(1800, 1000, 800, 800),
                Up => rect(1000, 200, 800, 800),
                Down => rect(1000, 1800, 800, 800),
            };
            let axis = direction.axis();
            let perpendicular = if axis == Axis::X { Axis::Y } else { Axis::X };
            let mut source = Layout::Leaf(1);
            source.insert_at_edge(2, Some(&1), b, direction.opposite());
            source.insert(3, Some(&2), b, Some(perpendicular));
            assert!(source.resize_size(&1, axis, true));
            let original = source.placements(b);
            let long = original.iter().find(|(id, _)| *id == 1).unwrap().1;
            let small = original.iter().find(|(id, _)| *id == 2).unwrap().1;
            assert_eq!(neighbor(&original, Some(&2), direction), Some(&1));
            source.move_toward(&2, &1, b, small, long, direction);
            let moved = source.placements(b);
            let edge_tile = moved.iter().find(|(id, _)| *id == 2).unwrap().1;
            assert_eq!(neighbor(&moved, Some(&2), direction), None);
            source.remove(&2);
            let surviving = source.placements(b);
            assert_eq!(surviving.iter().find(|(id, _)| *id == 1).unwrap().1, long);
            let remaining = surviving.iter().find(|(id, _)| *id == 3).unwrap().1;
            match axis {
                Axis::X => assert_eq!(remaining.size.h, b.size.h),
                Axis::Y => assert_eq!(remaining.size.w, b.size.w),
            }
            let mut other = Layout::Leaf(4);
            other.insert_at_edge(2, Some(&4), a, direction.opposite());
            let other_placed = other.placements(a);
            let moved_rect = other_placed.iter().find(|(id, _)| *id == 2).unwrap().1;
            assert_eq!(
                neighbor(&other_placed, Some(&2), direction.opposite()),
                None
            );
            let back = entry_neighbor(&surviving, moved_rect, direction.opposite()).copied();
            assert_eq!(back, Some(1));
            other.remove(&2);
            source.insert_at_edge(2, back.as_ref(), b, direction);
            let returned = source.placements(b);
            let tile = returned.iter().find(|(id, _)| *id == 2).unwrap().1;
            match direction {
                Left => assert_eq!(tile.loc.x, b.loc.x),
                Right => assert_eq!(tile.loc.x + tile.size.w, b.loc.x + b.size.w),
                Up => assert_eq!(tile.loc.y, b.loc.y),
                Down => assert_eq!(tile.loc.y + tile.size.h, b.loc.y + b.size.h),
            }
            assert_eq!(
                returned.iter().find(|(id, _)| *id == 3).unwrap().1,
                remaining
            );
            assert_eq!(other.placements(a), [(4, a)]);
            assert!(edge_tile.size.w > 0 && edge_tile.size.h > 0);
        }
    }

    #[test]
    fn aligned_moves_keep_existing_ratio_and_tile_count() {
        use super::Direction::*;
        let bounds = rect(0, 0, 900, 600);
        let mut layout = Layout::Leaf(1);
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        layout.resize_size(&1, Axis::X, true);
        let original = layout.placements(bounds);
        layout.move_toward(&2, &1, bounds, original[1].1, original[0].1, Left);
        assert_eq!(
            layout.placements(bounds),
            [(2, original[0].1), (1, original[1].1)]
        );
        layout.move_toward(&2, &1, bounds, original[0].1, original[1].1, Right);
        assert_eq!(layout.placements(bounds), original);
    }

    #[test]
    fn cross_output_neighbor_uses_source_tile_alignment_without_wrap() {
        use super::{neighbor_from, Direction};
        let origin = rect(1000, 20, 280, 240);
        let candidates = [
            (1, rect(1280, -140, 600, 360)),
            (2, rect(1280, 220, 600, 660)),
            (3, rect(-1024, 0, 1024, 800)),
        ];
        assert_eq!(
            neighbor_from(&candidates, origin, Direction::Right, None),
            Some(&1)
        );
        assert_eq!(
            neighbor_from(&candidates, origin, Direction::Left, None),
            Some(&3)
        );
        assert_eq!(
            neighbor_from(&candidates, origin, Direction::Up, None),
            None
        );
    }

    #[test]
    fn geometric_neighbor_prefers_aligned_tiles_and_does_not_wrap() {
        use super::{neighbor, Direction};
        let placed = [
            (1, rect(0, 0, 8, 8)),
            (2, rect(8, 8, 8, 8)),
            (3, rect(16, 0, 8, 8)),
        ];
        assert_eq!(neighbor(&placed, Some(&1), Direction::Right), Some(&3));
        assert_eq!(neighbor(&placed, Some(&3), Direction::Left), Some(&1));
        assert_eq!(neighbor(&placed, Some(&1), Direction::Down), Some(&2));
        assert_eq!(neighbor(&placed, Some(&3), Direction::Right), None);
        assert_eq!(neighbor(&placed, None, Direction::Up), Some(&1));
    }

    #[test]
    fn focus_wraps_in_all_four_directions_staying_on_the_same_row_or_column() {
        use super::{focus_neighbor, Direction::*};
        let placed = [
            (1, rect(10, 20, 8, 8)),
            (2, rect(18, 20, 8, 8)),
            (3, rect(10, 28, 8, 8)),
            (4, rect(18, 28, 8, 8)),
        ];
        for (origin, direction, expected) in [
            (1, Left, 2),
            (2, Right, 1),
            (3, Left, 4),
            (4, Right, 3),
            (1, Up, 3),
            (3, Down, 1),
            (2, Up, 4),
            (4, Down, 2),
            (1, Right, 2),
            (2, Left, 1),
            (1, Down, 3),
            (3, Up, 1),
        ] {
            assert_eq!(
                focus_neighbor(&placed, Some(&origin), direction, None),
                Some(&expected)
            );
        }
    }

    #[test]
    fn focus_wrap_prefers_the_aligned_boundary_and_respects_spanning_tiles() {
        use super::{focus_neighbor, Direction::*};
        let placed = [
            (1, rect(0, 0, 10, 8)),
            (2, rect(0, 8, 10, 8)),
            (3, rect(10, 0, 10, 16)),
        ];
        assert_eq!(focus_neighbor(&placed, Some(&3), Right, None), Some(&1));
        assert_eq!(focus_neighbor(&placed, Some(&2), Left, None), Some(&3));
        assert_eq!(focus_neighbor(&placed, Some(&3), Down, None), None);
        assert_eq!(focus_neighbor(&placed, Some(&1), Up, None), Some(&2));
        assert_eq!(
            focus_neighbor(&[(1, rect(0, 0, 8, 8))], Some(&1), Right, None),
            None
        );
        assert_eq!(focus_neighbor::<u32>(&[], None, Right, None), None);
        assert_eq!(focus_neighbor(&placed, None, Right, None), Some(&1));
    }

    #[test]
    fn reversing_an_ambiguous_focus_move_prefers_the_previous_tile() {
        use super::{focus_neighbor, Direction::*};
        let placed = [
            (1, rect(0, 0, 12, 30)),
            (2, rect(12, 0, 12, 10)),
            (3, rect(12, 10, 12, 10)),
            (4, rect(12, 20, 12, 10)),
        ];
        assert_eq!(focus_neighbor(&placed, Some(&1), Right, None), Some(&3));
        assert_eq!(focus_neighbor(&placed, Some(&2), Left, None), Some(&1));
        assert_eq!(focus_neighbor(&placed, Some(&1), Right, Some(&2)), Some(&2));
        assert_eq!(focus_neighbor(&placed, Some(&1), Right, Some(&4)), Some(&4));
        // Returning across a wrapped edge uses the same tie-break.
        assert_eq!(focus_neighbor(&placed, Some(&1), Left, Some(&2)), Some(&2));
        // History must not choose an off-axis, missing or more distant tile.
        assert_eq!(focus_neighbor(&placed, Some(&2), Down, Some(&4)), Some(&3));
        assert_eq!(focus_neighbor(&placed, Some(&2), Right, Some(&4)), Some(&1));
        assert_eq!(
            focus_neighbor(&placed, Some(&1), Right, Some(&99)),
            Some(&3)
        );
    }

    #[test]
    fn fallback_focus_and_tiny_outputs_keep_positive_configures() {
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 1, 1);
        layout.insert(1, None, bounds, None);
        layout.insert(2, Some(&9), bounds, None);
        assert_eq!(layout.placements(bounds), vec![(1, bounds), (2, bounds)]);
        assert!(layout.placements(rect(0, 0, 0, 1)).is_empty());
    }
}
