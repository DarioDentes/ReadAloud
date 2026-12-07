//! Capture of the selected text from the foreground program.

use std::time::{Duration, Instant};

use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows::Win32::UI::Accessibility::{
    IUIAutomation, IUIAutomationTextPattern, UIA_TextPatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_C, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};

/// Selected text: first through UI Automation, then through Ctrl+C.
pub fn selected_text(uia: Option<&IUIAutomation>, allow_clipboard: bool) -> String {
    let text = uia
        .and_then(|u| unsafe { selection_from_uia(u) })
        .unwrap_or_default();
    if !text.trim().is_empty() || !allow_clipboard {
        return text;
    }
    selection_from_clipboard()
}

/// `None`: the focused element has no text interface.
pub unsafe fn selection_from_uia(uia: &IUIAutomation) -> Option<String> {
    let element = uia.GetFocusedElement().ok()?;
    let pattern: IUIAutomationTextPattern = element.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
    let ranges = pattern.GetSelection().ok()?;
    let mut text = String::new();
    for i in 0..ranges.Length().ok()? {
        let range = ranges.GetElement(i).ok()?;
        text.push_str(&range.GetText(-1).ok()?.to_string());
    }
    Some(text)
}

fn key_is_down(key: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(key.0 as i32) < 0 }
}

pub fn key_event(key: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}

/// Sends Ctrl+C to the foreground program and reads the clipboard.
/// It puts the old clipboard text back afterwards.
fn selection_from_clipboard() -> String {
    // The hotkey keys can still be down. Win+Ctrl+C is not a copy, so wait.
    let deadline = Instant::now() + Duration::from_millis(1500);
    while Instant::now() < deadline
        && [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
            .iter()
            .any(|k| key_is_down(*k))
    {
        std::thread::sleep(Duration::from_millis(15));
    }

    let old: Option<String> = clipboard_win::get_clipboard_string().ok();
    let before = unsafe { GetClipboardSequenceNumber() };
    let keys = [
        key_event(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
        key_event(VK_C, KEYBD_EVENT_FLAGS(0)),
        key_event(VK_C, KEYEVENTF_KEYUP),
        key_event(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    unsafe { SendInput(&keys, std::mem::size_of::<INPUT>() as i32) };

    let deadline = Instant::now() + Duration::from_millis(700);
    while unsafe { GetClipboardSequenceNumber() } == before {
        if Instant::now() > deadline {
            return String::new();
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    std::thread::sleep(Duration::from_millis(30));
    let text = clipboard_win::get_clipboard_string().unwrap_or_default();
    if let Some(old) = old {
        let _ = clipboard_win::set_clipboard_string(&old);
    }
    text
}
