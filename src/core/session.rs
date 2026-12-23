//! Shared mutable session between the hook, the tray/overlay and the settings
//! window. It is deliberately UI-framework agnostic and lives behind an
//! `Rc<RefCell<Session>>` on the UI thread.

use crate::core::action::{BindError, BindSlot, KeyMap};
use crate::core::config::Config;
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureOutcome {
    pub slot: BindSlot,
    /// New key stored in `slot` (0 when cancelled or rejected).
    pub key: u32,
    /// Slot that received the previous key of `slot` after a conflict swap.
    pub displaced: Option<BindSlot>,
    pub cancelled: bool,
    /// True when Delete cleared the slot instead of binding a key.
    pub cleared: bool,
    pub error: Option<String>,
}

pub struct Session {
    pub config: Config,
    pub map: KeyMap,
    /// Diagnostics shown in the Settings "About" dialog.
    pub config_path: PathBuf,
    pub log_path: PathBuf,
    pub portable: bool,
    /// `[Ctrl+Alt+F8 visible, Ctrl+Alt+F9 lock]` registration results.
    pub hotkeys_ok: [bool; 2],
    /// When set, the next non-Esc key-down is bound to this slot.
    pub capture: Option<BindSlot>,
    pub capture_outcome: Option<CaptureOutcome>,
}

impl Session {
    pub fn new(config: Config, config_path: PathBuf, log_path: PathBuf, portable: bool) -> Self {
        let map = config.key_map();
        Self {
            config,
            map,
            config_path,
            log_path,
            portable,
            hotkeys_ok: [false, false],
            capture: None,
            capture_outcome: None,
        }
    }

    pub fn begin_capture(&mut self, slot: BindSlot) {
        self.capture = Some(slot);
        self.capture_outcome = None;
    }

    /// Bind `key` to `slot`, sync the config map and return the displaced
    /// slot (if any). Called from the keyboard hook while capturing.
    pub fn rebind(&mut self, slot: BindSlot, key: u32) -> Result<Option<BindSlot>, BindError> {
        let displaced = self.map.bind(slot, key)?;
        self.config.bindings = self.map.to_bindings();
        Ok(displaced)
    }

    /// Clear `slot` (unbind) and sync the config map.
    pub fn clear_binding(&mut self, slot: BindSlot) {
        self.map.unbind(slot);
        self.config.bindings = self.map.to_bindings();
    }

    pub fn reset_bindings(&mut self) {
        self.map.reset_defaults();
        self.config.bindings = self.map.to_bindings();
    }

    /// Replace the config (e.g. after "restore defaults") and rebuild the map.
    pub fn replace_config(&mut self, config: Config) {
        self.map = config.key_map();
        self.config = config;
    }
}
