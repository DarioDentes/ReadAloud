//! Log file: %LOCALAPPDATA%\ReadAloud\readaloud.log
//!
//! The speech library writes its error messages to the C `stderr`. A program
//! without a console loses them, so `init` sends `stderr` to the log file.

use std::ffi::{c_char, c_int, c_void, CString};
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Instant;

extern "C" {
    fn __acrt_iob_func(index: u32) -> *mut c_void;
    fn freopen(path: *const c_char, mode: *const c_char, stream: *mut c_void) -> *mut c_void;
    fn setvbuf(stream: *mut c_void, buf: *mut c_char, mode: c_int, size: usize) -> c_int;
}

static START: OnceLock<Instant> = OnceLock::new();

pub fn path() -> PathBuf {
    crate::install::data_dir().join("readaloud.log")
}

pub fn init() {
    START.get_or_init(Instant::now);
    let path = path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Keep the file small.
    if std::fs::metadata(&path).map(|m| m.len() > 300_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(c_path) = CString::new(path.to_string_lossy().as_bytes()) {
        unsafe {
            let stderr = __acrt_iob_func(2);
            if !freopen(c_path.as_ptr(), c"a".as_ptr(), stderr).is_null() {
                setvbuf(stderr, std::ptr::null_mut(), 4 /* _IONBF */, 0);
            }
        }
    }
    // A panic in a thread or in a Windows callback goes to the log.
    std::panic::set_hook(Box::new(|info| line(&format!("PANIC: {info}"))));
    line(&format!(
        "---- start, version {}, pid {}",
        env!("CARGO_PKG_VERSION"),
        std::process::id()
    ));
}

pub fn line(message: &str) {
    let secs = START.get_or_init(Instant::now).elapsed().as_secs_f32();
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path())
    {
        let _ = writeln!(file, "[{secs:8.2}] {message}");
    }
}
