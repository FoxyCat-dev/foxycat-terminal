//! Pure tab and binary split-pane tree model (`SPEC-TERM-001`
//! FR-TERM-014/015) including layout geometry, directional focus, zoom, and
//! divider hit-testing metadata.

pub type PaneId = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDirection {
    /// Side-by-side panes (`split_right`).
    Vertical,
    /// Stacked panes (`split_down`).
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Branch {
    First,
    Second,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SplitNode {
    Leaf(PaneId),
    Split {
        direction: SplitDirection,
        ratio: f32,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GridRect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl GridRect {
    pub fn right(self) -> usize {
        self.x + self.width
    }

    pub fn bottom(self) -> usize {
        self.y + self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneLayout {
    pub pane: PaneId,
    pub rect: GridRect,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DividerLayout {
    pub path: Vec<Branch>,
    pub direction: SplitDirection,
    /// Grid-unit area of the split that owns this divider.
    pub area: GridRect,
    /// Divider coordinate in grid units (x for Vertical, y for Horizontal).
    pub position: usize,
    /// Start coordinate of the divider span.
    pub span_start: usize,
    /// Length of the divider span in grid units.
    pub span_length: usize,
    /// Clamped ratio bounds for this split and area size.
    pub min_ratio: f32,
    pub max_ratio: f32,
}

impl SplitNode {
    pub fn contains(&self, pane: PaneId) -> bool {
        match self {
            Self::Leaf(id) => *id == pane,
            Self::Split { first, second, .. } => first.contains(pane) || second.contains(pane),
        }
    }

    pub fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf(_) => 1,
            Self::Split { first, second, .. } => first.leaf_count() + second.leaf_count(),
        }
    }

    pub fn first_leaf(&self) -> PaneId {
        match self {
            Self::Leaf(id) => *id,
            Self::Split { first, .. } => first.first_leaf(),
        }
    }

    /// First leaf of the sibling subtree at the nearest enclosing split.
    pub fn sibling_leaf(&self, target: PaneId) -> Option<PaneId> {
        match self {
            Self::Leaf(_) => None,
            Self::Split { first, second, .. } => {
                if first.contains(target) {
                    first
                        .sibling_leaf(target)
                        .or_else(|| Some(second.first_leaf()))
                } else if second.contains(target) {
                    second
                        .sibling_leaf(target)
                        .or_else(|| Some(first.first_leaf()))
                } else {
                    None
                }
            }
        }
    }

    pub fn min_width(&self) -> usize {
        match self {
            Self::Leaf(_) => 2,
            Self::Split {
                direction: SplitDirection::Vertical,
                first,
                second,
                ..
            } => first.min_width() + second.min_width(),
            Self::Split {
                direction: SplitDirection::Horizontal,
                first,
                second,
                ..
            } => first.min_width().max(second.min_width()),
        }
    }

    pub fn min_height(&self) -> usize {
        match self {
            Self::Leaf(_) => 1,
            Self::Split {
                direction: SplitDirection::Horizontal,
                first,
                second,
                ..
            } => first.min_height() + second.min_height(),
            Self::Split {
                direction: SplitDirection::Vertical,
                first,
                second,
                ..
            } => first.min_height().max(second.min_height()),
        }
    }

    pub fn split_leaf(
        &mut self,
        target: PaneId,
        direction: SplitDirection,
        new_pane: PaneId,
    ) -> bool {
        match self {
            Self::Leaf(id) if *id == target => {
                let old = Self::Leaf(*id);
                *self = Self::Split {
                    direction,
                    ratio: 0.5,
                    first: Box::new(old),
                    second: Box::new(Self::Leaf(new_pane)),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Split { first, second, .. } => {
                if first.contains(target) {
                    first.split_leaf(target, direction, new_pane)
                } else if second.contains(target) {
                    second.split_leaf(target, direction, new_pane)
                } else {
                    false
                }
            }
        }
    }

    /// Removes a leaf, collapsing split nodes whose sibling becomes the sole
    /// remaining child. Returns `None` when the tree becomes empty.
    pub fn remove_leaf(&mut self, target: PaneId) -> Option<Option<SplitNode>> {
        match self {
            Self::Leaf(id) => (*id == target).then_some(None),
            Self::Split { first, second, .. } => {
                if first.contains(target) {
                    match first.remove_leaf(target)? {
                        None => {
                            let sibling = std::mem::replace(second.as_mut(), Self::Leaf(0));
                            Some(Some(sibling))
                        }
                        Some(new_first) => {
                            **first = new_first;
                            Some(None)
                        }
                    }
                } else if second.contains(target) {
                    match second.remove_leaf(target)? {
                        None => {
                            let sibling = std::mem::replace(first.as_mut(), Self::Leaf(0));
                            Some(Some(sibling))
                        }
                        Some(new_second) => {
                            **second = new_second;
                            Some(None)
                        }
                    }
                } else {
                    None
                }
            }
        }
    }

    pub fn set_ratio(&mut self, path: &[Branch], ratio: f32) -> bool {
        if let Some((branch, rest)) = path.split_first() {
            return match (branch, self) {
                (Branch::First, Self::Split { first, .. }) => first.set_ratio(rest, ratio),
                (Branch::Second, Self::Split { second, .. }) => second.set_ratio(rest, ratio),
                _ => false,
            };
        }
        match self {
            Self::Split { ratio: current, .. } => {
                *current = ratio.clamp(0.01, 0.99);
                true
            }
            Self::Leaf(_) => false,
        }
    }

    fn layout_into(
        &self,
        area: GridRect,
        out: &mut Vec<PaneLayout>,
        dividers: &mut Vec<DividerLayout>,
        path: &mut Vec<Branch>,
    ) {
        match self {
            Self::Leaf(id) => out.push(PaneLayout {
                pane: *id,
                rect: area,
            }),
            Self::Split {
                direction,
                ratio,
                first,
                second,
            } => match direction {
                SplitDirection::Vertical => {
                    let min_first = first.min_width();
                    let min_second = second.min_width();
                    let total = area.width.max(min_first + min_second);
                    let min_ratio = min_first as f32 / total as f32;
                    let max_ratio = 1.0 - min_second as f32 / total as f32;
                    let clamped = if min_ratio <= max_ratio {
                        ratio.clamp(min_ratio, max_ratio)
                    } else {
                        0.5
                    };
                    let first_width = (((area.width as f32) * clamped).round() as usize).clamp(
                        min_first,
                        area.width.saturating_sub(min_second).max(min_first),
                    );
                    let first_width = first_width.min(area.width);
                    let second_width = area.width.saturating_sub(first_width);
                    let first_area = GridRect {
                        width: first_width,
                        ..area
                    };
                    let second_area = GridRect {
                        x: area.x + first_width,
                        width: second_width,
                        ..area
                    };
                    dividers.push(DividerLayout {
                        path: path.clone(),
                        direction: SplitDirection::Vertical,
                        area,
                        position: area.x + first_width,
                        span_start: area.y,
                        span_length: area.height,
                        min_ratio,
                        max_ratio,
                    });
                    path.push(Branch::First);
                    first.layout_into(first_area, out, dividers, path);
                    path.pop();
                    path.push(Branch::Second);
                    second.layout_into(second_area, out, dividers, path);
                    path.pop();
                }
                SplitDirection::Horizontal => {
                    let min_first = first.min_height();
                    let min_second = second.min_height();
                    let total = area.height.max(min_first + min_second);
                    let min_ratio = min_first as f32 / total as f32;
                    let max_ratio = 1.0 - min_second as f32 / total as f32;
                    let clamped = if min_ratio <= max_ratio {
                        ratio.clamp(min_ratio, max_ratio)
                    } else {
                        0.5
                    };
                    let first_height = (((area.height as f32) * clamped).round() as usize).clamp(
                        min_first,
                        area.height.saturating_sub(min_second).max(min_first),
                    );
                    let first_height = first_height.min(area.height);
                    let second_height = area.height.saturating_sub(first_height);
                    let first_area = GridRect {
                        height: first_height,
                        ..area
                    };
                    let second_area = GridRect {
                        y: area.y + first_height,
                        height: second_height,
                        ..area
                    };
                    dividers.push(DividerLayout {
                        path: path.clone(),
                        direction: SplitDirection::Horizontal,
                        area,
                        position: area.y + first_height,
                        span_start: area.x,
                        span_length: area.width,
                        min_ratio,
                        max_ratio,
                    });
                    path.push(Branch::First);
                    first.layout_into(first_area, out, dividers, path);
                    path.pop();
                    path.push(Branch::Second);
                    second.layout_into(second_area, out, dividers, path);
                    path.pop();
                }
            },
        }
    }

    fn layout(
        &self,
        cols: usize,
        rows: usize,
        dividers: &mut Vec<DividerLayout>,
    ) -> Vec<PaneLayout> {
        let area = GridRect {
            x: 0,
            y: 0,
            width: cols,
            height: rows,
        };
        let mut out = Vec::new();
        let mut path = Vec::new();
        self.layout_into(area, &mut out, dividers, &mut path);
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub tree: SplitNode,
    pub active_pane: PaneId,
    pub zoomed: bool,
}

impl Tab {
    pub fn new(pane: PaneId) -> Self {
        Self {
            tree: SplitNode::Leaf(pane),
            active_pane: pane,
            zoomed: false,
        }
    }

    pub fn layout(&self, cols: usize, rows: usize) -> Vec<PaneLayout> {
        if self.zoomed {
            vec![PaneLayout {
                pane: self.active_pane,
                rect: GridRect {
                    x: 0,
                    y: 0,
                    width: cols.max(2),
                    height: rows.max(1),
                },
            }]
        } else {
            let mut dividers = Vec::new();
            self.tree.layout(cols, rows, &mut dividers)
        }
    }

    /// Layout used for PTY resize: all panes get their tree layout while the
    /// zoomed focused pane additionally expands to the full content area.
    pub fn resize_layouts(&self, cols: usize, rows: usize) -> Vec<PaneLayout> {
        let mut dividers = Vec::new();
        let mut layouts = self.tree.layout(cols, rows, &mut dividers);
        if self.zoomed {
            for layout in &mut layouts {
                if layout.pane == self.active_pane {
                    layout.rect = GridRect {
                        x: 0,
                        y: 0,
                        width: cols.max(2),
                        height: rows.max(1),
                    };
                }
            }
        }
        layouts
    }

    pub fn dividers(&self, cols: usize, rows: usize) -> Vec<DividerLayout> {
        if self.zoomed {
            return Vec::new();
        }
        let mut dividers = Vec::new();
        let area = GridRect {
            x: 0,
            y: 0,
            width: cols,
            height: rows,
        };
        let mut out = Vec::new();
        let mut path = Vec::new();
        self.tree
            .layout_into(area, &mut out, &mut dividers, &mut path);
        dividers
    }

    pub fn set_ratio(&mut self, path: &[Branch], ratio: f32) -> bool {
        self.tree.set_ratio(path, ratio)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosePaneResult {
    pub tab_closed: bool,
    pub window_empty: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workspace {
    pub tabs: Vec<Tab>,
    pub active_tab: usize,
}

impl Workspace {
    pub fn new(initial_pane: PaneId) -> Self {
        Self {
            tabs: vec![Tab::new(initial_pane)],
            active_tab: 0,
        }
    }

    pub fn active(&self) -> &Tab {
        &self.tabs[self.active_tab]
    }

    pub fn active_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active_tab]
    }

    pub fn active_pane(&self) -> PaneId {
        self.active().active_pane
    }

    pub fn min_grid_width(&self) -> usize {
        self.tabs
            .iter()
            .map(|tab| tab.tree.min_width())
            .max()
            .unwrap_or(2)
    }

    pub fn min_grid_height(&self) -> usize {
        self.tabs
            .iter()
            .map(|tab| tab.tree.min_height())
            .max()
            .unwrap_or(1)
    }

    pub fn grid_size_for_pixels(
        &self,
        width_px: f32,
        height_px: f32,
        cell_width: f32,
        cell_height: f32,
    ) -> (usize, usize) {
        let cols = ((width_px / cell_width.max(1.0)).floor() as usize).max(2);
        let rows = ((height_px / cell_height.max(1.0)).floor() as usize).max(1);
        (
            cols.max(self.min_grid_width()),
            rows.max(self.min_grid_height()),
        )
    }

    pub fn add_tab(&mut self, pane: PaneId) -> usize {
        self.tabs.push(Tab::new(pane));
        self.active_tab = self.tabs.len() - 1;
        self.active_tab
    }

    pub fn select_tab(&mut self, index: usize) -> bool {
        if index < self.tabs.len() && index != self.active_tab {
            self.active_tab = index;
            true
        } else {
            false
        }
    }

    pub fn next_tab(&mut self) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        self.active_tab = (self.active_tab + 1) % self.tabs.len();
        true
    }

    pub fn previous_tab(&mut self) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        self.active_tab = (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
        true
    }

    pub fn split_active(&mut self, direction: SplitDirection, new_pane: PaneId) -> bool {
        let tab = self.active_mut();
        let target = tab.active_pane;
        tab.zoomed = false;
        if tab.tree.split_leaf(target, direction, new_pane) {
            tab.active_pane = new_pane;
            true
        } else {
            false
        }
    }

    pub fn focus_direction(
        &mut self,
        direction: Direction,
        cols: usize,
        rows: usize,
    ) -> Option<PaneId> {
        if self.active().zoomed {
            return None;
        }
        let tab = self.active();
        let layouts = tab.layout(cols, rows);
        let current = layouts
            .iter()
            .find(|layout| layout.pane == tab.active_pane)?;
        let current_rect = current.rect;
        let mut best: Option<(usize, usize, PaneId)> = None;
        for layout in layouts {
            if layout.pane == tab.active_pane {
                continue;
            }
            let rect = layout.rect;
            let (gap, orthogonal_distance) = match direction {
                Direction::Right if rect.x >= current_rect.right() => {
                    let overlap = vertical_overlap(current_rect, rect);
                    if !overlap {
                        continue;
                    }
                    (
                        rect.x - current_rect.right(),
                        center_distance(current_rect.y, rect.y, current_rect.height, rect.height),
                    )
                }
                Direction::Left if rect.right() <= current_rect.x => {
                    if !vertical_overlap(current_rect, rect) {
                        continue;
                    }
                    (
                        current_rect.x - rect.right(),
                        center_distance(current_rect.y, rect.y, current_rect.height, rect.height),
                    )
                }
                Direction::Down if rect.y >= current_rect.bottom() => {
                    if !horizontal_overlap(current_rect, rect) {
                        continue;
                    }
                    (
                        rect.y - current_rect.bottom(),
                        center_distance(current_rect.x, rect.x, current_rect.width, rect.width),
                    )
                }
                Direction::Up if rect.bottom() <= current_rect.y => {
                    if !horizontal_overlap(current_rect, rect) {
                        continue;
                    }
                    (
                        current_rect.y - rect.bottom(),
                        center_distance(current_rect.x, rect.x, current_rect.width, rect.width),
                    )
                }
                _ => continue,
            };
            let candidate = (gap, orthogonal_distance, layout.pane);
            if best.as_ref().is_none_or(|existing| candidate < *existing) {
                best = Some(candidate);
            }
        }
        let (_, _, pane) = best?;
        self.active_mut().active_pane = pane;
        Some(pane)
    }

    pub fn toggle_zoom(&mut self) -> bool {
        let tab = self.active_mut();
        tab.zoomed = !tab.zoomed;
        tab.zoomed
    }

    pub fn close_pane(&mut self, pane: PaneId) -> Option<ClosePaneResult> {
        let tab_index = self.tabs.iter().position(|tab| tab.tree.contains(pane))?;
        if matches!(self.tabs[tab_index].tree, SplitNode::Leaf(_)) {
            self.tabs.remove(tab_index);
            let window_empty = self.tabs.is_empty();
            if !window_empty && tab_index <= self.active_tab {
                self.active_tab = if tab_index == self.active_tab {
                    tab_index.min(self.tabs.len() - 1)
                } else {
                    self.active_tab - 1
                };
            }
            return Some(ClosePaneResult {
                tab_closed: true,
                window_empty,
            });
        }
        let tab = &mut self.tabs[tab_index];
        let sibling = tab.tree.sibling_leaf(pane);
        let replacement = tab.tree.remove_leaf(pane).flatten();
        if let Some(new_tree) = replacement {
            tab.tree = new_tree;
        }
        if tab.tree.contains(pane) {
            return None;
        }
        if tab.active_pane == pane {
            tab.active_pane = sibling
                .filter(|pane| tab.tree.contains(*pane))
                .unwrap_or_else(|| tab.tree.first_leaf());
        }
        Some(ClosePaneResult {
            tab_closed: false,
            window_empty: false,
        })
    }
}

fn vertical_overlap(a: GridRect, b: GridRect) -> bool {
    a.y < b.bottom() && b.y < a.bottom()
}

fn horizontal_overlap(a: GridRect, b: GridRect) -> bool {
    a.x < b.right() && b.x < a.right()
}

fn center_distance(a_start: usize, b_start: usize, a_len: usize, b_len: usize) -> usize {
    let a_center = a_start * 2 + a_len;
    let b_center = b_start * 2 + b_len;
    a_center.abs_diff(b_center)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REQ: FR-TERM-003/014/015 — initial grid is one 80x24 pane; split right
    /// and split down produce the specified placement and active focus.
    #[test]
    fn splits_place_panes_and_layout() {
        let mut workspace = Workspace::new(1);
        assert_eq!(workspace.active_pane(), 1);
        assert_eq!(
            workspace.active().layout(80, 24),
            vec![PaneLayout {
                pane: 1,
                rect: GridRect {
                    x: 0,
                    y: 0,
                    width: 80,
                    height: 24
                }
            }]
        );
        assert!(workspace.split_active(SplitDirection::Vertical, 2));
        assert_eq!(workspace.active_pane(), 2);
        let layout = workspace.active().layout(80, 24);
        assert_eq!(
            layout,
            vec![
                PaneLayout {
                    pane: 1,
                    rect: GridRect {
                        x: 0,
                        y: 0,
                        width: 40,
                        height: 24
                    }
                },
                PaneLayout {
                    pane: 2,
                    rect: GridRect {
                        x: 40,
                        y: 0,
                        width: 40,
                        height: 24
                    }
                }
            ]
        );
        assert!(workspace.split_active(SplitDirection::Horizontal, 3));
        let layout = workspace.active().layout(80, 24);
        assert_eq!(layout.len(), 3);
        let right_top = layout.iter().find(|l| l.pane == 2).unwrap().rect;
        let right_bottom = layout.iter().find(|l| l.pane == 3).unwrap().rect;
        assert_eq!(right_top.x, 40);
        assert_eq!(right_top.width, 40);
        assert_eq!(right_top.height, 12);
        assert_eq!(right_bottom.x, 40);
        assert_eq!(right_bottom.y, 12);
        assert_eq!(right_bottom.height, 12);
    }

    /// REQ: FR-TERM-015 — directional focus selects adjacent panes, and
    /// clicking/activating updates active pane.
    #[test]
    fn directional_focus_and_tabs() {
        let mut workspace = Workspace::new(1);
        workspace.split_active(SplitDirection::Vertical, 2);
        workspace.split_active(SplitDirection::Horizontal, 3);
        // Active is pane 3 (bottom right). Focus left goes to pane 1 (full
        // height left pane) when overlap exists.
        assert_eq!(workspace.focus_direction(Direction::Up, 80, 24), Some(2));
        assert_eq!(workspace.focus_direction(Direction::Down, 80, 24), Some(3));
        assert_eq!(workspace.focus_direction(Direction::Left, 80, 24), Some(1));
        assert_eq!(workspace.focus_direction(Direction::Up, 80, 24), None);
        assert_eq!(workspace.focus_direction(Direction::Right, 80, 24), Some(2));

        assert_eq!(workspace.add_tab(4), 1);
        assert_eq!(workspace.active_pane(), 4);
        assert!(workspace.next_tab());
        assert_eq!(workspace.active_tab, 0);
        assert!(workspace.previous_tab());
        assert_eq!(workspace.active_tab, 1);
        assert!(workspace.select_tab(0));
        assert_eq!(workspace.active().active_pane, 2);
        assert!(!workspace.select_tab(9));
    }

    /// REQ: FR-TERM-009/015 — divider ratios clamp to keep every pane at
    /// least 2 columns x 1 row and updating a divider moves the boundary.
    #[test]
    fn divider_clamps_and_updates() {
        let mut workspace = Workspace::new(1);
        workspace.split_active(SplitDirection::Vertical, 2);
        workspace.split_active(SplitDirection::Horizontal, 3);
        let dividers = workspace.active().dividers(80, 24);
        assert_eq!(dividers.len(), 2);
        let root = dividers
            .iter()
            .find(|d| d.path.is_empty())
            .expect("root divider");
        assert_eq!(root.direction, SplitDirection::Vertical);
        assert_eq!(root.position, 40);
        assert!(root.min_ratio <= root.max_ratio);

        // Force extreme ratios; layout clamps so panes remain >= 2 cols.
        assert!(workspace.active_mut().set_ratio(&[], 0.001));
        let layout = workspace.active().layout(80, 24);
        let left = layout.iter().find(|l| l.pane == 1).unwrap().rect;
        let right = layout.iter().find(|l| l.pane == 2).unwrap().rect;
        assert!(left.width >= 2);
        assert!(right.width >= 2);
        assert_eq!(left.width + right.width, 80);
        assert!(left.width < right.width);

        // Tiny width still keeps the grid minimum enforced by Workspace.
        let (cols, rows) = workspace.grid_size_for_pixels(4.0, 10.0, 8.0, 15.0);
        assert!(cols >= workspace.min_grid_width());
        assert!(rows >= workspace.min_grid_height());
        assert!(cols >= 4);
        assert!(rows >= 2);

        // Horizontal ratio update.
        let nested_path = vec![Branch::Second];
        assert!(workspace.active_mut().set_ratio(&nested_path, 0.9));
        let layout = workspace.active().layout(80, 24);
        let top = layout.iter().find(|l| l.pane == 2).unwrap().rect;
        let bottom = layout.iter().find(|l| l.pane == 3).unwrap().rect;
        assert!(top.height >= 1 && bottom.height >= 1);
        assert_eq!(top.height + bottom.height, 24);
        assert!(bottom.height < top.height);
    }

    /// REQ: FR-TERM-015 — closing panes collapses siblings, closing the last
    /// tab reports window_empty, and zoom expands/restores the focused pane.
    #[test]
    fn close_and_zoom_lifecycle() {
        let mut workspace = Workspace::new(1);
        workspace.split_active(SplitDirection::Vertical, 2);
        workspace.split_active(SplitDirection::Horizontal, 3);
        let result = workspace.close_pane(3).unwrap();
        assert!(!result.tab_closed && !result.window_empty);
        assert_eq!(workspace.active().active_pane, 2);
        assert_eq!(workspace.active().tree.leaf_count(), 2);
        let layout = workspace.active().layout(80, 24);
        assert_eq!(layout.len(), 2);

        assert!(workspace.toggle_zoom());
        let zoomed = workspace.active().layout(80, 24);
        assert_eq!(zoomed.len(), 1);
        assert_eq!(zoomed[0].pane, 2);
        assert_eq!(zoomed[0].rect.width, 80);
        assert_eq!(zoomed[0].rect.height, 24);
        assert_eq!(workspace.active().dividers(80, 24).len(), 0);
        let resize_layouts = workspace.active().resize_layouts(80, 24);
        assert_eq!(resize_layouts.len(), 2);
        assert_eq!(
            resize_layouts
                .iter()
                .find(|l| l.pane == 2)
                .unwrap()
                .rect
                .width,
            80
        );
        assert_eq!(
            resize_layouts
                .iter()
                .find(|l| l.pane == 1)
                .unwrap()
                .rect
                .width,
            40
        );
        assert!(!workspace.toggle_zoom());
        assert_eq!(workspace.active().layout(80, 24).len(), 2);

        workspace.add_tab(4);
        assert_eq!(workspace.tabs.len(), 2);
        let result = workspace.close_pane(4).unwrap();
        assert!(result.tab_closed && !result.window_empty);
        assert_eq!(workspace.tabs.len(), 1);
        let result = workspace.close_pane(2).unwrap();
        assert!(!result.tab_closed && !result.window_empty);
        assert_eq!(workspace.active_pane(), 1);
        let result = workspace.close_pane(1).unwrap();
        assert!(result.tab_closed && result.window_empty);
        assert!(workspace.tabs.is_empty());
    }
}
