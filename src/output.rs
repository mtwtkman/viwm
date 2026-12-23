//! Output-local workspace state, independent of the backend's scanout resources.
use smithay::{
    desktop::Window,
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle},
};

use crate::layout::{Axis, Layout};

/// Keep the usual single-output workspace inline. Only additional outputs
/// allocate a second workspace; switching the active output moves ownership
/// without copying windows, tab trees, or display resources.
#[derive(Default)]
pub(crate) struct OutputWorkspaces {
    pub(crate) active: OutputWorkspace,
    others: Vec<OutputWorkspace>,
}

impl OutputWorkspaces {
    pub(crate) fn register(&mut self, output: &Output) {
        if self.get(output).is_some() {
            return;
        }
        if self.active.output().is_none() {
            self.active.bind_output(output);
        } else {
            let mut workspace = OutputWorkspace::default();
            workspace.bind_output(output);
            self.others.push(workspace);
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &OutputWorkspace> {
        std::iter::once(&self.active).chain(&self.others)
    }

    pub(crate) fn get(&self, output: &Output) -> Option<&OutputWorkspace> {
        self.iter()
            .find(|workspace| workspace.output() == Some(output))
    }

    pub(crate) fn get_mut(&mut self, output: &Output) -> Option<&mut OutputWorkspace> {
        if self.active.output() == Some(output) {
            return Some(&mut self.active);
        }
        self.others
            .iter_mut()
            .find(|workspace| workspace.output() == Some(output))
    }

    pub(crate) fn activate(&mut self, output: &Output) -> bool {
        if self.active.output() == Some(output) {
            return true;
        }
        let Some(target) = self
            .others
            .iter_mut()
            .find(|workspace| workspace.output() == Some(output))
        else {
            return false;
        };
        std::mem::swap(&mut self.active, target);
        true
    }

    /// Transfer every existing tab, including hidden tabs and their IDs,
    /// to a surviving workspace. If the active monitor vanished, show its
    /// former active tab on the new active monitor.
    pub(crate) fn retire(&mut self, removed: &Output, fallback: &Output) -> bool {
        if removed == fallback || self.get(removed).is_none() || self.get(fallback).is_none() {
            return false;
        }
        let was_active = self.active.output() == Some(removed);
        if was_active {
            self.activate(fallback);
        }
        let index = self
            .others
            .iter()
            .position(|workspace| workspace.output() == Some(removed))
            .unwrap();
        let retired = self.others.remove(index);
        let workspace = self.get_mut(fallback).unwrap();
        if was_active {
            workspace.active_tab = workspace.tabs.len() + retired.active_tab;
            workspace.focused_title = retired.focused_title;
        }
        workspace.tabs.extend(retired.tabs);
        true
    }

    pub(crate) fn locate_window(&self, root: &WlSurface) -> Option<(&Output, usize, &Window)> {
        self.iter().find_map(|workspace| {
            let (tab, window) = workspace.window_on_tab(root)?;
            Some((workspace.output()?, tab, window))
        })
    }

    pub(crate) fn locate_tab(&self, id: u64) -> Option<(&Output, usize)> {
        self.iter().find_map(|workspace| {
            let tab = workspace.tabs.iter().position(|page| page.id == id)?;
            Some((workspace.output()?, tab))
        })
    }
}

pub(crate) struct OutputWorkspace {
    // Bound before the compositor dispatches client or input events.
    output: Option<Output>,
    pub(crate) tabs: Vec<TabPage>,
    pub(crate) active_tab: usize,
    pub(crate) focused_title: String,
}

impl Default for OutputWorkspace {
    fn default() -> Self {
        Self {
            output: None,
            tabs: vec![TabPage::new()],
            active_tab: 0,
            focused_title: String::new(),
        }
    }
}

impl OutputWorkspace {
    pub(crate) fn bind_output(&mut self, output: &Output) {
        assert!(self.output.is_none(), "workspace already bound");
        self.output = Some(output.clone());
    }

    pub(crate) fn output(&self) -> Option<&Output> {
        self.output.as_ref()
    }

    pub(crate) fn tab(&self) -> &TabPage {
        &self.tabs[self.active_tab]
    }

    pub(crate) fn tab_mut(&mut self) -> &mut TabPage {
        &mut self.tabs[self.active_tab]
    }

    pub(crate) fn window_on_tab(&self, root: &WlSurface) -> Option<(usize, &Window)> {
        self.tabs.iter().enumerate().find_map(|(index, page)| {
            page.layout
                .find(&|window| {
                    window
                        .toplevel()
                        .is_some_and(|top| top.wl_surface() == root)
                })
                .map(|window| (index, window))
        })
    }
}

pub(crate) struct TabPage {
    pub(crate) id: u64,
    pub layout: Layout<Window>,
    pub next_split: Option<Axis>,
    pub fullscreen: Option<WlSurface>,
    pub focus: Option<WlSurface>,
}

impl TabPage {
    pub fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            layout: Layout::Empty,
            next_split: None,
            fullscreen: None,
            focus: None,
        }
    }
}

/// Output overlays use local logical coordinates; Space uses global logical
/// coordinates. Keep hover targets inside the specific output.
pub(crate) fn local_pointer(
    bounds: Rectangle<i32, Logical>,
    position: Point<f64, Logical>,
) -> Option<Point<f64, Logical>> {
    bounds
        .to_f64()
        .contains(position)
        .then(|| position - bounds.loc.to_f64())
}

/// Clamp to the nearest usable output, not the enclosing rectangle (which
/// can include gaps when outputs differ in size or vertical position).
pub(crate) fn clamp_pointer(
    bounds: impl Iterator<Item = Rectangle<i32, Logical>>,
    position: Point<f64, Logical>,
) -> Option<Point<f64, Logical>> {
    bounds
        .filter(|rect| rect.size.w > 0 && rect.size.h > 0)
        .map(|rect| {
            let x = position.x.clamp(
                f64::from(rect.loc.x),
                f64::from(rect.loc.x) + f64::from(rect.size.w) - 1.0,
            );
            let y = position.y.clamp(
                f64::from(rect.loc.y),
                f64::from(rect.loc.y) + f64::from(rect.size.h) - 1.0,
            );
            let distance = (x - position.x).powi(2) + (y - position.y).powi(2);
            ((x, y).into(), distance)
        })
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(point, _)| point)
}

pub(crate) fn combined_bounds(
    bounds: impl Iterator<Item = Rectangle<i32, Logical>>,
) -> Option<Rectangle<i32, Logical>> {
    bounds
        .filter(|rect| rect.size.w > 0 && rect.size.h > 0)
        .reduce(|a, b| a.merge(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::output::{PhysicalProperties, Subpixel};

    fn output(name: &str) -> Output {
        Output::new(
            name.into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "viwm".into(),
                model: "fixture".into(),
            },
        )
    }

    #[test]
    fn registry_keeps_single_workspace_inline_and_switches_without_losing_tabs() {
        let left = output("left");
        let right = output("right");
        let unknown = output("unknown");
        let mut set = OutputWorkspaces::default();
        set.register(&left);
        assert_eq!(set.others.capacity(), 0);
        let left_id = set.active.tab().id;
        set.active.tabs.push(TabPage::new());
        set.active.active_tab = 1;
        let next_id = set.active.tab().id;
        set.active.focused_title = "left".into();

        set.register(&right);
        set.register(&right);
        assert_eq!(set.others.len(), 1);
        assert!(set.activate(&right));
        assert_eq!(set.active.tabs.len(), 1);
        assert!(set.active.focused_title.is_empty());
        let right_id = set.active.tab().id;
        assert_ne!(left_id, right_id);
        assert!(!set.activate(&unknown));
        assert_eq!(set.active.tab().id, right_id);
        assert!(set.get_mut(&left).is_some());
        assert_eq!(set.locate_tab(next_id), Some((&left, 1)));
        assert!(set.activate(&left));
        assert_eq!(set.active.tab().id, next_id);
        assert_eq!(set.active.focused_title, "left");
        assert_eq!(set.locate_tab(right_id), Some((&right, 0)));
    }

    #[test]
    fn retiring_active_output_preserves_both_outputs_tabs_and_selects_migrated_tab() {
        let a = output("left");
        let b = output("right");
        let mut set = OutputWorkspaces::default();
        set.register(&a);
        set.register(&b);
        let left = set.active.tab().id;
        set.active.tabs.push(TabPage::new());
        set.active.active_tab = 1;
        let current = set.active.tab().id;
        let right = set.get(&b).unwrap().tab().id;
        assert!(set.retire(&a, &b));
        assert!(set.get(&a).is_none());
        assert_eq!(set.active.output(), Some(&b));
        assert_eq!(
            set.active
                .tabs
                .iter()
                .map(|page| page.id)
                .collect::<Vec<_>>(),
            vec![right, left, current]
        );
        assert_eq!(set.active.tab().id, current);
    }

    #[test]
    fn retiring_inactive_output_preserves_active_tab_and_hidden_tabs() {
        let a = output("left");
        let b = output("right");
        let mut set = OutputWorkspaces::default();
        set.register(&a);
        set.register(&b);
        let left = set.active.tab().id;
        let right = set.get(&b).unwrap().tab().id;
        assert!(set.retire(&b, &a));
        assert_eq!(set.active.tab().id, left);
        assert_eq!(set.locate_tab(right), Some((&a, 1)));
        assert!(!set.retire(&a, &a));
    }

    #[test]
    fn global_pointer_crosses_adjacent_outputs_but_not_dead_space() {
        let left = Rectangle::new((0, 0).into(), (1280, 800).into());
        let right = Rectangle::new((1280, -140).into(), (1920, 1080).into());
        assert_eq!(
            clamp_pointer([left].into_iter(), (1300.0, -10.0).into()),
            Some((1279.0, 0.0).into())
        );
        assert_eq!(
            clamp_pointer([left, right].into_iter(), (1300.0, -10.0).into()),
            Some((1300.0, -10.0).into())
        );
        assert_eq!(
            clamp_pointer([left, right].into_iter(), (100.0, -30.0).into()),
            Some((100.0, 0.0).into())
        );
        assert_eq!(
            clamp_pointer([left, right].into_iter(), (5000.0, 300.0).into()),
            Some((3199.0, 300.0).into())
        );
        assert_eq!(
            combined_bounds([left, right].into_iter()),
            Some(Rectangle::new((0, -140).into(), (3200, 1080).into()))
        );
    }

    #[test]
    fn adjacent_outputs_have_independent_local_pointer_coordinates() {
        use smithay::{desktop::Space, output::Mode};
        let mut space = Space::<Window>::default();
        let left = output("left");
        let right = output("right");
        left.change_current_state(
            Some(Mode {
                size: (1280, 800).into(),
                refresh: 60_000,
            }),
            None,
            None,
            None,
        );
        right.change_current_state(
            Some(Mode {
                size: (1920, 1080).into(),
                refresh: 75_000,
            }),
            None,
            None,
            None,
        );
        space.map_output(&left, (0, 0));
        space.map_output(&right, (1280, -140));
        let left_bounds = space.output_geometry(&left).unwrap();
        let right_bounds = space.output_geometry(&right).unwrap();

        let cursor = (1280.0, 0.0).into();
        assert_eq!(local_pointer(left_bounds, cursor), None);
        assert_eq!(
            local_pointer(right_bounds, cursor),
            Some((0.0, 140.0).into())
        );

        let cursor = (1279.0, 10.0).into();
        assert_eq!(local_pointer(left_bounds, cursor), Some(cursor));
        assert_eq!(local_pointer(right_bounds, cursor), None);
        assert_eq!(
            local_pointer(right_bounds, (1400.0, -130.0).into()),
            Some((120.0, 10.0).into())
        );
    }

    #[test]
    fn workspace_keeps_explicit_output_identity_and_independent_tabs() {
        let mut left = OutputWorkspace::default();
        let mut right = OutputWorkspace::default();
        assert!(left.output().is_none());
        assert!(right.output().is_none());
        let a = output("left");
        let b = output("right");
        left.bind_output(&a);
        right.bind_output(&b);
        assert!(left.output() == Some(&a));
        assert!(right.output() == Some(&b));
        assert_ne!(left.tab().id, right.tab().id);
        left.tabs.push(TabPage::new());
        left.active_tab = 1;
        left.tab_mut().next_split = Some(Axis::Y);
        left.focused_title = "left title".into();
        assert_eq!(left.tab().next_split, Some(Axis::Y));
        assert_eq!(right.tabs.len(), 1);
        assert_eq!(right.active_tab, 0);
        assert!(right.tab().next_split.is_none());
        assert!(right.focused_title.is_empty());
    }
}
