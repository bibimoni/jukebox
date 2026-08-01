//! Serializable DTOs for `state.rs`.
//!
//! `PaneNode`, `PaneId`, `ModuleId`, and `SplitAxis` derive Serialize +
//! Deserialize directly (they're plain data). `PaneWorkspace` is not
//! serialized as-is because it owns the `next_id` counter — we serialize
//! a DTO that includes it so deserialization restores the counter (no
//! id reuse after a restart).
//!
//! `UiMode` is intentionally NOT persisted — the app always starts in
//! Normal mode. Pane-edit state is transient.

use serde::{Deserialize, Serialize};

use crate::tui::pane::model::{PaneId, PaneNode, PaneWorkspace, UiMode};
use crate::tui::window::{Window, WindowFlags, Windows, FIRST_CUSTOM_SLOT, MAX_WINDOWS};

/// Serializable snapshot of a `PaneWorkspace`. Persisted as a field of
/// `state::LayoutState` (alongside the other UI prefs). Loaded on
/// startup, saved on exit.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaneWorkspaceDto {
    pub root: PaneNode,
    pub focused_pane: PaneId,
    pub next_id: u64,
    /// Whether the PANE EDIT status line is visible. Defaults to `true`
    /// on old DTOs that don't have the field (pre-feature state).
    #[serde(default = "default_status_line_visible")]
    pub status_line_visible: bool,
}

fn default_status_line_visible() -> bool {
    true
}

impl From<&PaneWorkspace> for PaneWorkspaceDto {
    fn from(ws: &PaneWorkspace) -> Self {
        Self {
            root: ws.root.clone(),
            focused_pane: ws.focused_pane,
            next_id: ws.next_id,
            status_line_visible: ws.status_line_visible,
        }
    }
}

impl From<PaneWorkspaceDto> for PaneWorkspace {
    fn from(dto: PaneWorkspaceDto) -> Self {
        // If the DTO is corrupt (focused_pane not in tree, next_id collides
        // with existing ids), fall back to safe defaults rather than
        // panicking. State is ephemeral UI prefs — losing it is
        // acceptable; crashing on launch is not.
        let focused_pane = if contains_leaf(&dto.root, dto.focused_pane) {
            dto.focused_pane
        } else {
            first_leaf_id(&dto.root)
        };
        let next_id = dto.next_id.max(max_leaf_id(&dto.root).0 + 1);
        Self {
            root: dto.root,
            focused_pane,
            mode: UiMode::Normal,
            next_id,
            status_line_visible: dto.status_line_visible,
        }
    }
}

fn contains_leaf(node: &PaneNode, target: PaneId) -> bool {
    match node {
        PaneNode::Leaf { id, .. } => *id == target,
        PaneNode::Split { first, second, .. } => {
            contains_leaf(first, target) || contains_leaf(second, target)
        }
    }
}

fn first_leaf_id(node: &PaneNode) -> PaneId {
    match node {
        PaneNode::Leaf { id, .. } => *id,
        PaneNode::Split { first, .. } => first_leaf_id(first),
    }
}

fn max_leaf_id(node: &PaneNode) -> PaneId {
    match node {
        PaneNode::Leaf { id, .. } => *id,
        PaneNode::Split { first, second, .. } => {
            std::cmp::max(max_leaf_id(first), max_leaf_id(second))
        }
    }
}

/// Serializable form of a single `Window`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowDto {
    pub label: String,
    pub pane_workspace: PaneWorkspaceDto,
    pub is_builtin: bool,
    pub flags: WindowFlags,
}

impl From<&Window> for WindowDto {
    fn from(w: &Window) -> Self {
        Self {
            label: w.label.clone(),
            pane_workspace: PaneWorkspaceDto::from(&w.pane_workspace),
            is_builtin: w.is_builtin,
            flags: w.flags.clone(),
        }
    }
}

impl From<WindowDto> for Window {
    fn from(dto: WindowDto) -> Self {
        Self {
            label: dto.label,
            pane_workspace: dto.pane_workspace.into(),
            is_builtin: dto.is_builtin,
            flags: dto.flags,
        }
    }
}

/// Serializable form of the `Windows` slot array. Uses `Vec<Option<WindowDto>>`
/// of length `MAX_WINDOWS` so serde can round-trip the array.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowsDto {
    pub slots: Vec<Option<WindowDto>>,
    pub active_slot: usize,
}

impl Default for WindowsDto {
    fn default() -> Self {
        Self::from(&Windows::default())
    }
}

impl From<&Windows> for WindowsDto {
    fn from(w: &Windows) -> Self {
        let slots: Vec<Option<WindowDto>> = w
            .slots
            .iter()
            .map(|opt| opt.as_ref().map(WindowDto::from))
            .collect();
        Self {
            slots,
            active_slot: w.active_slot,
        }
    }
}

impl From<WindowsDto> for Windows {
    fn from(dto: WindowsDto) -> Self {
        // Validate: slots.len() must be MAX_WINDOWS, slots[0..4] must be Some
        // and is_builtin, active_slot must be valid and occupied.
        // On any violation, fall back to Windows::default() (safe — state
        // is ephemeral UI prefs).
        if dto.slots.len() != MAX_WINDOWS {
            return Windows::default();
        }
        let mut slots: [Option<Window>; MAX_WINDOWS] = Default::default();
        let mut active_slot = dto.active_slot;
        for (i, opt) in dto.slots.into_iter().enumerate() {
            if i >= MAX_WINDOWS {
                break;
            }
            slots[i] = opt.map(Window::from);
        }
        // Validate builtins: slots 0-3 must be Some with is_builtin == true.
        for slot in slots.iter().take(FIRST_CUSTOM_SLOT) {
            match slot {
                Some(w) if w.is_builtin => {}
                _ => return Windows::default(),
            }
        }
        // Validate active_slot.
        if active_slot >= MAX_WINDOWS || slots[active_slot].is_none() {
            active_slot = 0;
        }
        Windows { slots, active_slot }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::pane::model::{ModuleId, PaneWorkspace, Side};

    /// Round-trip: serialize a workspace to JSON, deserialize, verify
    /// the in-memory struct matches.
    #[test]
    fn round_trip_single_pane() {
        let ws = PaneWorkspace::new();
        let dto = PaneWorkspaceDto::from(&ws);
        let json = serde_json::to_string(&dto).unwrap();
        let restored: PaneWorkspaceDto = serde_json::from_str(&json).unwrap();
        let ws2: PaneWorkspace = restored.into();
        assert_eq!(ws.focused_pane, ws2.focused_pane);
        assert_eq!(ws.next_id, ws2.next_id);
        assert_eq!(ws.root.leaf_count(), ws2.root.leaf_count());
        assert_eq!(ws.mode, ws2.mode);
    }

    /// Round-trip with a complex nested tree.
    #[test]
    fn round_trip_nested_tree() {
        let mut ws = PaneWorkspace::new();
        // Build: Split(V, 0.5, A, Split(H, 0.3, B, C))
        let _ = ws.split(PaneId(0), Side::Right, ModuleId::Queue);
        // Focused is now the right pane (id=1). Split it horizontally.
        let _ = ws.split(PaneId(1), Side::Bottom, ModuleId::Youtube);
        // Close the middle pane to test collapse preservation.
        // Tree should now be: Split(V, 0.5, A, Split(H, 0.5, ?, C))
        let dto = PaneWorkspaceDto::from(&ws);
        let json = serde_json::to_string(&dto).unwrap();
        let restored: PaneWorkspace = serde_json::from_str::<PaneWorkspaceDto>(&json)
            .unwrap()
            .into();
        assert_eq!(restored.root.leaf_count(), ws.root.leaf_count());
        assert_eq!(restored.focused_pane, ws.focused_pane);
        assert_eq!(restored.next_id, ws.next_id);
    }

    /// Corrupt DTO (focused_pane not in tree) falls back to the first leaf
    /// rather than panicking.
    #[test]
    fn corrupt_focused_pane_falls_back() {
        let dto = PaneWorkspaceDto {
            root: PaneNode::Leaf {
                id: PaneId(0),
                module: ModuleId::Artists,
            },
            focused_pane: PaneId(99), // not in tree
            next_id: 1,
            status_line_visible: true,
        };
        let ws: PaneWorkspace = dto.into();
        assert_eq!(ws.focused_pane, PaneId(0), "should fall back to first leaf");
    }

    /// Corrupt DTO (next_id collides with existing ids) is repaired so
    /// the next split gets a fresh id.
    #[test]
    fn corrupt_next_id_repaired() {
        let dto = PaneWorkspaceDto {
            root: PaneNode::Leaf {
                id: PaneId(5),
                module: ModuleId::Artists,
            },
            focused_pane: PaneId(5),
            next_id: 1, // collides: 1 < 5+1
            status_line_visible: true,
        };
        let ws: PaneWorkspace = dto.into();
        assert_eq!(ws.next_id, 6, "next_id should be max+1");
    }

    /// `UiMode` is not in the DTO — restored workspace is always in
    /// Normal mode.
    #[test]
    fn restored_workspace_is_normal_mode() {
        let mut ws = PaneWorkspace::new();
        ws.enter_edit_mode();
        let dto = PaneWorkspaceDto::from(&ws);
        let restored: PaneWorkspace = dto.into();
        assert_eq!(restored.mode, UiMode::Normal);
    }

    /// A corrupt DTO with a Split root and a focused_pane not in the
    /// tree falls back to the first leaf (covers the Split branch of
    /// `first_leaf_id`).
    #[test]
    fn corrupt_dto_with_split_root_falls_back_to_first_leaf() {
        use crate::tui::pane::model::{PaneNode, SplitAxis};
        let dto = PaneWorkspaceDto {
            root: PaneNode::Split {
                axis: SplitAxis::Vertical,
                ratio: 0.5,
                first: Box::new(PaneNode::Leaf {
                    id: PaneId(0),
                    module: ModuleId::Artists,
                }),
                second: Box::new(PaneNode::Leaf {
                    id: PaneId(1),
                    module: ModuleId::Queue,
                }),
            },
            focused_pane: PaneId(99), // not in tree
            next_id: 5,
            status_line_visible: true,
        };
        let ws: PaneWorkspace = dto.into();
        // First leaf of the split is PaneId(0).
        assert_eq!(ws.focused_pane, PaneId(0));
        assert_eq!(ws.root.leaf_count(), 2);
    }

    /// A DTO with a Split root and a valid focused_pane keeps the
    /// focused_pane (covers the Split branch of `contains_leaf`).
    #[test]
    fn split_root_with_valid_focused_pane_preserved() {
        use crate::tui::pane::model::{PaneNode, SplitAxis};
        let dto = PaneWorkspaceDto {
            root: PaneNode::Split {
                axis: SplitAxis::Vertical,
                ratio: 0.5,
                first: Box::new(PaneNode::Leaf {
                    id: PaneId(0),
                    module: ModuleId::Artists,
                }),
                second: Box::new(PaneNode::Leaf {
                    id: PaneId(1),
                    module: ModuleId::Queue,
                }),
            },
            focused_pane: PaneId(1),
            next_id: 5,
            status_line_visible: true,
        };
        let ws: PaneWorkspace = dto.into();
        assert_eq!(ws.focused_pane, PaneId(1));
        // max_leaf_id is 1 → next_id = max(5, 1+1) = 5.
        assert_eq!(ws.next_id, 5);
    }

    /// `max_leaf_id` recurses through both children of a split.
    #[test]
    fn max_leaf_id_recurses_through_split() {
        use crate::tui::pane::model::{PaneNode, SplitAxis};
        let root = PaneNode::Split {
            axis: SplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(PaneNode::Leaf {
                id: PaneId(3),
                module: ModuleId::Artists,
            }),
            second: Box::new(PaneNode::Split {
                axis: SplitAxis::Vertical,
                ratio: 0.5,
                first: Box::new(PaneNode::Leaf {
                    id: PaneId(7),
                    module: ModuleId::Queue,
                }),
                second: Box::new(PaneNode::Leaf {
                    id: PaneId(2),
                    module: ModuleId::Youtube,
                }),
            }),
        };
        // max leaf id is 7 (in the nested right split).
        assert_eq!(max_leaf_id(&root), PaneId(7));
    }

    /// Round-trip a single custom `Window` through `WindowDto` and JSON.
    #[test]
    fn window_dto_round_trip() {
        let w = Window::new_custom("test".into());
        let dto = WindowDto::from(&w);
        let json = serde_json::to_string(&dto).unwrap();
        let restored: WindowDto = serde_json::from_str(&json).unwrap();
        let w2: Window = restored.into();
        assert_eq!(w2.label, "test");
        assert!(!w2.is_builtin);
        assert!(w2.flags.can_rename);
        assert!(w2.flags.can_delete);
        assert!(w2.flags.can_move);
        assert!(w2.flags.can_split);
    }

    /// Round-trip a `Windows` slot array (4 builtins + 1 custom) through
    /// `WindowsDto` and JSON.
    #[test]
    fn windows_dto_round_trip() {
        let mut wins = Windows::default();
        wins.slots[4] = Some(Window::new_custom("Custom".into()));
        let dto = WindowsDto::from(&wins);
        let json = serde_json::to_string(&dto).unwrap();
        let restored: Windows = serde_json::from_str::<WindowsDto>(&json).unwrap().into();
        let occupied = restored.slots.iter().filter(|s| s.is_some()).count();
        assert_eq!(occupied, 5);
        assert_eq!(restored.active_slot, 0);
    }

    /// Empty slots vec falls back to `Windows::default()` (4 builtins,
    /// active_slot 0).
    #[test]
    fn windows_dto_empty_slots_falls_back() {
        let dto = WindowsDto {
            slots: vec![],
            active_slot: 0,
        };
        let wins: Windows = dto.into();
        let occupied = wins.slots.iter().filter(|s| s.is_some()).count();
        assert_eq!(occupied, 4);
        assert_eq!(wins.active_slot, 0);
    }

    /// Wrong-length slots vec (len != MAX_WINDOWS) falls back to
    /// `Windows::default()`.
    #[test]
    fn windows_dto_wrong_length_falls_back() {
        let dto = WindowsDto {
            slots: vec![None; 5],
            active_slot: 0,
        };
        let wins: Windows = dto.into();
        let occupied = wins.slots.iter().filter(|s| s.is_some()).count();
        assert_eq!(occupied, 4);
        assert_eq!(wins.active_slot, 0);
    }

    /// Missing builtin (slots[0] = None) falls back to `Windows::default()`.
    #[test]
    fn windows_dto_missing_builtin_falls_back() {
        let mut wins = Windows::default();
        wins.slots[0] = None;
        let dto = WindowsDto::from(&wins);
        let restored: Windows = dto.into();
        // The fallback should have all 4 builtins back.
        let occupied = restored.slots.iter().filter(|s| s.is_some()).count();
        assert_eq!(occupied, 4);
        assert_eq!(restored.active_slot, 0);
        assert!(restored.slots[0].is_some());
    }

    /// Valid 4-builtin slots but `active_slot` points at an empty slot
    /// (4) should clamp `active_slot` to 0.
    #[test]
    fn windows_dto_active_slot_empty_clamps_to_zero() {
        let wins = Windows::default();
        let mut dto = WindowsDto::from(&wins);
        dto.active_slot = 4; // empty slot
        let restored: Windows = dto.into();
        assert_eq!(restored.active_slot, 0);
    }
}
