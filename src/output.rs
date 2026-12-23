//! Output-local workspace state, independent of the backend's scanout resources.
use smithay::{
    desktop::Window,
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle},
};

use crate::layout::{Axis, Layout};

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
