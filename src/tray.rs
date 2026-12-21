//! System-tray icon + right-click menu (Save clip / Quit). The app has no main
//! window — it lives in the tray like ShadowPlay. A hidden message window
//! receives the tray callbacks; menu clicks set an action the main loop reads.

use crate::hotkey::Action;
use std::sync::atomic::{AtomicU8, Ordering};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetCursorPos,
    LoadIconW, RegisterClassW, SetForegroundWindow, TrackPopupMenu, IDI_APPLICATION, MF_STRING,
    TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COMMAND, WM_LBUTTONUP, WM_RBUTTONUP,
    WNDCLASSW,
};

const WM_TRAY: u32 = WM_APP + 1;
const ID_SAVE: usize = 1;
const ID_QUIT: usize = 2;
static ACTION: AtomicU8 = AtomicU8::new(0);

pub struct Tray {
    nid: NOTIFYICONDATAW,
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let evt = (lparam.0 as u32) & 0xFFFF;
            if evt == WM_RBUTTONUP || evt == WM_LBUTTONUP {
                show_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match (wparam.0 & 0xFFFF) as usize {
                ID_SAVE => ACTION.store(1, Ordering::SeqCst),
                ID_QUIT => ACTION.store(2, Ordering::SeqCst),
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_menu(hwnd: HWND) {
    if let Ok(menu) = CreatePopupMenu() {
        let _ = AppendMenuW(menu, MF_STRING, ID_SAVE, w!("Save clip (F9)"));
        let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, w!("Quit (F10)"));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, None);
        let _ = DestroyMenu(menu);
    }
}

impl Tray {
    pub fn new() -> Self {
        unsafe {
            let class = w!("snip_tray");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0), class, w!("snip"), WINDOW_STYLE(0),
                0, 0, 0, 0, None, None, None, None,
            )
            .unwrap_or_default();

            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: WM_TRAY,
                hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
                ..Default::default()
            };
            for (i, c) in "snip — instant replay".encode_utf16().enumerate().take(127) {
                nid.szTip[i] = c;
            }
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
            Tray { nid }
        }
    }

    /// Action requested via the tray menu since the last call, if any.
    pub fn take_action(&self) -> Option<Action> {
        match ACTION.swap(0, Ordering::SeqCst) {
            1 => Some(Action::Save),
            2 => Some(Action::Quit),
            _ => None,
        }
    }

    /// Show a tray balloon notification so the user gets visible feedback.
    pub fn notify(&self, msg: &str) {
        unsafe {
            let mut nid = self.nid;
            nid.uFlags = NIF_INFO;
            nid.dwInfoFlags = NIIF_INFO;
            put(&mut nid.szInfoTitle, "snip");
            put(&mut nid.szInfo, msg);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }
}

fn put(buf: &mut [u16], s: &str) {
    let n = buf.len().saturating_sub(1);
    let mut i = 0;
    for c in s.encode_utf16().take(n) {
        buf[i] = c;
        i += 1;
    }
    buf[i] = 0;
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.nid);
        }
    }
}

// Keep PCWSTR import used even if helpers change.
#[allow(dead_code)]
fn _pcwstr(_: PCWSTR) {}
