use smithay::utils::{Logical, Rectangle};

pub(crate) type TileRect = Rectangle<i32, Logical>;

pub(crate) enum Layout<T> {
    Empty,
    Leaf(T),
    Split {
        axis: Axis,
        first: Box<Self>,
        second: Box<Self>,
    },
}

pub(crate) enum Axis {
    X,
    Y,
}

impl Axis {
    fn split(&self, rect: TileRect) -> (TileRect, TileRect) {
        let mut first = rect;
        let mut second = rect;
        match self {
            Self::X => {
                let cut = rect.size.w / 2;
                first.size.w = cut.max(1);
                second.loc.x += cut;
                second.size.w -= cut;
            }
            Self::Y => {
                let cut = rect.size.h / 2;
                first.size.h = cut.max(1);
                second.loc.y += cut;
                second.size.h -= cut;
            }
        }
        (first, second)
    }
}

impl<T: Clone + PartialEq> Layout<T> {
    pub(crate) fn last(&self) -> Option<&T> {
        match self {
            Self::Empty => None,
            Self::Leaf(item) => Some(item),
            Self::Split { second, .. } => second.last(),
        }
    }

    pub(crate) fn insert(&mut self, item: T, focused: Option<&T>, bounds: TileRect) {
        if focused.is_some_and(|target| self.split_leaf(target, &item, bounds)) {
            return;
        }
        if let Some(last) = self.last().cloned() {
            self.split_leaf(&last, &item, bounds);
        } else {
            *self = Self::Leaf(item);
        }
    }

    fn split_leaf(&mut self, target: &T, item: &T, bounds: TileRect) -> bool {
        match self {
            Self::Leaf(current) if current == target => {
                let axis = if bounds.size.w >= bounds.size.h {
                    Axis::X
                } else {
                    Axis::Y
                };
                *self = Self::Split {
                    axis,
                    first: Box::new(Self::Leaf(current.clone())),
                    second: Box::new(Self::Leaf(item.clone())),
                };
                true
            }
            Self::Split {
                axis,
                first,
                second,
            } => {
                let (a, b) = axis.split(bounds);
                first.split_leaf(target, item, a) || second.split_leaf(target, item, b)
            }
            _ => false,
        }
    }

    pub(crate) fn remove(&mut self, item: &T) {
        *self = std::mem::replace(self, Self::Empty).without(item);
    }

    fn without(self, item: &T) -> Self {
        match self {
            Self::Leaf(leaf) if &leaf == item => Self::Empty,
            Self::Split {
                axis,
                first,
                second,
            } => match (first.without(item), second.without(item)) {
                (Self::Empty, branch) | (branch, Self::Empty) => branch,
                (a, b) => Self::Split {
                    axis,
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
                first,
                second,
            } => {
                let (a, b) = axis.split(bounds);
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
    fn split_the_focused_tile_along_its_longer_dimension() {
        let mut layout = Layout::Empty;
        let bounds = rect(10, 20, 13, 9);
        layout.insert(1, None, bounds);
        layout.insert(2, Some(&1), bounds);
        layout.insert(3, Some(&1), bounds);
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
    fn removal_collapses_parent_and_restore_fills_the_output() {
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 12, 8);
        layout.insert(1, None, bounds);
        layout.insert(2, Some(&1), bounds);
        layout.insert(3, Some(&2), bounds);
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
    fn fallback_focus_and_tiny_outputs_keep_positive_configures() {
        let mut layout = Layout::Empty;
        let bounds = rect(0, 0, 1, 1);
        layout.insert(1, None, bounds);
        layout.insert(2, Some(&9), bounds);
        assert_eq!(layout.placements(bounds), vec![(1, bounds), (2, bounds)]);
        assert!(layout.placements(rect(0, 0, 0, 1)).is_empty());
    }
}
