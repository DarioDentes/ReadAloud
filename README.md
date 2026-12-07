# ReadAloud

ReadAloud reads selected text aloud, in any Windows program, with a natural voice.
You can change the reading speed while it reads, from 0.5x to 4.0x.

**[Download ReadAloud-setup.exe](../../releases/latest/download/ReadAloud-setup.exe)** (35 MB, Windows 10 and 11, 64-bit)

## Install

1. Download `ReadAloud-setup.exe` and start it.
2. Windows can show a blue box, "Windows protected your PC". Select **More info**, then **Run anyway**. The section "Is it safe?" tells why this box shows.
3. Answer **Yes** to the install question.
4. Wait for the voice download (350 MB, one time). The panel shows the progress.

ReadAloud then stays in the system tray, near the clock, and starts with Windows.

## Use

1. Select text in any program.
2. Press **Left Win + Left Alt** together, then release them.

You can also click the small **Read** button. It shows for 3 seconds after you select text with the mouse.

The panel shows the text and the position. Click a sentence to go to it. Click the progress bar to go to that part of the text.

### Keys in the panel

| Key | Function |
| --- | --- |
| Space | Pause or play |
| Q / W | Go back 3 seconds / go forward 2 seconds |
| Z / X | Go back 10 seconds / go forward 10 seconds |
| S / D | Slower / faster, in steps of 0.25x |
| G | Go to your default speed |
| A / F | Sentence before / next sentence |
| E | Repeat this sentence |
| R | Restart from the beginning |
| 0 to 9 | Go to 0 % to 90 % of the text |
| Esc | Stop and close the panel |

**Help and options** in the panel lets you change each key, the voice (28 English voices) and the default speed.

## Is it safe?

The setup file has no digital signature. A signature costs money each year, and this is a free hobby program. For that reason Windows shows the warning for each program that is new and not signed. The warning does not mean that Windows found a problem.

What ReadAloud does, and does not do:

- **The voice runs on your PC.** ReadAloud does not send your text to the internet.
- **One download only.** At the first start it downloads the voice model from the [sherpa-onnx project on GitHub](https://github.com/k2-fsa/sherpa-onnx/releases/tag/tts-models) and checks the file. After that it does not use the internet.
- **No administrator rights.** It installs for your user account only, in `%LOCALAPPDATA%\ReadAloud`.
- **No account, no advertising, no usage data.**
- **It watches the keyboard and the mouse** only to find the hotkey and the end of a text selection. It does not record keys.
- **It can use the clipboard.** Some programs do not give their selected text directly. For those, ReadAloud sends Ctrl+C, reads the clipboard, and then puts your previous clipboard text back.

To make sure that your download is the original file, compare its SHA-256 number with the number on the [release page](../../releases/latest). In PowerShell:

```powershell
Get-FileHash ReadAloud-setup.exe
```

## Remove

Right-click the ReadAloud icon in the system tray and select **Uninstall...**. You can also use Windows Settings, Apps, Installed apps. The uninstall removes the program, the voice and your settings.

## Build from the source code

1. Install [Rust](https://rustup.rs) with the MSVC toolchain.
2. Run `cargo build --release`.
3. The program is `target\release\readaloud.exe`. A file `portable.txt` in the same folder stops the install question.

## Licence

ReadAloud is free software under the GNU General Public License, version 3. See [LICENSE](LICENSE).

## Credits

- Developed by Claude, with guidance from Dario.
- Voice: [Kokoro](https://huggingface.co/hexgrad/Kokoro-82M) text-to-speech model (Apache 2.0 license).
- Speech engine: [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) with ONNX Runtime and eSpeak NG.
