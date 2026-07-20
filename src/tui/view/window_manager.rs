//! Window manager overlay (`W`): create/rename/delete/move/switch windows.
//!
//! Lists all 9 slots (builtins + customs + empties) in a centered modal with
//! the cursor highlighting the focused entry. Capability gating comes from
//! `WindowFlags` (checked in the key handler in `src/tui/input.rs`) — the
//! renderer only reflects the current state.

use ratatui::{
    layout::{Alignment, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};

use crate::tui::app::App;
use crate::tui::view::theme::{is_ascii, h_line, Theme, ASCII_BORDER_SET};
use crate::tui::window::MAX_WINDOWS;

/// Render the window-manager overlay. Reads `app.overlay` (the
/// `WindowManager` variant) for cursor / editing_label / pending_move, and
/// `app.windows.slots` for the per-slot contents.
pub fn render(f: &mut Frame, area: Rect, app: &App) {
    let (cursor, editing_label, pending_move) = match &app.overlay {
        Some(crate::tui::app::Overlay::WindowManager {
            cursor,
            editing_label,
            pending_move,
        }) => (*cursor, editing_label.clone(), *pending_move),
        _ => return,
    };

    let w = 44u16.min(area.width);
    let h = 16u16.min(area.height);
    let x = area.x + (area.width - w) / 2;
    let y = area.y + (area.height - h) / 2;
    let modal = Rect::new(x, y, w, h);

    f.render_widget(Clear, modal);

    let theme = Theme::default();
    let dim = theme.status_description();
    let active = theme.tab(true);
    let text = Style::default().fg(theme.text);
    let header = theme.status_key();

    let border = if is_ascii() {
        Block::default()
            .borders(Borders::ALL)
            .border_set(ASCII_BORDER_SET)
            .border_style(Style::default().fg(theme.dim))
            .title(Span::styled(" Windows ", header))
    } else {
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.dim))
            .title(Span::styled(" Windows ", header))
    };
    let inner = border.inner(modal);
    f.render_widget(border, modal);

    let col_w = inner.width as usize;
    let mut lines: Vec<Line> = Vec::new();
    for slot in 0..MAX_WINDOWS {
        let is_cursor = slot == cursor;
        let prefix = if is_cursor { "> " } else { "  " };
        let slot_num = format!("{}{}:", prefix, slot + 1);
        match &app.windows.slots[slot] {
            Some(w) => {
                let label_display = if editing_label.is_some() && is_cursor {
                    let buf = editing_label.as_ref().unwrap();
                    format!("{}_", buf)
                } else {
                    w.label.clone()
                };
                let builtin_tag = if w.is_builtin { " [builtin]" } else { "" };
                let move_tag = if pending_move.is_some() && is_cursor {
                    " [press 1-9]"
                } else {
                    ""
                };
                let row = format!("{} {}{}{}", slot_num, label_display, builtin_tag, move_tag);
                let style = if is_cursor { active } else { text };
                lines.push(Line::from(Span::styled(row, style)));
            }
            None => {
                let row = format!("{} [empty]", slot_num);
                lines.push(Line::from(Span::styled(row, dim)));
            }
        }
    }

    // Separator + hint line.
    let rule_w = col_w.min(40);
    lines.push(Line::from(Span::styled(h_line().repeat(rule_w), dim)));
    let hint = if editing_label.is_some() {
        "Enter confirm · Esc cancel".to_string()
    } else if pending_move.is_some() {
        "1-9 target · Esc cancel".to_string()
    } else {
        "c create · r rename · d delete · m move · Enter switch · Esc close".to_string()
    };
    lines.push(Line::from(Span::styled(hint, dim)));

    f.render_widget(Paragraph::new(lines).alignment(Alignment::Left), inner);
}
