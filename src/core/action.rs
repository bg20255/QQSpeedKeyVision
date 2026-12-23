//! Logical keycaps, two-column game bindings and the physical-key map.
//!
//! The overlay has eight visual keycaps (`ActionId`). QQ Speed exposes seven
//! functions with a first and a second key; the first function (向前加速)
//! owns two keycaps of its own (↑ = first key, W = second key), while the
//! remaining functions share one keycap between both columns. A physical key
//! always resolves to exactly one visual keycap, so remapping the first key
//! (e.g. ↑ → 8) lights ↑ for 8 and still lights W only for W. W is an
//! ordinary remappable key, and any slot may be cleared (empty / unbound).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyNameTextW, MAPVK_VK_TO_VSC, MapVirtualKeyW,
};

pub const KEY_SHIFT: u32 = 0x10;
pub const KEY_CTRL: u32 = 0x11;
pub const KEY_ESCAPE: u32 = 0x1B;
pub const KEY_DELETE: u32 = 0x2E;
pub const KEY_W: u32 = 0x57;

/// One of the eight keycaps drawn by the overlay. Enum order is the bit order
/// of the pressed mask and the order used by `atlas.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionId {
    Drift,
    Nitro,
    W,
    Reset,
    Up,
    Down,
    Left,
    Right,
}

impl ActionId {
    pub const ALL: [ActionId; 8] = [
        ActionId::Drift,
        ActionId::Nitro,
        ActionId::W,
        ActionId::Reset,
        ActionId::Up,
        ActionId::Down,
        ActionId::Left,
        ActionId::Right,
    ];

    #[inline]
    pub const fn bit(self) -> u64 {
        1u64 << (self as u32)
    }

    /// Key used in `atlas.json` layout entries.
    pub const fn atlas_id(self) -> &'static str {
        match self {
            ActionId::Drift => "shift",
            ActionId::Nitro => "ctrl",
            ActionId::W => "w",
            ActionId::Reset => "r",
            ActionId::Up => "up",
            ActionId::Down => "down",
            ActionId::Left => "left",
            ActionId::Right => "right",
        }
    }

    pub fn from_atlas_id(id: &str) -> Option<ActionId> {
        ActionId::ALL.into_iter().find(|a| a.atlas_id() == id)
    }
}

/// One editable binding cell: a (function, column) slot in the settings
/// table. Each slot lights exactly one visual keycap; key 0 means empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindSlot {
    #[serde(alias = "up")]
    ForwardUp,
    /// Second key of "向前加速"; lights the W keycap and is freely remappable.
    #[serde(alias = "mini_boost", alias = "w")]
    ForwardW,
    #[serde(alias = "down")]
    BackwardDown,
    BackwardS,
    #[serde(alias = "left")]
    TurnLeftLeft,
    TurnLeftA,
    #[serde(alias = "right")]
    TurnRightRight,
    TurnRightD,
    #[serde(alias = "drift")]
    DriftShift,
    DriftQ,
    #[serde(alias = "nitro")]
    NitroCtrl,
    NitroE,
    #[serde(alias = "reset")]
    ResetR,
    /// Second key of "复位"; empty (0) by default and fully optional.
    ResetAlt,
}

/// Visual group of one row in the settings table. Column layout mirrors the
/// game's "第一按键 / 第二按键" page.
pub struct BindRow {
    pub title: &'static str,
    pub primary: BindSlot,
    pub secondary: Option<BindSlot>,
}

pub const BIND_ROWS: [BindRow; 7] = [
    BindRow {
        title: "向前加速",
        primary: BindSlot::ForwardUp,
        secondary: Some(BindSlot::ForwardW),
    },
    BindRow {
        title: "向后减速",
        primary: BindSlot::BackwardDown,
        secondary: Some(BindSlot::BackwardS),
    },
    BindRow {
        title: "向左转",
        primary: BindSlot::TurnLeftLeft,
        secondary: Some(BindSlot::TurnLeftA),
    },
    BindRow {
        title: "向右转",
        primary: BindSlot::TurnRightRight,
        secondary: Some(BindSlot::TurnRightD),
    },
    BindRow {
        title: "漂移",
        primary: BindSlot::DriftShift,
        secondary: Some(BindSlot::DriftQ),
    },
    BindRow {
        title: "氮气 / 道具",
        primary: BindSlot::NitroCtrl,
        secondary: Some(BindSlot::NitroE),
    },
    BindRow {
        title: "复位",
        primary: BindSlot::ResetR,
        secondary: Some(BindSlot::ResetAlt),
    },
];

impl BindSlot {
    /// Declaration order matches the enum discriminants used as array indices.
    pub const ALL: [BindSlot; 14] = [
        BindSlot::ForwardUp,
        BindSlot::ForwardW,
        BindSlot::BackwardDown,
        BindSlot::BackwardS,
        BindSlot::TurnLeftLeft,
        BindSlot::TurnLeftA,
        BindSlot::TurnRightRight,
        BindSlot::TurnRightD,
        BindSlot::DriftShift,
        BindSlot::DriftQ,
        BindSlot::NitroCtrl,
        BindSlot::NitroE,
        BindSlot::ResetR,
        BindSlot::ResetAlt,
    ];

    /// Keycap lit while this slot's physical key is held.
    pub const fn action(self) -> ActionId {
        match self {
            BindSlot::ForwardUp => ActionId::Up,
            BindSlot::ForwardW => ActionId::W,
            BindSlot::BackwardDown | BindSlot::BackwardS => ActionId::Down,
            BindSlot::TurnLeftLeft | BindSlot::TurnLeftA => ActionId::Left,
            BindSlot::TurnRightRight | BindSlot::TurnRightD => ActionId::Right,
            BindSlot::DriftShift | BindSlot::DriftQ => ActionId::Drift,
            BindSlot::NitroCtrl | BindSlot::NitroE => ActionId::Nitro,
            BindSlot::ResetR | BindSlot::ResetAlt => ActionId::Reset,
        }
    }

    /// 0 means unassigned (empty cell).
    pub const fn default_key(self) -> u32 {
        match self {
            BindSlot::ForwardUp => 0x26, // Up
            BindSlot::ForwardW => KEY_W, // W
            BindSlot::BackwardDown => 0x28,
            BindSlot::BackwardS => 0x53, // S
            BindSlot::TurnLeftLeft => 0x25,
            BindSlot::TurnLeftA => 0x41, // A
            BindSlot::TurnRightRight => 0x27,
            BindSlot::TurnRightD => 0x44, // D
            BindSlot::DriftShift => KEY_SHIFT,
            BindSlot::DriftQ => 0x51, // Q
            BindSlot::NitroCtrl => KEY_CTRL,
            BindSlot::NitroE => 0x45, // E
            BindSlot::ResetR => 0x52, // R
            BindSlot::ResetAlt => 0,  // empty by default
        }
    }
}

/// Human label for a slot, e.g. `向前加速 · 第一按键`.
pub fn slot_label(slot: BindSlot) -> String {
    for row in &BIND_ROWS {
        if row.primary == slot {
            return format!("{} · 第一按键", row.title);
        }
        if row.secondary == Some(slot) {
            return format!("{} · 第二按键", row.title);
        }
    }
    "按键".to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindError {
    InvalidKey,
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BindError::InvalidKey => f.write_str("无效按键"),
        }
    }
}

/// Fold left/right modifier virtual keys into the single canonical modifier
/// shown on the keycap. Other keys keep their virtual-key code.
pub fn canonical_key(vk: u32) -> u32 {
    match vk {
        0xA0 | 0xA1 | 0x10 => KEY_SHIFT,
        0xA2 | 0xA3 | 0x11 => KEY_CTRL,
        other => other,
    }
}

/// Human-readable key name used in the settings window and tray menu.
pub fn key_name(vk: u32) -> String {
    match vk {
        KEY_SHIFT => return "Shift".into(),
        KEY_CTRL => return "Ctrl".into(),
        0x20 => return "空格".into(),
        0x0D => return "回车".into(),
        0x09 => return "Tab".into(),
        0x08 => return "退格".into(),
        0x1B => return "Esc".into(),
        0x2D => return "Insert".into(),
        0x2E => return "Delete".into(),
        0x24 => return "Home".into(),
        0x23 => return "End".into(),
        0x21 => return "PageUp".into(),
        0x22 => return "PageDown".into(),
        0x25 => return "←".into(),
        0x26 => return "↑".into(),
        0x27 => return "→".into(),
        0x28 => return "↓".into(),
        v @ 0x30..=0x39 => return ((b'0' + (v - 0x30) as u8) as char).to_string(),
        v @ 0x41..=0x5A => return ((b'A' + (v - 0x41) as u8) as char).to_string(),
        v @ 0x60..=0x69 => return format!("小键盘{}", v - 0x60),
        v @ 0x70..=0x87 => return format!("F{}", v - 0x70 + 1),
        _ => {}
    }
    // Localised fallback for OEM keys, using the keyboard layout name table.
    let scan = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) };
    if scan != 0 {
        // Bit 24 requests the extended-key flavour (arrows, Insert, ...).
        let lparam = (scan << 16) | (1 << 24);
        let mut buf = [0u16; 64];
        let len = unsafe { GetKeyNameTextW(lparam as i32, &mut buf) };
        if len > 0 {
            let name = String::from_utf16_lossy(&buf[..len as usize]);
            if !name.trim().is_empty() {
                return name;
            }
        }
    }
    format!("键 0x{vk:02X}")
}

/// Display text for a binding cell: "（无）" when unassigned.
pub fn key_text(vk: u32) -> String {
    if vk == 0 {
        "（无）".to_owned()
    } else {
        key_name(vk)
    }
}

/// Binding table for all 14 slots. Invariants: every key is canonical,
/// non-zero keys are unique, and 0 means "unassigned" (allowed for any slot,
/// e.g. the optional Reset second key). W is an ordinary remappable key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyMap {
    keys: [u32; BindSlot::ALL.len()],
}

impl Default for KeyMap {
    fn default() -> Self {
        Self {
            keys: std::array::from_fn(|i| BindSlot::ALL[i].default_key()),
        }
    }
}

impl KeyMap {
    /// Build a sanitised map from persisted `{slot: vk}` pairs. Defaults are
    /// the starting point; a stored 0 explicitly clears that slot, while any
    /// other key is replayed through `bind` so conflicts resolve by the same
    /// swap rule used interactively.
    pub fn from_bindings(bindings: &BTreeMap<BindSlot, u32>) -> Self {
        let mut map = Self::default();
        for slot in BindSlot::ALL {
            if let Some(&raw) = bindings.get(&slot) {
                let key = canonical_key(raw);
                if key == 0 {
                    map.unbind(slot);
                } else if key != KEY_ESCAPE {
                    let _ = map.bind(slot, key);
                }
            }
        }
        map
    }

    pub fn to_bindings(&self) -> BTreeMap<BindSlot, u32> {
        BindSlot::ALL
            .into_iter()
            .map(|slot| (slot, self.keys[slot as usize]))
            .collect()
    }

    #[inline]
    pub fn key(&self, slot: BindSlot) -> u32 {
        self.keys[slot as usize]
    }

    /// Resolve a physical key to the single binding slot that owns it. `key`
    /// must already be canonical (hook events are canonicalised first).
    pub fn slot_for(&self, key: u32) -> Option<BindSlot> {
        let key = canonical_key(key);
        if key == 0 {
            return None;
        }
        BindSlot::ALL
            .into_iter()
            .find(|slot| self.keys[*slot as usize] == key)
    }

    /// Resolve a physical key to the single keycap that should light.
    #[allow(dead_code)]
    pub fn action_for(&self, key: u32) -> Option<ActionId> {
        self.slot_for(key).map(BindSlot::action)
    }

    /// Bind `key` to `slot`. If another slot owns `key`, the two swap keys and
    /// the displaced slot is returned; when `slot` was empty, this simply
    /// moves the key and leaves the other slot empty.
    pub fn bind(&mut self, slot: BindSlot, key: u32) -> Result<Option<BindSlot>, BindError> {
        let key = canonical_key(key);
        if key == 0 || key == KEY_ESCAPE {
            return Err(BindError::InvalidKey);
        }
        let old = self.keys[slot as usize];
        if old == key {
            return Ok(None);
        }
        let displaced = BindSlot::ALL
            .into_iter()
            .find(|other| *other != slot && self.keys[*other as usize] == key);
        if let Some(other) = displaced {
            self.keys[other as usize] = old;
            self.keys[slot as usize] = key;
            Ok(Some(other))
        } else {
            self.keys[slot as usize] = key;
            Ok(None)
        }
    }

    /// Remove the key assigned to `slot` (empty cell, no trigger).
    pub fn unbind(&mut self, slot: BindSlot) {
        self.keys[slot as usize] = 0;
    }

    pub fn reset_defaults(&mut self) {
        *self = Self::default();
    }
}

/// Unique non-zero key invariant helper used by tests and sanitisation checks.
#[allow(dead_code)]
pub fn ensure_unique(map: &KeyMap) -> bool {
    let keys: Vec<u32> = BindSlot::ALL
        .into_iter()
        .map(|s| map.key(s))
        .filter(|k| *k != 0)
        .collect();
    let unique: HashSet<u32> = keys.iter().copied().collect();
    unique.len() == keys.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_game_table() {
        let map = KeyMap::default();
        assert_eq!(map.key(BindSlot::DriftShift), KEY_SHIFT);
        assert_eq!(map.key(BindSlot::DriftQ), b'Q' as u32);
        assert_eq!(map.key(BindSlot::NitroCtrl), KEY_CTRL);
        assert_eq!(map.key(BindSlot::NitroE), b'E' as u32);
        assert_eq!(map.key(BindSlot::ForwardUp), 0x26);
        assert_eq!(map.key(BindSlot::ForwardW), KEY_W);
        assert_eq!(map.key(BindSlot::ResetR), b'R' as u32);
        assert_eq!(map.key(BindSlot::ResetAlt), 0);
        assert_eq!(map.action_for(0xA0), Some(ActionId::Drift));
        assert_eq!(map.action_for(b'Q' as u32), Some(ActionId::Drift));
        assert_eq!(map.action_for(b'E' as u32), Some(ActionId::Nitro));
        assert_eq!(map.action_for(b'A' as u32), Some(ActionId::Left));
        assert_eq!(map.action_for(b'D' as u32), Some(ActionId::Right));
        assert_eq!(map.action_for(b'S' as u32), Some(ActionId::Down));
        assert_eq!(map.action_for(KEY_W), Some(ActionId::W));
        assert_eq!(map.action_for(0x26), Some(ActionId::Up));
        assert_eq!(map.action_for(b'R' as u32), Some(ActionId::Reset));
        assert!(ensure_unique(&map));
    }

    #[test]
    fn forward_primary_and_w_are_independent() {
        let mut map = KeyMap::default();
        assert_eq!(map.bind(BindSlot::ForwardUp, b'8' as u32), Ok(None));
        assert_eq!(map.action_for(b'8' as u32), Some(ActionId::Up));
        assert_eq!(map.action_for(KEY_W), Some(ActionId::W));
        assert_eq!(map.action_for(0x26), None);
        // W is an ordinary remappable slot with its own keycap.
        assert_eq!(map.bind(BindSlot::ForwardW, b'9' as u32), Ok(None));
        assert_eq!(map.action_for(b'9' as u32), Some(ActionId::W));
        assert_eq!(map.action_for(KEY_W), None);
        assert!(ensure_unique(&map));
    }

    #[test]
    fn reset_second_key_is_optional() {
        let mut map = KeyMap::default();
        assert_eq!(map.key(BindSlot::ResetAlt), 0);
        assert_eq!(map.bind(BindSlot::ResetAlt, b'X' as u32), Ok(None));
        assert_eq!(map.action_for(b'X' as u32), Some(ActionId::Reset));
        map.unbind(BindSlot::ResetAlt);
        assert_eq!(map.action_for(b'X' as u32), None);
        assert!(ensure_unique(&map));
    }

    #[test]
    fn bind_swaps_on_conflict() {
        let mut map = KeyMap::default();
        // Forward primary -> S: Backward's second key S is displaced to Up.
        let displaced = map.bind(BindSlot::ForwardUp, b'S' as u32).unwrap();
        assert_eq!(displaced, Some(BindSlot::BackwardS));
        assert_eq!(map.action_for(b'S' as u32), Some(ActionId::Up));
        assert_eq!(map.action_for(0x26), Some(ActionId::Down));
        assert!(ensure_unique(&map));
    }

    #[test]
    fn binding_into_empty_slot_moves_the_key() {
        let mut map = KeyMap::default();
        // Drift's second key Q moves to Reset's empty second slot; DriftQ is left empty.
        let displaced = map.bind(BindSlot::ResetAlt, b'Q' as u32).unwrap();
        assert_eq!(displaced, Some(BindSlot::DriftQ));
        assert_eq!(map.key(BindSlot::DriftQ), 0);
        assert_eq!(map.action_for(b'Q' as u32), Some(ActionId::Reset));
        assert_eq!(map.action_for(KEY_W), Some(ActionId::W));
        assert!(ensure_unique(&map));
    }

    #[test]
    fn sanitises_dirty_bindings() {
        let mut raw = BTreeMap::new();
        raw.insert(BindSlot::ForwardW, 0); // explicit clear
        raw.insert(BindSlot::ForwardUp, 0); // explicit clear
        raw.insert(BindSlot::ResetAlt, b'X' as u32);
        let map = KeyMap::from_bindings(&raw);
        assert_eq!(map.key(BindSlot::ForwardW), 0);
        assert_eq!(map.key(BindSlot::ForwardUp), 0);
        assert_eq!(map.key(BindSlot::ResetAlt), b'X' as u32);
        assert_eq!(map.action_for(KEY_W), None);
        assert_eq!(map.action_for(0x26), None);
        assert!(ensure_unique(&map));
    }

    #[test]
    fn modifiers_and_shared_keys_resolve_to_slots() {
        let map = KeyMap::default();
        assert_eq!(map.slot_for(0xA0), Some(BindSlot::DriftShift));
        assert_eq!(map.slot_for(0xA1), Some(BindSlot::DriftShift));
        assert_eq!(map.slot_for(b'Q' as u32), Some(BindSlot::DriftQ));
        assert_eq!(map.action_for(b'Q' as u32), Some(ActionId::Drift));
        assert_eq!(map.slot_for(b'Q' as u32), Some(BindSlot::DriftQ));
        assert_eq!(map.action_for(b'S' as u32), Some(ActionId::Down));
        assert_eq!(map.slot_for(b'S' as u32), Some(BindSlot::BackwardS));
        assert_eq!(map.action_for(b'R' as u32), Some(ActionId::Reset));
        assert_eq!(map.slot_for(0x2E), None);
    }

    #[test]
    fn corner_key_names_are_human_readable() {
        assert_eq!(key_name(b'E' as u32), "E");
        assert_eq!(key_name(0x26), "↑");
        assert_eq!(key_name(0x7B), "F12");
        assert_eq!(key_name(KEY_SHIFT), "Shift");
    }
}
