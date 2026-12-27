//! Output-local workspace state, independent of the backend's scanout resources.
use smithay::{
    desktop::Window,
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle},
};

use crate::{
    floating::FloatGeometry,
    layout::{Axis, Layout, TileRect},
};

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
            let mut workspace = OutputWorkspace::new(self.next_number());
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

    pub(crate) fn prune_hidden_empty(&mut self, retained: impl Fn(u64) -> bool) {
        for owner in std::iter::once(&mut self.active).chain(&mut self.others) {
            owner.prune_hidden_empty(&retained);
        }
    }

    pub(crate) fn locate_window(&self, root: &WlSurface) -> Option<(&Output, usize, &Window)> {
        self.iter().find_map(|workspace| {
            let (tab, window) = workspace.window_on_tab(root)?;
            Some((workspace.output()?, tab, window))
        })
    }

    /// Workspace numbers are global, independent of monitor order or
    /// local storage index. The separate opaque ID prevents a delayed
    /// application launch from targeting a recycled workspace number.
    pub(crate) fn locate_number(&self, number: u32) -> Option<(&Output, usize)> {
        self.iter().find_map(|owner| {
            let index = owner
                .tabs
                .iter()
                .position(|page| page.number == number && page.selected)?;
            Some((owner.output()?, index))
        })
    }

    pub(crate) fn next_number(&self) -> u32 {
        // No persistent index or extra allocation; this is called only on
        // workspace creation, never in the rendering or ordinary key path.
        (1..=u32::MAX)
            .find(|number| {
                !self
                    .iter()
                    .any(|owner| owner.tabs.iter().any(|p| p.number == *number))
            })
            .expect("workspace number space exhausted")
    }

    pub(crate) fn create_page(&mut self, output: &Output, number: Option<u32>) -> Option<usize> {
        let number = number.unwrap_or_else(|| self.next_number());
        if number == 0 || self.locate_number(number).is_some() {
            return None;
        }
        let owner = self.get_mut(output)?;
        let index = owner.workspace_range(owner.active_tab).end;
        owner.tabs.insert(index, TabPage::new(number));
        Some(index)
    }

    /// Each numbered workspace is a contiguous group of independent tab
    /// pages. The flat storage avoids a second allocation for the common
    /// one-tab workspace. A new tab follows its originating tab.
    pub(crate) fn create_inner_page(
        &mut self,
        output: &Output,
        anchor: Option<u64>,
    ) -> Option<usize> {
        let owner = self.get_mut(output)?;
        let origin = anchor
            .and_then(|id| owner.tabs.iter().position(|page| page.id == id))
            .unwrap_or(owner.active_tab);
        let index = origin + 1;
        let mut page = TabPage::new(owner.tabs[origin].number);
        page.selected = false;
        owner.tabs.insert(index, page);
        if owner.active_tab >= index {
            owner.active_tab += 1;
        }
        Some(index)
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
        Self::new(1)
    }
}

impl OutputWorkspace {
    fn new(number: u32) -> Self {
        Self {
            output: None,
            tabs: vec![TabPage::new(number)],
            active_tab: 0,
            focused_title: String::new(),
        }
    }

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

    pub(crate) fn workspace_range(&self, index: usize) -> std::ops::Range<usize> {
        let number = self.tabs[index].number;
        let mut start = index;
        while start > 0 && self.tabs[start - 1].number == number {
            start -= 1;
        }
        let mut end = index + 1;
        while end < self.tabs.len() && self.tabs[end].number == number {
            end += 1;
        }
        start..end
    }

    /// Convert a one-based tab number within the active numbered workspace.
    pub(crate) fn inner_tab_index(&self, number: usize) -> Option<usize> {
        let range = self.workspace_range(self.active_tab);
        let offset = number.checked_sub(1)?;
        (offset < range.len()).then(|| range.start + offset)
    }

    pub(crate) fn tab_position(&self) -> Option<(usize, usize)> {
        let range = self.workspace_range(self.active_tab);
        (range.len() > 1).then(|| (self.active_tab - range.start + 1, range.len()))
    }

    pub(crate) fn select_page(&mut self, index: usize) {
        let range = self.workspace_range(index);
        for page in &mut self.tabs[range] {
            page.selected = false;
        }
        self.tabs[index].selected = true;
        self.active_tab = index;
    }

    pub(crate) fn adjacent_inner(&self, backwards: bool) -> usize {
        let range = self.workspace_range(self.active_tab);
        let step = if backwards { range.len() - 1 } else { 1 };
        range.start + (self.active_tab - range.start + step) % range.len()
    }

    pub(crate) fn adjacent_workspace(&self, backwards: bool) -> usize {
        let range = self.workspace_range(self.active_tab);
        if backwards {
            self.tabs[..range.start]
                .iter()
                .rposition(|page| page.selected)
                .or_else(|| self.tabs.iter().rposition(|page| page.selected))
        } else {
            self.tabs[range.end..]
                .iter()
                .position(|page| page.selected)
                .map(|index| index + range.end)
                .or_else(|| self.tabs.iter().position(|page| page.selected))
        }
        .unwrap_or(self.active_tab)
    }

    /// Remove only a non-visible page. If it was the remembered tab of a
    /// hidden workspace, retain the nearest sibling's independent layout.
    pub(crate) fn remove_page(&mut self, index: usize) {
        debug_assert_ne!(self.active_tab, index);
        let range = self.workspace_range(index);
        if self.tabs[index].selected && range.len() > 1 {
            let neighbor = if index > range.start {
                index - 1
            } else {
                index + 1
            };
            self.tabs[neighbor].selected = true;
        }
        self.tabs.remove(index);
        if self.active_tab > index {
            self.active_tab -= 1;
        }
    }

    /// Keep one visible workspace per output, even if it is empty.
    /// Drop an entire hidden numbered group only when no page owns a window
    /// (including floating windows) or a pending toplevel awaiting a buffer.
    fn prune_hidden_empty(&mut self, retained: &impl Fn(u64) -> bool) {
        let mut end = self.tabs.len();
        while end > 0 {
            let range = self.workspace_range(end - 1);
            let start = range.start;
            if !range.contains(&self.active_tab)
                && self.tabs[range.clone()]
                    .iter()
                    .all(|page| !page.has_windows() && !retained(page.id))
            {
                let count = range.len();
                self.tabs.drain(range);
                if self.active_tab >= end {
                    self.active_tab -= count;
                }
            }
            end = start;
        }
    }

    pub(crate) fn window_on_tab(&self, root: &WlSurface) -> Option<(usize, &Window)> {
        self.tabs.iter().enumerate().find_map(|(index, page)| {
            page.find_any_window(&|window| {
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
    pub(crate) number: u32,
    pub layout: Layout<Window>,
    pub(crate) floating: Vec<FloatingWindow>,
    pub(crate) minimized: Option<Box<MinimizedWindow>>,
    pub next_split: Option<Axis>,
    pub(crate) expansion: Option<WindowExpansion>,
    pub focus: Option<WlSurface>,
    /// Exactly one page per numbered workspace is remembered for global
    /// workspace selection; only the output's active page is visible.
    pub(crate) selected: bool,
}

/// The same visibility override supports two independently defined modes.
/// WM zoom reserves the toolbar and does not set the client fullscreen state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExpansionMode {
    Zoom,
    ClientFullscreen { restore_zoom: bool },
}

#[derive(Clone)]
pub(crate) struct WindowExpansion {
    pub(crate) surface: WlSurface,
    pub(crate) mode: ExpansionMode,
}

pub(crate) struct MinimizedWindow {
    pub(crate) window: Window,
    original: Layout<WlSurface>,
    expansion: Option<ExpansionMode>,
}

fn window_root(window: &Window) -> WlSurface {
    window
        .toplevel()
        .expect("toplevel layout")
        .wl_surface()
        .clone()
}

pub(crate) struct FloatingWindow {
    pub(crate) window: Window,
    pub(crate) geometry: FloatGeometry,
}

impl TabPage {
    pub(crate) fn expanded_surface(&self) -> Option<&WlSurface> {
        self.expansion.as_ref().map(|expansion| &expansion.surface)
    }

    pub(crate) fn client_fullscreen(&self) -> bool {
        self.expansion.as_ref().is_some_and(|expansion| {
            matches!(expansion.mode, ExpansionMode::ClientFullscreen { .. })
        })
    }

    pub(crate) fn find_window(&self, matches: &impl Fn(&Window) -> bool) -> Option<&Window> {
        self.layout.find(matches).or_else(|| {
            self.floating
                .iter()
                .map(|item| &item.window)
                .find(|window| matches(window))
        })
    }

    pub(crate) fn find_any_window(&self, matches: &impl Fn(&Window) -> bool) -> Option<&Window> {
        self.find_window(matches).or_else(|| {
            self.minimized
                .as_ref()
                .map(|item| &item.window)
                .filter(|window| matches(window))
        })
    }

    pub(crate) fn has_windows(&self) -> bool {
        self.minimized.is_some() || self.last_window().is_some()
    }

    pub(crate) fn is_minimized(&self, window: &Window) -> bool {
        self.minimized
            .as_ref()
            .is_some_and(|item| &item.window == window)
    }

    pub(crate) fn minimize_tiled(&mut self, window: &Window) -> bool {
        if self.minimized.is_some() || self.layout.find(&|tile| tile == window).is_none() {
            return false;
        }
        let original = self.layout.map(&mut window_root);
        let expansion = if self.expanded_surface() == Some(&window_root(window)) {
            self.expansion.take().map(|expansion| expansion.mode)
        } else {
            None
        };
        self.layout.remove(window);
        self.minimized = Some(Box::new(MinimizedWindow {
            window: window.clone(),
            original,
            expansion,
        }));
        true
    }

    /// Restore the exact tree if all remaining leaves and divider ratios
    /// match the collapsed original. If not, insert like an ordinary app.
    pub(crate) fn restore_minimized(
        &mut self,
        anchor: Option<&Window>,
        bounds: TileRect,
    ) -> Option<Window> {
        let minimized = self.minimized.take()?;
        let root = window_root(&minimized.window);
        let mut collapsed = minimized.original.clone();
        collapsed.remove(&root);
        let current = self.layout.map(&mut window_root);
        let unchanged = current == collapsed;
        let window = minimized.window;
        if unchanged {
            self.layout = minimized.original.map(&mut |surface| {
                if surface == &root {
                    window.clone()
                } else {
                    self.layout
                        .find(&|tile| &window_root(tile) == surface)
                        .expect("matching layout snapshot")
                        .clone()
                }
            });
        } else {
            let axis = if self.layout.last().is_some() {
                self.next_split.take()
            } else {
                None
            };
            self.layout.insert(window.clone(), anchor, bounds, axis);
        }
        self.expansion = minimized
            .expansion
            .filter(|_| unchanged)
            .map(|mode| WindowExpansion {
                surface: root.clone(),
                mode,
            });
        self.focus = Some(root);
        Some(window)
    }

    pub(crate) fn last_window(&self) -> Option<&Window> {
        self.floating
            .last()
            .map(|item| &item.window)
            .or_else(|| self.layout.last())
    }

    pub(crate) fn floating_geometry(&self, window: &Window) -> Option<FloatGeometry> {
        self.floating
            .iter()
            .find(|item| &item.window == window)
            .map(|item| item.geometry)
    }

    pub(crate) fn floating_geometry_mut(&mut self, window: &Window) -> Option<&mut FloatGeometry> {
        self.floating
            .iter_mut()
            .find(|item| &item.window == window)
            .map(|item| &mut item.geometry)
    }

    pub(crate) fn remove_window(&mut self, window: &Window) -> Option<FloatGeometry> {
        self.remove_window_with_layout(window, false)
    }

    pub(crate) fn remove_window_for_move(&mut self, window: &Window) -> Option<FloatGeometry> {
        self.remove_window_with_layout(window, true)
    }

    fn remove_window_with_layout(&mut self, window: &Window, local: bool) -> Option<FloatGeometry> {
        if self.is_minimized(window) {
            self.minimized = None;
            None
        } else if let Some(index) = self.floating.iter().position(|item| &item.window == window) {
            Some(self.floating.remove(index).geometry)
        } else {
            if local {
                self.layout.remove_local(window);
            } else {
                self.layout.remove(window);
            }
            None
        }
    }

    pub(crate) fn insert_window(
        &mut self,
        window: Window,
        anchor: Option<&Window>,
        bounds: TileRect,
        axis: Option<Axis>,
        floating: Option<FloatGeometry>,
    ) {
        if let Some(geometry) = floating {
            self.floating.push(FloatingWindow { window, geometry });
        } else {
            self.layout.insert(window, anchor, bounds, axis);
        }
    }

    pub(crate) fn placements(&self, bounds: TileRect) -> Vec<(Window, TileRect)> {
        let mut placed = self.layout.placements(bounds);
        placed.extend(
            self.floating
                .iter()
                .map(|item| (item.window.clone(), item.geometry.resolve(bounds))),
        );
        placed
    }

    /// For explicit listing/close operations only; placements deliberately
    /// exclude the minimized window from rendering, hit testing and focus.
    pub(crate) fn all_windows(&self, bounds: TileRect) -> impl Iterator<Item = Window> + '_ {
        self.placements(bounds)
            .into_iter()
            .map(|(window, _)| window)
            .chain(self.minimized.iter().map(|item| item.window.clone()))
    }

    pub fn new(number: u32) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            number,
            layout: Layout::Empty,
            floating: Vec::new(),
            minimized: None,
            next_split: None,
            expansion: None,
            focus: None,
            selected: true,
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
    fn hidden_empty_workspace_groups_are_reclaimed_but_visible_and_pending_survive() {
        let a = output("a");
        let b = output("b");
        let mut set = OutputWorkspaces::default();
        set.register(&a);
        set.register(&b);
        let old = set.active.tab().id;
        let other = set.get(&b).unwrap().tab().id;
        let pending = set.create_page(&a, Some(7)).unwrap();
        let pending_id = set.active.tabs[pending].id;
        let target = set.create_page(&a, Some(8)).unwrap();
        set.active.select_page(target);
        let visible = set.active.tab().id;
        set.prune_hidden_empty(|id| id == pending_id);
        assert!(set.locate_tab(old).is_none());
        assert_eq!(set.active.tab().id, visible);
        assert!(set.locate_tab(other).is_some());
        assert!(set.locate_tab(pending_id).is_some());
        set.prune_hidden_empty(|_| false);
        assert_eq!(set.active.tabs.len(), 1);
        assert!(set.locate_tab(pending_id).is_none());
        assert_eq!(set.next_number(), 1);
    }

    #[test]
    fn workspace_numbers_are_global_and_reuse_never_reuses_launch_identity() {
        let a = output("left");
        let b = output("right");
        let mut set = OutputWorkspaces::default();
        set.register(&a);
        set.register(&b);
        assert_eq!(set.locate_number(1), Some((&a, 0)));
        assert_eq!(set.locate_number(2), Some((&b, 0)));
        let index = set.create_page(&b, Some(7)).unwrap();
        let id = set.get(&b).unwrap().tabs[index].id;
        assert_eq!(set.locate_number(7), Some((&b, index)));
        assert!(set.create_page(&a, Some(7)).is_none());
        assert!(set.create_page(&a, Some(0)).is_none());
        assert_eq!(set.next_number(), 3);
        assert!(set.activate(&b));
        assert_eq!(set.locate_number(1), Some((&a, 0)));
        set.active.tabs.remove(index);
        assert!(set.locate_tab(id).is_none());
        let index = set.create_page(&b, Some(7)).unwrap();
        assert_ne!(set.get(&b).unwrap().tabs[index].id, id);
        assert!(set.retire(&b, &a));
        assert_eq!(set.locate_number(2), Some((&a, 1)));
        assert_eq!(set.locate_number(7), Some((&a, 2)));
        set.register(&b);
        assert_eq!(set.locate_number(3), Some((&b, 0)));
    }

    #[test]
    fn workspace_tabs_have_independent_layouts_and_remembered_selection() {
        let a = output("left");
        let b = output("right");
        let mut set = OutputWorkspaces::default();
        set.register(&a);
        set.register(&b);
        let first = set.active.tab().id;
        let second = set.create_inner_page(&a, Some(first)).unwrap();
        assert_eq!(set.locate_number(1), Some((&a, 0)));
        set.active.select_page(second);
        let second_id = set.active.tab().id;
        assert_eq!(set.active.tab_position(), Some((2, 2)));
        assert_eq!(set.active.inner_tab_index(1), Some(0));
        assert_eq!(set.active.inner_tab_index(2), Some(1));
        assert_eq!(set.active.inner_tab_index(0), None);
        assert_eq!(set.active.inner_tab_index(3), None);
        assert_eq!(set.active.adjacent_inner(false), 0);
        assert_eq!(set.active.adjacent_inner(true), 0);
        set.active.tab_mut().next_split = Some(Axis::Y);
        assert!(set.active.tabs[0].next_split.is_none());
        let workspace = set.create_page(&a, Some(7)).unwrap();
        assert_eq!(workspace, 2);
        set.active.select_page(workspace);
        assert_eq!(set.active.tab_position(), None);
        assert_eq!(set.active.inner_tab_index(1), Some(workspace));
        assert_eq!(set.active.inner_tab_index(2), None);
        assert_eq!(set.active.adjacent_inner(false), workspace);
        assert_eq!(set.active.adjacent_workspace(true), second);
        assert_eq!(set.locate_number(1), Some((&a, second)));
        // A slow launch inserts in its original (currently hidden) group.
        let third = set.create_inner_page(&a, Some(first)).unwrap();
        assert_eq!(third, 1);
        assert_eq!(set.active.tab().number, 7);
        assert_eq!(set.locate_tab(second_id), Some((&a, 2)));
        assert_eq!(set.locate_number(1), Some((&a, 2)));
        assert_eq!(set.active.workspace_range(0), 0..3);
        set.active.remove_page(2);
        assert_eq!(set.locate_number(1), Some((&a, 1)));
        assert_eq!(set.active.tab().number, 7);
        set.active.select_page(1);
        assert_eq!(set.active.tab_position(), Some((2, 2)));
        assert_eq!(set.next_number(), 3);
        // Hotplug transfers the workspace and both of its tabs together.
        assert!(set.retire(&a, &b));
        assert_eq!(set.locate_number(1), Some((&b, 2)));
        assert_eq!(set.active.tab_position(), Some((2, 2)));
        assert_eq!(set.active.tab().number, 1);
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
        set.create_page(&left, None).unwrap();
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
        set.create_page(&a, None).unwrap();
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
        let mut right = OutputWorkspace::new(2);
        assert!(left.output().is_none());
        assert!(right.output().is_none());
        let a = output("left");
        let b = output("right");
        left.bind_output(&a);
        right.bind_output(&b);
        assert!(left.output() == Some(&a));
        assert!(right.output() == Some(&b));
        assert_ne!(left.tab().id, right.tab().id);
        left.tabs.push(TabPage::new(3));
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
