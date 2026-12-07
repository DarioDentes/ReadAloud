//! Install for the current user, start with Windows, and uninstall.
//!
//! The program installs itself: it copies its EXE to
//! %LOCALAPPDATA%\ReadAloud\ReadAloud.exe. It does not need administrator rights.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, MessageBoxW, PostMessageW, IDCANCEL, IDYES, MB_ICONERROR, MB_ICONINFORMATION,
    MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MB_YESNOCANCEL,
    MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, WM_CLOSE, WM_LBUTTONUP,
};
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

use crate::winui;

const NAME: &str = "ReadAloud";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ReadAloud";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// %LOCALAPPDATA%\ReadAloud: the program, the voice model, settings and log.
pub fn data_dir() -> PathBuf {
    // Test aid: a different folder.
    if let Some(dir) = std::env::var_os("READALOUD_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(NAME)
}

pub fn installed_exe() -> PathBuf {
    data_dir().join("ReadAloud.exe")
}

fn shortcut_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
    base.join(r"Microsoft\Windows\Start Menu\Programs\ReadAloud.lnk")
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Test aid: answer Yes to all questions, show no message, and leave the
/// normal running copy alone.
fn test_mode() -> bool {
    std::env::var_os("READALOUD_TEST_ANSWER").is_some()
}

fn message(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    if test_mode() {
        return IDYES;
    }
    let text = wide(text);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            w!("ReadAloud"),
            style | MB_SETFOREGROUND | MB_TOPMOST,
        )
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
        _ => false,
    }
}

fn same_content(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

// ------------------------------------------------------ start with Windows

fn run_command(exe: &Path) -> String {
    format!("\"{}\"", exe.display())
}

pub fn autostart_enabled() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|key| key.get_value::<String, _>(NAME))
        .is_ok()
}

pub fn set_autostart(on: bool) {
    let Ok((key, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY) else { return };
    if on {
        if let Ok(exe) = std::env::current_exe() {
            let _ = key.set_value(NAME, &run_command(&exe));
        }
    } else {
        let _ = key.delete_value(NAME);
    }
}

// ----------------------------------------------------------- running copy

fn tray_window() -> Option<windows::Win32::Foundation::HWND> {
    unsafe { FindWindowW(w!("ReadAloudTray"), PCWSTR::null()).ok() }.filter(|h| !h.0.is_null())
}

/// Shows the panel of the copy that runs already.
pub fn show_running() {
    if test_mode() {
        return;
    }
    if let Some(tray) = tray_window() {
        unsafe {
            let _ = PostMessageW(
                Some(tray),
                winui::WM_APP_TRAY,
                WPARAM(0),
                LPARAM(WM_LBUTTONUP as isize),
            );
        }
    }
}

/// Asks the running copy to stop, and waits for it (5 seconds at most).
fn close_running() {
    if test_mode() {
        return;
    }
    let Some(tray) = tray_window() else { return };
    unsafe {
        let _ = PostMessageW(Some(tray), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    for _ in 0..50 {
        if tray_window().is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300));
}

// ---------------------------------------------------------------- install

/// Runs at program start. Returns `true` if this copy must stop, because
/// the installed copy took over or the user cancelled.
pub fn maybe_install() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let target = installed_exe();
    if same_path(&exe, &target) {
        return false;
    }
    // A file "portable.txt" next to the EXE: never install (development).
    if exe.parent().is_some_and(|dir| dir.join("portable.txt").exists()) {
        return false;
    }
    if target.exists() && same_content(&exe, &target) {
        let _ = Command::new(&target).spawn();
        return true;
    }

    let question = if target.exists() {
        format!(
            "A different version of ReadAloud is installed.\n\n\
             Yes: replace it with this version.\n\
             No: run this version one time, without install."
        )
    } else {
        format!(
            "Install ReadAloud for your user account?\n\n\
             Folder: {}\n\
             ReadAloud will start with Windows. On the first start it downloads the voice (350 MB).\n\n\
             Yes: install.\n\
             No: run one time, without install.",
            data_dir().display()
        )
    };
    let answer = message(&question, MB_YESNOCANCEL | MB_ICONQUESTION);
    if answer == IDCANCEL {
        return true;
    }
    if answer != IDYES {
        return false;
    }
    match install(&exe, &target) {
        Ok(()) => {
            let _ = Command::new(&target).arg("--installed").spawn();
        }
        Err(e) => {
            message(&format!("The install failed.\n\n{e}"), MB_OK | MB_ICONERROR);
        }
    }
    true
}

fn install(source: &Path, target: &Path) -> Result<(), String> {
    close_running();
    let dir = data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot make {}: {e}", dir.display()))?;
    let mut result = Ok(0);
    for _ in 0..20 {
        result = std::fs::copy(source, target);
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    result.map_err(|e| format!("Cannot write {}: {e}", target.display()))?;

    // Start with Windows.
    if let Ok((key, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY) {
        let _ = key.set_value(NAME, &run_command(target));
    }
    // Entry in the Windows list of installed apps.
    if let Ok((key, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(UNINSTALL_KEY) {
        let exe = target.display().to_string();
        let _ = key.set_value("DisplayName", &NAME);
        let _ = key.set_value("DisplayVersion", &env!("CARGO_PKG_VERSION"));
        let _ = key.set_value("DisplayIcon", &exe);
        let _ = key.set_value("InstallLocation", &dir.display().to_string());
        let _ = key.set_value("UninstallString", &format!("\"{exe}\" --uninstall"));
        let _ = key.set_value("NoModify", &1u32);
        let _ = key.set_value("NoRepair", &1u32);
        let _ = key.set_value("EstimatedSize", &440_000u32);
    }
    // Start menu.
    if let Err(e) = unsafe { create_shortcut(target) } {
        crate::log::line(&format!("start menu shortcut failed: {e}"));
    }
    Ok(())
}

unsafe fn create_shortcut(target: &Path) -> windows::core::Result<()> {
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
    let path = wide(&target.display().to_string());
    link.SetPath(PCWSTR(path.as_ptr()))?;
    link.SetDescription(w!("Reads the selected text aloud"))?;
    let file: IPersistFile = link.cast()?;
    let shortcut = wide(&shortcut_path().display().to_string());
    file.Save(PCWSTR(shortcut.as_ptr()), true)?;
    Ok(())
}

// -------------------------------------------------------------- uninstall

/// Removes the program, the voice model and the settings.
/// Returns `true` if the uninstall ran. The caller must then stop the program.
/// `from_running_copy`: the tray menu of the running program started it.
pub fn uninstall(from_running_copy: bool) -> bool {
    let dir = data_dir();
    let answer = message(
        &format!(
            "Remove ReadAloud from this PC?\n\n\
             This removes the program, the voice (400 MB) and your settings.\n\
             Folder: {}",
            dir.display()
        ),
        MB_YESNO | MB_ICONQUESTION,
    );
    if answer != IDYES {
        return false;
    }
    if !from_running_copy {
        close_running();
    }
    let user = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(key) = user.open_subkey_with_flags(RUN_KEY, winreg::enums::KEY_SET_VALUE) {
        let _ = key.delete_value(NAME);
    }
    let _ = user.delete_subkey_all(UNINSTALL_KEY);
    let _ = std::fs::remove_file(shortcut_path());

    message("ReadAloud is removed.", MB_OK | MB_ICONINFORMATION);

    // This EXE can be in the folder, and a running EXE cannot delete itself.
    // A short command deletes the folder after this program stops.
    let safe = dir.file_name().is_some_and(|n| n == NAME) && dir.parent().is_some_and(|p| p.is_dir());
    if safe {
        let _ = Command::new("cmd.exe")
            .raw_arg(format!(
                "/c ping -n 4 127.0.0.1 >nul & rmdir /s /q \"{}\"",
                dir.display()
            ))
            .current_dir(std::env::temp_dir())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    true
}
