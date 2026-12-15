use ratatui::layout::Rect;

use crate::preview::Tab;

pub const MIN_WIDTH: u16 = 24;
pub const MIN_HEIGHT: u16 = 6;
const PARENT_FROM: u16 = 90;
const PREVIEW_FROM: u16 = 50;

/// Outer rectangles; a panel that does not fit is empty.
#[derive(Debug, Clone, Copy, Default)]
pub struct Areas {
    pub header: Rect,
    pub parent: Rect,
    pub objects: Rect,
    pub preview: Rect,
    pub status: Rect,
    pub bar: Rect,
}

impl Areas {
    pub fn rows(&self) -> usize {
        usize::from(self.objects.height.saturating_sub(2)).max(1)
    }

    pub fn preview_rows(&self) -> usize {
        usize::from(self.preview.height.saturating_sub(2)).max(1)
    }

    pub fn preview_width(&self) -> usize {
        usize::from(self.preview.width.saturating_sub(2)).max(20)
    }

    /// A centred dialog for `rows` of content, at most `widest` columns.
    pub fn dialog(&self, width: u16, height: u16, rows: usize, widest: u16) -> Rect {
        let w = width.saturating_sub(4).min(widest);
        let wanted = u16::try_from(rows).unwrap_or(u16::MAX).saturating_add(2 + FOOTER);
        let h = wanted.min(height.saturating_sub(4).min(22)).max(3).min(height);
        Rect::new((width - w) / 2, (height - h) / 2, w, h)
    }
}

/// What the columns serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Browse,
    /// The preview has focus: the list takes the parent's column and the
    /// preview the other two, one step along the path.
    Read,
    Zoom,
}

/// One to one and a half to the rest, like the panels of a file manager.
pub fn compute(width: u16, height: u16, mode: Mode) -> Areas {
    let body = height.saturating_sub(3);
    let line = |y| Rect::new(0, y, width, 1);
    let mut areas = Areas {
        header: line(0),
        status: line(height.saturating_sub(2)),
        bar: line(height.saturating_sub(1)),
        ..Areas::default()
    };
    if mode == Mode::Zoom {
        areas.preview = Rect::new(0, 1, width, body);
        return areas;
    }
    if mode == Mode::Read && width >= PARENT_FROM {
        let objects = width / 6;
        areas.parent = Rect::new(0, 1, 0, body);
        areas.objects = Rect::new(0, 1, objects, body);
        areas.preview = Rect::new(objects, 1, width - objects, body);
        return areas;
    }
    let parent = if width >= PARENT_FROM { width / 6 } else { 0 };
    let preview = if width >= PREVIEW_FROM { width / 2 } else { 0 };
    let objects = width - parent - preview;
    areas.parent = Rect::new(0, 1, parent, body);
    areas.objects = Rect::new(parent, 1, objects, body);
    areas.preview = Rect::new(parent + objects, 1, preview, body);
    areas
}

pub fn within(area: Rect, x: u16, y: u16) -> bool {
    area.contains((x, y).into())
}

/// Cells before the first tab name: the corner.
const TAB_START: usize = 1;

/// Rows at a dialog's foot: a blank and the buttons.
pub const FOOTER: u16 = 2;

pub fn tab_at(x: usize) -> Option<Tab> {
    let mut at = TAB_START;
    for tab in Tab::ALL {
        let end = at + tab.name().len();
        if (at..end).contains(&x) {
            return Some(tab);
        }
        at = end + 3;
    }
    None
}
