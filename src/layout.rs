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

#[derive(Clone)]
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
#[derive(Clone, Copy)]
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
        if focused.is_some_and(|target| self.split_leaf(target, &item, bounds, axis)) {
            return;
        }
        if let Some(last) = self.last().cloned() {
            self.split_leaf(&last, &item, bounds, axis);
        } else {
            *self = Self::Leaf(item);
        }
    }

    fn split_leaf(&mut self, target: &T, item: &T, bounds: TileRect, axis: Option<Axis>) -> bool {
        match self {
            Self::Leaf(current) if current == target => {
                let axis = axis.unwrap_or_else(|| {
                    if bounds.size.w >= bounds.size.h {
                        Axis::X
                    } else {
                        Axis::Y
                    }
                });
                *self = Self::Split {
                    axis,
                    first_ratio: SplitRatio::HALF,
                    first: Box::new(Self::Leaf(current.clone())),
                    second: Box::new(Self::Leaf(item.clone())),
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
                first.split_leaf(target, item, a, axis) || second.split_leaf(target, item, b, axis)
            }
            _ => false,
        }
    }

    pub(crate) fn remove(&mut self, item: &T) {
        *self = std::mem::replace(self, Self::Empty).without(item);
    }

    pub(crate) fn resize(&mut self, item: &T, direction: Direction) -> bool {
        let (axis, positive) = match direction {
            Direction::Left => (Axis::X, false),
            Direction::Right => (Axis::X, true),
            Direction::Up => (Axis::Y, false),
            Direction::Down => (Axis::Y, true),
        };
        // Prefer the tile's boundary in the requested direction. At an
        // output edge, move the opposite boundary in the same direction.
        let delta = if positive { 5 } else { -5 };
        self.resize_boundary(item, axis, positive, delta)
            .or_else(|| self.resize_boundary(item, axis, !positive, delta))
            .unwrap_or(false)
    }

    /// Grow/shrink the focused tile using the nearest divider on this axis.
    pub(crate) fn resize_size(&mut self, item: &T, axis: Axis, grow: bool) -> bool {
        let Some(Some((ratio, in_first))) = self.boundary_on_path(item, axis, None) else {
            return false;
        };
        ratio.nudge(if grow == in_first { 5 } else { -5 })
    }

    fn resize_boundary(
        &mut self,
        item: &T,
        axis: Axis,
        first_side: bool,
        delta: i32,
    ) -> Option<bool> {
        let (ratio, _) = self.boundary_on_path(item, axis, Some(first_side))??;
        Some(ratio.nudge(delta))
    }

    // Outer Option: the tile is in this subtree. Inner Option: its nearest
    // matching divider was found. Search deeper before using this divider.
    fn boundary_on_path(
        &mut self,
        item: &T,
        wanted_axis: Axis,
        first_side: Option<bool>,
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
                    if let Some(found) = first.boundary_on_path(item, wanted_axis, first_side) {
                        (found, true)
                    } else {
                        (
                            second.boundary_on_path(item, wanted_axis, first_side)?,
                            false,
                        )
                    };
                Some(divider.or_else(|| {
                    (*axis == wanted_axis && first_side.is_none_or(|side| side == in_first))
                        .then_some((first_ratio, in_first))
                }))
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

#[cfg(test)]
mod tests {
    use super::{Layout, TileRect};

    fn rect(x: i32, y: i32, w: i32, h: i32) -> TileRect {
        TileRect::new((x, y).into(), (w, h).into())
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
    fn resize_prefers_the_boundary_in_that_direction_and_keeps_ratios_on_reflow() {
        use super::{Axis, Direction};
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 200, 80);
        layout.insert(1, None, bounds, None);
        layout.insert(2, Some(&1), bounds, Some(Axis::X));
        layout.insert(3, Some(&1), bounds, Some(Axis::X));
        // Tile 3's right boundary is the root, not its immediate split.
        assert!(layout.resize(&3, Direction::Right));
        assert_eq!(
            layout.placements(bounds),
            vec![
                (1, rect(0, 0, 55, 80)),
                (3, rect(55, 0, 55, 80)),
                (2, rect(110, 0, 90, 80)),
            ]
        );
        assert!(layout.resize(&3, Direction::Left));
        assert_eq!(
            layout.placements(rect(0, 0, 400, 80)),
            vec![
                (1, rect(0, 0, 99, 80)),
                (3, rect(99, 0, 121, 80)),
                (2, rect(220, 0, 180, 80)),
            ]
        );
        assert!(!layout.resize(&3, Direction::Up));
        assert!(!layout.resize(&99, Direction::Right));
    }

    #[test]
    fn resize_clamps_the_divider_and_uses_the_opposite_edge_when_needed() {
        use super::{Axis, Direction};
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 100, 100);
        layout.insert(1, None, bounds, None);
        assert!(!layout.resize(&1, Direction::Down));
        layout.insert(2, Some(&1), bounds, Some(Axis::Y));
        for _ in 0..6 {
            assert!(layout.resize(&2, Direction::Down));
        }
        assert!(!layout.resize(&2, Direction::Down));
        assert_eq!(
            layout.placements(bounds),
            vec![(1, rect(0, 0, 100, 80)), (2, rect(0, 80, 100, 20)),]
        );
        assert!(layout.resize(&2, Direction::Up));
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
