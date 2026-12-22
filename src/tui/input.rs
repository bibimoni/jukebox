//! Key + mouse dispatch: translate crossterm input into [`App`] state changes.
//!
//! [`handle_key`] is the keyboard controller. It is pure with respect to the
//! terminal — it never reads from or writes to the TTY — so the dispatch
//! layer is exhaustively unit-testable without a terminal (see
//! `tests/input.rs`).
//!
//! The keymap follows the design spec (`specs/2026-07-06-tui-revamp-design.md`
//! §Keymap): vim + lazygit/yazi/helix conventions. When an [`Overlay`] is open,
//! keys route to the overlay (typing into search/command, `n`/`N` next/prev
//! match, `Enter` pick, `Esc` close); `Esc` always closes any overlay first.
//!
//! Reserved (never bound): `Ctrl+C`, `Ctrl+Z`, `Ctrl+\`, `Ctrl+S`, `Ctrl+Q`.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};

use crate::reco::feedback::FeedbackAction;
use crate::tui::app::{App, Overlay, View, YtTab};
use crate::tui::keymap::Action;
use crate::tui::pane::model::Direction;

// ---------------------------------------------------------------------------
// Key dispatch
// ---------------------------------------------------------------------------

/// The single keyboard entry point. Translates `key` into [`App`] state
/// changes per the design-spec keymap.
pub fn handle_key(app: &mut App, key: KeyEvent) {
    // Reserved terminal shortcuts: never bind. (We deliberately ignore them so
    // the terminal's own SIGINT/SIGTSTP/SIGQUIT/XON/XOFF handling stays intact
    // under raw mode.)
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('c')
            | KeyCode::Char('z')
            | KeyCode::Char('\\')
            | KeyCode::Char('s')
            | KeyCode::Char('q') => return,
            _ => {}
        }
    }

    // Pane prefix: `Ctrl+w` arms a one-shot prefix. The next key is
    // interpreted by `pane::input::handle_prefix_key` (pane navigation
    // in any mode, toggle edit mode, etc.). If the next key isn't a
    // pane command, it falls through to normal dispatch. This keeps
    // pane keybindings out of the existing keymap (no conflicts) while
    // letting the user enter pane-edit mode from anywhere.
    //
    // Phase 6 (visual spec H6 / I4): emit a transient status toast when
    // the prefix is armed so the user has feedback that `Ctrl+w` is
    // waiting for the next key. Without this, the user has no indication
    // that the prefix is armed — they may hesitate, forget, or be
    // surprised when a non-pane key falls through to normal dispatch.
    if app.keymap.action_for(key) == Some(Action::PanePrefix) {
        app.pending_pane_prefix = true;
        app.set_status_toast("Ctrl+w — hjkl move · e/E edit · Tab cycle · S status".into());
        return;
    }
    if app.pending_pane_prefix {
        app.pending_pane_prefix = false;
        if crate::tui::pane::input::handle_prefix_key(app, key) {
            return;
        }
        // Not a pane command — fall through to normal dispatch.
    }
    // Pane-edit mode: route to the pane-edit handler instead of the
    // global match. The pane handler manages its own key set (split /
    // close / resize / change-module / exit) and passes through global
    // playback + quit keys. Overlay routing still happens first so
    // pane-edit sub-modes (PaneSplitDirection, PaneModulePicker) work.
    if app.pane_workspace.mode == crate::tui::pane::model::UiMode::PaneEdit
        && app.overlay.is_none()
        && crate::tui::pane::input::handle_pane_edit_key(app, key)
    {
        return;
    }

    // Overlay-open routing: typing, n/N, Enter pick, Esc close.
    if app.overlay.is_some() {
        handle_overlay_key(app, key);
        return;
    }

    // Inline filter (`f`) routing: typing narrows the focused column, Esc/Enter
    // clear. Navigation keys (arrows) fall through to normal dispatch and
    // operate on the filtered list.
    if app.filter.is_some() && handle_filter_key(app, key) {
        return;
    }

    // YT content tabs (Home/Explore/Charts) handle Enter themselves: Enter
    // plays the focused item from the tab's cursor, NOT the browse view's
    // track column. The global keymap's `PlaybackPlaySelected` (bound to Enter)
    // calls `play_selected()` which uses the browse view's cursor — wrong
    // context for these tabs. Route Enter here BEFORE `dispatch_keymap_action`
    // so the tab-specific handler fires instead.
    if app.view == View::Youtube
        && app.overlay.is_none()
        && matches!(key.code, KeyCode::Enter)
        && matches!(
            app.yt_view.tab,
            YtTab::Home | YtTab::Explore | YtTab::Charts
        )
    {
        // Home tab: play the focused Home item.
        if app.yt_view.tab == YtTab::Home && !app.yt_view.home.sections.is_empty() {
            let home = app.yt_view.home.clone();
            app.play_home_selection_from(&home);
            return;
        }
        // Explore/Charts: play the focused playlist/track.
        if app.yt_view.tab == YtTab::Explore {
            app.play_explore_selection();
            return;
        }
        if app.yt_view.tab == YtTab::Charts {
            app.play_charts_selection();
            return;
        }
    }

    if dispatch_keymap_action(app, key) {
        return;
    }

    // Leader-key (`gg`) handling: a pending `g` arms a top-of-column jump; a
    // second `g` consumes it. Any other key cancels the pending state and
    // falls through to normal dispatch.
    let was_pending_g = app.pending_g;
    if !matches!(key.code, KeyCode::Char('g')) {
        app.pending_g = false;
    }

    if app.view == View::Youtube && app.overlay.is_none() {
        // Esc reliably exits the YouTube view to a local view when no overlay
        // is open. This is the primary escape from the YT keyboard trap (RB-3):
        // the global 1-4 view switches and Tab/Shift+Tab view cycling also work
        // (handled in the main match below, no longer intercepted here).
        if matches!(key.code, KeyCode::Esc) {
            switch_view(app, View::Artists);
            return;
        }
        // [ / ] cycle the YT sub-tabs. These are non-conflicting with the
        // global 1-4 view switches and Tab/Shift+Tab view cycling (which now
        // always work, even inside the YouTube view). The old 1-5 / Tab
        // tab bindings shadowed the global keys and trapped the user.
        if matches!(key.code, KeyCode::Char('[')) {
            app.yt_view.tab = app.yt_view.tab.prev();
            app.yt_tab_fetch_on_visit();
            return;
        }
        if matches!(key.code, KeyCode::Char(']')) {
            app.yt_view.tab = app.yt_view.tab.next();
            app.yt_tab_fetch_on_visit();
            return;
        }
        if app.keymap.action_for(key) == Some(Action::SearchOpen) {
            app.yt_view.tab = YtTab::Search;
        }
        if matches!(key.code, KeyCode::Char('H')) {
            app.open_home();
            return;
        }
        if matches!(key.code, KeyCode::Char('S'))
            && matches!(
                app.source_mode,
                crate::mode::SourceMode::Youtube | crate::mode::SourceMode::Mixed
            )
        {
            app.open_discover();
            return;
        }
        // R refreshes the cached content on the Home/Explore/Charts tabs (clears
        // the matching cache field + re-fires the send_* method). On other YT
        // tabs (Library/Search/Discover/Radio) R falls through to the global
        // handler (retry_yt_probe / resume_last). Spec's `r` is mapped to `R`
        // (uppercase) to match the existing refresh convention — `r` (lowercase)
        // is already bound to `cycle_repeat` in the global keymap.
        if matches!(key.code, KeyCode::Char('R'))
            && matches!(
                app.yt_view.tab,
                YtTab::Home | YtTab::Explore | YtTab::Charts
            )
        {
            if app.resume_hint.is_some() {
                app.resume_last();
            } else {
                app.refresh_yt_home_explore_charts();
            }
            return;
        }
        // Inline filter (`f`) on the Home/Explore/Charts tabs. When active,
        // typing narrows the displayed items; Esc clears; `f` on an empty
        // filter closes it (toggle). j/k/Enter operate on the FILTERED list
        // (see `filtered_explore`/`filtered_charts` + the play_*_selection
        // methods). Mirrors the local-view `f` filter (`handle_filter_key`)
        // but scoped to the YT content tabs.
        if matches!(
            app.yt_view.tab,
            YtTab::Home | YtTab::Explore | YtTab::Charts
        ) {
            if app.yt_filter_active() && handle_yt_filter_key(app, key) {
                return;
            }
            if matches!(key.code, KeyCode::Char('f')) {
                app.toggle_yt_filter();
                return;
            }
        }
        // Home tab navigation: j/k move the cursor within the focused section,
        // h/l switch sections (h at the leftmost section exits the YouTube
        // view), Enter plays the selected item. When the filter is active,
        // navigation operates on the FILTERED sections (sections with no
        // matching items are dropped). Tab/Shift+Tab are deliberately NOT bound
        // here — they fall through to global view cycling.
        if app.yt_view.tab == YtTab::Home && !app.yt_view.home.sections.is_empty() {
            let sections = if app.yt_filter_active() {
                app.filtered_home_sections()
            } else {
                app.yt_view.home.sections.clone()
            };
            if sections.is_empty() {
                // All sections filtered out — only Esc/Backspace/f make sense.
                if matches!(key.code, KeyCode::Esc) {
                    app.yt_view.yt_filter = None;
                    return;
                }
                // Let handle_yt_filter_key handle typing (already done above).
            }
            let section_len = sections
                .get(app.yt_view.home.focused_section)
                .map(|(_, items)| items.len())
                .unwrap_or(0);
            let n_sections = sections.len().max(1);
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    app.yt_view.home.cursor_down(section_len.max(1));
                    return;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    app.yt_view.home.cursor_up();
                    return;
                }
                KeyCode::Left | KeyCode::Char('h') if key.modifiers == KeyModifiers::NONE => {
                    if app.yt_view.home.focused_section == 0 {
                        switch_view(app, View::Artists);
                    } else {
                        app.yt_view.home.section_prev();
                    }
                    return;
                }
                KeyCode::Right | KeyCode::Char('l') if key.modifiers == KeyModifiers::NONE => {
                    app.yt_view.home.section_next(n_sections);
                    return;
                }
                KeyCode::Enter => {
                    if app.yt_filter_active() {
                        // When filtering, play from the FILTERED sections so
                        // the cursor maps to the right item.
                        let filtered = app.filtered_home_sections();
                        let mut home = app.yt_view.home.clone();
                        home.sections = filtered;
                        app.play_home_selection_from(&home);
                    } else {
                        let home = app.yt_view.home.clone();
                        app.play_home_selection_from(&home);
                    }
                    return;
                }
                _ => {}
            }
        }
        // Browse mode: when the user Enter'd a playlist from Explore/Charts,
        // the tab shows the playlist's tracks. j/k navigates, Enter plays from
        // the focused track, `a` plays the whole playlist, Esc goes back to
        // the playlist list. This takes priority over the playlist-list nav.
        if matches!(app.yt_view.tab, YtTab::Explore | YtTab::Charts)
            && app.yt_view.browse_playlist_id.is_some()
        {
            let n = app.yt_view.browse_playlist_tracks.len();
            match key.code {
                KeyCode::Esc => {
                    app.yt_view.browse_playlist_id = None;
                    app.yt_view.browse_playlist_tracks.clear();
                    return;
                }
                KeyCode::Down | KeyCode::Char('j') if n > 0 => {
                    if app.yt_view.browse_cursor + 1 < n {
                        app.yt_view.browse_cursor += 1;
                    }
                    return;
                }
                KeyCode::Up | KeyCode::Char('k') if n > 0 => {
                    app.yt_view.browse_cursor = app.yt_view.browse_cursor.saturating_sub(1);
                    return;
                }
                KeyCode::Enter if n > 0 => {
                    app.play_browsed_track();
                    return;
                }
                KeyCode::Char('a') if n > 0 => {
                    app.play_browsed_playlist_all();
                    return;
                }
                _ => {}
            }
        }
        // Explore tab navigation: j/k move the cursor through the (filtered,
        // if active) playlists, Enter opens the focused playlist (existing
        // `get_playlist` → `pending_discover_play` flow via
        // `play_explore_selection`). Only active when content is loaded.
        if app.yt_view.tab == YtTab::Explore
            && app
                .yt_view
                .explore_cached
                .as_ref()
                .map(|v| !v.is_empty())
                .unwrap_or(false)
        {
            let n = if app.yt_filter_active() {
                app.filtered_explore().len()
            } else {
                app.yt_view.explore_cached.as_ref().unwrap().len()
            };
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    if app.yt_view.explore_cursor + 1 < n {
                        app.yt_view.explore_cursor += 1;
                    }
                    return;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    app.yt_view.explore_cursor = app.yt_view.explore_cursor.saturating_sub(1);
                    return;
                }
                KeyCode::Enter => {
                    app.play_explore_selection();
                    return;
                }
                _ => {}
            }
        }
        // Charts tab navigation: same pattern. The cursor is a flat index
        // into `charts_cached` (or the filtered list when a filter is active).
        if app.yt_view.tab == YtTab::Charts
            && app
                .yt_view
                .charts_cached
                .as_ref()
                .map(|v| !v.is_empty())
                .unwrap_or(false)
        {
            let n = if app.yt_filter_active() {
                app.filtered_charts().len()
            } else {
                app.yt_view.charts_cached.as_ref().unwrap().len()
            };
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    if app.yt_view.charts_cursor + 1 < n {
                        app.yt_view.charts_cursor += 1;
                    }
                    return;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    app.yt_view.charts_cursor = app.yt_view.charts_cursor.saturating_sub(1);
                    return;
                }
                KeyCode::Enter => {
                    app.play_charts_selection();
                    return;
                }
                _ => {}
            }
        }
    }

    match (key.code, key.modifiers) {
        // --- Navigation -----------------------------------------------------
        (KeyCode::Char('h'), m) if m == KeyModifiers::NONE => move_left(app),
        (KeyCode::Char('l'), m) if m == KeyModifiers::NONE => move_right(app),
        (KeyCode::Char('j'), m) if m == KeyModifiers::NONE => move_down(app),
        (KeyCode::Char('k'), m) if m == KeyModifiers::NONE => move_up(app),
        (KeyCode::Left, m) if m == KeyModifiers::NONE => move_left(app),
        (KeyCode::Right, m) if m == KeyModifiers::NONE => move_right(app),
        (KeyCode::Down, m) if m == KeyModifiers::NONE => move_down(app),
        (KeyCode::Up, m) if m == KeyModifiers::NONE => move_up(app),

        (KeyCode::Char('g'), _) => {
            if app.playlist_col_focused() {
                app.toggle_playlist_group();
            } else if was_pending_g {
                top_of_column(app);
                app.pending_g = false;
            } else {
                app.pending_g = true;
            }
        }
        // `G` opens the playlist generator in the YouTube view (where the
        // recommendation features live); in other views it remains the
        // vim-style "bottom of column" jump so the existing keymap is
        // preserved. Also reachable via `:gen`.
        (KeyCode::Char('G'), _) => {
            if app.view == View::Youtube {
                app.open_generator();
            } else {
                bottom_of_column(app);
            }
        }

        // View switching: 1/2/3/4 = Artists/Playlists/Queue/YouTube.
        // When the pane workspace is active (multiple panes OR pane edit
        // mode), 1-4 change the FOCUSED pane's module instead of switching
        // the global view — the pane renderer overrides app.view during
        // render, so a global view switch would be invisible. Changing
        // the focused pane's module matches the user's expectation: 1-4
        // always controls what's in the focused pane.
        (KeyCode::Char('1' | '2' | '3' | '4'), m) if m == KeyModifiers::NONE => {}
        // `5` is only bound when the pane workspace is active — it
        // changes the focused pane's module to Now Playing. There's no
        // global `5` view to switch to (only 1-4 map to top-level
        // views), so in the legacy single-view mode `5` is unbound.
        (KeyCode::Char('5'), m) if m == KeyModifiers::NONE && app.pane_workspace.is_active() => {
            app.pane_workspace.set_module(
                app.pane_workspace.focused_pane,
                crate::tui::pane::ModuleId::NowPlaying,
            );
            // No else: in legacy mode `5` falls through to `_ => {}`.
        }

        // Tab / Enter / playback / mode keys are dispatched through the
        // keymap (`dispatch_keymap_action`) before this match so custom
        // bindings replace the defaults cleanly.
        (KeyCode::Tab, _) => {}

        // --- Modes ----------------------------------------------------------
        (KeyCode::Char('z'), _) => {}
        (KeyCode::Char('Z'), _) => {}
        (KeyCode::Char('r'), _) => {}
        // `c` cycles continue mode (mode-dependent: see App::cycle_continue).
        (KeyCode::Char('c'), _) => {}
        // `M` cycles the source mode Local → YouTube → Mixed → Local (never
        // stops playback).
        (KeyCode::Char('M'), _) => {}
        // I.2: `P` toggles the big player bar preference. Below the big-bar
        // minimum size the bar cannot appear, so show a toast and leave the
        // preference alone instead of silently flipping hidden state.
        (KeyCode::Char('P'), _) => {
            use crate::tui::view::player_bar_big::{BIG_MIN_HEIGHT, BIG_MIN_WIDTH};
            let (w, h) = crossterm::terminal::size().unwrap_or((80, 24));
            if w < BIG_MIN_WIDTH || h < BIG_MIN_HEIGHT {
                app.set_status_toast("big player bar needs 100x30+".into());
            } else {
                app.player_bar_state.big_pref = !app.player_bar_state.big_pref;
            }
        }
        // I.5: `T` toggles the track-list layout (table <-> cards).
        (KeyCode::Char('T'), _) => {
            use crate::tui::view::player_bar_big::TrackLayoutMode;
            app.player_bar_state.track_layout = match app.player_bar_state.track_layout {
                TrackLayoutMode::Table => TrackLayoutMode::Cards,
                TrackLayoutMode::Cards => TrackLayoutMode::Table,
            };
        }
        // `s` instant random track in context; `S` discover overlay (spec §5.5).
        (KeyCode::Char('s'), _) => app.instant_random(),
        (KeyCode::Char('S'), _) => app.open_discover(),
        // `R` has two jobs depending on state:
        //   - RC11-DEF-014: when stopped with a saved last-played track (the
        //     `resume_hint` is showing), R resumes that track at its saved
        //     position. The hint clears on the first play so this branch only
        //     fires from the stopped-with-resume state.
        //   - Otherwise: retry the YouTube provider probe after an
        //     error/stale state (ProviderError / AuthExpired / RateLimited /
        //     ReadyStale). No-op when the state is healthy (Ready) or needs
        //     auth (Unconfigured/SignedOut) — `retry_yt_probe` guards with
        //     `can_retry()`. This is the fix for the "repeated login" root
        //     cause: press R instead of re-authenticating.
        (KeyCode::Char('R'), _) => {
            if app.resume_hint.is_some() {
                app.resume_last();
            } else {
                app.retry_yt_probe();
            }
        }

        // --- Queue & playlist ----------------------------------------------
        // `e` enqueues the focused track to the manual "play next" queue.
        (KeyCode::Char('e'), _) => app.enqueue_selected(),
        // `x` removes the focused track from the manual queue (Queue view).
        (KeyCode::Char('x'), _) => app.remove_selected_from_queue(),
        // `d` deletes the focused playlist (Playlists view, col 0 only).
        // DEF-001: show a confirmation dialog before deletion — a single
        // accidental keypress must not destroy a playlist. When the guard
        // fails (not in Playlists view / col 0 / empty list), the arm falls
        // through to `_ => {}` (no-op), matching the old gating in
        // `delete_focused_playlist`.
        (KeyCode::Char('d'), _)
            if app.view == View::Playlists
                && app.focus_col == 0
                && app.playlists.get(app.cursors.playlist).is_some() =>
        {
            let name = app.playlists[app.cursors.playlist].name.clone();
            app.overlay = Some(Overlay::Confirm {
                message: format!("Delete playlist \"{name}\"?  y/n"),
                action: crate::tui::app::ConfirmAction::DeletePlaylist,
            });
        }

        // --- Overlays -------------------------------------------------------
        // `/`, `?`, `:` and `:` commands are keymap-dispatched above.
        // `f` inline filter on the focused column (spec §5.4). Only the
        // filterable list columns (Artists col 0, Playlists col 0) accept it;
        // elsewhere `f` is a no-op instead of opening a filter that narrows a
        // different list or swallows typing with no visible effect.
        (KeyCode::Char('f'), _)
            if matches!(app.view, View::Artists | View::Playlists) && app.focus_col == 0 =>
        {
            app.toggle_filter();
        }
        (KeyCode::Char('a'), _) => {
            if let Some(track_id) = app.selected_track_id() {
                app.overlay = Some(Overlay::PlaylistPicker {
                    track_id,
                    cursor: 0,
                });
            }
        }
        (KeyCode::Char(':'), _) => {}
        // `L` toggles the lyrics overlay for the currently-playing track.
        // Shows loading → available (synced/plain) / not found / error, with
        // synced-line highlighting by player.position(). `L` again (or Esc) closes.
        (KeyCode::Char('L'), _) => app.toggle_lyrics(),
        // `D` opens the diagnostics overlay (recent provider errors, respawn
        // notices, sidecar failures). Esc closes. Also reachable via `:diag`.
        (KeyCode::Char('D'), _) => {
            app.overlay = Some(Overlay::Diagnostics);
        }
        // `H` opens the YouTube Home view (recommendation discovery). Also
        // reachable via `:home`.
        (KeyCode::Char('H'), _) => app.open_home(),
        (KeyCode::Char('B'), _) => app.toggle_sidebar(),
        // --- Quit -----------------------------------------------------------
        (KeyCode::Char('q'), _) => app.quit(),

        _ => {}
    }
}

fn dispatch_keymap_action(app: &mut App, key: KeyEvent) -> bool {
    let Some(action) = app.keymap.action_for(key) else {
        return false;
    };
    match action {
        Action::PanePrefix => {
            app.pending_pane_prefix = true;
            app.set_status_toast("Ctrl+w — hjkl move · e/E edit · Tab cycle · S status".into());
            true
        }
        Action::PaneEditToggle => {
            use crate::tui::pane::model::UiMode;
            if app.pane_workspace.mode == UiMode::PaneEdit
                && app.overlay.is_none()
                && app.rectangle_selection.is_none()
            {
                app.pane_workspace.exit_edit_mode();
                app.set_status_toast("exited pane edit mode".into());
            } else {
                app.pane_workspace.enter_edit_mode();
                app.set_status_toast(
                    "EDIT MODE — hjkl move · v/x split · d close · m module · Esc exit".into(),
                );
            }
            true
        }
        Action::PaneFocusLeft => crate::tui::pane::input::move_focus(app, Direction::Left),
        Action::PaneFocusDown => crate::tui::pane::input::move_focus(app, Direction::Down),
        Action::PaneFocusUp => crate::tui::pane::input::move_focus(app, Direction::Up),
        Action::PaneFocusRight => crate::tui::pane::input::move_focus(app, Direction::Right),
        Action::PaneCycleNext => crate::tui::pane::input::cycle_focus(app, true),
        Action::PaneCyclePrev => crate::tui::pane::input::cycle_focus(app, false),
        Action::NavigationViewArtists => {
            app.switch_window(0);
            true
        }
        Action::NavigationViewPlaylists => {
            app.switch_window(1);
            true
        }
        Action::NavigationViewQueue => {
            app.switch_window(2);
            true
        }
        Action::NavigationViewYoutube => {
            let was_yt = app.view == View::Youtube;
            app.switch_window(3);
            if !was_yt {
                app.set_status_toast("YT: 1-4 view · Tab cycle · [ ] tabs · Esc exit".into());
            }
            true
        }
        Action::NavigationViewCycleNext => {
            cycle_view(app, true);
            true
        }
        Action::NavigationViewCyclePrev => {
            cycle_view(app, false);
            true
        }
        Action::PlaybackResumeOrToggle => {
            app.toggle_or_resume();
            true
        }
        Action::PlaybackPlaySelected => {
            app.play_selected();
            true
        }
        Action::PlaybackNext => {
            if app.playlist_col_focused() {
                app.adjust_playlist_col_width(1);
            } else {
                app.next();
            }
            true
        }
        Action::PlaybackPrevious => {
            if app.playlist_col_focused() {
                app.adjust_playlist_col_width(-1);
            } else {
                app.prev();
            }
            true
        }
        Action::PlaybackSeekBack => {
            app.seek_by(-5.0);
            true
        }
        Action::PlaybackSeekForward => {
            app.seek_by(5.0);
            true
        }
        Action::VolumeUp => {
            app.volume_up();
            true
        }
        Action::VolumeDown => {
            app.volume_down();
            true
        }
        Action::VolumeMuteToggle => {
            app.toggle_mute();
            true
        }
        Action::ShuffleCycle => {
            app.cycle_shuffle();
            true
        }
        Action::ShuffleReshuffle => {
            app.reshuffle();
            true
        }
        Action::RepeatCycle => {
            app.cycle_repeat();
            true
        }
        Action::ContinueCycle => {
            if app.playlist_col_focused() {
                app.toggle_playlist_counts();
            } else {
                app.cycle_continue();
            }
            true
        }
        Action::SourceModeCycle => {
            app.cycle_mode();
            true
        }
        Action::YoutubeRefreshSurface => refresh_focused_youtube_surface(app),
        Action::KeybindingsOpen => {
            app.overlay = Some(Overlay::Keybindings {
                cursor: 0,
                capturing: false,
            });
            true
        }
        Action::HelpOpen => {
            app.help_scroll = 0;
            app.overlay = Some(Overlay::Help);
            true
        }
        Action::SearchOpen => {
            open_search_overlay(app);
            true
        }
        Action::CommandOpen => {
            app.overlay = Some(Overlay::Command {
                input: String::new(),
                cursor: 0,
            });
            true
        }
        Action::ArtworkToggle => {
            app.toggle_artwork();
            true
        }
        Action::NavigationWindow5 => {
            switch_window_or_toast(app, 4);
            true
        }
        Action::NavigationWindow6 => {
            switch_window_or_toast(app, 5);
            true
        }
        Action::NavigationWindow7 => {
            switch_window_or_toast(app, 6);
            true
        }
        Action::NavigationWindow8 => {
            switch_window_or_toast(app, 7);
            true
        }
        Action::NavigationWindow9 => {
            switch_window_or_toast(app, 8);
            true
        }
        Action::WindowManagerOpen => {
            app.overlay = Some(Overlay::WindowManager {
                cursor: app.windows.active_slot,
                editing_label: None,
                pending_move: None,
            });
            true
        }
    }
}

fn open_search_overlay(app: &mut App) {
    let scope = if app.view == crate::tui::app::View::Youtube {
        crate::tui::app::SearchScope::Youtube
    } else {
        crate::tui::app::SearchScope::Local
    };
    app.overlay = Some(Overlay::Search {
        input: String::new(),
        results: Vec::new(),
        cursor: 0,
        scope,
        submitted: None,
        searching: false,
    });
}

fn refresh_focused_youtube_surface(app: &mut App) -> bool {
    let focused_module = crate::tui::pane::input::focused_module(&app.pane_workspace);
    let focused_yt_tab = match focused_module {
        crate::tui::pane::ModuleId::YtHome => Some(YtTab::Home),
        crate::tui::pane::ModuleId::YtExplore => Some(YtTab::Explore),
        crate::tui::pane::ModuleId::YtCharts => Some(YtTab::Charts),
        _ => None,
    };
    if let Some(tab) = focused_yt_tab.or_else(|| {
        (app.view == View::Youtube
            && matches!(
                app.yt_view.tab,
                YtTab::Home | YtTab::Explore | YtTab::Charts
            ))
        .then_some(app.yt_view.tab)
    }) {
        let saved = app.yt_view.tab;
        app.yt_view.tab = tab;
        app.refresh_yt_home_explore_charts();
        app.yt_view.tab = saved;
        true
    } else {
        false
    }
}

/// Keys that route to the active overlay. `Esc` closes any overlay; otherwise
/// the key is interpreted by the overlay type (search/command input, `n`/`N`
/// next/prev match, `Enter` pick).
fn handle_overlay_key(app: &mut App, key: KeyEvent) {
    // Esc closes any overlay, first, before anything else.
    if matches!(key.code, KeyCode::Esc) {
        // RB-4: closing the YtAuth overlay cancels any in-progress auth
        // state so no busy/Authenticating/AuthenticatedNotSynced lingers.
        if matches!(app.overlay, Some(Overlay::YtAuth { .. })) {
            app.cancel_yt_auth();
        }
        // Pane-edit sub-mode overlays (PaneSplitDirection /
        // PaneModulePicker) return to PaneEdit mode on Esc, not Normal.
        if matches!(
            app.overlay,
            Some(Overlay::PaneSplitDirection { .. } | Overlay::PaneModulePicker { .. })
        ) {
            app.pane_workspace
                .set_mode(crate::tui::pane::model::UiMode::PaneEdit);
            if matches!(app.overlay, Some(Overlay::PaneModulePicker { .. })) {
                app.rectangle_selection = None;
            }
        }
        if app.help_from_home && matches!(app.overlay, Some(Overlay::Help)) {
            // Help was stacked on Home: Esc pops one layer (Help) and restores
            // Home with its cursor/section intact.
            app.help_from_home = false;
            app.overlay = Some(Overlay::Home {
                state: app.yt_view.home.clone(),
            });
        } else {
            app.help_from_home = false;
            app.overlay = None;
        }
        // Drop any stashed play-saved index so a later confirm doesn't
        // play a stale playlist (RC11-DEF-065 cleanup).
        app.pending_play_saved_idx = None;
        return;
    }

    match app.overlay.take() {
        Some(Overlay::Search {
            mut input,
            mut results,
            mut cursor,
            mut scope,
            mut submitted,
            mut searching,
        }) => {
            // Two search models, by scope:
            //   Local  — instant: typing re-runs the BM25 index live.
            //   Youtube — explicit-submit: typing only accumulates the query;
            //     Enter sends ONE async request (no per-keystroke network, which
            //     would stall the UI for ~3s/char). A second Enter on fresh
            //     results picks the track instead of re-searching.
            match key.code {
                // Tab toggles scope (local ↔ youtube) so the user can search the
                // local catalog from the Y view, or YouTube from a local view.
                // Results are scope-specific, so clear them on toggle.
                KeyCode::Tab => {
                    scope = match scope {
                        crate::tui::app::SearchScope::Local => {
                            crate::tui::app::SearchScope::Youtube
                        }
                        crate::tui::app::SearchScope::Youtube => {
                            crate::tui::app::SearchScope::Local
                        }
                    };
                    results.clear();
                    cursor = 0;
                    submitted = None;
                    searching = false;
                    // Local is instant: run the (now-local) query immediately.
                    if scope == crate::tui::app::SearchScope::Local && !input.is_empty() {
                        results = app.run_search_local(&input);
                        submitted = Some(input.clone());
                        if cursor >= results.len() {
                            cursor = results.len().saturating_sub(1);
                        }
                    }
                }
                // Enter: submit (Youtube dirty) or pick (results fresh) or pick
                // (Local, where results are always live).
                KeyCode::Enter => {
                    if searching {
                        // A request is already in flight; ignore.
                    } else if scope == crate::tui::app::SearchScope::Local {
                        if let Some(id) = results.get(cursor).cloned() {
                            let ids = std::mem::take(&mut results);
                            app.overlay = None;
                            app.play_in_context_ids(ids, &id);
                            return;
                        }
                    } else {
                        // Youtube scope.
                        let fresh =
                            submitted.as_deref() == Some(input.as_str()) && !results.is_empty();
                        if fresh {
                            // Results match the current query → pick.
                            if let Some(id) = results.get(cursor).cloned() {
                                let ids = std::mem::take(&mut results);
                                app.overlay = None;
                                app.play_in_context_ids(ids, &id);
                                return;
                            }
                        } else if !input.trim().is_empty() {
                            // Dirty / never submitted → fire-and-forget search.
                            let dispatched = app.submit_yt_search(input.clone());
                            if dispatched {
                                submitted = Some(input.clone());
                                searching = true;
                                results.clear();
                                cursor = 0;
                            } else {
                                // RB-2: search couldn't be dispatched (no
                                // session / send failed). yt_error is already
                                // set by submit_yt_search; don't set
                                // searching=true (would hang on "searching…").
                                searching = false;
                            }
                        }
                    }
                }
                // Arrow keys are the ONLY result navigators in the search
                // overlay. Letters (including `n`, `j`, `k`) are never bound
                // here — they always go into the query so you can search for
                // anything ("nirvana", "joji", …) without a key being
                // swallowed as navigation.
                KeyCode::Down if !results.is_empty() => {
                    cursor = (cursor + 1) % results.len();
                }
                KeyCode::Up if !results.is_empty() => {
                    cursor = cursor
                        .checked_sub(1)
                        .unwrap_or(results.len().saturating_sub(1));
                }
                // Accept Char regardless of SHIFT so capital letters (and
                // shifted symbols) make it into the input — a Shift+F would
                // otherwise be dropped because its modifiers != NONE.
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    input.push(c);
                    if scope == crate::tui::app::SearchScope::Local {
                        // Local is instant: live-search on every keystroke.
                        results = app.run_search_local(&input);
                        submitted = Some(input.clone());
                        if cursor >= results.len() {
                            cursor = results.len().saturating_sub(1);
                        }
                    } else {
                        // Youtube: typing marks the query dirty (a later
                        // Enter re-submits). Don't touch results here — leave
                        // the stale list visible until the user submits.
                        searching = false;
                        // submitted no longer matches input → next Enter submits.
                    }
                }
                KeyCode::Backspace => {
                    input.pop();
                    if scope == crate::tui::app::SearchScope::Local {
                        results = app.run_search_local(&input);
                        submitted = Some(input.clone());
                        if cursor >= results.len() {
                            cursor = results.len().saturating_sub(1);
                        }
                    } else {
                        searching = false;
                    }
                }
                _ => {}
            }
            app.overlay = Some(Overlay::Search {
                input,
                results,
                cursor,
                scope,
                submitted,
                searching,
            });
        }
        Some(Overlay::Command {
            mut input,
            mut cursor,
        }) => {
            // Word-boundary helpers (byte-level — input is `:` commands, ASCII).
            fn word_start_left(s: &str, pos: usize) -> usize {
                let b = s.as_bytes();
                let mut i = pos.min(b.len());
                while i > 0 && (b[i - 1] as char).is_whitespace() {
                    i -= 1;
                }
                while i > 0 && !(b[i - 1] as char).is_whitespace() {
                    i -= 1;
                }
                i
            }
            fn word_start_right(s: &str, pos: usize) -> usize {
                let b = s.as_bytes();
                let mut i = pos.min(b.len());
                while i < b.len() && (b[i] as char).is_whitespace() {
                    i += 1;
                }
                while i < b.len() && !(b[i] as char).is_whitespace() {
                    i += 1;
                }
                i
            }
            match key.code {
                // Accept Char regardless of SHIFT — see the Search arm note.
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    cursor = cursor.min(input.len());
                    input.insert(cursor, c);
                    cursor += c.len_utf8();
                }
                KeyCode::Backspace if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    // Ctrl-Backspace: delete the word before the cursor.
                    cursor = cursor.min(input.len());
                    let start = word_start_left(&input, cursor);
                    input.drain(start..cursor);
                    cursor = start;
                }
                KeyCode::Backspace => {
                    cursor = cursor.min(input.len());
                    if cursor > 0 {
                        // Move to the previous char boundary (UTF-8 safe).
                        let mut prev = cursor - 1;
                        while prev > 0 && !input.is_char_boundary(prev) {
                            prev -= 1;
                        }
                        input.drain(prev..cursor);
                        cursor = prev;
                    }
                }
                KeyCode::Delete if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    // Ctrl-Delete: delete the word after the cursor.
                    cursor = cursor.min(input.len());
                    let end = word_start_right(&input, cursor);
                    input.drain(cursor..end);
                }
                KeyCode::Home => {
                    cursor = 0;
                }
                KeyCode::End => {
                    cursor = input.len();
                }
                KeyCode::Left if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    cursor = cursor.min(input.len());
                    cursor = word_start_left(&input, cursor);
                }
                KeyCode::Right if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    cursor = cursor.min(input.len());
                    cursor = word_start_right(&input, cursor);
                }
                KeyCode::Left => {
                    cursor = cursor.min(input.len());
                    if cursor > 0 {
                        // Move to the previous char boundary (UTF-8 safe).
                        let mut prev = cursor - 1;
                        while prev > 0 && !input.is_char_boundary(prev) {
                            prev -= 1;
                        }
                        cursor = prev;
                    }
                }
                KeyCode::Right => {
                    cursor = cursor.min(input.len());
                    if cursor < input.len() {
                        // Move to the next char boundary (UTF-8 safe).
                        let mut next = cursor + 1;
                        while next < input.len() && !input.is_char_boundary(next) {
                            next += 1;
                        }
                        cursor = next;
                    }
                }
                KeyCode::Tab => {
                    // Tab completion: complete known command prefix.
                    // NOTE: the stored `input` does NOT include the `:` prefix —
                    // `render_command` (overlay.rs) prepends `:` for display.
                    // Storing `:` here would double it (`::yt`) on screen (DEF-010).
                    let known = [
                        "queue",
                        "yt",
                        "lyrics",
                        "diag",
                        "help",
                        "quit",
                        "q",
                        "home",
                        "gen",
                        "radio",
                        "publish",
                        "keys",
                        "keybindings",
                    ];
                    let prefix = input.trim_start_matches(':');
                    let matches: Vec<&str> = known
                        .iter()
                        .copied()
                        .filter(|c| c.starts_with(prefix))
                        .collect();
                    if matches.len() == 1 {
                        input = matches[0].to_string();
                        cursor = input.len();
                    } else if matches.len() > 1 {
                        // Complete the common prefix.
                        let common = matches
                            .iter()
                            .map(|s| s.as_bytes())
                            .fold(None::<Vec<u8>>, |acc, s| match acc {
                                None => Some(s.to_vec()),
                                Some(a) => {
                                    let len =
                                        a.iter().zip(s.iter()).take_while(|(x, y)| x == y).count();
                                    Some(a[..len].to_vec())
                                }
                            })
                            .unwrap_or_default();
                        let completed = String::from_utf8_lossy(&common).to_string();
                        // RC11-DEF-047: when the common prefix doesn't narrow
                        // (e.g. empty `:` + Tab, or a prefix matching several
                        // commands with no shared prefix beyond the typed
                        // chars), surface the full match list as a status toast
                        // so the user sees the available commands instead of a
                        // silent no-op. Only show the toast when completion
                        // didn't advance the input (otherwise a useful prefix
                        // completion is its own feedback).
                        if completed.len() <= prefix.len() {
                            let list = matches.join("  ");
                            app.set_status_toast(format!("commands:  {list}"));
                        }
                        input = completed;
                        cursor = input.len();
                    }
                }
                KeyCode::Up if !app.command_history.is_empty() => {
                    // Traverse command history backwards (most recent first).
                    if app.command_history_cursor.is_none() {
                        // Save the current draft before traversing.
                        app.command_draft = input.clone();
                        app.command_history_cursor = Some(0);
                    } else if let Some(i) = app.command_history_cursor {
                        if i + 1 < app.command_history.len() {
                            app.command_history_cursor = Some(i + 1);
                        }
                    }
                    if let Some(i) = app.command_history_cursor {
                        input = app.command_history[i].clone();
                        cursor = input.len();
                    }
                }
                KeyCode::Down => {
                    // Traverse command history forwards (toward the draft).
                    if let Some(i) = app.command_history_cursor {
                        if i == 0 {
                            // Past the end → restore the draft.
                            app.command_history_cursor = None;
                            input = app.command_draft.clone();
                            cursor = input.len();
                        } else {
                            app.command_history_cursor = Some(i - 1);
                            input = app.command_history[i - 1].clone();
                            cursor = input.len();
                        }
                    }
                }
                KeyCode::Enter => {
                    let cmd = input.trim().to_string();
                    app.overlay = None;
                    // Push to command history (bounded, adjacent-dedup).
                    if !cmd.is_empty()
                        && app.command_history.first().map(|s| s.as_str()) != Some(&cmd)
                    {
                        app.command_history.insert(0, cmd.clone());
                        if app.command_history.len() > 100 {
                            app.command_history.truncate(100);
                        }
                    }
                    app.command_history_cursor = None;
                    execute_command(app, &cmd);
                    return;
                }
                _ => {}
            }
            app.overlay = Some(Overlay::Command { input, cursor });
        }
        Some(Overlay::YtAuth { mut input }) => {
            // The auth overlay's own keymap: typing accumulates the pasted
            // cookies; `Enter` saves+connects; `Esc` cancels (handled above).
            // Pasted newlines arrive as Char('\n') — push them as spaces so the
            // whole cookies.txt stays on one logical line (Netscape format is
            // tab-delimited; joining with spaces still parses).
            match key.code {
                KeyCode::Enter => {
                    app.apply_yt_auth(std::mem::take(&mut input));
                    app.overlay = None;
                    return;
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    input.push(if c == '\n' || c == '\r' { ' ' } else { c });
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                _ => {}
            }
            app.overlay = Some(Overlay::YtAuth { input });
        }
        // Help overlay: scroll the keymap (it's taller than the popup). Esc
        // (handled above) closes; j/k/↑/↓ scroll a line, PgUp/PgDn half a page,
        // g/G jump to top/bottom. Any other key is a no-op.
        Some(Overlay::Help) => {
            // Upper bound is the content length. RC15-DEF-1: cap at
            // `help_lines_count - 1` (not `help_lines_count`) so `G` lands on
            // the last PAGE of content, not a full page past it. The
            // render_help clamp (overlay.rs) is the source of truth — it
            // additionally clamps to `lines.len() - inner_height` so the popup
            // never shows blank lines. This input-side cap prevents the scroll
            // value from drifting far above what render_help can display.
            let help_lines_count = crate::tui::view::overlay::help_lines(0, false).len() as u16;
            let max_scroll = help_lines_count.saturating_sub(1);
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    app.help_scroll = app.help_scroll.saturating_add(1).min(max_scroll);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    app.help_scroll = app.help_scroll.saturating_sub(1);
                }
                KeyCode::PageDown => {
                    app.help_scroll = app.help_scroll.saturating_add(10).min(max_scroll);
                }
                KeyCode::PageUp => {
                    app.help_scroll = app.help_scroll.saturating_sub(10);
                }
                // RC15-DEF-1: `G` jumps to the last PAGE of content (clamped
                // by render_help to `lines.len() - inner_height`), not a full
                // page past it. The old `help_lines_count` value scrolled past
                // all content, leaving the popup blank.
                KeyCode::Char('g') => app.help_scroll = 0,
                KeyCode::Char('G') => app.help_scroll = max_scroll,
                // Home/End jump to top/bottom (mirrors g/G) — DEF-018: End was
                // missing.
                KeyCode::Home => app.help_scroll = 0,
                KeyCode::End => app.help_scroll = max_scroll,
                _ => {}
            }
            app.overlay = Some(Overlay::Help);
        }
        // Help overlay: any non-Esc key is a no-op (overlay stays open until Esc).
        Some(Overlay::Discover {
            mut items,
            mut cursor,
        }) => {
            // j/k mirror ↑↓ so the help-text keymap ("h j k l · ↑↓←→ move")
            // holds in the discover overlay too (DEF-026). Without this the
            // `_` arm swallowed j/k, leaving the cursor unchanged while the
            // renderer dropped the highlight — the overlay looked unselected.
            match key.code {
                KeyCode::Down | KeyCode::Char('j') if !items.is_empty() => {
                    cursor = (cursor + 1) % items.len();
                }
                KeyCode::Up | KeyCode::Char('k') if !items.is_empty() => {
                    cursor = cursor
                        .checked_sub(1)
                        .unwrap_or(items.len().saturating_sub(1));
                }
                // RC11-DEF-029: dismiss/hide the focused suggestion. Removes
                // the item from the list so the user can curate their
                // discovery surface. (A future wiring to `reco::feedback`
                // would feed the dismissal back to the reco engine; for now
                // the item is just removed from the overlay.)
                KeyCode::Char('x') | KeyCode::Char('d') if !items.is_empty() => {
                    items.remove(cursor);
                    if cursor >= items.len() && !items.is_empty() {
                        cursor = items.len() - 1;
                    }
                    if items.is_empty() {
                        cursor = 0;
                    }
                }
                KeyCode::Enter => {
                    app.overlay = Some(Overlay::Discover { items, cursor });
                    app.play_discover_selection();
                    return;
                }
                _ => {}
            }
            app.overlay = Some(Overlay::Discover { items, cursor });
        }
        // `a` — playlist picker: j/k/↑↓ move, Enter confirms (add to existing
        // or create new), Esc cancels (handled at the top of this fn).
        Some(Overlay::PlaylistPicker {
            track_id,
            mut cursor,
        }) => {
            // Total rows = playlists + the "+ new playlist..." entry.
            let n = app.playlists.len() + 1;
            match key.code {
                KeyCode::Down | KeyCode::Char('j') if n > 0 => {
                    cursor = (cursor + 1) % n;
                }
                KeyCode::Up | KeyCode::Char('k') if n > 0 => {
                    cursor = cursor.checked_sub(1).unwrap_or(n.saturating_sub(1));
                }
                KeyCode::Enter => {
                    if cursor < app.playlists.len() {
                        let added = app.add_track_to_playlist(&track_id, cursor);
                        app.save_playlists_db();
                        app.yt_status = Some(if added {
                            format!("added to \"{}\"", app.playlists[cursor].name)
                        } else {
                            format!("already in \"{}\" — no change", app.playlists[cursor].name)
                        });
                        app.overlay = None;
                        return;
                    } else {
                        // "+ new playlist..." — DEF-014: prompt for a name
                        // before creating instead of auto-naming immediately.
                        app.overlay = Some(Overlay::TextInput {
                            prompt: "New playlist name:".to_string(),
                            buffer: String::new(),
                            cursor: 0,
                            action: crate::tui::app::TextInputAction::NewPlaylist {
                                track_id: track_id.clone(),
                            },
                        });
                        return;
                    }
                }
                _ => {}
            }
            app.overlay = Some(Overlay::PlaylistPicker { track_id, cursor });
        }
        // Lyrics overlay (`L`): j/k/↑/↓/PgUp/PgDn/g/G scroll; Esc closes
        // (handled at the top of this fn). `L` toggles closed (same as Esc).
        Some(Overlay::Lyrics {
            content,
            state,
            mut scroll,
            track_id,
            gen,
        }) => {
            if matches!(key.code, KeyCode::Char('R'))
                && matches!(
                    state,
                    crate::tui::app::LyricsState::NotFound
                        | crate::tui::app::LyricsState::Offline
                        | crate::tui::app::LyricsState::Error(_)
                )
            {
                app.overlay = Some(Overlay::Lyrics {
                    content,
                    state,
                    scroll,
                    track_id: track_id.clone(),
                    gen,
                });
                app.request_lyrics(&track_id);
                return;
            }
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    scroll = scroll.saturating_add(1);
                    app.lyrics_manual_scroll = true;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    scroll = scroll.saturating_sub(1);
                    app.lyrics_manual_scroll = true;
                }
                KeyCode::PageDown => {
                    scroll = scroll.saturating_add(10);
                    app.lyrics_manual_scroll = true;
                }
                KeyCode::PageUp => {
                    scroll = scroll.saturating_sub(10);
                    app.lyrics_manual_scroll = true;
                }
                KeyCode::Char('g') => {
                    scroll = 0;
                    app.lyrics_manual_scroll = true;
                }
                KeyCode::Char('G') => {
                    scroll = u16::MAX;
                    app.lyrics_manual_scroll = true;
                }
                // M-2: 'f' resumes follow — clears manual-scroll and jumps the
                // scroll back to the active (currently-playing) line so the user
                // is not left with no resume path after manual scrolling.
                KeyCode::Char('f') => {
                    app.lyrics_manual_scroll = false;
                    // Jump to the active line: compute active_idx the same way
                    // the render does (last line whose time <= position).
                    if let Some(crate::lyrics::Lyrics { lines, .. }) = content.as_ref() {
                        let pos = app.effective_position().unwrap_or(0.0);
                        let active = lines
                            .iter()
                            .enumerate()
                            .rev()
                            .find(|(_, l)| l.time.is_some_and(|t| t <= pos))
                            .map(|(i, _)| i)
                            .unwrap_or(0);
                        scroll = active.saturating_sub(2) as u16;
                    }
                }
                // RC11-DEF-009: pass `>` / `<` through to global playback while
                // the lyrics overlay is open, then re-fetch lyrics for the new
                // track. Keep the overlay open. `handle_overlay_key` takes the
                // overlay (line 247), so we must re-set it before calling
                // `request_lyrics` — otherwise `request_lyrics` sees
                // `self.overlay == None` and never updates it. Return early so
                // the trailing overlay re-set below doesn't clobber the new
                // state.
                KeyCode::Char('>') => {
                    app.next();
                    if let Some(np) = app.now_playing.clone() {
                        app.overlay = Some(Overlay::Lyrics {
                            content,
                            state,
                            scroll,
                            track_id,
                            gen,
                        });
                        app.request_lyrics(np.id());
                    } else {
                        app.overlay = None;
                    }
                    return;
                }
                KeyCode::Char('<') => {
                    app.prev();
                    if let Some(np) = app.now_playing.clone() {
                        app.overlay = Some(Overlay::Lyrics {
                            content,
                            state,
                            scroll,
                            track_id,
                            gen,
                        });
                        app.request_lyrics(np.id());
                    } else {
                        app.overlay = None;
                    }
                    return;
                }
                KeyCode::Char('L') => {
                    app.overlay = None;
                    return;
                }
                _ => {}
            }
            app.overlay = Some(Overlay::Lyrics {
                content,
                state,
                scroll,
                track_id,
                gen,
            });
        }
        Some(Overlay::Diagnostics) => {
            // Esc closes the diagnostics overlay; all other keys are
            // swallowed (no interaction while the diag list is open).
            if key.code == KeyCode::Esc {
                app.overlay = None;
                return;
            }
            app.overlay = Some(Overlay::Diagnostics);
        }
        // Confirmation dialog (DEF-001, DEF-015): y/Enter confirms the
        // action, n/Esc cancels. Any other key is a no-op (overlay stays).
        Some(Overlay::Confirm { message, action }) => {
            match key.code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    match action {
                        crate::tui::app::ConfirmAction::DeletePlaylist => {
                            app.delete_focused_playlist();
                        }
                        crate::tui::app::ConfirmAction::YtLogout => {
                            app.yt_logout();
                        }
                        crate::tui::app::ConfirmAction::ClearQueue => {
                            app.transport.clear_queue();
                            app.yt_status = Some("queue cleared".into());
                        }
                        crate::tui::app::ConfirmAction::PlaySavedPlaylist => {
                            // RC11-DEF-065: play the most recently saved
                            // generator playlist. Falls back to a no-op +
                            // status hint if the index is stale (the user
                            // deleted the playlist between save and
                            // confirm — rare but possible).
                            if let Some(idx) = app.pending_play_saved_idx.take() {
                                if let Some(pl) = app.playlists.get(idx).cloned() {
                                    if let Some(start) = pl.track_ids.first().cloned() {
                                        let ids = pl.track_ids;
                                        app.view = View::Playlists;
                                        app.cursors.playlist = idx;
                                        app.play_in_context_ids(ids, &start);
                                    } else {
                                        app.yt_status = Some(
                                            "saved playlist is empty — nothing to play".into(),
                                        );
                                    }
                                } else {
                                    app.yt_status = Some(
                                        "saved playlist no longer exists — open Playlists to find it"
                                            .into(),
                                    );
                                }
                            }
                        }
                    }
                    app.overlay = None;
                    return;
                }
                KeyCode::Char('n') => {
                    // Cancel: drop any stashed play-saved index so a later
                    // confirm doesn't play a stale playlist.
                    app.pending_play_saved_idx = None;
                    app.overlay = None;
                    return;
                }
                _ => {}
            }
            app.overlay = Some(Overlay::Confirm { message, action });
        }
        // Text input overlay (DEF-014: playlist name). Typing accumulates
        // in `buffer`; Enter creates the playlist; Esc cancels (handled at
        // the top of this fn). Backspace/Left/Right/Home/End edit.
        Some(Overlay::TextInput {
            prompt,
            mut buffer,
            mut cursor,
            action,
        }) => {
            match key.code {
                KeyCode::Enter => {
                    match action {
                        crate::tui::app::TextInputAction::NewPlaylist { track_id } => {
                            let trimmed = buffer.trim();
                            if trimmed.is_empty() {
                                // Empty input → fall back to auto-name.
                                let idx = app.create_playlist_with_track(&track_id);
                                app.save_playlists_db();
                                app.yt_status =
                                    Some(format!("created \"{}\"", app.playlists[idx].name));
                            } else {
                                use crate::tui::app::Playlist;
                                app.playlists.push(Playlist {
                                    name: trimmed.to_string(),
                                    track_ids: vec![track_id.clone()],
                                });
                                app.save_playlists_db();
                                app.yt_status = Some(format!("created \"{trimmed}\""));
                            }
                        }
                    }
                    app.overlay = None;
                    return;
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    cursor = cursor.min(buffer.len());
                    buffer.insert(cursor, c);
                    cursor += c.len_utf8();
                }
                KeyCode::Backspace => {
                    cursor = cursor.min(buffer.len());
                    if cursor > 0 {
                        let mut prev = cursor - 1;
                        while prev > 0 && !buffer.is_char_boundary(prev) {
                            prev -= 1;
                        }
                        buffer.drain(prev..cursor);
                        cursor = prev;
                    }
                }
                KeyCode::Left => {
                    cursor = cursor.min(buffer.len());
                    if cursor > 0 {
                        let mut prev = cursor - 1;
                        while prev > 0 && !buffer.is_char_boundary(prev) {
                            prev -= 1;
                        }
                        cursor = prev;
                    }
                }
                KeyCode::Right => {
                    cursor = cursor.min(buffer.len());
                    if cursor < buffer.len() {
                        let mut next = cursor + 1;
                        while next < buffer.len() && !buffer.is_char_boundary(next) {
                            next += 1;
                        }
                        cursor = next;
                    }
                }
                KeyCode::Home => {
                    cursor = 0;
                }
                KeyCode::End => {
                    cursor = buffer.len();
                }
                _ => {}
            }
            app.overlay = Some(Overlay::TextInput {
                prompt,
                buffer,
                cursor,
                action,
            });
        }
        // --- Recommendation overlays -----------------------------------------
        // Home overlay (`H` / `:home`): j/k navigate items, Tab switches
        // sections, Enter selects the highlighted item, ? opens help, Esc
        // closes (generic).
        // RC11-DEF-001: previously `?` was swallowed by `_ => {}` and
        // `cursor_down(usize::MAX)` let the cursor grow unbounded. Now `?`
        // opens the help overlay (stacked) and `j`/`k` are bounded by the
        // focused section's item count, so the visible selection (rendered
        // by `render_compact`) matches the item Enter will play.
        Some(Overlay::Home { mut state }) => {
            let section_len = state
                .sections
                .get(state.focused_section)
                .map(|(_, items)| items.len())
                .unwrap_or(0);
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    state.cursor_down(section_len.max(1));
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    state.cursor_up();
                }
                KeyCode::BackTab => {
                    state.section_prev();
                }
                KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                    state.section_prev();
                }
                KeyCode::Tab => {
                    state.section_next(crate::tui::view::home::HomeSection::all().len());
                }
                KeyCode::Char('?') => {
                    // Stack help on top of Home so the user returns to Home
                    // after closing help (Esc closes help, restores Home).
                    app.yt_view.home = state.clone();
                    app.help_from_home = true;
                    app.overlay = Some(Overlay::Help);
                    return;
                }
                KeyCode::Enter => {
                    // Select the highlighted item. Dispatch to
                    // `play_home_selection` which resolves the focused Home
                    // item (Track / Playlist / Mix / RadioSeed / ...) and
                    // starts the right playback / radio flow. The overlay is
                    // closed by `play_home_selection` on the synchronous paths.
                    app.yt_view.home = state.clone();
                    app.overlay = Some(Overlay::Home { state });
                    app.play_home_selection();
                    return;
                }
                _ => {}
            }
            // Keep the in-pane Home state (YouTube Home tab) in sync with the
            // overlay navigation so both surfaces show the same selection.
            app.yt_view.home = state.clone();
            app.overlay = Some(Overlay::Home { state });
        }
        // Radio overlay (`:radio`): +/- feedback, s skip, n/> next, c change
        // seed, q stop, Esc closes. The session is destructured from the
        // overlay and used directly — `App::reco_radio_next` checks
        // `self.overlay` which is `None` during key handling (the overlay is
        // `take()`n at the top of this fn), so we must get the next track from
        // the session ourselves and call `App::play_radio_track` to switch
        // context + start playback.
        Some(Overlay::Radio { mut session }) => {
            // The current track is what's playing now (the radio's last pick).
            let track_id = app.now_playing.as_ref().map(|ts| ts.id().to_string());
            match key.code {
                KeyCode::Char('+') | KeyCode::Char('=') => {
                    if let Some(id) = &track_id {
                        app.apply_reco_feedback(FeedbackAction::Like, id);
                    } else {
                        // DEF-023: `+` with nothing playing is a visible no-op —
                        // cue the user to start the radio first.
                        app.yt_status = Some("nothing playing — press n to start".into());
                    }
                    // Positive feedback doesn't advance; the user stays on
                    // the track they like.
                }
                KeyCode::Char('-') => {
                    if let Some(id) = &track_id {
                        app.apply_reco_feedback(FeedbackAction::HideTrack, id);
                    }
                    advance_radio(app, &mut session);
                }
                KeyCode::Char('s') => {
                    if let Some(id) = &track_id {
                        app.apply_reco_feedback(FeedbackAction::RemoveFromMix, id);
                    }
                    advance_radio(app, &mut session);
                }
                // DEF-026: `>` advances the radio (alias for `n`) so the
                // global next-track reflex works inside the overlay.
                KeyCode::Char('>') | KeyCode::Char('n') => {
                    advance_radio(app, &mut session);
                }
                // DEF-006: `c` changes the seed to the currently-playing track
                // (or the first upcoming pool track), resetting the pool +
                // played-list. Delegates to App which owns the session +
                // catalog borrows.
                KeyCode::Char('c') => {
                    app.overlay = Some(Overlay::Radio { session });
                    app.change_radio_seed();
                    return;
                }
                // DEF-007: `q` stops the radio session (clears the pool so no
                // further auto-advance) and closes the overlay. Does NOT fall
                // through to the global quit (the overlay swallows keys).
                KeyCode::Char('q') => {
                    app.overlay = Some(Overlay::Radio { session });
                    app.stop_radio();
                    return;
                }
                _ => {}
            }
            app.overlay = Some(Overlay::Radio { session });
        }
        // Generator overlay (`G` / `:gen`): NL input -> plan -> preview. In
        // the Input phase, typing accumulates in `state.input`; Enter
        // generates. In the Preview phase, p/x pin/remove, g regenerates, e
        // edits, j/k navigate, Enter saves.
        Some(Overlay::Generator { mut state }) => {
            use crate::tui::view::generator::GeneratorPhase;
            match key.code {
                // Input phase: typing accumulates into the NL query.
                KeyCode::Char(c)
                    if state.phase == GeneratorPhase::Input
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    state.input.push(c);
                }
                KeyCode::Backspace if state.phase == GeneratorPhase::Input => {
                    state.input.pop();
                }
                // Enter: Input/ReviewPlan -> generate; Preview -> save.
                KeyCode::Enter
                    if state.phase == GeneratorPhase::Input
                        || state.phase == GeneratorPhase::ReviewPlan =>
                {
                    app.overlay = Some(Overlay::Generator { state });
                    app.generate_playlist();
                    return;
                }
                KeyCode::Enter if state.phase == GeneratorPhase::Preview => {
                    // Save the generated playlist locally. RC11-DEF-032:
                    // show a "Saved \"<name>\"" toast and refuse to save a
                    // duplicate name (the user must rename). RC11-DEF-065:
                    // after a successful save, offer to play the playlist
                    // immediately via a Confirm overlay.
                    if let Some(p) = &state.playlist {
                        let track_ids: Vec<String> =
                            p.tracks.iter().map(|t| t.track_id.clone()).collect();
                        let name = if !state.input.trim().is_empty() {
                            state.input.trim().to_string()
                        } else {
                            "Generated Playlist".to_string()
                        };
                        if app.playlists.iter().any(|pl| pl.name == name) {
                            // Duplicate — refuse + tell the user. Keep the
                            // overlay open so they can rename (edit the
                            // input) or pick a different action.
                            app.yt_error = Some(format!(
                                "playlist \"{}\" already exists — rename or Esc to cancel",
                                name
                            ));
                            app.overlay = Some(Overlay::Generator { state });
                            return;
                        }
                        app.playlists.push(crate::tui::app::Playlist {
                            name: name.clone(),
                            track_ids,
                        });
                        app.save_playlists_db();
                        app.yt_status = Some(format!("Saved \"{}\"", name));
                        // RC11-DEF-065: offer to play the saved playlist.
                        // Stash the saved playlist's index so the confirm
                        // handler can play it on y/Enter.
                        let saved_idx = app.playlists.len() - 1;
                        app.pending_play_saved_idx = Some(saved_idx);
                        app.overlay = Some(Overlay::Confirm {
                            message: format!("Play \"{}\" now? (y/n)", name),
                            action: crate::tui::app::ConfirmAction::PlaySavedPlaylist,
                        });
                        return;
                    }
                    app.overlay = None;
                    return;
                }
                // `s` is a save alias in the Preview phase (RC11-DEF-060:
                // the help text advertises `s` but the binding was missing).
                // Put the overlay back before re-dispatching as Enter so the
                // recursive handle_key sees the overlay is open and routes
                // through the overlay handler (the overlay was `take()`n at
                // the top of this function; without restoring it the Enter
                // recursion would skip overlay routing entirely).
                KeyCode::Char('s') if state.phase == GeneratorPhase::Preview => {
                    app.overlay = Some(Overlay::Generator { state });
                    handle_key(app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                    return;
                }
                // Preview phase: p pin, x remove, g regenerate, e edit.
                KeyCode::Char('p') if state.phase == GeneratorPhase::Preview => {
                    let tid = state
                        .playlist
                        .as_ref()
                        .and_then(|p| p.tracks.get(state.cursor))
                        .map(|t| t.track_id.clone());
                    if let Some(id) = tid {
                        state.pin_track(id);
                    }
                }
                KeyCode::Char('x') if state.phase == GeneratorPhase::Preview => {
                    let tid = state
                        .playlist
                        .as_ref()
                        .and_then(|p| p.tracks.get(state.cursor))
                        .map(|t| t.track_id.clone());
                    if let Some(id) = tid {
                        state.remove_track(&id);
                    }
                }
                KeyCode::Char('g') if state.phase == GeneratorPhase::Preview => {
                    app.overlay = Some(Overlay::Generator { state });
                    app.generate_playlist();
                    return;
                }
                KeyCode::Char('e') if state.phase == GeneratorPhase::ReviewPlan => {
                    state.phase = GeneratorPhase::Input;
                }
                // Preview phase: j/k navigate the track list.
                KeyCode::Down | KeyCode::Char('j') if state.phase == GeneratorPhase::Preview => {
                    if let Some(p) = &state.playlist {
                        if state.cursor + 1 < p.tracks.len() {
                            state.cursor += 1;
                        }
                    }
                }
                KeyCode::Up | KeyCode::Char('k') if state.phase == GeneratorPhase::Preview => {
                    state.cursor = state.cursor.saturating_sub(1);
                }
                _ => {}
            }
            app.overlay = Some(Overlay::Generator { state });
        }
        // Explanation overlay: Esc closes (generic). Any other key is a no-op
        // — the overlay stays until the user reads and closes it.
        Some(Overlay::Explanation { explanation }) => {
            app.overlay = Some(Overlay::Explanation { explanation });
        }
        // Publication overlay (`:publish`): Tab cycles privacy, Enter
        // proceeds, y confirms, n cancels, Esc closes (generic).
        // RC11-DEF-002: the old handler only bumped `step` on Enter when
        // `is_ready()` was false (always — `open_publication` never
        // populated `publishable_ids`/`account`). Now the Name field is
        // editable (typing/Backspace), j/k cycles field focus, Enter
        // validates and either dispatches the sidecar publish API or
        // surfaces a yt_error explaining why it can't.
        Some(Overlay::Publication { mut state }) => {
            // Clear the validation error on any new edit so the stale
            // message doesn't linger after the user fixes the issue.
            let mut clear_err = false;
            match key.code {
                // `n` and `y` are explicit confirm/cancel verbs (matches
                // the rest of the app's Confirm pattern). They take
                // precedence over typing into the Name field — the user
                // can still type 'n' or 'y' as part of a name by switching
                // to a different field (j/k) if needed; the cancel/confirm
                // contract is more important than name-character parity.
                KeyCode::Char('n') => {
                    app.overlay = None;
                    return;
                }
                KeyCode::Char('y') if state.is_ready() => {
                    if let Some(session) = app.yt_session.as_mut() {
                        let _ = session.send_create_playlist(
                            state.name.clone(),
                            String::new(),
                            state.privacy.clone(),
                            state.publishable_ids.clone(),
                        );
                        app.pending_publish_name = Some(state.name.clone());
                        app.yt_status = Some(format!("publishing \"{}\" to YouTube", state.name));
                        app.overlay = None;
                        return;
                    }
                }
                KeyCode::Tab => {
                    state.privacy = match state.privacy.as_str() {
                        "PRIVATE" => "UNLISTED".into(),
                        "UNLISTED" => "PUBLIC".into(),
                        _ => "PRIVATE".into(),
                    };
                    state.field = crate::tui::view::publication::PubField::Privacy;
                    clear_err = true;
                }
                KeyCode::Backspace
                    if state.field == crate::tui::view::publication::PubField::Name =>
                {
                    state.name.pop();
                    clear_err = true;
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT)
                        && state.field == crate::tui::view::publication::PubField::Name
                        && c != 'n'
                        && c != 'y'
                        && c != 'j'
                        && c != 'k'
                        && c != '\t'
                        && c != '\n'
                        && c != '\r' =>
                {
                    // Editable name field. Reject newlines/tabs (Tab is
                    // privacy-cycle above), the reserved verbs `n`/`y`
                    // (cancel/confirm), and `j`/`k` (field navigation) so
                    // those keys keep working when Name is focused.
                    state.name.push(c);
                    clear_err = true;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    state.field = match state.field {
                        crate::tui::view::publication::PubField::Name => {
                            crate::tui::view::publication::PubField::Privacy
                        }
                        crate::tui::view::publication::PubField::Privacy => {
                            crate::tui::view::publication::PubField::Account
                        }
                        crate::tui::view::publication::PubField::Account => {
                            crate::tui::view::publication::PubField::Name
                        }
                    };
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    state.field = match state.field {
                        crate::tui::view::publication::PubField::Name => {
                            crate::tui::view::publication::PubField::Account
                        }
                        crate::tui::view::publication::PubField::Privacy => {
                            crate::tui::view::publication::PubField::Name
                        }
                        crate::tui::view::publication::PubField::Account => {
                            crate::tui::view::publication::PubField::Privacy
                        }
                    };
                }
                KeyCode::Enter => {
                    if let Some(err) = state.validation_error() {
                        // Not ready — show the validation error and keep
                        // the overlay open so the user can fix it (was a
                        // silent bump-step before).
                        state.error = Some(err);
                    } else if app.yt_lists.iter().any(|l| l.name == state.name) {
                        // Duplicate-name guard: a YouTube playlist with
                        // this title already exists. Don't publish (would
                        // create a confusing second list); tell the user
                        // to rename.
                        state.error = Some(format!(
                            "a YouTube playlist named \"{}\" already exists — rename",
                            state.name
                        ));
                    } else {
                        // Dispatch the sidecar publish API. Fire-and-
                        // forget — `on_tick` drains the result and shows
                        // the success/error toast.
                        if let Some(session) = app.yt_session.as_mut() {
                            let _ = session.send_create_playlist(
                                state.name.clone(),
                                String::new(),
                                state.privacy.clone(),
                                state.publishable_ids.clone(),
                            );
                            app.pending_publish_name = Some(state.name.clone());
                            app.yt_status =
                                Some(format!("publishing \"{}\" to YouTube", state.name));
                            app.overlay = None;
                            return;
                        } else {
                            state.error =
                                Some("no YouTube session — run :yt auth browser <name>".into());
                        }
                    }
                }
                _ => {}
            }
            // M-1: PgUp/PgDn scrolls the publication content so the account
            // + publish/cancel controls are reachable when the content
            // overflows the popup (e.g. at 80x24 or with many tracks).
            match key.code {
                KeyCode::PageUp => state.scroll = state.scroll.saturating_sub(3),
                KeyCode::PageDown => state.scroll = state.scroll.saturating_add(3),
                _ => {}
            }
            if clear_err {
                state.error = None;
            }
            app.overlay = Some(Overlay::Publication { state });
        }
        // Pane-edit: split-direction picker. h/l/k/j or arrows choose
        // the side; Esc cancels (handled at the top of this fn). On
        // confirm, the PaneModulePicker overlay opens to pick the new
        // pane's module. The overlay is put back before dispatch so the
        // handler can take it itself (mirroring the existing pattern
        // where each overlay handler receives the destructured fields).
        Some(overlay @ Overlay::PaneSplitDirection { .. }) => {
            app.overlay = Some(overlay);
            let _ = crate::tui::pane::input::handle_split_direction_key(app, key);
        }
        // Pane-edit: module picker. j/k or arrows navigate the module
        // list; Enter confirms (splits if `pending_split` is set, else
        // changes the existing pane's module); Esc cancels (handled at
        // the top of this fn).
        Some(overlay @ Overlay::PaneModulePicker { .. }) => {
            app.overlay = Some(overlay);
            let _ = crate::tui::pane::input::handle_module_picker_key(app, key);
        }
        Some(Overlay::Keybindings {
            mut cursor,
            mut capturing,
        }) => {
            let actions = Action::editable_actions();
            if capturing {
                if let Some(action) = actions.get(cursor).copied() {
                    app.keymap
                        .set_primary_binding(action, crate::tui::keymap::KeySpec::from(key));
                    match app.keymap.save() {
                        Ok(()) => app.set_status_toast(format!(
                            "saved {} = {}",
                            action.label(),
                            app.keymap.bindings_for(action).join(", ")
                        )),
                        Err(err) => {
                            app.set_status_toast(format!("could not save keybindings: {err}"))
                        }
                    }
                }
                capturing = false;
            } else {
                match key.code {
                    KeyCode::Down | KeyCode::Char('j') => {
                        cursor = (cursor + 1).min(actions.len().saturating_sub(1));
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        cursor = cursor.saturating_sub(1);
                    }
                    KeyCode::Enter => capturing = true,
                    _ => {}
                }
            }
            app.overlay = Some(Overlay::Keybindings { cursor, capturing });
        }
        Some(Overlay::WindowManager {
            cursor,
            editing_label,
            pending_move,
        }) => {
            use crate::tui::window::{FIRST_CUSTOM_SLOT, MAX_WINDOWS};
            let mut cursor = cursor;
            let mut editing_label = editing_label;
            let mut pending_move = pending_move;

            // Mode 1: Renaming.
            if let Some(buf) = editing_label.as_mut() {
                match key.code {
                    KeyCode::Esc => {
                        app.overlay = None;
                        return;
                    }
                    KeyCode::Enter => {
                        if let Some(w) = app.windows.slots[cursor].as_mut() {
                            if w.flags.can_rename {
                                w.label = buf.clone();
                            } else {
                                app.set_status_toast("rename disabled for this window".into());
                            }
                        }
                        app.overlay = None;
                        return;
                    }
                    KeyCode::Backspace => {
                        buf.pop();
                    }
                    KeyCode::Char(c) if !c.is_control() => {
                        buf.push(c);
                    }
                    _ => {}
                }
                app.overlay = Some(Overlay::WindowManager {
                    cursor,
                    editing_label,
                    pending_move: None,
                });
                return;
            }

            // Mode 2: Move target selection.
            if pending_move.is_some() {
                match key.code {
                    KeyCode::Esc => {
                        app.overlay = None;
                        return;
                    }
                    KeyCode::Char(c) if ('1'..='9').contains(&c) => {
                        let target = (c as u8 - b'1') as usize;
                        let source = cursor;
                        // Only customs can move (check flags).
                        if let Some(sw) = app.windows.slots[source].as_ref() {
                            if !sw.flags.can_move {
                                app.set_status_toast("move disabled for this window".into());
                                app.overlay = None;
                                return;
                            }
                        }
                        // Target must be a custom slot (4-8).
                        if target < FIRST_CUSTOM_SLOT {
                            app.set_status_toast("can't move to a builtin slot".into());
                            app.overlay = None;
                            return;
                        }
                        // Swap or move.
                        let source_window = app.windows.slots[source].take();
                        let target_window = app.windows.slots[target].take();
                        app.windows.slots[target] = source_window;
                        app.windows.slots[source] = target_window;
                        // If the active window moved, update active_slot.
                        if app.windows.active_slot == source {
                            app.windows.active_slot = target;
                        } else if app.windows.active_slot == target
                            && app.windows.slots[source].is_some()
                        {
                            app.windows.active_slot = source;
                        }
                        app.set_status_toast("window moved".into());
                        app.overlay = None;
                        return;
                    }
                    _ => {}
                }
                app.overlay = Some(Overlay::WindowManager {
                    cursor,
                    editing_label: None,
                    pending_move,
                });
                return;
            }

            // Mode 3: Normal.
            match key.code {
                KeyCode::Esc => {
                    app.overlay = None;
                    return;
                }
                KeyCode::Char('j') | KeyCode::Down => {
                    cursor = (cursor + 1) % MAX_WINDOWS;
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    cursor = cursor.checked_sub(1).unwrap_or(MAX_WINDOWS - 1);
                }
                KeyCode::Char('c') => {
                    if app.windows.customs_full() {
                        app.set_status_toast("max 9 windows — delete one first".into());
                    } else if let Some(slot) = app.windows.next_empty_custom_slot() {
                        app.windows.slots[slot] =
                            Some(crate::tui::window::Window::new_custom("New Window".into()));
                        cursor = slot;
                        app.set_status_toast(format!("created window at slot {}", slot + 1));
                    }
                }
                KeyCode::Char('r') => {
                    if let Some(w) = app.windows.slots[cursor].as_ref() {
                        if w.flags.can_rename {
                            editing_label = Some(w.label.clone());
                        } else {
                            app.set_status_toast("rename disabled for this window".into());
                        }
                    }
                }
                KeyCode::Char('d') => {
                    if let Some(w) = app.windows.slots[cursor].as_ref() {
                        if w.flags.can_delete {
                            app.windows.slots[cursor] = None;
                            if app.windows.active_slot == cursor {
                                app.windows.active_slot = 0;
                            }
                            app.switch_window(app.windows.active_slot);
                            app.set_status_toast("window deleted".into());
                        } else {
                            app.set_status_toast("delete disabled for this window".into());
                        }
                    }
                    // If cursor now points at empty slot, move to nearest occupied.
                    if app.windows.slots[cursor].is_none() && cursor >= FIRST_CUSTOM_SLOT {
                        cursor = app
                            .windows
                            .iter_occupied()
                            .map(|(i, _)| i)
                            .next()
                            .unwrap_or(0);
                    }
                }
                KeyCode::Char('m') => {
                    if let Some(w) = app.windows.slots[cursor].as_ref() {
                        if w.flags.can_move {
                            pending_move = Some(cursor);
                        } else {
                            app.set_status_toast("move disabled for this window".into());
                        }
                    }
                }
                KeyCode::Enter => {
                    app.switch_window(cursor);
                    app.overlay = None;
                    return;
                }
                _ => {}
            }
            app.overlay = Some(Overlay::WindowManager {
                cursor,
                editing_label,
                pending_move,
            });
        }
        None => {}
    }
}

/// Get the next track from the radio session and play it. The session is
/// passed directly (not read from `app.overlay`) because the overlay is
/// taken out during key handling — `App::reco_radio_next` would see `None`
/// and return nothing. Here we advance the session ourselves and call
/// `App::play_radio_track` to switch the transport context + start playback.
fn advance_radio(app: &mut App, session: &mut Option<crate::reco::radio::RadioSession>) {
    if let Some(s) = session.as_mut() {
        if s.needs_refill() {
            s.refill_if_needed(&app.reco_profile, &app.catalog.tracks);
        }
        if let Some(c) = s.next_track() {
            app.play_radio_track(&c.track_id);
        }
    }
}

/// Keys that route to the active inline filter (`f`). Returns true if the key
/// was consumed (Char/Backspace/Esc/Enter); false for navigation keys, which
/// fall through to normal dispatch and operate on the filtered list.
fn handle_filter_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => {
            app.filter = None;
            true
        }
        KeyCode::Enter => {
            // Enter on a filter jumps the cursor to the first match + clears.
            app.filter_jump();
            true
        }
        KeyCode::Char(c)
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT) =>
        {
            // `f` on an empty filter closes it (toggle semantics); otherwise
            // the char goes into the query. Backspace-to-empty + `f` also
            // closes, so you don't get a stranded empty filter.
            if c == 'f'
                && app
                    .filter
                    .as_ref()
                    .map(|f| f.text.is_empty())
                    .unwrap_or(false)
            {
                app.filter = None;
            } else if let Some(f) = &mut app.filter {
                f.text.push(c);
            }
            true
        }
        KeyCode::Backspace => {
            if let Some(f) = &mut app.filter {
                f.text.pop();
            }
            true
        }
        _ => false, // navigation keys fall through
    }
}

fn handle_yt_filter_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => {
            app.yt_view.yt_filter = None;
            true
        }
        KeyCode::Enter => {
            // Enter on a YT filter: keep the filter active (so the user can
            // keep narrowing) but jump the cursor to 0 (first match). The
            // actual play happens via the tab-specific Enter handler below
            // (which falls through since this returns false for Enter —
            // NO: return true to consume Enter as "apply filter" not "play").
            // Actually: Enter while filtering should PLAY the focused match
            // (same as Enter without a filter). So return false here to let
            // the tab-specific Enter handler fire.
            false
        }
        KeyCode::Char(c)
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT) =>
        {
            // `f` on an empty filter closes it (toggle semantics); otherwise
            // the char goes into the query. Backspace-to-empty + `f` also
            // closes.
            if c == 'f'
                && app
                    .yt_view
                    .yt_filter
                    .as_ref()
                    .map(|f| f.is_empty())
                    .unwrap_or(false)
            {
                app.yt_view.yt_filter = None;
            } else if let Some(f) = &mut app.yt_view.yt_filter {
                f.push(c);
                // Reset the cursor to 0 so it stays valid in the filtered list.
                match app.yt_view.tab {
                    YtTab::Explore => app.yt_view.explore_cursor = 0,
                    YtTab::Charts => app.yt_view.charts_cursor = 0,
                    _ => {}
                }
            }
            true
        }
        KeyCode::Backspace => {
            if let Some(f) = &mut app.yt_view.yt_filter {
                f.pop();
                match app.yt_view.tab {
                    YtTab::Explore => app.yt_view.explore_cursor = 0,
                    YtTab::Charts => app.yt_view.charts_cursor = 0,
                    _ => {}
                }
            }
            true
        }
        _ => false, // navigation keys (j/k/Enter) fall through to the tab handlers
    }
}

/// Execute a `:` command. Supports `:yt auth`, `:yt auth browser <name>`,
/// `:yt logout`, `:yt setup`.
fn execute_command(app: &mut App, cmd: &str) {
    match cmd {
        "yt auth" => {
            app.overlay = Some(Overlay::YtAuth {
                input: String::new(),
            });
        }
        "yt logout" => {
            // DEF-015: show a confirmation dialog before clearing credentials.
            app.overlay = Some(Overlay::Confirm {
                message: "Clear YouTube credentials and log out?  y/n".to_string(),
                action: crate::tui::app::ConfirmAction::YtLogout,
            });
        }
        "yt setup" => {
            app.yt_setup();
        }
        "queue clear" => {
            // MOD-4: confirm before clearing a non-empty queue (mirrors the
            // `d` delete-playlist and `:yt logout` confirmation pattern from
            // DEF-001 / DEF-015). When the queue is already empty, `:queue
            // clear` is a no-op without confirmation — there's nothing to
            // destroy.
            if app.transport.manual_queue.is_empty() {
                app.yt_status = Some("queue is empty".into());
            } else {
                app.overlay = Some(Overlay::Confirm {
                    message: "Clear the play-next queue?  y/n".to_string(),
                    action: crate::tui::app::ConfirmAction::ClearQueue,
                });
            }
        }
        // `:diag` — open the diagnostics overlay (recent provider errors,
        // respawn notices, sidecar failures). Esc closes (generic handler).
        "diag" => {
            app.overlay = Some(Overlay::Diagnostics);
        }
        // `:q` / `:quit` — quit the app (same as the `q` keybinding).
        "q" | "quit" => {
            app.quit();
        }
        // `:home` — open the YouTube Home view (same as the `H` keybinding).
        "home" => {
            app.open_home();
        }
        // `:keys` / `:keybindings` — open the editable keybinding registry.
        // This is the reliable fallback for terminals/window managers that
        // reserve or transform Ctrl+k before crossterm can report it.
        "keys" | "keybindings" => {
            app.overlay = Some(Overlay::Keybindings {
                cursor: 0,
                capturing: false,
            });
        }
        // `:gen` — open the playlist generator (same as `G` in the Y view).
        "gen" => {
            app.open_generator();
        }
        // RC18-D8: `:gen <description>` — open the generator with the NL
        // prompt pre-filled (mirrors `:publish <name>`). The user can edit
        // or press Enter to parse. Falls through to plain `:gen` when the
        // argument is empty/whitespace.
        other if other.starts_with("gen ") => {
            let prompt = other.trim_start_matches("gen ").trim().to_string();
            app.open_generator_with_prompt(prompt);
        }
        // `:profile` — show recommendation profile health (DEF-064: wires
        // reco::evaluation into the running app so the user can see their
        // listening-history coverage).
        "profile" => {
            // Generate mixes if none yet so the summary has material.
            if app.reco_mixes.is_empty() {
                app.reco_mixes =
                    crate::reco::mixes::generate_all_mixes(&app.reco_profile, &app.catalog.tracks);
            }
            app.yt_status = Some(app.profile_health_summary());
        }
        // `:radio` — start a radio session from the currently selected track.
        "radio" => {
            if let Some(track_id) = app.selected_track_id() {
                app.start_radio_from_track(&track_id);
            } else {
                app.yt_status = Some("no track selected".into());
            }
        }
        // `:publish` — start the publication flow for the focused playlist.
        "publish" => {
            if let Some(name) = app
                .playlists
                .get(app.cursors.playlist)
                .map(|p| p.name.clone())
            {
                app.open_publication(&name);
            } else {
                app.yt_status = Some("no playlist selected".into());
            }
        }
        other if other.starts_with("yt auth browser") => {
            let browser = other
                .trim_start_matches("yt auth browser")
                .trim()
                .to_string();
            if browser.is_empty() {
                app.yt_error = Some(
                    "usage: :yt auth browser <chrome|firefox|safari|edge|brave|opera|chromium>"
                        .into(),
                );
            } else {
                // RC11-DEF-019: immediate feedback before the (possibly slow)
                // sidecar spawn + Keychain read. `apply_yt_browser` overwrites
                // `yt_status` only on the auto-setup path; in the common case
                // (venv already exists) this message stays visible until the
                // first sidecar response lands (or the 5s TTL clears it).
                app.yt_error = None;
                app.yt_status = Some(format!("Opening {browser} — waiting for token…"));
                app.yt_state = crate::yt::state::YtState::Authenticating;
                app.apply_yt_browser(browser);
            }
        }
        // `:radio artist <name>` — start a radio session from an artist.
        other if other.starts_with("radio artist ") => {
            let artist = other.trim_start_matches("radio artist ").trim().to_string();
            if artist.is_empty() {
                app.yt_status = Some("usage: :radio artist <name>".into());
            } else {
                app.start_radio_from_artist(&artist);
            }
        }
        // `:publish <playlist>` — start the publication flow for a named
        // playlist.
        other if other.starts_with("publish ") => {
            let name = other.trim_start_matches("publish ").trim().to_string();
            if name.is_empty() {
                app.yt_status = Some("usage: :publish <playlist>".into());
            } else {
                app.open_publication(&name);
            }
        }
        _ => {
            // Unknown command — provide feedback so the user isn't left
            // wondering if their command ran. Known commands are matched
            // above; anything else (non-empty) is unknown.
            if !cmd.is_empty() {
                let msg = format!("unknown command: :{cmd}");
                app.yt_error = Some(msg.clone());
                // RC11-DEF-005: surface the error in the footer status line
                // immediately (within one frame) regardless of `yt_state`.
                // The old footer only rendered `yt_error` when
                // `yt_state == Ready`, so local-only users (default
                // `Unconfigured`) never saw the feedback. `yt_error` is still
                // set for the diagnostics overlay (`D`).
                app.set_status_toast(msg);
            }
        }
    }
}
// Cursor / view navigation helpers
// ---------------------------------------------------------------------------

/// Number of rows in the focused column of the current view.
fn focused_column_len(app: &App) -> usize {
    match app.view {
        View::Artists => match app.focus_col {
            0 => app.artists.len(),
            1 => app
                .artists
                .get(app.cursors.artist)
                .and_then(|a| app.albums_by_artist.get(a))
                .map(|v| v.len())
                .unwrap_or(0),
            _ => focused_track_count(app),
        },
        View::Playlists => match app.focus_col {
            0 => app.playlists.len(),
            _ => focused_track_count(app),
        },
        View::Youtube => match app.focus_col {
            0 => app.yt_lists.len(),
            _ => focused_track_count(app),
        },
        // Queue view: when the manual queue is empty, the view shows the
        // current playback CONTEXT tracks (so the user can navigate the
        // playlist that's playing). The cursor length must match what's
        // actually rendered.
        View::Queue => {
            let manual_len = app.transport.manual_queue.len();
            if manual_len > 0 {
                manual_len
            } else {
                app.transport_context_ids().len()
            }
        }
    }
}

fn focused_track_count(app: &App) -> usize {
    match app.view {
        View::Artists => {
            let artist = app
                .artists
                .get(app.cursors.artist)
                .cloned()
                .unwrap_or_default();
            app.albums_by_artist
                .get(&artist)
                .and_then(|v| v.get(app.cursors.album))
                .map(|a| app.tracks_for_album(&a.title).len())
                .unwrap_or(0)
        }
        View::Playlists => app
            .playlists
            .get(app.cursors.playlist)
            .map(|p| p.track_ids.len())
            .unwrap_or(0),
        View::Youtube => app
            .yt_lists
            .get(app.cursors.playlist)
            .map(|l| l.track_ids.len())
            .unwrap_or(0),
        View::Queue => {
            let manual_len = app.transport.manual_queue.len();
            if manual_len > 0 {
                manual_len
            } else {
                app.transport_context_ids().len()
            }
        }
    }
}

/// Max focus_col index for the current view (Artists=2, Playlists=1, Queue=0).
fn max_focus_col(app: &App) -> usize {
    match app.view {
        View::Artists => 2,
        View::Playlists => 1,
        View::Youtube => 1,
        View::Queue => 0,
    }
}

fn move_left(app: &mut App) {
    if app.focus_col > 0 {
        app.focus_col -= 1;
    } else if app.view == View::Youtube {
        // RB-3: at the left edge of the YouTube view, `h` / Left exits to a
        // local view instead of being a no-op (a reliable second escape).
        switch_view(app, View::Artists);
    }
}

fn move_right(app: &mut App) {
    let max = max_focus_col(app);
    if app.focus_col < max {
        app.focus_col += 1;
    }
}

fn move_up(app: &mut App) {
    let len = focused_column_len(app);
    if len == 0 {
        return;
    }
    let cur = focused_cursor(app);
    if cur > 0 {
        set_focused_cursor(app, cur - 1);
    }
}

fn move_down(app: &mut App) {
    let len = focused_column_len(app);
    if len == 0 {
        return;
    }
    let cur = focused_cursor(app);
    if cur + 1 < len {
        set_focused_cursor(app, cur + 1);
    }
}

fn top_of_column(app: &mut App) {
    set_focused_cursor(app, 0);
}

fn bottom_of_column(app: &mut App) {
    let len = focused_column_len(app);
    set_focused_cursor(app, len.saturating_sub(1));
}

/// The cursor value of the focused column.
fn focused_cursor(app: &App) -> usize {
    match app.view {
        View::Artists => match app.focus_col {
            0 => app.cursors.artist,
            1 => app.cursors.album,
            _ => app.cursors.track,
        },
        View::Playlists => match app.focus_col {
            0 => app.cursors.playlist,
            _ => app.cursors.track,
        },
        View::Youtube => match app.focus_col {
            0 => app.cursors.playlist,
            _ => app.cursors.track,
        },
        View::Queue => app.cursors.queue,
    }
}

fn set_focused_cursor(app: &mut App, v: usize) {
    match app.view {
        View::Artists => match app.focus_col {
            // Changing the artist invalidates the album + track cursors: the
            // new artist has a different album list, so the old album/track
            // indices point at the wrong thing (or past the end → empty
            // Tracks column, the "this artist has no songs" bug). Reset them.
            0 => {
                app.cursors.artist = v;
                app.cursors.album = 0;
                app.cursors.track = 0;
            }
            // Changing the album invalidates the track cursor (different track
            // list). Reset it so Enter plays a valid track.
            1 => {
                app.cursors.album = v;
                app.cursors.track = 0;
            }
            _ => app.cursors.track = v,
        },
        View::Playlists => match app.focus_col {
            // Changing the playlist invalidates the track cursor.
            0 => {
                app.cursors.playlist = v;
                app.cursors.track = 0;
            }
            _ => app.cursors.track = v,
        },
        View::Youtube => match app.focus_col {
            // Changing the YT list invalidates the track cursor + triggers a
            // lazy fetch of its tracks (wired in Task 13).
            0 => {
                app.cursors.playlist = v;
                app.cursors.track = 0;
            }
            _ => app.cursors.track = v,
        },
        View::Queue => app.cursors.queue = v,
    }
}

fn switch_view(app: &mut App, view: View) {
    let prev = app.view;
    app.view = view;
    app.focus_col = 0;
    // Clamp cursors for the target view so a stale cursor from the previous
    // view (e.g. `cursors.playlist` pointing into `yt_lists` while switching
    // to Artists/Playlists, or vice-versa) doesn't leave a column empty on
    // the first render. `layout::draw` also clamps each frame, but doing it
    // here too means the very first frame after the switch is already
    // correct — no 1-frame flicker where the Tracks pane reads "no album
    // selected" because the album cursor was past the end.
    app.clamp_cursors();
    // Entering the Y view fetches the account + suggested lists (bounded
    // synchronous roundtrip at the view-enter boundary; spec §5.3).
    if view == View::Youtube {
        app.refresh_yt_lists();
        // RB-3: surface a short recovery/exit affordance when entering the
        // YouTube view so the user can always see how to leave it (and is not
        // trapped if the pane renders empty at 80x24). Kept under 80 columns
        // so it fits the footer at 80x24 without clipping.
        if prev != View::Youtube {
            app.set_status_toast("YT: 1-4 view · Tab cycle · [ ] tabs · Esc exit".into());
        }
    }
}

fn switch_window_or_toast(app: &mut App, slot: usize) {
    if !app.switch_window(slot) {
        app.set_status_toast(format!(
            "no window at slot {} — press W to create",
            slot + 1
        ));
    }
}

/// Cycle the browse view forward (`fwd=true`, Tab) or backward (Shift+Tab).
fn cycle_view(app: &mut App, fwd: bool) {
    let occupied: Vec<usize> = app.windows.iter_occupied().map(|(i, _)| i).collect();
    if occupied.is_empty() {
        return;
    }
    let cur = occupied
        .iter()
        .position(|&i| i == app.windows.active_slot)
        .unwrap_or(0);
    let n = occupied.len();
    let next = if fwd {
        occupied[(cur + 1) % n]
    } else {
        occupied[cur.checked_sub(1).unwrap_or(n - 1)]
    };
    app.switch_window(next);
}

// ---------------------------------------------------------------------------
// Mouse dispatch
// ---------------------------------------------------------------------------

/// Translate a crossterm mouse event into [`App`] state changes.
///
/// Best-effort hit-testing against the rendered layout:
/// - Click in the player bar's transport row → prev / play-pause / next.
/// - Click/drag on the progress gauge → seek proportional to the click x.
/// - Click/drag on the volume meter → set volume proportional to the click x.
/// - Click a browse row → focus + select that row (mapped by approximate
///   column geometry from `app.column_widths`).
/// - Wheel up/down → scroll the focused column.
///
/// The terminal's exact cell geometry isn't known to the controller (only the
/// renderer computes it), so we use the same `column_widths` the renderer uses
/// to map a click `(column, row)` back to a column + rough row index. This is
/// approximate by design — pixel-perfect hit-testing belongs to the view layer
/// in a future refactor.
pub fn handle_mouse(app: &mut App, m: MouseEvent) {
    let (width, height) = crossterm::terminal::size().unwrap_or((80, 24));
    handle_mouse_in_area(app, m, ratatui::layout::Rect::new(0, 0, width, height));
}

/// Deterministic mouse dispatcher for a known frame area.
pub fn handle_mouse_in_area(app: &mut App, m: MouseEvent, area: ratatui::layout::Rect) {
    // Modal overlays own the screen: ignore clicks and wheel scrolls while one
    // is open so nothing behind the dialog changes playback or selection.
    if app.overlay.is_some() {
        return;
    }
    // Rectangle selection (Phase 2): when a selection is active and the mouse
    // event lands inside the focused pane's inner rect, route to the selection
    // handler before normal browse-click routing.
    if app.rectangle_selection.is_some() {
        if let Some(pane_inner) = crate::tui::pane::input::focused_pane_inner_rect(app) {
            if rect_contains(pane_inner, m.column, m.row) {
                crate::tui::pane::input::handle_rectangle_selection_mouse(app, m, pane_inner);
                return;
            }
        }
    }
    match m.kind {
        MouseEventKind::ScrollUp => move_up(app),
        MouseEventKind::ScrollDown => move_down(app),
        MouseEventKind::Down(_) => {
            // A single click — route to the player bar (transport/seek/volume/
            // flags) or the sidebar/browse columns. Drag is deliberately NOT
            // routed: a held-drag used to scrub volume on every mouse-move,
            // which jumped the level erratically.
            let bar = crate::tui::view::layout::player_bar_area_for(app, area);
            if let Some(bar) = bar.filter(|bar| rect_contains(*bar, m.column, m.row)) {
                handle_player_bar_click(app, m.column, m.row, bar);
                return;
            }
            if bar.is_some_and(|bar| m.row >= bar.y) {
                // Footer (and bar edges outside controls) ignored.
                return;
            }
            use crate::tui::view::layout::{MIN_HEIGHT, MIN_WIDTH};
            let full_layout = area.width >= MIN_WIDTH && area.height >= MIN_HEIGHT;
            if full_layout && crate::tui::view::sidebar::is_visible(app, area.width) {
                let sw = crate::tui::view::sidebar::sidebar_width(area.width);
                if m.column < area.x + sw {
                    let content_y = if area.height <= MIN_HEIGHT { 0 } else { 1 };
                    if m.row >= area.y + content_y {
                        if let Some(target) =
                            crate::tui::view::sidebar::target_at(app, m.row - area.y - content_y)
                        {
                            dispatch_sidebar_target(app, target);
                        }
                    }
                    return;
                }
            }
            handle_browse_click(app, m.column, m.row, area);
        }
        _ => {}
    }
}

/// Dispatch a sidebar entry exactly like its matching keybinding.
fn dispatch_sidebar_target(app: &mut App, target: crate::tui::view::sidebar::SidebarTarget) {
    use crate::tui::view::sidebar::SidebarTarget as T;
    match target {
        T::ViewArtists => switch_view(app, View::Artists),
        T::ViewPlaylists => switch_view(app, View::Playlists),
        T::ViewQueue => switch_view(app, View::Queue),
        T::ViewYoutube => switch_view(app, View::Youtube),
        T::Home => app.open_home(),
        T::Discover => app.open_discover(),
        T::Radio => {
            if let Some(track_id) = app.selected_track_id() {
                app.start_radio_from_track(&track_id);
            } else {
                app.yt_status = Some("no track selected".into());
                app.set_status_toast("no track selected".into());
            }
        }
        T::Generator => app.open_generator(),
        T::Publish => {
            if let Some(name) = app
                .playlists
                .get(app.cursors.playlist)
                .map(|p| p.name.clone())
            {
                app.open_publication(&name);
            } else {
                app.yt_status = Some("no playlist selected".into());
                app.set_status_toast("no playlist selected".into());
            }
        }
        T::Search => {
            if app.view == View::Youtube {
                app.yt_view.tab = YtTab::Search;
            }
            let scope = if app.view == View::Youtube {
                crate::tui::app::SearchScope::Youtube
            } else {
                crate::tui::app::SearchScope::Local
            };
            app.overlay = Some(Overlay::Search {
                input: String::new(),
                results: Vec::new(),
                cursor: 0,
                scope,
                submitted: None,
                searching: false,
            });
        }
        T::Help => {
            app.help_scroll = 0;
            app.help_from_home = false;
            app.overlay = Some(Overlay::Help);
        }
        T::Diagnostics => {
            app.overlay = Some(Overlay::Diagnostics);
        }
    }
}

fn rect_contains(rect: ratatui::layout::Rect, col: u16, row: u16) -> bool {
    col >= rect.x && col < rect.right() && row >= rect.y && row < rect.bottom()
}

/// Seek the player by clicking a progress bar: the click column maps to a
/// fraction of the track duration. Uses the effective position (backend
/// position with wall-clock fallback) to compute the seek delta.
fn seek_from_click(app: &mut App, col: u16, rect: ratatui::layout::Rect) {
    let pct = (col.saturating_sub(rect.x) as f64 / rect.width.max(1) as f64).clamp(0.0, 1.0);
    if let Some(dur) = app.player.duration() {
        if dur > 0.0 {
            app.seek_to(pct * dur);
        }
    }
}

/// Click in the player bar. Big mode uses the big bar's geometry (transport,
/// progress, volume, and flag controls); mini mode keeps the original 2-row
/// transport + progress behaviour.
fn handle_player_bar_click(app: &mut App, col: u16, row: u16, area: ratatui::layout::Rect) {
    let geo = crate::tui::view::now_playing_deck::geometry(area, app);
    if rect_contains(geo.progress, col, row) {
        seek_from_click(app, col, geo.progress);
        return;
    }
    if rect_contains(geo.previous, col, row) {
        app.prev();
    } else if rect_contains(geo.play_pause, col, row) {
        app.toggle_or_resume();
    } else if rect_contains(geo.next, col, row) {
        app.next();
    }
}

/// Approximate the narrow layout's browse-pane top row (tab bar + rule +
/// breadcrumb + hint for multi-column views; tab bar + rule for Queue).
fn narrow_browse_y(app: &App, area: ratatui::layout::Rect) -> u16 {
    let chrome = if app.view == View::Queue { 2 } else { 4 };
    area.y + chrome
}

/// Click in the browse area: map `(col, row)` to a focus column/cursor using
/// the same sidebar/panel/rail geometry as `layout::draw`.
fn handle_browse_click(app: &mut App, col: u16, row: u16, area: ratatui::layout::Rect) {
    use crate::tui::view::layout::{MIN_HEIGHT, MIN_WIDTH, NARROW_MIN_HEIGHT, NARROW_MIN_WIDTH};
    if area.width < NARROW_MIN_WIDTH || area.height < NARROW_MIN_HEIGHT {
        return;
    }
    let narrow = area.width < MIN_WIDTH || area.height < MIN_HEIGHT;
    if narrow {
        let browse_y = narrow_browse_y(app, area);
        let rail = app.column_widths.rail;
        if col < area.x + rail {
            let rrow = row.saturating_sub(browse_y);
            match rrow {
                0 => switch_view(app, View::Artists),
                1 => switch_view(app, View::Playlists),
                2 => switch_view(app, View::Queue),
                3 => switch_view(app, View::Youtube),
                _ => {}
            }
            return;
        }
        // Single pane shows only the focused column: keep focus_col unchanged
        // and map the click row into the pane's list (top border row skipped).
        if app.view == View::Youtube {
            return;
        }
        if row < browse_y + 1 {
            return;
        }
        let row_index = row - (browse_y + 1);
        let len = focused_column_len(app);
        if len > 0 {
            set_focused_cursor(app, (row_index as usize).min(len - 1));
        }
        return;
    }

    let content_y = if area.height <= MIN_HEIGHT { 0 } else { 1 };
    let mut content_x = area.x;
    let mut content_w = area.width;
    if crate::tui::view::sidebar::is_visible(app, area.width) {
        let sw = crate::tui::view::sidebar::sidebar_width(area.width);
        if sw > 0 && area.width > sw {
            content_x += sw;
            content_w -= sw;
        }
    }
    if col < content_x || col >= content_x + content_w {
        return;
    }
    // Left rail is drawn only when the sidebar is not taking its place.
    let mut main_x = content_x;
    if !crate::tui::view::sidebar::is_visible(app, area.width) {
        let rail = app.column_widths.rail;
        if col < content_x + rail {
            let rrow = row.saturating_sub(content_y);
            match rrow {
                0 => switch_view(app, View::Artists),
                1 => switch_view(app, View::Playlists),
                2 => switch_view(app, View::Queue),
                3 => switch_view(app, View::Youtube),
                _ => {}
            }
            return;
        }
        main_x += rail;
    }
    // Content ends above the separator rule + player bar. Ignore clicks on
    // the tab bar, separator, or footer.
    if row < content_y + 1 {
        return;
    }
    let bar_y = crate::tui::view::layout::player_bar_area_for(app, area)
        .map(|b| b.y)
        .unwrap_or(area.bottom());
    if row + 1 >= bar_y {
        return;
    }
    let row_index = (row - (content_y + 1)) as usize;
    let rel = col.saturating_sub(main_x);
    let col1 = app.column_widths.col1;
    let col2 = app.column_widths.col2;
    match app.view {
        View::Artists => {
            let focus = if rel < col1 {
                0
            } else if rel < col1.saturating_add(col2) {
                1
            } else {
                2
            };
            let len = focused_column_len_with_focus(app, focus);
            app.focus_col = focus;
            if len > 0 {
                let clamped = row_index.min(len - 1);
                set_focused_cursor_with_focus(app, focus, clamped);
            }
        }
        View::Playlists => {
            let focus = if rel < col1 { 0 } else { 1 };
            let len = focused_column_len_with_focus(app, focus);
            app.focus_col = focus;
            if len > 0 {
                let clamped = row_index.min(len - 1);
                set_focused_cursor_with_focus(app, focus, clamped);
            }
        }
        View::Queue => {
            app.focus_col = 0;
            let len = focused_column_len_with_focus(app, 0);
            if len > 0 {
                let clamped = row_index.min(len - 1);
                set_focused_cursor_with_focus(app, 0, clamped);
            }
        }
        View::Youtube => {}
    }
}

/// Variant of [`focused_column_len`] for an explicit `focus` (used during click
/// hit-testing before we've committed the focus change).
fn focused_column_len_with_focus(app: &App, focus: usize) -> usize {
    // Mirror of [`focused_column_len`] for an explicit `focus` (used during
    // click hit-testing before we've committed the focus change).
    match app.view {
        View::Artists => match focus {
            0 => app.artists.len(),
            1 => app
                .artists
                .get(app.cursors.artist)
                .and_then(|a| app.albums_by_artist.get(a))
                .map(|v| v.len())
                .unwrap_or(0),
            _ => focused_track_count(app),
        },
        View::Playlists => match focus {
            0 => app.playlists.len(),
            _ => focused_track_count(app),
        },
        View::Youtube => match focus {
            0 => app.yt_lists.len(),
            _ => focused_track_count(app),
        },
        View::Queue => {
            let manual_len = app.transport.manual_queue.len();
            if manual_len > 0 {
                manual_len
            } else {
                app.transport_context_ids().len()
            }
        }
    }
}

fn set_focused_cursor_with_focus(app: &mut App, focus: usize, v: usize) {
    app.focus_col = focus;
    set_focused_cursor(app, v);
}
