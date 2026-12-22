//! Named workspace windows. Each window owns its own pane split tree.
//! Slots 0-3 are builtins (Artists/Playlists/Queue/YouTube); slots 4-8
//! are user-created. Builtins use the same `Window` struct as customs;
//! `WindowFlags` control which operations are disabled.

use crate::tui::pane::{ModuleId, PaneWorkspace};
use serde::{Deserialize, Serialize};

/// The label shown in the tab bar for a window. For custom windows this is
/// the user-chosen name. For builtins it's the focused pane's module label,
/// so a builtin whose workspace was changed (split or different module)
/// shows what's actually rendered, not the fixed builtin name. An unmodified
/// builtin (single pane matching its label) produces the same label as
/// before, so existing tests and muscle memory (`1:Artists`) are preserved.
pub fn window_display_label(w: &Window) -> String {
    if w.is_builtin {
        let module = crate::tui::pane::input::focused_module(&w.pane_workspace);
        module.label().to_string()
    } else {
        w.label.clone()
    }
}

/// Maximum total windows (4 builtins + 5 custom = 9). Slots are 0-indexed
/// internally (0-8); the user sees 1-9.
pub const MAX_WINDOWS: usize = 9;
/// First custom slot index (0-3 are builtins, 4-8 are customs).
pub const FIRST_CUSTOM_SLOT: usize = 4;

/// A named workspace containing its own pane split tree.
///
/// `Clone` + `Debug` only — NOT `Serialize`/`Deserialize`. The contained
/// [`PaneWorkspace`] is deliberately not directly serializable (it owns the
/// `next_id` counter; see `PaneWorkspaceDto`). Persistence goes through a
/// future `WindowsDto`/`WindowDto` that composes `PaneWorkspaceDto`, matching
/// the pattern in [`crate::tui::pane::persistence`].
#[derive(Clone, Debug)]
pub struct Window {
    pub label: String,
    pub pane_workspace: PaneWorkspace,
    pub is_builtin: bool,
    pub flags: WindowFlags,
}

/// Per-window capability flags. Drive all window-manager decisions.
/// The overlay checks `window.flags.can_*` — never `window.is_builtin`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowFlags {
    pub can_rename: bool,
    pub can_delete: bool,
    pub can_move: bool,
    pub can_split: bool,
}

impl WindowFlags {
    /// Builtins: rename/delete/move disabled. Split configurable.
    pub fn builtin(allow_split: bool) -> Self {
        Self {
            can_rename: false,
            can_delete: false,
            can_move: false,
            can_split: allow_split,
        }
    }
    /// Customs: everything enabled.
    pub fn custom() -> Self {
        Self {
            can_rename: true,
            can_delete: true,
            can_move: true,
            can_split: true,
        }
    }
}

impl Window {
    pub fn builtin_artists(allow_split: bool) -> Self {
        Self {
            label: "Artists".into(),
            pane_workspace: PaneWorkspace::new(),
            is_builtin: true,
            flags: WindowFlags::builtin(allow_split),
        }
    }
    pub fn builtin_playlists(allow_split: bool) -> Self {
        Self {
            label: "Playlists".into(),
            pane_workspace: Self::single_pane_workspace(ModuleId::Playlists),
            is_builtin: true,
            flags: WindowFlags::builtin(allow_split),
        }
    }
    pub fn builtin_queue(allow_split: bool) -> Self {
        Self {
            label: "Queue".into(),
            pane_workspace: Self::single_pane_workspace(ModuleId::Queue),
            is_builtin: true,
            flags: WindowFlags::builtin(allow_split),
        }
    }
    pub fn builtin_youtube(allow_split: bool) -> Self {
        Self {
            label: "YouTube".into(),
            pane_workspace: Self::single_pane_workspace(ModuleId::Youtube),
            is_builtin: true,
            flags: WindowFlags::builtin(allow_split),
        }
    }
    pub fn new_custom(label: String) -> Self {
        Self {
            label,
            pane_workspace: Self::single_pane_workspace(ModuleId::Placeholder),
            is_builtin: false,
            flags: WindowFlags::custom(),
        }
    }

    /// Build a workspace with a single root leaf of the given module.
    /// PaneWorkspace::new() defaults to Artists; we override for others.
    fn single_pane_workspace(module: ModuleId) -> PaneWorkspace {
        let mut ws = PaneWorkspace::new();
        ws.set_module(ws.focused_pane, module);
        ws
    }
}

/// The fixed-size slot array. `slots[i]` is `Some` when slot `i` is occupied.
/// Slots 0-3 are always `Some` (builtins); slots 4-8 can be `Some` or `None`.
/// NOT serialized directly — `WindowsDto` handles (de)serialization.
#[derive(Clone, Debug)]
pub struct Windows {
    pub slots: [Option<Window>; MAX_WINDOWS],
    pub active_slot: usize,
}

impl Default for Windows {
    fn default() -> Self {
        Self::new(true)
    }
}

impl Windows {
    /// Build the default 4 builtin windows. `allow_builtin_split` controls
    /// whether builtins can be split (from `tui.yaml` config).
    pub fn new(allow_builtin_split: bool) -> Self {
        let mut slots: [Option<Window>; MAX_WINDOWS] = Default::default();
        slots[0] = Some(Window::builtin_artists(allow_builtin_split));
        slots[1] = Some(Window::builtin_playlists(allow_builtin_split));
        slots[2] = Some(Window::builtin_queue(allow_builtin_split));
        slots[3] = Some(Window::builtin_youtube(allow_builtin_split));
        Self {
            slots,
            active_slot: 0,
        }
    }

    pub fn active(&self) -> &Window {
        self.slots[self.active_slot]
            .as_ref()
            .expect("active slot always occupied")
    }
    pub fn active_mut(&mut self) -> &mut Window {
        self.slots[self.active_slot].as_mut().unwrap()
    }

    /// Switch to slot `slot` (0-indexed). Returns false (no-op) if the
    /// slot is empty or out of range.
    pub fn switch_to(&mut self, slot: usize) -> bool {
        if slot < MAX_WINDOWS && self.slots[slot].is_some() {
            self.active_slot = slot;
            true
        } else {
            false
        }
    }

    /// Find the next empty custom slot (4-8). Returns None if all 5 are full.
    pub fn next_empty_custom_slot(&self) -> Option<usize> {
        (FIRST_CUSTOM_SLOT..MAX_WINDOWS).find(|&i| self.slots[i].is_none())
    }

    /// Iterate over occupied slots in order (0..MAX_WINDOWS).
    pub fn iter_occupied(&self) -> impl Iterator<Item = (usize, &Window)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, w)| w.as_ref().map(|w| (i, w)))
    }

    /// Number of occupied custom slots (4-8).
    pub fn custom_count(&self) -> usize {
        (FIRST_CUSTOM_SLOT..MAX_WINDOWS)
            .filter(|&i| self.slots[i].is_some())
            .count()
    }

    /// True if all 5 custom slots are occupied.
    pub fn customs_full(&self) -> bool {
        self.custom_count() == (MAX_WINDOWS - FIRST_CUSTOM_SLOT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::pane::layout::resolve_rects;
    use crate::tui::pane::ModuleId;
    use ratatui::layout::Rect;

    #[test]
    fn default_has_four_builtins() {
        let wins = Windows::default();
        assert_eq!(wins.active_slot, 0);
        assert!(wins.slots[0].is_some());
        assert!(wins.slots[1].is_some());
        assert!(wins.slots[2].is_some());
        assert!(wins.slots[3].is_some());
        assert!(wins.slots[4].is_none());
        assert!(wins.slots[5].is_none());
        assert!(wins.slots[6].is_none());
        assert!(wins.slots[7].is_none());
        assert!(wins.slots[8].is_none());
    }

    #[test]
    fn builtin_flags_disable_rename_delete_move() {
        let wins = Windows::default();
        for slot in &wins.slots[0..4] {
            let w = slot.as_ref().expect("builtin slot occupied");
            assert!(!w.flags.can_rename, "can_rename should be false");
            assert!(!w.flags.can_delete, "can_delete should be false");
            assert!(!w.flags.can_move, "can_move should be false");
            assert!(w.flags.can_split, "can_split should be true");
        }
    }

    #[test]
    fn custom_flags_all_enabled() {
        let w = Window::new_custom("test".into());
        assert!(w.flags.can_rename);
        assert!(w.flags.can_delete);
        assert!(w.flags.can_move);
        assert!(w.flags.can_split);
        assert!(!w.is_builtin);
    }

    #[test]
    fn switch_to_occupied() {
        let mut wins = Windows::default();
        assert!(wins.switch_to(1));
        assert_eq!(wins.active_slot, 1);
    }

    #[test]
    fn switch_to_empty() {
        // Start on an occupied slot that isn't 0, so "unchanged" is
        // observable.
        let mut wins = Windows {
            active_slot: 1,
            ..Default::default()
        };
        assert!(!wins.switch_to(4));
        assert_eq!(wins.active_slot, 1, "active_slot should be unchanged");
    }

    #[test]
    fn switch_to_out_of_range() {
        let mut wins = Windows::default();
        assert!(!wins.switch_to(99));
        assert_eq!(wins.active_slot, 0);
    }

    #[test]
    fn next_empty_custom_slot() {
        // Default: first empty custom slot is 4.
        let wins = Windows::default();
        assert_eq!(wins.next_empty_custom_slot(), Some(4));

        // Fill all 5 custom slots → None.
        let mut wins = Windows::default();
        for (i, slot) in wins.slots.iter_mut().enumerate().skip(FIRST_CUSTOM_SLOT) {
            *slot = Some(Window::new_custom(format!("custom-{i}")));
        }
        assert_eq!(wins.next_empty_custom_slot(), None);
    }

    #[test]
    fn iter_occupied() {
        // Default: 4 occupied builtins.
        let wins = Windows::default();
        let items: Vec<_> = wins.iter_occupied().collect();
        assert_eq!(items.len(), 4);

        // Add a custom at slot 4 → 5 occupied.
        let mut wins = Windows::default();
        wins.slots[4] = Some(Window::new_custom("custom-4".into()));
        let items: Vec<_> = wins.iter_occupied().collect();
        assert_eq!(items.len(), 5);
        // Slot indices come back in order.
        assert_eq!(items[4].0, 4);
    }

    #[test]
    fn customs_full() {
        // Default: not full.
        let wins = Windows::default();
        assert!(!wins.customs_full());

        // Fill all 5 custom slots → full.
        let mut wins = Windows::default();
        for (i, slot) in wins.slots.iter_mut().enumerate().skip(FIRST_CUSTOM_SLOT) {
            *slot = Some(Window::new_custom(format!("custom-{i}")));
        }
        assert!(wins.customs_full());
    }

    #[test]
    fn builtin_labels_match() {
        let wins = Windows::default();
        assert_eq!(wins.slots[0].as_ref().unwrap().label, "Artists");
        assert_eq!(wins.slots[1].as_ref().unwrap().label, "Playlists");
        assert_eq!(wins.slots[2].as_ref().unwrap().label, "Queue");
        assert_eq!(wins.slots[3].as_ref().unwrap().label, "YouTube");
    }

    #[test]
    fn builtin_queue_has_queue_module() {
        let win = Window::builtin_queue(true);
        let panes = resolve_rects(&win.pane_workspace.root, Rect::new(0, 0, 1, 1));
        assert_eq!(panes.len(), 1);
        assert_eq!(panes[0].module_id, ModuleId::Queue);
    }
}
