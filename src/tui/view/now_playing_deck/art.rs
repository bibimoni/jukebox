//! Album-art panel for the Now Playing Deck (Wide layout only).
//!
//! Renders a decoded `Artwork` (16×16 px) as a 16-col × 8-row grid of
//! half-block cells (▀ U+2580 UPPER HALF BLOCK). Each cell packs two
//! vertical pixels: the glyph foreground = top pixel color, the cell
//! background = bottom pixel color. This works in every terminal with 24-bit
//! color support; ASCII / no-color mode skips the panel entirely (the caller
//! gates on `!is_ascii() && !no_color()`).
//!
//! The panel preserves terminal transparency: the ▀ glyph sets the top half
//! to `fg` and the bottom half to `bg`; no full-block fill is used, so the
//! user's wallpaper remains visible in the empty halves of edge cells.

use ratatui::{buffer::Buffer, layout::Rect, style::Style, Frame};

use crate::artwork::{render_half_block_cells, Artwork, HalfBlockCell};
use crate::tui::view::theme;

/// Render the artwork panel into `area`. The caller guarantees `area` is at
/// least `ART_W` cols × `ART_H` rows; the art is placed at the top-left and
/// any extra width/height is left untouched (transparent).
pub fn render_art(f: &mut Frame, area: Rect, art: &Artwork) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let cells = render_half_block_cells(art);
    let buf = f.buffer_mut();
    for (row_idx, row) in cells.iter().enumerate() {
        let y = area.y.saturating_add(row_idx as u16);
        if y >= area.bottom() {
            break;
        }
        for (col_idx, cell) in row.iter().enumerate() {
            let x = area.x.saturating_add(col_idx as u16);
            if x >= area.right() {
                break;
            }
            write_cell(buf, x, y, cell);
        }
    }
}

/// Write a single half-block cell. If the cell already has content (e.g. the
/// deck border), we skip rather than overwrite — the art panel area is
/// reserved by the layout so this is belt-and-suspenders.
fn write_cell(buf: &mut Buffer, x: u16, y: u16, cell: &HalfBlockCell) {
    let existing = &buf[(x, y)];
    // Skip cells that already have a non-space glyph (don't clobber borders).
    if existing.symbol() != " " {
        return;
    }
    buf[(x, y)]
        .set_char('▀')
        .set_style(Style::default().fg(cell.top).bg(cell.bottom));
}

/// Panel dimensions in terminal cells, derived from the decoded artwork's
/// actual pixel size. `ART_W` = art pixel width (1 col per px); `ART_H` =
/// ceil(art pixel height / 2) (half-block packs 2 px rows per cell). These
/// are computed from the loaded `Artwork` at render time so they follow the
/// config (`ArtworkConfig.width` / `height`) — no hardcoded values.
pub fn art_panel_width(art: &Artwork) -> u16 {
    art.width as u16
}

pub fn art_panel_height(art: &Artwork) -> u16 {
    (art.height.div_ceil(2)) as u16
}

/// Default panel dimensions (for the 16×16 default config). Used by the wide
/// layout to reserve the column BEFORE the art is loaded (so the column
/// doesn't jump size when the decode completes). Matches `ART_W`/`ART_H`
/// from the original hardcoded implementation.
pub const DEFAULT_ART_W: u16 = 16;
pub const DEFAULT_ART_H: u16 = 8;

/// On-screen cell columns the art panel will occupy. In Kitty mode this is
/// computed from the source image's aspect ratio so a square cover stays
/// square: `cols = ceil(kitty_rows * (src_w / src_h) * 2)` where the `* 2`
/// accounts for cells being ~2× taller than wide. The height (`kitty_rows`)
/// is the fixed anchor; the width follows the picture's ratio. In
/// half-block mode this is the decoded art's pixel width (1 col per px),
/// falling back to `DEFAULT_ART_W` before the art is loaded.
pub fn art_panel_cols(app: &crate::tui::app::App) -> u16 {
    if use_kitty(app) {
        let rows = app.keymap.config.artwork.kitty_rows.max(1) as u32;
        let aspect = crate::artwork::kitty::cell_aspect();
        match &app.artwork {
            Some(art) if art.height > 0 => {
                // cols = ceil(rows * (w / h) * cell_aspect). The
                // cell_aspect (cell_h / cell_w) accounts for non-2:1 fonts
                // so the reserved width matches what Kitty actually
                // renders — no gap, no overlap. Queried once at startup
                // via `\x1b[16t` and refreshed on resize.
                let cols =
                    ((rows as f64) * (art.width as f64 / art.height as f64) * aspect).ceil() as u32;
                cols.max(1) as u16
            }
            // Before the art loads: assume a square cover so the layout
            // reserves a reasonable width.
            _ => ((rows as f64) * aspect).ceil().max(1.0) as u16,
        }
    } else {
        match &app.artwork {
            Some(art) => art_panel_width(art),
            None => DEFAULT_ART_W,
        }
    }
}

/// On-screen cell rows the art panel will occupy. In Kitty mode this is
/// `config.artwork.kitty_rows` (the fixed height anchor; the width follows
/// the source image's aspect ratio). In half-block mode it's `ceil(px_h / 2)`
/// (each cell packs 2 pixel rows), falling back to `DEFAULT_ART_H` before
/// the art is loaded.
pub fn art_panel_rows(app: &crate::tui::app::App) -> u16 {
    if use_kitty(app) {
        return app.keymap.config.artwork.kitty_rows.max(1);
    }
    match &app.artwork {
        Some(art) => art_panel_height(art),
        None => DEFAULT_ART_H,
    }
}

/// True when the art panel should render: artwork enabled + loaded + color
/// mode + non-ASCII font mode. Used by the wide/medium layouts to decide
/// whether to carve the art column. In Kitty mode, the panel is carved but
/// half-block cells are NOT written (the Kitty escape sequence is written
/// post-render by the event loop instead).
pub fn should_render(app: &crate::tui::app::App) -> bool {
    app.player_bar_state.artwork_enabled
        && app.artwork.is_some()
        && !theme::no_color()
        && !theme::is_ascii()
}

/// True when Kitty graphics mode is active. The user's config
/// (`artwork.kitty: true`) is authoritative — when enabled, we try Kitty
/// graphics even if env vars are stripped (e.g. inside tmux). Falls back
/// to env detection (`is_kitty()`) only when the config doesn't say.
pub fn use_kitty(app: &crate::tui::app::App) -> bool {
    (app.keymap.config.artwork.kitty || crate::artwork::kitty::is_kitty()) && should_render(app)
}
