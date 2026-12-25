//! Geometry for optional floating windows, local to the usable output.
//! No timer, animation, per-frame allocation, or dependency.
use crate::layout::{Axis, Direction, TileRect};

const STEP: i32 = 32;
const MIN_SIZE: i32 = 96;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FloatGeometry {
    local: TileRect,
}

impl FloatGeometry {
    pub(crate) fn centered(bounds: TileRect) -> Self {
        let w = (bounds.size.w * 2 / 3).max(1);
        let h = (bounds.size.h * 2 / 3).max(1);
        Self::sized(bounds, (w, h), None)
    }

    /// Set a rule's initial local geometry. Omitted position means center;
    /// keep the complete requested rectangle inside the usable output.
    pub(crate) fn sized(bounds: TileRect, size: (i32, i32), position: Option<(i32, i32)>) -> Self {
        let w = size.0.clamp(1, bounds.size.w.max(1));
        let h = size.1.clamp(1, bounds.size.h.max(1));
        let (x, y) = position.unwrap_or(((bounds.size.w - w) / 2, (bounds.size.h - h) / 2));
        let mut result = Self {
            local: TileRect::new((x, y).into(), (w, h).into()),
        };
        result.local = result.clamped(bounds);
        result
    }

    fn clamped(self, bounds: TileRect) -> TileRect {
        let width = bounds.size.w.max(1);
        let height = bounds.size.h.max(1);
        let w = self.local.size.w.clamp(1, width);
        let h = self.local.size.h.clamp(1, height);
        TileRect::new(
            (
                self.local.loc.x.clamp(0, width - w),
                self.local.loc.y.clamp(0, height - h),
            )
                .into(),
            (w, h).into(),
        )
    }

    pub(crate) fn resolve(self, bounds: TileRect) -> TileRect {
        let mut rect = self.clamped(bounds);
        rect.loc += bounds.loc;
        rect
    }

    pub(crate) fn move_by(&mut self, bounds: TileRect, direction: Direction) -> bool {
        let before = self.clamped(bounds);
        self.local = before;
        match direction {
            Direction::Left => self.local.loc.x -= STEP,
            Direction::Down => self.local.loc.y += STEP,
            Direction::Up => self.local.loc.y -= STEP,
            Direction::Right => self.local.loc.x += STEP,
        }
        self.local = self.clamped(bounds);
        self.local != before
    }

    pub(crate) fn resize(&mut self, bounds: TileRect, axis: Axis, grow: bool) -> bool {
        let before = self.clamped(bounds);
        self.local = before;
        let step = if grow { STEP } else { -STEP };
        match axis {
            Axis::X => {
                let max = (bounds.size.w - before.loc.x).max(1);
                self.local.size.w =
                    (before.size.w + step).clamp(MIN_SIZE.min(before.size.w).min(max), max);
            }
            Axis::Y => {
                let max = (bounds.size.h - before.loc.y).max(1);
                self.local.size.h =
                    (before.size.h + step).clamp(MIN_SIZE.min(before.size.h).min(max), max);
            }
        }
        self.local != before
    }

    /// When moving across an output edge, retain the size and perpendicular
    /// offset where possible, entering from the opposite edge.
    pub(crate) fn enter(mut self, bounds: TileRect, direction: Direction) -> Self {
        self.local = self.clamped(bounds);
        match direction {
            Direction::Right => self.local.loc.x = 0,
            Direction::Left => self.local.loc.x = bounds.size.w - self.local.size.w,
            Direction::Down => self.local.loc.y = 0,
            Direction::Up => self.local.loc.y = bounds.size.h - self.local.size.h,
        }
        self.local = self.clamped(bounds);
        self
    }
}

/// A direction fallback for overlapping floating and tiled rectangles.
/// Center coordinates are doubled to avoid floating point or rounding.
pub(crate) fn center_neighbor<'a, T: PartialEq>(
    placements: &'a [(T, TileRect)],
    focused: Option<&T>,
    direction: Direction,
) -> Option<&'a T> {
    let (_, origin) = placements.iter().find(|(item, _)| Some(item) == focused)?;
    let center = |rect: TileRect| {
        (
            i64::from(rect.loc.x) * 2 + i64::from(rect.size.w),
            i64::from(rect.loc.y) * 2 + i64::from(rect.size.h),
        )
    };
    let (x, y) = center(*origin);
    placements
        .iter()
        .filter_map(|(item, rect)| {
            if Some(item) == focused {
                return None;
            }
            let (tx, ty) = center(*rect);
            let (along, across) = match direction {
                Direction::Left => (x - tx, y - ty),
                Direction::Right => (tx - x, y - ty),
                Direction::Up => (y - ty, x - tx),
                Direction::Down => (ty - y, x - tx),
            };
            (along > 0).then_some(((along + across.abs(), across.abs()), item))
        })
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, item)| item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_windows_have_directional_focus_by_center() {
        let placed = [
            (1, TileRect::new((0, 0).into(), (800, 800).into())),
            (2, TileRect::new((600, 200).into(), (600, 400).into())),
            (3, TileRect::new((200, 600).into(), (400, 400).into())),
        ];
        assert_eq!(
            center_neighbor(&placed, Some(&1), Direction::Right),
            Some(&2)
        );
        assert_eq!(
            center_neighbor(&placed, Some(&1), Direction::Down),
            Some(&3)
        );
        assert_eq!(
            center_neighbor(&placed, Some(&2), Direction::Left),
            Some(&1)
        );
        assert_eq!(center_neighbor(&placed, Some(&1), Direction::Up), None);
    }

    #[test]
    fn geometry_is_output_local_and_clamped_after_resize_or_hotplug() {
        let large = TileRect::new((1920, 24).into(), (1200, 900).into());
        let mut geometry = FloatGeometry::centered(large);
        assert_eq!(
            geometry.resolve(large),
            TileRect::new((2120, 174).into(), (800, 600).into())
        );
        assert!(geometry.move_by(large, Direction::Right));
        assert!(geometry.resize(large, Axis::X, true));
        assert_eq!(geometry.resolve(large).size.w, 832);
        let small = TileRect::new((-640, 24).into(), (640, 480).into());
        let resolved = geometry.resolve(small);
        assert_eq!(resolved, small);
        let moved = geometry.enter(large, Direction::Right);
        assert_eq!(moved.resolve(large).loc.x, large.loc.x);
        let moved = geometry.enter(large, Direction::Left);
        assert_eq!(
            moved.resolve(large).loc.x + moved.resolve(large).size.w,
            large.loc.x + large.size.w
        );
        assert!(
            !FloatGeometry::centered(TileRect::new((0, 0).into(), (1, 1).into()))
                .move_by(TileRect::new((0, 0).into(), (1, 1).into()), Direction::Down)
        );
    }
}
