//! A dedicated Windows message loop keeps shortcuts active while minimized.
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Emitter};
use windows::Win32::UI::{
    Input::KeyboardAndMouse::{
        MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey, VK_F8, VK_F9,
        VK_F10,
    },
    WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY},
};

static STATUS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

#[tauri::command]
pub fn hotkey_status() -> Vec<String> {
    STATUS
        .get_or_init(Default::default)
        .lock()
        .map(|items| items.clone())
        .unwrap_or_default()
}

pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        let shortcuts = [
            (1, VK_F8, "record"),
            (2, VK_F9, "replay"),
            (3, VK_F10, "crosshair"),
        ];
        let mut registered = Vec::new();
        let mut status = Vec::new();
        for (id, key, _) in &shortcuts {
            // SAFETY: this thread owns the registrations and pumps their messages.
            match unsafe {
                RegisterHotKey(
                    None,
                    *id,
                    MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                    key.0 as u32,
                )
            } {
                Ok(()) => registered.push(*id),
                Err(error) => {
                    status.push(format!("Ctrl + Shift + F{}: {error}", key.0 - VK_F8.0 + 8))
                }
            }
        }
        if let Ok(mut current) = STATUS.get_or_init(Default::default).lock() {
            *current = status;
        }
        let mut message = MSG::default();
        // SAFETY: MSG is valid, and this loop runs only on the owning thread.
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            if message.message == WM_HOTKEY && !crate::source_updates::in_progress(&app) {
                if let Some((_, _, action)) = shortcuts
                    .iter()
                    .find(|(id, _, _)| *id as usize == message.wParam.0)
                {
                    let _ = app.emit("slipi-hotkey", *action);
                }
            }
        }
        for id in registered {
            let _ = unsafe { UnregisterHotKey(None, id) };
        }
    });
}
