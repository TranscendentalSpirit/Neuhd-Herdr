use super::*;
use crate::protocol::{color_to_u32, modifier_to_u16, CellData};
use ratatui::style::Modifier;

#[derive(Clone, Copy, Default)]
pub(super) struct TitleStyle {
    emphasized: bool,
    color: Option<super::space_groups::SpaceGroupColor>,
}

pub(super) fn title_rect(hit: &PaneHit) -> Rect {
    if hit.inner_rect.y <= hit.rect.y {
        return Rect::default();
    }
    Rect::new(
        hit.rect.x.saturating_add(1),
        hit.rect.y,
        hit.rect.width.saturating_sub(2),
        1,
    )
}

impl ClientShellState {
    pub(super) fn isolated_pane_rect(&self) -> Option<Rect> {
        let (endpoint, pane_id) = self.isolated_pane.as_ref()?;
        if endpoint != &self.active_endpoint_id {
            return None;
        }
        self.hits
            .panes
            .iter()
            .find(|pane| &pane.pane_id == pane_id)
            .map(|pane| pane.rect)
    }

    pub(super) fn change_pane_title(
        &mut self,
        pane_id: String,
        action: ClientContextMenuAction,
        outcome: &mut ClientShellInput,
    ) {
        let style = self
            .pane_title_styles
            .entry(self.active_endpoint_id.clone())
            .or_default()
            .entry(pane_id)
            .or_default();
        match action {
            ClientContextMenuAction::ToggleTitleEmphasis => style.emphasized = !style.emphasized,
            ClientContextMenuAction::SetPaneTitleColor(color) => style.color = color,
            _ => return,
        }
        outcome.repaint = true;
    }

    pub(super) fn render_pane_presentation(
        &self,
        frame: &mut FrameData,
        occlusion: &mut crate::kitty_graphics::surface::Occlusion,
    ) {
        let screen = Rect::new(0, 0, frame.width, frame.height);
        if let Some(styles) = self.pane_title_styles.get(&self.active_endpoint_id) {
            for hit in &self.hits.panes {
                let Some(style) = styles.get(&hit.pane_id) else {
                    continue;
                };
                let rect = title_rect(hit).intersection(screen);
                if rect.is_empty() {
                    continue;
                }
                let foreground = style
                    .color
                    .map(|color| color.color(&self.config.palette))
                    .or_else(|| style.emphasized.then_some(self.config.palette.text));
                let start = usize::from(rect.y) * usize::from(frame.width);
                for cell in
                    &mut frame.cells[start + usize::from(rect.x)..start + usize::from(rect.right())]
                {
                    if cell.symbol == "─" || cell.symbol == "┬" || cell.symbol == "┼" {
                        continue;
                    }
                    if let Some(color) = foreground {
                        cell.fg = color_to_u32(color);
                    }
                    if style.emphasized {
                        cell.modifier |= modifier_to_u16(Modifier::BOLD);
                    }
                }
            }
        }
        let Some(pane) = self
            .isolated_pane_rect()
            .map(|rect| rect.intersection(screen))
        else {
            return;
        };
        let hide = [
            Rect::new(0, 0, frame.width, pane.y),
            Rect::new(
                0,
                pane.bottom(),
                frame.width,
                frame.height.saturating_sub(pane.bottom()),
            ),
            Rect::new(0, pane.y, pane.x, pane.height),
            Rect::new(
                pane.right(),
                pane.y,
                frame.width.saturating_sub(pane.right()),
                pane.height,
            ),
        ];
        let background = color_to_u32(self.config.palette.panel_bg);
        let blank = CellData {
            symbol: " ".into(),
            fg: background,
            bg: background,
            modifier: 0,
            skip: false,
            hyperlink: None,
        };
        for area in hide {
            occlusion.cover(area);
            for y in area.y..area.bottom() {
                let start = usize::from(y) * usize::from(frame.width);
                for cell in
                    &mut frame.cells[start + usize::from(area.x)..start + usize::from(area.right())]
                {
                    cell.clone_from(&blank);
                }
            }
        }
        if frame
            .cursor
            .as_ref()
            .is_some_and(|cursor| !super::contains(pane, (cursor.x, cursor.y)))
        {
            frame.cursor = None;
        }
    }
}
