//! Same-device connector matching and CRTC event routing.

/// Allocate unique CRTCs, preferring available entries in candidate order.
/// If an output has no free compatible CRTC, an augmenting path can move
/// an earlier assignment instead of unnecessarily rejecting that output.
pub(super) fn assign_crtcs<T: Copy + Eq>(candidates: &[Vec<T>]) -> Vec<Option<T>> {
    fn assign<T: Copy + Eq>(
        index: usize,
        candidates: &[Vec<T>],
        assignments: &mut [Option<T>],
        visited: &mut [bool],
    ) -> bool {
        if std::mem::replace(&mut visited[index], true) {
            return false;
        }
        for &crtc in &candidates[index] {
            if !assignments.contains(&Some(crtc)) {
                assignments[index] = Some(crtc);
                return true;
            }
        }
        for &crtc in &candidates[index] {
            let owner = assignments.iter().position(|entry| *entry == Some(crtc));
            if let Some(owner) = owner {
                if owner != index && assign(owner, candidates, assignments, visited) {
                    assignments[index] = Some(crtc);
                    return true;
                }
            }
        }
        false
    }

    let mut assignments = vec![None; candidates.len()];
    for index in 0..candidates.len() {
        let mut visited = vec![false; candidates.len()];
        assign(index, candidates, &mut assignments, &mut visited);
    }
    assignments
}

// Resolve configured absolute logical positions only for available connectors.
// Reserve all non-overlapping explicit rectangles before placing unspecified
// outputs on the right; stale config entries never influence the layout.
pub(super) fn output_positions<'a>(
    outputs: impl Iterator<Item = (&'a str, (i32, i32))>,
    configured: impl Fn(&str) -> Option<(i32, i32)>,
) -> Vec<(i32, i32)> {
    let outputs: Vec<_> = outputs.collect();
    let mut positions = vec![None; outputs.len()];
    let mut right = 0;
    for (index, &(name, (width, height))) in outputs.iter().enumerate() {
        let Some((x, y)) = configured(name) else {
            continue;
        };
        let overlaps = positions.iter().enumerate().any(|(other, position)| {
            let Some((ox, oy)) = *position else {
                return false;
            };
            let (_, (ow, oh)) = outputs[other];
            x < ox + ow && ox < x + width && y < oy + oh && oy < y + height
        });
        if overlaps {
            eprintln!("Native output {name}: configured placement overlaps another output; using automatic position");
            continue;
        }
        positions[index] = Some((x, y));
        right = right.max(x + width);
    }
    for (index, position) in positions.iter_mut().enumerate() {
        if position.is_none() {
            *position = Some((right, 0));
            right += outputs[index].1 .0;
        }
    }
    positions.into_iter().map(Option::unwrap).collect()
}

/// Only the multi-output case with simultaneous completions can allocate.
/// Duplicates coalesce because each CRTC has at most one outstanding frame.
pub(super) struct FlipEvents<T> {
    first: Option<T>,
    others: Vec<T>,
}

impl<T> Default for FlipEvents<T> {
    fn default() -> Self {
        Self {
            first: None,
            others: Vec::new(),
        }
    }
}

impl<T: Copy + Eq> FlipEvents<T> {
    pub(super) fn record(&mut self, crtc: T) {
        match self.first {
            None => self.first = Some(crtc),
            Some(first) if first == crtc => (),
            Some(_) if self.others.contains(&crtc) => (),
            Some(_) => self.others.push(crtc),
        }
    }

    pub(super) fn take(&mut self, crtc: T) -> bool {
        if self.first == Some(crtc) {
            self.first = self.others.pop();
            true
        } else if let Some(index) = self.others.iter().position(|entry| *entry == crtc) {
            self.others.swap_remove(index);
            true
        } else {
            false
        }
    }
}

// A first item inline keeps the one-output path free of a new collection
// allocation. A second output is the only reason to allocate extra storage.
pub(super) struct InlineList<T> {
    first: Option<T>,
    others: Vec<T>,
}

impl<T> Default for InlineList<T> {
    fn default() -> Self {
        Self {
            first: None,
            others: Vec::new(),
        }
    }
}

impl<T> InlineList<T> {
    pub(super) fn push(&mut self, value: T) {
        if self.first.is_none() {
            self.first = Some(value);
        } else {
            self.others.push(value);
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &T> {
        self.first.iter().chain(self.others.iter())
    }

    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.first.iter_mut().chain(self.others.iter_mut())
    }

    pub(super) fn into_items(self) -> impl Iterator<Item = T> {
        self.first.into_iter().chain(self.others)
    }

    pub(super) fn remove(&mut self, index: usize) -> T {
        if index == 0 {
            let first = self.first.take().expect("nonempty inline list");
            if !self.others.is_empty() {
                self.first = Some(self.others.remove(0));
            }
            first
        } else {
            self.others.remove(index - 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_positions_support_reversed_vertical_and_negative_coordinates() {
        let outputs = [("eDP-1", (1366, 768)), ("HDMI-A-1", (1920, 1080))];
        assert_eq!(
            output_positions(outputs.into_iter(), |name| match name {
                "eDP-1" => Some((1920, -100)),
                "HDMI-A-1" => Some((0, 0)),
                _ => None,
            }),
            vec![(1920, -100), (0, 0)]
        );
        assert_eq!(
            output_positions(outputs.into_iter(), |name| match name {
                "eDP-1" => Some((-1366, 1080)),
                "HDMI-A-1" => Some((-1920, 0)),
                _ => None,
            }),
            vec![(-1366, 1080), (-1920, 0)]
        );
    }

    #[test]
    fn missing_connectors_have_no_effect_and_partial_layout_reserves_configured_positions() {
        let outputs = [("eDP-1", (1366, 768)), ("HDMI-A-1", (1920, 1080))];
        assert_eq!(
            output_positions(outputs.into_iter(), |name| match name {
                "HDMI-A-1" => Some((0, 0)),
                "DP-1" => Some((100000, 0)),
                _ => None,
            }),
            vec![(1920, 0), (0, 0)]
        );
        assert_eq!(
            output_positions(outputs.into_iter(), |_| None),
            vec![(0, 0), (1366, 0)]
        );
        assert_eq!(
            output_positions(outputs.into_iter(), |_| Some((0, 0))),
            vec![(0, 0), (1366, 0)]
        );
    }

    #[test]
    fn first_output_needs_no_extra_allocation_and_removal_preserves_order() {
        let mut outputs = InlineList::default();
        outputs.push(1);
        assert_eq!(outputs.others.capacity(), 0);
        outputs.push(2);
        outputs.push(3);
        assert_eq!(outputs.remove(0), 1);
        assert_eq!(outputs.iter().copied().collect::<Vec<_>>(), vec![2, 3]);
        assert_eq!(outputs.remove(1), 3);
        assert_eq!(outputs.into_items().collect::<Vec<_>>(), vec![2]);
    }

    #[test]
    fn matching_retains_preference_until_reassignment_is_required() {
        assert_eq!(
            assign_crtcs(&[vec![1, 2], vec![2, 1]]),
            vec![Some(1), Some(2)]
        );
        assert_eq!(assign_crtcs(&[vec![1, 2], vec![1]]), vec![Some(2), Some(1)]);
        assert_eq!(
            assign_crtcs(&[vec![1, 2], vec![2, 3], vec![1]]),
            vec![Some(2), Some(3), Some(1)]
        );
        assert_eq!(
            assign_crtcs(&[vec![1], vec![1], vec![]]),
            vec![Some(1), None, None]
        );
    }

    #[test]
    fn flips_are_routed_to_the_exact_crtc_and_single_output_has_no_heap_buffer() {
        let mut events = FlipEvents::<u32>::default();
        events.record(1);
        events.record(1);
        assert!(!events.take(2));
        assert!(events.take(1));
        assert!(!events.take(1));
        assert_eq!(events.others.capacity(), 0);
        events.record(1);
        events.record(2);
        events.record(2);
        assert!(events.take(2));
        assert!(!events.take(2));
        assert!(events.take(1));
        assert!(!events.take(1));
        events.record(2);
        events.record(1);
        assert!(events.take(2));
        assert!(events.take(1));
    }
}
