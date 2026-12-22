//! Medium layout for the Now Playing Deck (80–119 cols, ≥ 24 rows).
//!
//! Single column. All groups stacked vertically. The title sits in a
//! notched border. The source status is right-aligned on the artist
//! row so it doesn't compete with the title (spec problem #11).
//!
//! ## Layout
//!
//! ```text
//! ╭─ ▶ NOW PLAYING ─────────────────────────────────────────────╮
//! │  Artist                                        ● YT Connected │
//! │  Track title                                                  │
//! │  Album                                                        │
//! │  ▶ PLAYING  [Space] Pause                                     │
//! │  0:00  ━━━━━━━━━━━━●──────────  --:--                          │
//! │  [←] Previous  [Space] Pause  [→] Next  Vol 70% ███████░       │
//! │  Shuffle: Random  Repeat: One  Continue: Off                  │
//! │  Up next: Nothing queued                                     │
//! ╰──────────────────────────────────────────────────────────────╯
//! ```

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    Frame,
};

use crate::tui::app::App;
use crate::tui::view::now_playing_deck::{
    art, controls, metadata, modes, progress, source_status, state, up_next,
};
use crate::tui::view::theme::{is_ascii, play_glyph, Theme};

/// Render the medium layout into `area`. The caller must ensure
/// `area.width >= 80 && area.height >= 24`.
pub fn render_medium(f: &mut Frame, area: Rect, app: &App, focused: bool) {
    let theme = Theme::default();
    let marker = if focused { play_glyph() } else { "" };
    let title = if focused {
        if is_ascii() {
            "NOW PLAYING - FOCUSED"
        } else {
            "NOW PLAYING · FOCUSED"
        }
    } else {
        "NOW PLAYING"
    };
    let outer = theme.pane_block_notched(title, marker, focused, false);
    let inner = outer.inner(area);
    f.render_widget(outer, area);

    // Optional album-art box (top-left). Medium layout is 80–119 cols × ≥24
    // rows — tight, so the art panel is capped at 1/4 of the inner width.
    // Only carved when art is enabled + loaded + color + non-ASCII. In Kitty
    // mode, the area is reserved but half-block cells are NOT written.
    let show_art = art::should_render(app);
    let is_kitty = art::use_kitty(app);
    let mut art_cols = art::art_panel_cols(app);
    let art_rows = art::art_panel_rows(app);
    // Cap art width to 1/4 of the inner width so the metadata still has room.
    let max_w = (inner.width / 4).max(8);
    if art_cols > max_w {
        art_cols = max_w;
    }
    let top_band_h = if show_art { art_rows.max(4) } else { 4 };
    let mut art_area = Rect::ZERO;

    if show_art && inner.width > art_cols + 2 {
        // Vertical: top band (art+metadata) + the rest.
        let v_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(top_band_h),
                Constraint::Length(1), // state
                Constraint::Length(1), // progress
                Constraint::Length(1), // controls + volume
                Constraint::Length(1), // source + connection
                Constraint::Length(1), // modes
                Constraint::Length(1), // up next
                Constraint::Min(0),    // trailing
            ])
            .split(inner);
        let h_cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(art_cols), Constraint::Min(20)])
            .split(v_rows[0]);
        art_area = Rect::new(h_cols[0].x, h_cols[0].y, h_cols[0].width, h_cols[0].height);
        if !is_kitty {
            if let Some(art_data) = &app.artwork {
                art::render_art(f, art_area, art_data);
            }
        }
        metadata::render_metadata(f, h_cols[1], app);
        state::render_state(f, v_rows[1], app);
        progress::render_progress_bar(f, v_rows[2], app);
        controls::render_controls(f, v_rows[3], app);
        source_status::render_source_status(f, v_rows[4], app);
        modes::render_modes(f, v_rows[5], app);
        up_next::render_up_next(f, v_rows[6], app);
    } else {
        // No art: original full-width stack.
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(4), // metadata (title/artist/album/quality)
                Constraint::Length(1), // state
                Constraint::Length(1), // progress
                Constraint::Length(1), // controls + volume
                Constraint::Length(1), // source + connection
                Constraint::Length(1), // modes
                Constraint::Length(1), // up next
                Constraint::Min(0),    // trailing
            ])
            .split(inner);
        metadata::render_metadata(f, rows[0], app);
        state::render_state(f, rows[1], app);
        progress::render_progress_bar(f, rows[2], app);
        controls::render_controls(f, rows[3], app);
        source_status::render_source_status(f, rows[4], app);
        modes::render_modes(f, rows[5], app);
        up_next::render_up_next(f, rows[6], app);
    }

    app.art_panel_rect
        .set(if show_art { Some(art_area) } else { None });
}
