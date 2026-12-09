//! First start: gets the voice model if it is not on the PC, then starts
//! the speech jobs.
//!
//! The download uses curl.exe, which is part of Windows. The program unpacks
//! the file itself: tar.exe of Windows cannot read bzip2 on all PCs.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::player::{self, Setup, Shared};
use crate::{log, tts};

const URL: &str =
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-multi-lang-v1_0.tar.bz2";
const ARCHIVE_BYTES: u64 = 349_886_476;
const ARCHIVE_SHA256: &str = "60703707bc05ccd48d60e1eb723f38b07d6e474795a0b6a588d7220400e0f7a4";
const MODEL_BYTES: u64 = 325_560_556;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn system_tool(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(root).join("System32").join(name)
}

/// All files of the voice model are there, and the model file is complete.
pub fn model_ready(dir: &Path) -> bool {
    std::fs::metadata(dir.join("model.onnx")).map(|m| m.len()).unwrap_or(0) == MODEL_BYTES
        && dir.join("voices.bin").is_file()
        && dir.join("tokens.txt").is_file()
        && dir.join("lexicon-us-en.txt").is_file()
        && dir.join("espeak-ng-data").is_dir()
}

/// Runs in the background. The panel shows `State::setup`.
pub fn spawn(shared: Arc<Shared>) {
    std::thread::spawn(move || {
        let dir = tts::model_dir();
        if !model_ready(&dir) {
            log::line("voice model not found: download starts");
            if let Some(wake) = shared.wake.get() {
                wake();
            }
            if let Err(e) = download_and_unpack(&shared, &dir) {
                log::line(&format!("voice setup failed: {e}"));
                shared.st.lock().unwrap().setup = Setup::Failed(e);
                return;
            }
            log::line("voice model is ready");
        }
        shared.st.lock().unwrap().setup = Setup::Idle;
        player::spawn_workers(shared);
    });
}

fn set(shared: &Shared, setup: Setup) {
    shared.st.lock().unwrap().setup = setup;
}

/// Reads the download and reports the progress of the unpack.
struct Counted<'a, R> {
    inner: R,
    done: u64,
    shared: &'a Shared,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buffer)?;
        let before = self.done >> 20;
        self.done += n as u64;
        if self.done >> 20 != before {
            set(self.shared, Setup::Unpacking { done: self.done, total: ARCHIVE_BYTES });
        }
        Ok(n)
    }
}

fn download_and_unpack(shared: &Shared, model_dir: &Path) -> Result<(), String> {
    let data_dir = model_dir.parent().ok_or("No data folder")?;
    std::fs::create_dir_all(data_dir).map_err(|e| format!("Cannot make {}: {e}", data_dir.display()))?;
    let part = data_dir.join("voice-download.part");
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);

    // 1. Download. A stopped download continues where it stopped.
    if size(&part) > ARCHIVE_BYTES {
        let _ = std::fs::remove_file(&part);
    }
    if size(&part) != ARCHIVE_BYTES {
        let mut child = Command::new(system_tool("curl.exe"))
            .args(["-L", "--fail", "--silent", "--show-error", "--retry", "3", "-C", "-", "-o"])
            .arg(&part)
            .arg(URL)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Cannot start curl.exe: {e}"))?;
        let status = loop {
            set(shared, Setup::Downloading { done: size(&part), total: ARCHIVE_BYTES });
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(250)),
                Err(e) => return Err(format!("The download failed: {e}")),
            }
        };
        if !status.success() {
            let mut message = String::new();
            if let Some(mut err) = child.stderr.take() {
                let _ = err.read_to_string(&mut message);
            }
            return Err(format!("The download failed. {}", message.trim()));
        }
    }

    // 2. Check that the file is the one that this program expects.
    set(shared, Setup::Checking);
    let mut file = std::fs::File::open(&part).map_err(|e| format!("Cannot read the download: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buffer).map_err(|e| format!("Cannot read the download: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    drop(file);
    let hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if hash != ARCHIVE_SHA256 {
        let _ = std::fs::remove_file(&part);
        return Err("The downloaded file is not correct. Try again.".into());
    }

    // 3. Unpack.
    set(shared, Setup::Unpacking { done: 0, total: ARCHIVE_BYTES });
    let file = std::fs::File::open(&part).map_err(|e| format!("Cannot read the download: {e}"))?;
    let counted = Counted { inner: std::io::BufReader::with_capacity(1 << 20, file), done: 0, shared };
    let mut archive = tar::Archive::new(bzip2::read::BzDecoder::new(counted));
    archive
        .unpack(data_dir)
        .map_err(|e| format!("Cannot unpack the voice. {e}"))?;
    if !model_ready(model_dir) {
        return Err("Cannot unpack the voice. Files are missing after the unpack.".into());
    }
    let _ = std::fs::remove_file(&part);
    Ok(())
}
