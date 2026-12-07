//! Native Windows parts: the Left Win + Left Alt hotkey, the Read button
//! that shows after a selection with the mouse, and the tray icon.
//!
//! Two threads:
//! - the window thread has the keyboard hook, the mouse hook, the Read button
//!   and the tray icon. Its hook functions must return quickly.
//! - the capture thread gets the selected text. This can take some time.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateBitmap, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
    DrawTextW, EndPaint, FillRect, GetMonitorInfoW, MonitorFromPoint, SelectObject, SetBkMode,
    SetTextColor, SetWindowRgn, DT_CENTER, DT_SINGLELINE, DT_VCENTER, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, SendInput, INPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_LMENU, VK_LWIN,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::{capture, icon, install, log, settings};

pub struct Callbacks {
    /// Called with the selected text. The text can be empty.
    pub on_text: Box<dyn Fn(String) + Send + Sync>,
    pub show_panel: Box<dyn Fn() + Send + Sync>,
    pub panel_hwnd: isize,
}

enum Request {
    /// Get the selected text and read it.
    Read,
    /// The mouse made a possible selection at this point.
    Check { x: i32, y: i32, ibeam: bool },
}

static CALLBACKS: OnceLock<Callbacks> = OnceLock::new();
static REQUESTS: OnceLock<Mutex<Sender<Request>>> = OnceLock::new();
static BUTTON: AtomicIsize = AtomicIsize::new(0);
static TRAY: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

const WM_APP_SHOW: u32 = WM_APP + 1;
const WM_APP_HIDE: u32 = WM_APP + 2;
pub const WM_APP_TRAY: u32 = WM_APP + 3;
/// A key with no function. It stops the Start menu and the menu bar from
/// opening when the hotkey keys are released.
const MASK_KEY: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

fn request(r: Request) {
    if let Some(tx) = REQUESTS.get() {
        let _ = tx.lock().unwrap().send(r);
    }
}

fn hwnd(of: &AtomicIsize) -> HWND {
    HWND(of.load(Relaxed) as *mut _)
}

pub fn spawn(callbacks: Callbacks) {
    let _ = CALLBACKS.set(callbacks);
    let (tx, rx) = channel::<Request>();
    let _ = REQUESTS.set(Mutex::new(tx));

    // Capture thread.
    std::thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uia: Option<IUIAutomation> =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok();
        let callbacks = CALLBACKS.get().unwrap();
        for req in rx {
            match req {
                Request::Read => {
                    // Ctrl+C must not go to our own panel.
                    let own = GetForegroundWindow().0 as isize == callbacks.panel_hwnd;
                    let text = capture::selected_text(uia.as_ref(), !own);
                    (callbacks.on_text)(text);
                }
                Request::Check { x, y, ibeam } => {
                    // Give the program time to make the selection.
                    std::thread::sleep(Duration::from_millis(120));
                    let selected = ibeam
                        || uia
                            .as_ref()
                            .and_then(|u| capture::selection_from_uia(u))
                            .is_some_and(|t| !t.trim().is_empty());
                    if selected {
                        let _ = PostMessageW(
                            Some(hwnd(&BUTTON)),
                            WM_APP_SHOW,
                            WPARAM(x as usize),
                            LPARAM(y as isize),
                        );
                    }
                }
            }
        }
    });

    // Window thread.
    std::thread::spawn(|| unsafe {
        if let Err(e) = window_thread() {
            log::line(&format!("window thread failed: {e}"));
        }
    });
}

unsafe fn window_thread() -> windows::core::Result<()> {
    let instance = GetModuleHandleW(None)?;

    let button_class = WNDCLASSW {
        lpfnWndProc: Some(button_proc),
        hInstance: instance.into(),
        hCursor: LoadCursorW(None, IDC_HAND)?,
        lpszClassName: w!("ReadAloudButton"),
        ..Default::default()
    };
    RegisterClassW(&button_class);
    let button = CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
        w!("ReadAloudButton"),
        w!(""),
        WS_POPUP,
        0,
        0,
        10,
        10,
        None,
        None,
        Some(instance.into()),
        None,
    )?;
    BUTTON.store(button.0 as isize, Relaxed);

    let tray_class = WNDCLASSW {
        lpfnWndProc: Some(tray_proc),
        hInstance: instance.into(),
        lpszClassName: w!("ReadAloudTray"),
        ..Default::default()
    };
    RegisterClassW(&tray_class);
    let tray = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("ReadAloudTray"),
        w!("ReadAloud tray"),
        WS_POPUP,
        0,
        0,
        0,
        0,
        None,
        None,
        Some(instance.into()),
        None,
    )?;
    TRAY.store(tray.0 as isize, Relaxed);
    TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Relaxed);
    tray_icon(NIM_ADD);

    let _keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), Some(instance.into()), 0)?;
    let _mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), Some(instance.into()), 0)?;
    log::line("hotkey, mouse watch and tray icon are ready");

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).as_bool() {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    Ok(())
}

// ---------------------------------------------------------------- hotkey

static LWIN_DOWN: AtomicBool = AtomicBool::new(false);
static LALT_DOWN: AtomicBool = AtomicBool::new(false);
/// No other key was pressed since the first hotkey key went down.
static CLEAN: AtomicBool = AtomicBool::new(false);
static ARMED: AtomicBool = AtomicBool::new(false);

/// Left Win + Left Alt, pressed together and released with no other key.
unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let key = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        if (key.flags.0 & LLKHF_INJECTED.0) == 0 {
            let down = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let vk = VIRTUAL_KEY(key.vkCode as u16);
            if vk == VK_LWIN || vk == VK_LMENU {
                let (this, other) = if vk == VK_LWIN {
                    (&LWIN_DOWN, VK_LMENU)
                } else {
                    (&LALT_DOWN, VK_LWIN)
                };
                let was_down = this.swap(down, Relaxed);
                if down && !was_down {
                    let other_down = GetAsyncKeyState(other.0 as i32) < 0;
                    if !other_down {
                        CLEAN.store(true, Relaxed);
                        ARMED.store(false, Relaxed);
                    } else if CLEAN.load(Relaxed) {
                        ARMED.store(true, Relaxed);
                        let mask = [
                            capture::key_event(MASK_KEY, KEYBD_EVENT_FLAGS(0)),
                            capture::key_event(MASK_KEY, KEYEVENTF_KEYUP),
                        ];
                        SendInput(&mask, std::mem::size_of::<INPUT>() as i32);
                    }
                } else if !down {
                    if ARMED.swap(false, Relaxed) && CLEAN.load(Relaxed) {
                        request(Request::Read);
                    }
                    CLEAN.store(false, Relaxed);
                }
            } else if down {
                CLEAN.store(false, Relaxed);
                ARMED.store(false, Relaxed);
                hide_button();
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

// ----------------------------------------------------------- Read button

static DOWN_X: AtomicI32 = AtomicI32::new(0);
static DOWN_Y: AtomicI32 = AtomicI32::new(0);
static UP_X: AtomicI32 = AtomicI32::new(0);
static UP_Y: AtomicI32 = AtomicI32::new(0);
static UP_TIME: AtomicU32 = AtomicU32::new(0);

fn far(ax: i32, ay: i32, bx: i32, by: i32) -> bool {
    (ax - bx).abs() > 6 || (ay - by).abs() > 6
}

unsafe fn on_button(pt: POINT) -> bool {
    let button = hwnd(&BUTTON);
    let mut rect = RECT::default();
    IsWindowVisible(button).as_bool()
        && GetWindowRect(button, &mut rect).is_ok()
        && pt.x >= rect.left
        && pt.x < rect.right
        && pt.y >= rect.top
        && pt.y < rect.bottom
}

unsafe fn hide_button() {
    let button = hwnd(&BUTTON);
    if IsWindowVisible(button).as_bool() {
        let _ = PostMessageW(Some(button), WM_APP_HIDE, WPARAM(0), LPARAM(0));
    }
}

unsafe fn cursor_is_ibeam() -> bool {
    let mut info = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    match (GetCursorInfo(&mut info), LoadCursorW(None, IDC_IBEAM)) {
        (Ok(()), Ok(ibeam)) => info.hCursor == ibeam,
        _ => false,
    }
}

/// A drag or a double-click with the left button can be a text selection.
unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && settings::get().read_button {
        let mouse = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        let pt = mouse.pt;
        match wparam.0 as u32 {
            WM_LBUTTONDOWN => {
                if !on_button(pt) {
                    hide_button();
                    DOWN_X.store(pt.x, Relaxed);
                    DOWN_Y.store(pt.y, Relaxed);
                }
            }
            WM_LBUTTONUP => {
                if !on_button(pt) {
                    let dragged = far(pt.x, pt.y, DOWN_X.load(Relaxed), DOWN_Y.load(Relaxed));
                    let double = !dragged
                        && mouse.time.wrapping_sub(UP_TIME.load(Relaxed)) <= GetDoubleClickTime()
                        && !far(pt.x, pt.y, UP_X.load(Relaxed), UP_Y.load(Relaxed));
                    UP_X.store(pt.x, Relaxed);
                    UP_Y.store(pt.y, Relaxed);
                    UP_TIME.store(mouse.time, Relaxed);
                    if dragged || double {
                        let root = GetAncestor(WindowFromPoint(pt), GA_ROOT);
                        let own = CALLBACKS
                            .get()
                            .is_some_and(|c| c.panel_hwnd == root.0 as isize);
                        if !own {
                            request(Request::Check {
                                x: pt.x,
                                y: pt.y,
                                ibeam: cursor_is_ibeam(),
                            });
                        }
                    }
                }
            }
            WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL => hide_button(),
            _ => {}
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe extern "system" fn button_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_SHOW => {
            let scale = GetDpiForSystem() as i32;
            let (width, height) = (74 * scale / 96, 28 * scale / 96);
            let pt = POINT {
                x: wparam.0 as i32,
                y: lparam.0 as i32,
            };
            let mut x = pt.x + 14 * scale / 96;
            let mut y = pt.y + 18 * scale / 96;
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
            {
                x = x.min(info.rcWork.right - width).max(info.rcWork.left);
                if y + height > info.rcWork.bottom {
                    y = pt.y - height - 10 * scale / 96;
                }
            }
            let round = 8 * scale / 96;
            let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, round, round);
            SetWindowRgn(window, Some(region), false);
            let _ = SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            SetTimer(Some(window), 1, 3000, None);
            LRESULT(0)
        }
        WM_APP_HIDE | WM_TIMER => {
            let _ = KillTimer(Some(window), 1);
            let _ = ShowWindow(window, SW_HIDE);
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONUP => {
            let _ = KillTimer(Some(window), 1);
            let _ = ShowWindow(window, SW_HIDE);
            request(Request::Read);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(window, &mut paint);
            let mut rect = RECT::default();
            let _ = GetClientRect(window, &mut rect);
            let brush = CreateSolidBrush(COLORREF(0x00B0_6C2B)); // blue, as 0x00BBGGRR
            FillRect(dc, &rect, brush);
            let _ = DeleteObject(brush.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00FF_FFFF));
            let font = CreateFontW(
                -(14 * GetDpiForSystem() as i32 / 96),
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                0,
                w!("Segoe UI"),
            );
            let old = SelectObject(dc, font.into());
            let mut text: Vec<u16> = "\u{25B6} Read".encode_utf16().collect();
            DrawTextW(dc, &mut text, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
            let _ = EndPaint(window, &paint);
            LRESULT(0)
        }
        _ => DefWindowProcW(window, msg, wparam, lparam),
    }
}

// -------------------------------------------------------------- tray icon

/// The program icon, 32 x 32.
unsafe fn make_icon() -> HICON {
    const N: usize = 32;
    let mut pixels = icon::icon_rgba(N);
    for p in pixels.chunks_exact_mut(4) {
        p.swap(0, 2); // RGBA to BGRA
    }
    let color = CreateBitmap(N as i32, N as i32, 1, 32, Some(pixels.as_ptr() as *const _));
    let mask = CreateBitmap(N as i32, N as i32, 1, 1, None);
    let info = ICONINFO {
        fIcon: true.into(),
        hbmMask: mask,
        hbmColor: color,
        ..Default::default()
    };
    let icon = CreateIconIndirect(&info).unwrap_or_default();
    let _ = DeleteObject(color.into());
    let _ = DeleteObject(mask.into());
    icon
}

unsafe fn tray_icon(action: windows::Win32::UI::Shell::NOTIFY_ICON_MESSAGE) {
    static ICON: AtomicIsize = AtomicIsize::new(0);
    if ICON.load(Relaxed) == 0 {
        ICON.store(make_icon().0 as isize, Relaxed);
    }
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd(&TRAY),
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: HICON(ICON.load(Relaxed) as *mut _),
        ..Default::default()
    };
    let tip: Vec<u16> = "ReadAloud - Left Win + Left Alt reads the selected text"
        .encode_utf16()
        .collect();
    data.szTip[..tip.len()].copy_from_slice(&tip);
    let _ = Shell_NotifyIconW(action, &data);
}

/// Removes the tray icon and stops the program.
pub fn quit() -> ! {
    unsafe { tray_icon(NIM_DELETE) };
    std::process::exit(0);
}

unsafe fn tray_menu(window: HWND) {
    let Ok(menu) = CreatePopupMenu() else { return };
    let checked = if settings::get().read_button {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    };
    let _ = AppendMenuW(menu, MF_STRING, 1, w!("Show panel"));
    let _ = AppendMenuW(menu, MF_STRING | checked, 2, w!("Read button after a selection"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, 4, w!("Uninstall..."));
    let _ = AppendMenuW(menu, MF_STRING, 3, w!("Quit"));
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(window);
    let command = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        None,
        window,
        None,
    );
    let _ = DestroyMenu(menu);
    match command.0 {
        1 => {
            if let Some(c) = CALLBACKS.get() {
                (c.show_panel)();
            }
        }
        2 => settings::update(|s| s.read_button = !s.read_button),
        3 => quit(),
        4 => {
            if install::uninstall(true) {
                quit();
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn tray_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_APP_TRAY {
        match lparam.0 as u32 & 0xFFFF {
            WM_LBUTTONUP => {
                if let Some(c) = CALLBACKS.get() {
                    (c.show_panel)();
                }
            }
            WM_RBUTTONUP => tray_menu(window),
            _ => {}
        }
        return LRESULT(0);
    }
    if msg == WM_CLOSE {
        // An installer or uninstaller copy asks this copy to stop.
        quit();
    }
    if msg != 0 && msg == TASKBAR_CREATED.load(Relaxed) {
        // Explorer started again: put the icon back.
        tray_icon(NIM_ADD);
        return LRESULT(0);
    }
    DefWindowProcW(window, msg, wparam, lparam)
}
