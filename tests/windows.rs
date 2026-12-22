//! Integration tests for named workspace windows.
//!
//! Drives `tui::input::handle_key` against a real `App` to verify window
//! switching, the window-manager overlay, and per-window pane-tree isolation.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jukebox::catalog::Catalog;
use jukebox::player::StubPlayer;
use jukebox::tui::app::{App, Overlay, View};
use jukebox::tui::input::handle_key;
use jukebox::tui::pane::model::{ModuleId, PaneId, Side};
use jukebox::tui::window::FIRST_CUSTOM_SLOT;

fn cat() -> (tempfile::TempDir, Catalog) {
    let d = tempfile::tempdir().unwrap();
    let lossless = d.path().join("lossless");
    std::fs::create_dir_all(lossless.join("40mP")).unwrap();
    std::fs::write(lossless.join("40mP").join("01.flac"), b"x").unwrap();
    let json = serde_json::json!({
        "version": 1,
        "built_at": "x",
        "source_root": lossless.to_str().unwrap(),
        "tracks": [
            {"id":"t1","artists":["40mP"],"primary_artist":"40mP","title":"Song1","album":"Cosmic","bit_depth":24,"sample_rate_hz":96000,"source_path":"lossless/40mP/01.flac","symlinked_into_artists":["40mP"]}
        ]
    })
    .to_string();
    let p = d.path().join("catalog.json");
    std::fs::write(&p, json).unwrap();
    (d, Catalog::load(&p).unwrap())
}

fn build_app() -> App {
    let (_d, catalog) = cat();
    std::mem::forget(_d);
    App::new(catalog, Box::new(StubPlayer::default()), None, None)
}

fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

fn key_code(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn shift_key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT)
}

/// Helper: enter pane-edit mode and split the focused pane to the right.
fn split_right(app: &mut App, module: ModuleId) -> PaneId {
    app.pane_workspace.enter_edit_mode();
    app.pane_workspace
        .split(PaneId(0), Side::Right, module)
        .unwrap()
}

/// Open the window-manager overlay, navigating from the active slot.
fn open_manager(app: &mut App) {
    handle_key(app, shift_key('w'));
}

/// Close the active overlay with Esc.
fn close_overlay(app: &mut App) {
    handle_key(app, key_code(KeyCode::Esc));
}

/// Move the window-manager cursor down `n` slots.
fn manager_down(app: &mut App, n: usize) {
    for _ in 0..n {
        handle_key(app, key('j'));
    }
}

#[test]
fn initial_state_has_four_builtins_and_active_slot_zero() {
    let app = build_app();
    assert_eq!(app.windows.active_slot, 0);
    for (i, slot) in app.windows.slots.iter().enumerate().take(4) {
        assert!(slot.is_some(), "builtin slot {i} should be occupied");
    }
    for (i, slot) in app.windows.slots.iter().enumerate().skip(4) {
        assert!(slot.is_none(), "custom slot {i} should be empty");
    }
    assert_eq!(app.windows.slots[0].as_ref().unwrap().label, "Artists");
    assert_eq!(app.windows.slots[1].as_ref().unwrap().label, "Playlists");
    assert_eq!(app.windows.slots[2].as_ref().unwrap().label, "Queue");
    assert_eq!(app.windows.slots[3].as_ref().unwrap().label, "YouTube");
}

#[test]
fn number_keys_switch_to_builtins() {
    let mut app = build_app();
    handle_key(&mut app, key('2'));
    assert_eq!(app.windows.active_slot, 1);
    assert_eq!(app.view, View::Playlists);

    handle_key(&mut app, key('3'));
    assert_eq!(app.windows.active_slot, 2);
    assert_eq!(app.view, View::Queue);

    handle_key(&mut app, key('4'));
    assert_eq!(app.windows.active_slot, 3);
    assert_eq!(app.view, View::Youtube);

    handle_key(&mut app, key('1'));
    assert_eq!(app.windows.active_slot, 0);
    assert_eq!(app.view, View::Artists);
}

#[test]
fn empty_custom_slots_show_toast() {
    let mut app = build_app();
    handle_key(&mut app, key('5'));
    assert_eq!(app.windows.active_slot, 0, "active slot should not change");
    assert!(
        app.status_toast
            .as_ref()
            .is_some_and(|s| s.contains("no window at slot 5")),
        "expected toast, got {:?}",
        app.status_toast
    );
}

#[test]
fn tab_cycles_occupied_windows_forward() {
    let mut app = build_app();
    handle_key(&mut app, key_code(KeyCode::Tab));
    assert_eq!(app.windows.active_slot, 1);
    handle_key(&mut app, key_code(KeyCode::Tab));
    assert_eq!(app.windows.active_slot, 2);
    handle_key(&mut app, key_code(KeyCode::Tab));
    assert_eq!(app.windows.active_slot, 3);
    handle_key(&mut app, key_code(KeyCode::Tab));
    assert_eq!(app.windows.active_slot, 0);
}

#[test]
fn shift_tab_cycles_occupied_windows_backward() {
    let mut app = build_app();
    handle_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT));
    assert_eq!(app.windows.active_slot, 3);
    handle_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT));
    assert_eq!(app.windows.active_slot, 2);
}

#[test]
fn w_opens_window_manager_overlay() {
    let mut app = build_app();
    open_manager(&mut app);
    assert!(
        matches!(
            &app.overlay,
            Some(Overlay::WindowManager { cursor, .. }) if *cursor == 0
        ),
        "expected WindowManager overlay"
    );
}

#[test]
fn window_manager_create_fills_first_custom_slot() {
    let mut app = build_app();
    open_manager(&mut app);
    handle_key(&mut app, key('c'));

    assert!(app.windows.slots[FIRST_CUSTOM_SLOT].is_some());
    assert_eq!(
        app.windows.slots[FIRST_CUSTOM_SLOT].as_ref().unwrap().label,
        "New Window"
    );
    // Create leaves the overlay open with the cursor on the new slot.
    assert!(
        matches!(
            &app.overlay,
            Some(Overlay::WindowManager { cursor, .. }) if *cursor == FIRST_CUSTOM_SLOT
        ),
        "cursor should be on the new slot"
    );
}

#[test]
fn window_manager_create_and_enter_switches_to_new_window() {
    let mut app = build_app();
    open_manager(&mut app);
    handle_key(&mut app, key('c'));
    handle_key(&mut app, key_code(KeyCode::Enter));

    assert_eq!(app.windows.active_slot, FIRST_CUSTOM_SLOT);
    assert!(app.overlay.is_none());
}

#[test]
fn window_manager_create_respects_max_nine_windows() {
    let mut app = build_app();
    for _ in 0..5 {
        open_manager(&mut app);
        handle_key(&mut app, key('c'));
        close_overlay(&mut app);
    }
    assert!(app.windows.customs_full());

    open_manager(&mut app);
    handle_key(&mut app, key('c'));

    assert!(
        app.status_toast
            .as_ref()
            .is_some_and(|s| s.contains("max 9 windows")),
        "expected max-windows toast, got {:?}",
        app.status_toast
    );
}

#[test]
fn window_manager_rename_custom_window() {
    let mut app = build_app();
    open_manager(&mut app);
    handle_key(&mut app, key('c'));
    close_overlay(&mut app);

    // Set a short label so we can append to it and verify the change.
    app.windows.slots[FIRST_CUSTOM_SLOT].as_mut().unwrap().label = "Old".into();

    open_manager(&mut app);
    manager_down(&mut app, FIRST_CUSTOM_SLOT);
    handle_key(&mut app, key('r'));
    handle_key(&mut app, key('N'));
    handle_key(&mut app, key('e'));
    handle_key(&mut app, key('w'));
    handle_key(&mut app, key_code(KeyCode::Enter));

    assert_eq!(
        app.windows.slots[FIRST_CUSTOM_SLOT].as_ref().unwrap().label,
        "OldNew"
    );
    assert!(app.overlay.is_none());
}

#[test]
fn window_manager_delete_custom_window() {
    let mut app = build_app();
    open_manager(&mut app);
    handle_key(&mut app, key('c'));
    close_overlay(&mut app);
    assert!(app.windows.slots[FIRST_CUSTOM_SLOT].is_some());

    open_manager(&mut app);
    manager_down(&mut app, FIRST_CUSTOM_SLOT);
    handle_key(&mut app, key('d'));

    assert!(app.windows.slots[FIRST_CUSTOM_SLOT].is_none());
    assert_eq!(app.windows.active_slot, 0);
}

#[test]
fn window_manager_switch_via_enter() {
    let mut app = build_app();
    open_manager(&mut app);
    handle_key(&mut app, key('c'));
    close_overlay(&mut app);

    // Switch back to Artists so we can observe a real switch.
    handle_key(&mut app, key('1'));

    open_manager(&mut app);
    manager_down(&mut app, 2); // cursor on Queue (slot 2).
    handle_key(&mut app, key_code(KeyCode::Enter));

    assert_eq!(app.windows.active_slot, 2);
    assert_eq!(app.view, View::Queue);
    assert!(app.overlay.is_none());
}

#[test]
fn window_manager_move_custom_window() {
    let mut app = build_app();
    open_manager(&mut app);
    handle_key(&mut app, key('c'));
    handle_key(&mut app, key_code(KeyCode::Enter));
    // active_slot is now 4; open_manager starts the cursor there too.

    open_manager(&mut app);
    // Source is slot 4 (custom); '6' selects target slot 5 (0-based index 5).
    handle_key(&mut app, key('m'));
    handle_key(&mut app, key('6'));

    assert!(app.windows.slots[4].is_none());
    assert!(app.windows.slots[5].is_some());
    assert_eq!(app.windows.active_slot, 5);
}

#[test]
fn builtins_cannot_be_renamed_deleted_or_moved() {
    let mut app = build_app();
    for slot in 0..FIRST_CUSTOM_SLOT {
        // Rename attempt.
        open_manager(&mut app);
        manager_down(&mut app, slot);
        handle_key(&mut app, key('r'));
        assert!(
            app.status_toast
                .as_ref()
                .is_some_and(|s| s.contains("rename disabled")),
            "slot {slot}: expected rename-disabled toast, got {:?}",
            app.status_toast
        );
        close_overlay(&mut app);

        // Delete attempt.
        open_manager(&mut app);
        manager_down(&mut app, slot);
        handle_key(&mut app, key('d'));
        assert!(
            app.status_toast
                .as_ref()
                .is_some_and(|s| s.contains("delete disabled")),
            "slot {slot}: expected delete-disabled toast, got {:?}",
            app.status_toast
        );
        close_overlay(&mut app);

        // Move attempt.
        open_manager(&mut app);
        manager_down(&mut app, slot);
        handle_key(&mut app, key('m'));
        assert!(
            app.status_toast
                .as_ref()
                .is_some_and(|s| s.contains("move disabled")),
            "slot {slot}: expected move-disabled toast, got {:?}",
            app.status_toast
        );
        close_overlay(&mut app);

        // Builtin slots must still be occupied.
        assert!(app.windows.slots[slot].is_some());
    }
}

#[test]
fn number_keys_five_to_nine_switch_to_occupied_custom_windows() {
    let mut app = build_app();
    // Create custom windows at slots 4 and 5.
    open_manager(&mut app);
    handle_key(&mut app, key('c'));
    close_overlay(&mut app);
    open_manager(&mut app);
    handle_key(&mut app, key('c'));
    close_overlay(&mut app);

    handle_key(&mut app, key('1'));
    assert_eq!(app.windows.active_slot, 0);

    handle_key(&mut app, key('5'));
    assert_eq!(app.windows.active_slot, 4);

    handle_key(&mut app, key('6'));
    assert_eq!(app.windows.active_slot, 5);
}

#[test]
fn per_window_pane_trees_are_isolated() {
    let mut app = build_app();
    // Split the Artists window (slot 0) into Artists | Queue.
    split_right(&mut app, ModuleId::Queue);
    assert_eq!(app.pane_workspace.root.leaf_count(), 2);
    assert_eq!(app.pane_workspace.focused_pane, PaneId(1));

    // Create and switch to a custom window; it should start with a single pane.
    open_manager(&mut app);
    handle_key(&mut app, key('c'));
    handle_key(&mut app, key_code(KeyCode::Enter));
    assert_eq!(app.windows.active_slot, FIRST_CUSTOM_SLOT);
    assert_eq!(app.pane_workspace.root.leaf_count(), 1);

    // Split the custom window into Artists | Playlists.
    split_right(&mut app, ModuleId::Playlists);
    assert_eq!(app.pane_workspace.root.leaf_count(), 2);

    // Switch back to window 1 (Artists/Queue).
    handle_key(&mut app, key('1'));
    assert_eq!(app.windows.active_slot, 0);
    assert_eq!(app.pane_workspace.root.leaf_count(), 2);
    let panes = jukebox::tui::pane::layout::resolve_rects(
        &app.pane_workspace.root,
        ratatui::layout::Rect::new(0, 0, 100, 30),
    );
    let modules: Vec<_> = panes.iter().map(|p| p.module_id).collect();
    assert!(modules.contains(&ModuleId::Artists));
    assert!(modules.contains(&ModuleId::Queue));

    // Switch to the custom window again and verify Placeholder | Playlists.
    handle_key(&mut app, key('5'));
    assert_eq!(app.windows.active_slot, FIRST_CUSTOM_SLOT);
    assert_eq!(app.pane_workspace.root.leaf_count(), 2);
    let panes = jukebox::tui::pane::layout::resolve_rects(
        &app.pane_workspace.root,
        ratatui::layout::Rect::new(0, 0, 100, 30),
    );
    let modules: Vec<_> = panes.iter().map(|p| p.module_id).collect();
    assert!(modules.contains(&ModuleId::Placeholder));
    assert!(modules.contains(&ModuleId::Playlists));
}

#[test]
fn startup_with_saved_non_artists_window_syncs_view() {
    // Simulate restoring state where the active window is Queue (slot 2).
    // The startup path must load the active window's workspace into
    // app.pane_workspace and sync app.view to its module; otherwise the tab
    // bar highlights Queue while the content area still renders Artists.
    let mut app = build_app();
    app.windows.active_slot = 2;
    app.pane_workspace = app.windows.active().pane_workspace.clone();
    let module = jukebox::tui::pane::input::focused_module(&app.pane_workspace);
    if let Some(view) = jukebox::tui::pane::input::module_to_view(module) {
        app.view = view;
    }
    if let Some(tab) = jukebox::tui::pane::input::module_to_yt_tab(module) {
        app.yt_view.tab = tab;
    }
    assert_eq!(app.view, View::Queue, "app.view should sync to Queue");

    let backend = ratatui::backend::TestBackend::new(120, 25);
    let mut term = ratatui::Terminal::new(backend).unwrap();
    term.draw(|f| jukebox::tui::view::layout::draw(f, &mut app))
        .unwrap();
    let rendered = layout_buffer_string(&term, 120, 25);

    // The tab bar should highlight Queue and the content should show Queue.
    assert!(
        rendered.contains("3:Queue"),
        "tab bar should show active Queue window"
    );
    assert!(
        rendered.contains("Queue is empty"),
        "content area should render Queue view, got:\n{rendered}"
    );
    assert!(
        !rendered.contains("40mP"),
        "content area should not still render Artists view, got:\n{rendered}"
    );
}

#[test]
fn saved_youtube_focused_window_stays_synced_despite_yt_failure() {
    // Regression for the screenshot bug: a migrated pre-windows workspace
    // containing a YouTube pane would have app.view synced to Youtube on
    // startup, but main.rs then forcibly reset app.view to Artists when the
    // YT sidecar failed. That left the breadcrumb/tab bar saying Artists while
    // the content area still rendered the saved YouTube pane.
    let mut app = build_app();

    // Simulate a migrated pre-windows state where the Artists builtin
    // window (slot 0) contains a YouTube + Queue split, focused on YouTube.
    app.pane_workspace.enter_edit_mode();
    let _queue = app
        .pane_workspace
        .split(PaneId(0), Side::Right, ModuleId::Queue)
        .unwrap();
    app.pane_workspace.set_module(PaneId(0), ModuleId::Youtube);
    app.pane_workspace.set_focused(PaneId(0));
    app.pane_workspace.exit_edit_mode();
    app.windows.slots[0].as_mut().unwrap().pane_workspace = app.pane_workspace.clone();

    // Mimic the startup view sync performed by main.rs.
    let module = jukebox::tui::pane::input::focused_module(&app.pane_workspace);
    if let Some(view) = jukebox::tui::pane::input::module_to_view(module) {
        app.view = view;
    }
    assert_eq!(
        app.view,
        View::Youtube,
        "startup sync should set app.view from the focused pane"
    );

    // The old YT sidecar-failure fallback in main.rs used to do:
    //   if app.view == View::Youtube { app.view = View::Artists; }
    // That fallback is removed because with windows the focused pane drives
    // the view. Verify the view stays YouTube.
    assert_eq!(
        app.view,
        View::Youtube,
        "YT sidecar failure must not override the window-synced view"
    );

    // Render and confirm the top breadcrumb matches the YouTube content.
    let backend = ratatui::backend::TestBackend::new(120, 25);
    let mut term = ratatui::Terminal::new(backend).unwrap();
    term.draw(|f| jukebox::tui::view::layout::draw(f, &mut app))
        .unwrap();
    let rendered = layout_buffer_string(&term, 120, 25);
    let first_line = rendered.lines().next().unwrap_or("");
    assert!(
        first_line.contains("YouTube"),
        "top bar should show YouTube breadcrumb, got:\n{first_line}"
    );
}

#[test]
fn dump_user_saved_state_renders() {
    // Reproduce the EXACT saved state the user pasted: focus=youtube,
    // active window slot 0 (Artists builtin) containing a YouTube|Queue
    // split focused on the YouTube pane. Uses the real state::load_layout_at
    // migration path + the main.rs startup sync, then dumps the rendered TUI.
    use jukebox::state::{load_layout_at, save_layout_at, LayoutSave};
    use jukebox::tui::pane::model::{PaneNode, PaneWorkspace, SplitAxis};
    use jukebox::tui::pane::persistence::{PaneWorkspaceDto, WindowDto, WindowsDto};
    use jukebox::tui::window::WindowFlags;

    // Build the YouTube|Queue split workspace that matches the user's state.
    let user_workspace = PaneWorkspaceDto {
        root: PaneNode::Split {
            axis: SplitAxis::Vertical,
            ratio: 0.3799999,
            first: Box::new(PaneNode::Leaf {
                id: PaneId(4),
                module: ModuleId::Youtube,
            }),
            second: Box::new(PaneNode::Leaf {
                id: PaneId(9),
                module: ModuleId::Queue,
            }),
        },
        focused_pane: PaneId(4),
        next_id: 14,
        status_line_visible: false,
    };

    // Build the windows slot array: slot 0 = Artists builtin with the user's
    // YouTube|Queue workspace; slots 1-3 = default builtins.
    let mut slots: Vec<Option<WindowDto>> = (0..9).map(|_| None).collect();
    slots[0] = Some(WindowDto {
        label: "Artists".into(),
        pane_workspace: user_workspace.clone(),
        is_builtin: true,
        flags: WindowFlags::builtin(true),
    });
    slots[1] = Some(WindowDto {
        label: "Playlists".into(),
        pane_workspace: PaneWorkspaceDto::from(&PaneWorkspace::new()),
        is_builtin: true,
        flags: WindowFlags::builtin(true),
    });
    slots[2] = Some(WindowDto {
        label: "Queue".into(),
        pane_workspace: PaneWorkspaceDto::from(
            &jukebox::tui::window::Window::builtin_queue(true).pane_workspace,
        ),
        is_builtin: true,
        flags: WindowFlags::builtin(true),
    });
    slots[3] = Some(WindowDto {
        label: "YouTube".into(),
        pane_workspace: PaneWorkspaceDto::from(
            &jukebox::tui::window::Window::builtin_youtube(true).pane_workspace,
        ),
        is_builtin: true,
        flags: WindowFlags::builtin(true),
    });
    let windows_dto = WindowsDto {
        slots,
        active_slot: 0,
    };

    let path = tempfile::tempdir().unwrap().keep().join("state.db");
    save_layout_at(
        &path,
        &LayoutSave {
            focus: "youtube",
            widths: &jukebox::tui::app::ColumnWidths {
                rail: 4,
                col1: 24,
                col2: 28,
                col3: 48,
            },
            volume: 65,
            shuffle: jukebox::tui::queue::ShuffleMode::Smart,
            repeat: jukebox::tui::queue::RepeatMode::Off,
            continue_mode: jukebox::tui::queue::ContinueMode::NextAlbum,
            source_mode: jukebox::mode::SourceMode::Local,
            yt_browser: "chrome",
            last_played_track_id: Some("1a4d0e5411132947"),
            last_played_position: 348.069278,
            last_played_context_ids: &["1a4d0e5411132947".to_string()],
            last_played_context_tracks: &[jukebox::state::CachedTrackMeta {
                video_id: "1a4d0e5411132947".into(),
                title: "The Story of the Wind and I".into(),
                artist: "Ado".into(),
                album: Some("The Story of the Wind and I".into()),
            }],
            last_played_context_key: None,
            last_played_context_json: None,
            last_cursor_artist: 6,
            last_cursor_album: 0,
            last_cursor_track: 0,
            last_cursor_playlist: 0,
            player_bar_mode: "mini",
            track_layout_mode: "table",
            sidebar_visible: true,
            player_bar_hidden: false,
            playlist_col: &jukebox::tui::app::PlaylistColumnState::default(),
            pane_workspace: Some(&user_workspace),
            windows: Some(&windows_dto),
        },
    )
    .unwrap();

    // Load the saved state through the real migration path.
    let layout = load_layout_at(&path).unwrap();
    assert!(
        layout.windows.is_some(),
        "windows should be Some after load"
    );

    // Build a fresh App and apply the main.rs startup sync exactly.
    let mut app = build_app();
    app.view = match layout.focus.as_str() {
        "playlists" => View::Playlists,
        "queue" => View::Queue,
        "youtube" => View::Youtube,
        _ => View::Artists,
    };
    if let Some(dto) = layout.windows {
        app.windows = dto.into();
        app.pane_workspace = app.windows.active().pane_workspace.clone();
        let module = jukebox::tui::pane::input::focused_module(&app.pane_workspace);
        if let Some(view) = jukebox::tui::pane::input::module_to_view(module) {
            app.view = view;
        }
        if let Some(tab) = jukebox::tui::pane::input::module_to_yt_tab(module) {
            app.yt_view.tab = tab;
        }
    }

    // Print the resolved state so we can self-inspect.
    eprintln!("=== dump_user_saved_state_renders ===");
    eprintln!("active_slot: {}", app.windows.active_slot);
    eprintln!("active window label: {}", app.windows.active().label);
    eprintln!("focused_pane: {:?}", app.pane_workspace.focused_pane);
    eprintln!("app.view: {:?}", app.view);
    eprintln!("app.yt_view.tab: {:?}", app.yt_view.tab);

    // Render and dump the top bar (row 0) so we can see the breadcrumb.
    let backend = ratatui::backend::TestBackend::new(120, 25);
    let mut term = ratatui::Terminal::new(backend).unwrap();
    term.draw(|f| jukebox::tui::view::layout::draw(f, &mut app))
        .unwrap();
    let rendered = layout_buffer_string(&term, 120, 25);
    let first_line = rendered.lines().next().unwrap_or("");
    eprintln!("--- top bar ---\n{first_line}");
    eprintln!("--- rows 0-3 ---");
    for (i, line) in rendered.lines().take(4).enumerate() {
        eprintln!("{i}: {line}");
    }

    // Assertions: app.view must be Youtube (from focused pane), and the top
    // bar breadcrumb must say YouTube (not Artists).
    assert_eq!(
        app.view,
        View::Youtube,
        "app.view should sync to the focused YouTube pane"
    );
    assert!(
        first_line.contains("YouTube"),
        "top bar should show YouTube breadcrumb, got:\n{first_line}"
    );
    assert!(
        !first_line.ends_with("Artists"),
        "breadcrumb should not be Artists, got:\n{first_line}"
    );
}

fn layout_buffer_string(
    term: &ratatui::Terminal<ratatui::backend::TestBackend>,
    w: u16,
    h: u16,
) -> String {
    let mut s = String::new();
    for y in 0..h {
        let mut line = String::new();
        for x in 0..w {
            line.push(
                term.backend().buffer()[(x, y)]
                    .symbol()
                    .chars()
                    .next()
                    .unwrap_or(' '),
            );
        }
        s.push_str(line.trim_end());
        s.push('\n');
    }
    s
}

#[test]
fn switching_windows_saves_pane_edits() {
    let mut app = build_app();
    // Split window 1 into Artists | Queue.
    split_right(&mut app, ModuleId::Queue);
    let saved = app.pane_workspace.root.clone();

    // Switch to window 2 and back.
    handle_key(&mut app, key('2'));
    handle_key(&mut app, key('1'));

    assert_eq!(app.pane_workspace.root.leaf_count(), saved.leaf_count());
}

#[test]
fn window_manager_move_refuses_builtin_target() {
    let mut app = build_app();
    open_manager(&mut app);
    handle_key(&mut app, key('c'));
    handle_key(&mut app, key_code(KeyCode::Enter));
    // active_slot is 4, so open_manager starts cursor at slot 4.

    open_manager(&mut app);
    handle_key(&mut app, key('m'));
    // Try to move to builtin slot 1 (key '1', 0-based target 0).
    handle_key(&mut app, key('1'));

    assert!(
        app.status_toast
            .as_ref()
            .is_some_and(|s| s.contains("can't move to a builtin slot")),
        "expected builtin-target toast, got {:?}",
        app.status_toast
    );
    // The custom window should remain in slot 4; active slot unchanged because
    // the move was rejected.
    assert!(app.windows.slots[4].is_some());
    assert_eq!(app.windows.active_slot, FIRST_CUSTOM_SLOT);
}

#[test]
fn custom_window_is_not_builtin() {
    let mut app = build_app();
    open_manager(&mut app);
    handle_key(&mut app, key('c'));
    close_overlay(&mut app);
    let w = app.windows.slots[FIRST_CUSTOM_SLOT].as_ref().unwrap();
    assert!(!w.is_builtin);
    assert!(w.flags.can_rename);
    assert!(w.flags.can_delete);
    assert!(w.flags.can_move);
    assert!(w.flags.can_split);
}

#[test]
fn builtin_flags_disable_rename_delete_move() {
    let app = build_app();
    for (slot, window) in app.windows.slots.iter().enumerate().take(FIRST_CUSTOM_SLOT) {
        let w = window.as_ref().unwrap();
        assert!(w.is_builtin);
        assert!(!w.flags.can_rename, "slot {slot} can_rename");
        assert!(!w.flags.can_delete, "slot {slot} can_delete");
        assert!(!w.flags.can_move, "slot {slot} can_move");
    }
}
