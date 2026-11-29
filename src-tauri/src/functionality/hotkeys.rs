#[cfg(target_os = "windows")]
use livesplit_hotkey::Hotkey;
use livesplit_hotkey::{ConsumePreference, Hook};
use serde::{Deserialize, Serialize};
use std::{
  collections::HashMap,
  sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
  },
};
#[cfg(target_os = "windows")]
use std::{sync::atomic::AtomicU64, time::Duration};
use tauri::{Emitter, Listener};
#[cfg(target_os = "windows")]
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

use crate::{
  config::{get_config, set_config},
  functionality::keyboard::keystructs_to_hotkey,
  log,
};

use super::keyboard::{KeyStruct, KeybindChangedEvent};

pub static KEYBINDS_CHANGED: AtomicBool = AtomicBool::new(false);
pub static PTT_ENABLED: AtomicBool = AtomicBool::new(false);

#[tauri::command]
pub fn get_keybinds() -> HashMap<String, Vec<KeyStruct>> {
  let config = get_config();
  config.keybinds.unwrap_or_default()
}

#[tauri::command]
pub fn set_keybinds(keybinds: HashMap<String, Vec<KeyStruct>>) {
  let mut config = get_config();
  config.keybinds = Some(keybinds);

  set_config(config);

  KEYBINDS_CHANGED.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[tauri::command]
pub fn set_keybind(action: String, keys: Vec<KeyStruct>) {
  let mut keybinds = get_keybinds();
  keybinds.insert(action, keys);

  set_keybinds(keybinds);
}

#[tauri::command]
#[cfg(target_os = "windows")]
pub fn trigger_keys_pressed(
  win: tauri::WebviewWindow<crate::Runtime>,
  keys: Vec<KeyStruct>,
  pressed: bool,
) {
  let keybinds = get_keybinds();

  // Convert the input keys to a hotkey for comparison
  let input_hotkey = match keystructs_to_hotkey(&keys) {
    Some(hotkey) => hotkey,
    None => {
      return;
    }
  };

  // Find matching action(s) for these keys
  for (action, action_keys) in &keybinds {
    if let Some(action_hotkey) = keystructs_to_hotkey(action_keys) {
      if hotkeys_match(&input_hotkey, &action_hotkey) {
        log!("Key combination matched action: {}", action);

        if action.starts_with("PUSH") {
          handle_push_action(&win, action, pressed);
        } else {
          // For regular actions, only trigger on key press
          if pressed {
            handle_regular_action(&win, action);
          }
        }

        // Only trigger the first matching action to avoid conflicts
        return;
      }
    }
  }
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MouseVirtualKey {
  Single(i32),
  Either(i32, i32),
}

#[cfg(target_os = "windows")]
impl MouseVirtualKey {
  fn is_pressed<F>(self, is_pressed: &F) -> bool
  where
    F: Fn(i32) -> bool,
  {
    match self {
      Self::Single(virtual_key) => is_pressed(virtual_key),
      Self::Either(first, second) => is_pressed(first) || is_pressed(second),
    }
  }
}

#[cfg(target_os = "windows")]
fn mouse_button_to_virtual_key(keycode: &str) -> Option<MouseVirtualKey> {
  let virtual_key = match keycode {
    "Mouse0" => 0x01,
    "Mouse1" => 0x04,
    "Mouse2" => 0x02,
    "Mouse3" => 0x05,
    "Mouse4" => 0x06,
    _ => return None,
  };

  Some(MouseVirtualKey::Single(virtual_key))
}

#[cfg(target_os = "windows")]
fn mouse_modifier_to_virtual_key(keycode: &str) -> Option<MouseVirtualKey> {
  match keycode {
    "Shift" => Some(MouseVirtualKey::Single(0x10)),
    "ShiftLeft" => Some(MouseVirtualKey::Single(0xA0)),
    "ShiftRight" => Some(MouseVirtualKey::Single(0xA1)),
    "Control" => Some(MouseVirtualKey::Single(0x11)),
    "ControlLeft" => Some(MouseVirtualKey::Single(0xA2)),
    "ControlRight" => Some(MouseVirtualKey::Single(0xA3)),
    "Alt" => Some(MouseVirtualKey::Single(0x12)),
    "AltLeft" => Some(MouseVirtualKey::Single(0xA4)),
    "AltRight" => Some(MouseVirtualKey::Single(0xA5)),
    "Meta" => Some(MouseVirtualKey::Either(0x5B, 0x5C)),
    "MetaLeft" => Some(MouseVirtualKey::Single(0x5B)),
    "MetaRight" => Some(MouseVirtualKey::Single(0x5C)),
    _ => None,
  }
}

#[cfg(target_os = "windows")]
fn has_mouse_button(keys: &[KeyStruct]) -> bool {
  keys
    .iter()
    .any(|key| mouse_button_to_virtual_key(&key.code).is_some())
}

#[cfg(target_os = "windows")]
fn mouse_keybind_to_virtual_keys(keys: &[KeyStruct]) -> Option<Vec<MouseVirtualKey>> {
  let (mouse, modifiers) = keys.split_last()?;
  let mut virtual_keys = Vec::with_capacity(keys.len());

  for modifier in modifiers {
    virtual_keys.push(mouse_modifier_to_virtual_key(&modifier.code)?);
  }

  virtual_keys.push(mouse_button_to_virtual_key(&mouse.code)?);
  Some(virtual_keys)
}

#[cfg(target_os = "windows")]
fn mouse_keybind_pressed<F>(keys: &[KeyStruct], is_pressed: F) -> bool
where
  F: Fn(i32) -> bool,
{
  mouse_keybind_to_virtual_keys(keys).is_some_and(|virtual_keys| {
    virtual_keys
      .into_iter()
      .all(|virtual_key| virtual_key.is_pressed(&is_pressed))
  })
}

#[cfg(target_os = "windows")]
fn same_mouse_bind(first: &[KeyStruct], second: &[KeyStruct]) -> bool {
  first.len() == second.len()
    && first
      .iter()
      .zip(second)
      .all(|(first, second)| first.code == second.code)
}

#[cfg(target_os = "windows")]
fn reconcile_active_actions(
  active_actions: &mut HashMap<String, bool>,
  old_binds: &[(String, Vec<KeyStruct>)],
  new_binds: &[(String, Vec<KeyStruct>)],
) -> Vec<String> {
  let mut releases = Vec::new();

  active_actions.retain(|action, pressed| {
    let old_keys = old_binds
      .iter()
      .find(|(old_action, _)| old_action == action)
      .map(|(_, keys)| keys);
    let new_keys = new_binds
      .iter()
      .find(|(new_action, _)| new_action == action)
      .map(|(_, keys)| keys);
    let unchanged = old_keys
      .zip(new_keys)
      .is_some_and(|(old_keys, new_keys)| same_mouse_bind(old_keys, new_keys));

    if unchanged {
      return true;
    }

    if *pressed && action.starts_with("PUSH") {
      releases.push(action.clone());
    }

    false
  });

  releases.sort_unstable();
  releases
}

#[cfg(target_os = "windows")]
fn start_mouse_keybind_watcher(
  win: tauri::WebviewWindow<crate::Runtime>,
  keybinds: Arc<Mutex<HashMap<String, Vec<KeyStruct>>>>,
  generation: Arc<AtomicU64>,
) {
  std::thread::spawn(move || {
    let mut active_actions = HashMap::new();
    let mut mouse_binds = Vec::new();
    let mut loaded_generation = u64::MAX;

    loop {
      let current_generation = generation.load(Ordering::Relaxed);
      if current_generation != loaded_generation {
        let new_mouse_binds = keybinds
          .lock()
          .unwrap()
          .iter()
          .filter(|(_, keys)| mouse_keybind_to_virtual_keys(keys).is_some())
          .map(|(action, keys)| (action.clone(), keys.clone()))
          .collect::<Vec<(String, Vec<KeyStruct>)>>();

        for action in reconcile_active_actions(&mut active_actions, &mouse_binds, &new_mouse_binds)
        {
          handle_push_action(&win, &action, false);
        }

        mouse_binds = new_mouse_binds;
        loaded_generation = current_generation;
      }

      if mouse_binds.is_empty() {
        std::thread::sleep(Duration::from_millis(50));
        continue;
      }

      for (action, keys) in &mouse_binds {
        let pressed = mouse_keybind_pressed(keys, |virtual_key| unsafe {
          GetAsyncKeyState(virtual_key) < 0
        });
        let was_pressed = active_actions.get(action).copied().unwrap_or(false);

        if pressed == was_pressed {
          continue;
        }

        active_actions.insert(action.clone(), pressed);

        if action.starts_with("PUSH") {
          handle_push_action(&win, action, pressed);
        } else if pressed {
          handle_regular_action(&win, action);
        }
      }

      std::thread::sleep(Duration::from_millis(10));
    }
  });
}

pub fn start_keybind_watcher(win: &tauri::WebviewWindow<crate::Runtime>) {
  PTT_ENABLED.store(
    get_config().push_to_talk.unwrap_or(false),
    std::sync::atomic::Ordering::Relaxed,
  );
  let win_hook = win.clone();
  let hook = match new_hook(win_hook.clone()) {
    Ok(hook) => hook,
    Err(e) => {
      log!("Failed to create new keybind hook: {}", e);
      return;
    }
  };
  let hook = Mutex::new(hook);

  #[cfg(target_os = "windows")]
  let mouse_keybinds = Arc::new(Mutex::new(get_keybinds()));
  #[cfg(target_os = "windows")]
  let mouse_generation = Arc::new(AtomicU64::new(0));
  #[cfg(target_os = "windows")]
  let listener_mouse_keybinds = mouse_keybinds.clone();
  #[cfg(target_os = "windows")]
  let listener_mouse_generation = mouse_generation.clone();

  win.listen("keybinds_changed", move |evt| {
    let payload = evt.payload();
    if payload.is_empty() {
      return;
    }

    let keybinds: Vec<KeybindChangedEvent> = serde_json::from_str(payload).unwrap();
    let mut keybinds_map = HashMap::new();

    for keybind in keybinds {
      keybinds_map.insert(keybind.key, keybind.keys);
    }

    set_keybinds(keybinds_map);

    #[cfg(target_os = "windows")]
    {
      *listener_mouse_keybinds.lock().unwrap() = get_keybinds();
      listener_mouse_generation.fetch_add(1, Ordering::Relaxed);
    }

    // Drop and recreate the hook to apply new keybinds
    *hook.lock().unwrap() = match new_hook(win_hook.clone()) {
      Ok(new_hook) => new_hook,
      Err(e) => {
        log!("Failed to recreate keybind hook: {}", e);
        return;
      }
    };

    KEYBINDS_CHANGED.store(true, std::sync::atomic::Ordering::Relaxed);
  });

  #[cfg(target_os = "windows")]
  start_mouse_keybind_watcher(win.clone(), mouse_keybinds, mouse_generation);

  win.listen("ptt_toggled", |evt| {
    #[derive(Serialize, Deserialize)]
    struct PTTPayload {
      state: bool,
    }

    let payload = evt.payload();

    log!("PTT enabled: {:?}", payload);

    if payload.is_empty() {
      return;
    }

    let state = serde_json::from_str::<PTTPayload>(payload).unwrap();
    PTT_ENABLED.store(state.state, std::sync::atomic::Ordering::Relaxed);

    let mut config = get_config();
    config.push_to_talk = Some(state.state);
    set_config(config);
  });
}

fn new_hook(
  win: tauri::WebviewWindow<crate::Runtime>,
) -> Result<Arc<Hook>, Box<dyn std::error::Error>> {
  let hook = Arc::new(
    match Hook::with_consume_preference(ConsumePreference::MustNotConsume) {
      Ok(hook) => Ok(hook),
      Err(e) => {
        log!(
          "Failed to create Hook with MustNotConsume preference: {}. Global keybinds will still work, but may now eat your inputs.",
          e
        );
        // PreferNoConsume if we can't force no consumption
        Hook::with_consume_preference(ConsumePreference::PreferNoConsume)
      }
    }?,
  );
  // Register keybinds
  register_all_keybinds(&win, &hook, &get_keybinds());
  Ok(hook)
}

fn register_all_keybinds(
  win: &tauri::WebviewWindow<crate::Runtime>,
  hook: &Arc<Hook>,
  keybinds: &HashMap<String, Vec<KeyStruct>>,
) {
  for (action, keys) in keybinds {
    #[cfg(target_os = "windows")]
    if has_mouse_button(keys) {
      continue;
    }

    let win = win.clone();
    let hotkey = match keystructs_to_hotkey(keys) {
      Some(hotkey) => hotkey,
      None => {
        log!("Invalid keybind for action {}: {:?}", action, keys);
        continue;
      }
    };

    let action_clone = action.clone();

    if action.starts_with("PUSH") {
      let callback = move |pressed| {
        handle_push_action(&win, &action_clone, pressed);
      };

      match hook.register_specific(hotkey, callback) {
        Ok(_) => {
          log!("Registered PTT keybind: {:?}", hotkey);
        }
        Err(e) => {
          log!("Failed to register PTT keybind: {}: {}", hotkey, e);
        }
      }
    } else {
      let callback = move || {
        handle_regular_action(&win, &action_clone);
      };

      match hook.register(hotkey, callback) {
        Ok(_) => {
          log!("Registered keybind: {:?}", hotkey);
        }
        Err(e) => {
          log!("Failed to register keybind: {}: {}", hotkey, e);
        }
      };
    }
  }
}

fn handle_push_action(win: &tauri::WebviewWindow<crate::Runtime>, action: &str, pressed: bool) {
  if !PTT_ENABLED.load(Ordering::Relaxed) && action == "PUSH_TO_TALK" {
    return;
  }

  if pressed {
    win
      .emit("keybind_pressed", action)
      .expect("Failed to emit keybind_pressed event");
  } else {
    win
      .emit("keybind_released", action)
      .expect("Failed to emit keybind_released event");
  }
}

fn handle_regular_action(win: &tauri::WebviewWindow<crate::Runtime>, action: &str) {
  log!("Regular action triggered: {}", action);

  win
    .emit("keybind_pressed", action)
    .expect("Failed to emit keybind_pressed event");
}

#[cfg(target_os = "windows")]
fn hotkeys_match(hotkey1: &Hotkey, hotkey2: &Hotkey) -> bool {
  hotkey1.key_code == hotkey2.key_code && hotkey1.modifiers == hotkey2.modifiers
}

#[cfg(all(test, target_os = "windows"))]
mod mouse_keybind_tests {
  use super::*;

  fn key(code: &str) -> KeyStruct {
    KeyStruct {
      name: code.to_string(),
      code: code.to_string(),
    }
  }

  fn bind(action: &str, codes: &[&str]) -> (String, Vec<KeyStruct>) {
    (
      action.to_string(),
      codes.iter().map(|code| key(code)).collect(),
    )
  }

  #[test]
  fn mouse_keybind_maps_browser_buttons() {
    let expected = [
      ("Mouse0", 0x01),
      ("Mouse1", 0x04),
      ("Mouse2", 0x02),
      ("Mouse3", 0x05),
      ("Mouse4", 0x06),
    ];

    for (code, virtual_key) in expected {
      assert_eq!(
        mouse_button_to_virtual_key(code),
        Some(MouseVirtualKey::Single(virtual_key))
      );
    }

    assert_eq!(mouse_button_to_virtual_key("Mouse5"), None);
    assert_eq!(mouse_button_to_virtual_key("KeyA"), None);
  }

  #[test]
  fn mouse_keybind_supports_modifier_chords() {
    let keys = vec![key("ControlLeft"), key("ShiftRight"), key("Mouse3")];

    assert_eq!(
      mouse_keybind_to_virtual_keys(&keys),
      Some(vec![
        MouseVirtualKey::Single(0xA2),
        MouseVirtualKey::Single(0xA1),
        MouseVirtualKey::Single(0x05),
      ])
    );
  }

  #[test]
  fn generic_modifiers_accept_right_hand_keys() {
    let expected = [
      ("Shift", 0x10),
      ("Control", 0x11),
      ("Alt", 0x12),
      ("Meta", 0x5C),
    ];

    for (code, right_hand_virtual_key) in expected {
      let keys = vec![key(code), key("Mouse0")];

      assert!(
        mouse_keybind_pressed(&keys, |virtual_key| {
          virtual_key == right_hand_virtual_key || virtual_key == 0x01
        }),
        "{code} should accept its right-hand key"
      );
    }
  }

  #[test]
  fn generic_meta_accepts_the_left_windows_key() {
    let keys = vec![key("Meta"), key("Mouse0")];

    assert!(mouse_keybind_pressed(&keys, |virtual_key| {
      virtual_key == 0x5B || virtual_key == 0x01
    }));
  }

  #[test]
  fn specific_modifiers_remain_side_specific() {
    let expected = [
      ("ShiftLeft", 0xA0),
      ("ShiftRight", 0xA1),
      ("ControlLeft", 0xA2),
      ("ControlRight", 0xA3),
      ("AltLeft", 0xA4),
      ("AltRight", 0xA5),
      ("MetaLeft", 0x5B),
      ("MetaRight", 0x5C),
    ];

    for (code, virtual_key) in expected {
      assert_eq!(
        mouse_modifier_to_virtual_key(code),
        Some(MouseVirtualKey::Single(virtual_key))
      );
    }
  }

  #[test]
  fn mouse_keybind_rejects_non_modifier_chords() {
    let keys = vec![key("KeyA"), key("Mouse3")];

    assert_eq!(mouse_keybind_to_virtual_keys(&keys), None);
  }

  #[test]
  fn mouse_keybind_pressed_requires_the_full_chord() {
    let keys = vec![key("ControlLeft"), key("Mouse3")];

    assert!(!mouse_keybind_pressed(&keys, |virtual_key| virtual_key == 0xA2));
    assert!(mouse_keybind_pressed(&keys, |virtual_key| {
      virtual_key == 0xA2 || virtual_key == 0x05
    }));
  }

  #[test]
  fn mouse_keybind_detection_checks_every_key() {
    assert!(has_mouse_button(&[key("ControlLeft"), key("Mouse3")]));
    assert!(!has_mouse_button(&[key("ControlLeft"), key("KeyA")]));
  }

  #[test]
  fn reload_releases_an_active_push_action_when_its_bind_is_removed() {
    let old_binds = vec![bind("PUSH_TO_TALK", &["Mouse0"])];
    let mut active_actions = HashMap::from([("PUSH_TO_TALK".to_string(), true)]);

    let releases = reconcile_active_actions(&mut active_actions, &old_binds, &[]);

    assert_eq!(releases, vec!["PUSH_TO_TALK".to_string()]);
    assert!(active_actions.is_empty());
  }

  #[test]
  fn reload_releases_an_active_push_action_when_its_bind_changes() {
    let old_binds = vec![bind("PUSH_TO_TALK", &["Mouse0"])];
    let new_binds = vec![bind("PUSH_TO_TALK", &["Mouse1"])];
    let mut active_actions = HashMap::from([("PUSH_TO_TALK".to_string(), true)]);

    let releases = reconcile_active_actions(&mut active_actions, &old_binds, &new_binds);

    assert_eq!(releases, vec!["PUSH_TO_TALK".to_string()]);
    assert!(active_actions.is_empty());
  }

  #[test]
  fn reload_preserves_an_unchanged_held_action() {
    let old_binds = vec![bind("PUSH_TO_TALK", &["Mouse0"])];
    let new_binds = old_binds.clone();
    let mut active_actions = HashMap::from([("PUSH_TO_TALK".to_string(), true)]);

    let releases = reconcile_active_actions(&mut active_actions, &old_binds, &new_binds);

    assert!(releases.is_empty());
    assert_eq!(active_actions.get("PUSH_TO_TALK"), Some(&true));
  }
}
