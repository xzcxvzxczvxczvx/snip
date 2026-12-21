//! Global hotkeys via RegisterHotKey. With a null HWND the WM_HOTKEY messages
//! land on the calling thread's queue, so we just poll them with PeekMessage —
//! no hidden window needed.

use crate::config::Hotkey;
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, HOT_KEY_MODIFIERS};
use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, MSG, PM_REMOVE, WM_HOTKEY};

pub enum Action {
    Save,
    Quit,
}

pub struct Hotkeys;

impl Hotkeys {
    pub fn register(save: Hotkey, quit: Hotkey) -> Self {
        unsafe {
            let _ = RegisterHotKey(None, 1, HOT_KEY_MODIFIERS(save.modifiers), save.vk);
            let _ = RegisterHotKey(None, 2, HOT_KEY_MODIFIERS(quit.modifiers), quit.vk);
        }
        Hotkeys
    }

    pub fn poll(&self) -> Option<Action> {
        unsafe {
            let mut msg = MSG::default();
            if PeekMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE).as_bool() {
                return match msg.wParam.0 {
                    1 => Some(Action::Save),
                    2 => Some(Action::Quit),
                    _ => None,
                };
            }
        }
        None
    }
}
