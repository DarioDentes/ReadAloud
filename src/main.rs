#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod icon;
mod install;
mod keys;
mod log;
mod player;
mod settings;
mod setup;
mod tts;
mod winui;

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::w;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, RECT};
use windows::Win32::System::Threading::{AttachThreadInput, CreateMutexW, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
    SystemParametersInfoW, SPI_GETWORKAREA,
};

use player::{Setup, Shared, SR};

const HOTKEY_NAME: &str = "Left Win + Left Alt";

static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);

/// Set by other threads. The window thread then shows the panel.
static WANT_SHOW: AtomicBool = AtomicBool::new(false);

fn show_panel(ctx: &egui::Context) {
    WANT_SHOW.store(true, Ordering::Relaxed);
    ctx.request_repaint();
}

/// Gives the keyboard focus to the panel. Windows refuses a plain request
/// from a background program, so join the input of the foreground thread.
fn focus_panel() {
    unsafe {
        let panel = HWND(PANEL_HWND.load(Ordering::Relaxed) as *mut _);
        let foreground = GetForegroundWindow();
        let other = GetWindowThreadProcessId(foreground, None);
        let this = GetCurrentThreadId();
        let joined = other != 0 && other != this && AttachThreadInput(this, other, true).as_bool();
        let _ = BringWindowToTop(panel);
        let _ = SetForegroundWindow(panel);
        if joined {
            let _ = AttachThreadInput(this, other, false);
        }
    }
}

fn main() -> eframe::Result {
    // Test aid: "--selftest <file>" checks speech and speed change without sound.
    let args: Vec<String> = std::env::args().collect();
    let first_arg = args.get(1).map(String::as_str);
    if first_arg == Some("--selftest") {
        let text = std::fs::read_to_string(&args[2]).expect("text file");
        player::selftest(&text);
        return Ok(());
    }
    if first_arg == Some("--uninstall") {
        install::uninstall(false);
        return Ok(());
    }

    // A test copy does not install, and it can run beside the normal copy.
    if std::env::var_os("READALOUD_TEST_SHOW").is_none() {
        // First start from a download folder: offer the install.
        if install::maybe_install() {
            return Ok(());
        }
        // Only one copy of the program can run. A second start shows the panel.
        unsafe {
            let _mutex = CreateMutexW(None, true, w!("ReadAloud.SingleInstance"));
            if GetLastError() == ERROR_ALREADY_EXISTS {
                install::show_running();
                return Ok(());
            }
        }
    }

    log::init();
    let saved = settings::load();
    let shared = Shared::new();
    {
        let mut st = shared.st.lock().unwrap();
        st.voice = saved.voice;
        st.default_speed = saved.default_speed;
        st.speed = saved.default_speed;
    }
    setup::spawn(shared.clone());
    player::spawn_audio(shared.clone());

    // Optional: a text file to read at start.
    let just_installed = first_arg == Some("--installed");
    let start_text = args.get(1).and_then(|path| std::fs::read_to_string(path).ok());
    if let Some(text) = &start_text {
        shared.start(text);
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ReadAloud")
            .with_inner_size([700.0, 420.0])
            .with_min_inner_size([520.0, 260.0])
            .with_always_on_top()
            .with_icon(egui::IconData {
                rgba: icon::icon_rgba(64),
                width: 64,
                height: 64,
            })
            // The window library always shows the window after the first
            // frame. Start off-screen; `logic` then hides and places it.
            .with_position([-32000.0, -32000.0]),
        ..Default::default()
    };
    let start_visible = start_text.is_some() || just_installed;

    eframe::run_native(
        "ReadAloud",
        options,
        Box::new(move |cc| {
            if let Ok(handle) = cc.window_handle() {
                if let RawWindowHandle::Win32(win) = handle.as_raw() {
                    PANEL_HWND.store(win.hwnd.get(), Ordering::Relaxed);
                }
            }

            let ctx = cc.egui_ctx.clone();
            let ctx_wake = ctx.clone();
            let _ = shared.wake.set(Box::new(move || show_panel(&ctx_wake)));

            let for_text = shared.clone();
            let ctx_text = ctx.clone();
            let ctx_show = ctx.clone();
            winui::spawn(winui::Callbacks {
                on_text: Box::new(move |text| {
                    if text.trim().is_empty() {
                        let mut st = for_text.st.lock().unwrap();
                        if !st.active {
                            st.notice = "No selected text was found.".into();
                        }
                    } else {
                        log::line(&format!("read: {} characters", text.chars().count()));
                        for_text.start(&text);
                    }
                    show_panel(&ctx_text);
                }),
                show_panel: Box::new(move || show_panel(&ctx_show)),
                panel_hwnd: PANEL_HWND.load(Ordering::Relaxed),
            });

            // Test aid: start a reading from the hidden state.
            if let Ok(path) = std::env::var("READALOUD_TEST_SHOW") {
                let shared = shared.clone();
                let ctx = cc.egui_ctx.clone();
                std::thread::spawn(move || {
                    let delay = std::env::var("READALOUD_TEST_DELAY_MS")
                        .ok()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(2000);
                    std::thread::sleep(Duration::from_millis(delay));
                    shared.start(&std::fs::read_to_string(path).unwrap_or_default());
                    shared.st.lock().unwrap().paused =
                        std::env::var_os("READALOUD_TEST_MUTE").is_none();
                    show_panel(&ctx);
                });
            }

            Ok(Box::new(ReaderPanel {
                shared,
                start_visible,
                frames: 0,
                started: std::time::Instant::now(),
                session: u64::MAX,
                texts: Vec::new(),
                shown_sentence: usize::MAX,
                // Test aid: start on the options screen.
                options: std::env::var_os("READALOUD_TEST_OPTIONS").is_some(),
                capture: None,
                env: Vec::new(),
                env_stamp: (0, (0, 0), 0),
                bar_cols: 600,
            }))
        }),
    )
}

/// Bottom right corner of the work area, in egui points.
fn home_position(ctx: &egui::Context) -> egui::Pos2 {
    let mut area = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut area as *mut RECT as *mut _),
            Default::default(),
        );
    }
    let scale = ctx.pixels_per_point().max(0.5);
    egui::pos2(
        area.right as f32 / scale - 700.0 - 40.0,
        area.bottom as f32 / scale - 420.0 - 70.0,
    )
}

struct ReaderPanel {
    shared: Arc<Shared>,
    start_visible: bool,
    /// Counts the first frames, until the window is placed.
    frames: u32,
    started: std::time::Instant,
    /// Session of the cached sentence texts.
    session: u64,
    texts: Vec<(String, bool)>,
    shown_sentence: usize,
    /// The options screen shows in place of the text.
    options: bool,
    /// Row of the shortcut that waits for a key.
    capture: Option<usize>,
    /// Loudness along the text, for the progress bar.
    env: Vec<u8>,
    env_stamp: (u64, (u64, usize), usize),
    bar_cols: usize,
}

fn clock(samples: f64) -> String {
    let secs = (samples / SR as f64) as u64;
    format!("{}:{:02}", secs / 60, secs % 60)
}

const TEST_SENTENCE: &str = "I can read your selected text at the speed that you choose.";

impl ReaderPanel {
    fn close(&mut self, ctx: &egui::Context) {
        self.shared.stop();
        self.options = false;
        self.capture = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    /// Progress bar: the position in the text, with the loudness as a shadow.
    /// Returns the part of the text (0.0 to 1.0) that the user clicked.
    fn progress_bar(&mut self, ui: &mut egui::Ui, progress: f32, active: bool) -> Option<f32> {
        let size = egui::vec2(ui.available_width(), 30.0);
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
        self.bar_cols = (rect.width() as usize).max(1);
        let painter = ui.painter_at(rect);
        let visuals = ui.visuals();
        painter.rect_filled(rect, 4.0, visuals.extreme_bg_color);
        let played_x = rect.left() + rect.width() * progress.clamp(0.0, 1.0);
        if active {
            let played = egui::Rect::from_min_max(rect.min, egui::pos2(played_x, rect.bottom()));
            painter.rect_filled(played, 4.0, visuals.selection.bg_fill.gamma_multiply(0.55));
        }
        // Loudness shadow.
        let peak = self.env.iter().copied().max().unwrap_or(0).max(40) as f32;
        let center = rect.center().y;
        let half = rect.height() / 2.0 - 3.0;
        let step = rect.width() / self.env.len().max(1) as f32;
        let before = visuals.strong_text_color().gamma_multiply(0.8);
        let after = visuals.text_color().gamma_multiply(0.35);
        for (i, v) in self.env.iter().enumerate() {
            if *v == 0 {
                continue;
            }
            let x = rect.left() + (i as f32 + 0.5) * step;
            let h = (*v as f32 / peak * half).max(0.5);
            let color = if x < played_x { before } else { after };
            painter.line_segment(
                [egui::pos2(x, center - h), egui::pos2(x, center + h)],
                egui::Stroke::new(step.max(1.0), color),
            );
        }
        if active {
            painter.line_segment(
                [egui::pos2(played_x, rect.top()), egui::pos2(played_x, rect.bottom())],
                egui::Stroke::new(2.0, visuals.strong_text_color()),
            );
        }
        if active && (response.clicked() || response.drag_stopped()) {
            let pointer = ui.ctx().input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
            return pointer.map(|p| ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0));
        }
        None
    }
}

impl eframe::App for ReaderPanel {
    /// Runs also while the panel is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.frames < 2 {
            self.frames += 1;
            if self.frames < 2 {
                ctx.request_repaint();
                return;
            }
            let st = self.shared.st.lock().unwrap();
            let keep_visible =
                self.start_visible || !st.engine_error.is_empty() || st.setup != Setup::Idle;
            drop(st);
            if !keep_visible {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(home_position(ctx)));
        }
        if WANT_SHOW.swap(false, Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            focus_panel();
        }
        // The close button hides the panel. The program stays in the tray.
        if ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close(ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        let mut cfg = settings::get();
        let mut cfg_changed = false;

        // A shortcut on the options screen waits for its new key.
        if let Some(row) = self.capture {
            let key = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key { key, pressed: true, .. } => Some(*key),
                    _ => None,
                })
            });
            if let Some(key) = key {
                if let Some(binding) = cfg.keys.get_mut(row) {
                    binding.key = key;
                    cfg_changed = true;
                }
                self.capture = None;
                // No button must also use this key press.
                ctx.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { .. })));
            }
        } else if self.options && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.options = false;
        }

        // Take a short snapshot of the state. Do not hold the lock while drawing.
        let mut st = self.shared.st.lock().unwrap();
        // Shortcut keys. They are off while the options screen shows.
        if !self.options {
            let mut used: Vec<egui::Key> = Vec::new();
            let mut close = false;
            for binding in &cfg.keys {
                if used.contains(&binding.key) {
                    continue;
                }
                if ctx.input(|i| i.key_pressed(binding.key)) {
                    used.push(binding.key);
                    close |= keys::apply(&mut st, binding.action);
                }
            }
            if close {
                drop(st);
                self.close(ctx);
                return;
            }
        }
        if st.session != self.session {
            self.session = st.session;
            self.texts = st
                .sentences
                .iter()
                .map(|s| (s.text.clone(), s.line_end))
                .collect();
            self.shown_sentence = usize::MAX;
        }
        let stamp = (st.session, st.audio_stamp(), self.bar_cols);
        if stamp != self.env_stamp {
            self.env_stamp = stamp;
            self.env = st.envelope(self.bar_cols);
        }
        let active = st.active;
        let current = st.current_sentence();
        let pos = st.pos;
        let total = st.pcm.len() as f64;
        let percent = st.percent();
        let progress = st.progress() as f32;
        let synth_done = st.synth_done();
        let speed = st.speed;
        let paused = st.paused;
        let finished = st.finished;
        let buffering = st.buffering;
        let engines_ready = st.engines_ready;
        let voice = st.voice;
        let setup = st.setup.clone();
        let notice = if st.engine_error.is_empty() {
            st.notice.clone()
        } else {
            format!("{} See {}", st.engine_error, log::path().display())
        };
        drop(st);
        self.shared.cv.notify_all();

        let mut toggle_pause = false;
        let mut restart = false;
        let mut speed_steps = 0;
        let mut jump_to: Option<usize> = None;
        let mut bar_jump: Option<f32> = None;
        let mut new_voice: Option<i32> = None;
        let mut test_voice = false;
        let mut autostart = install::autostart_enabled();
        let autostart_before = autostart;
        let mut retry_setup = false;
        let mut quit = false;

        egui::Panel::top("controls").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let label = if paused { "Play" } else { "Pause" };
                if ui.add_enabled(active, egui::Button::new(label)).clicked() {
                    toggle_pause = true;
                }
                if ui
                    .add_enabled(active, egui::Button::new("Restart"))
                    .on_hover_text("Read again from the start")
                    .clicked()
                {
                    restart = true;
                }
                ui.separator();
                if ui.button("-").clicked() {
                    speed_steps -= 1;
                }
                ui.label(egui::RichText::new(format!("{speed:.2}x")).strong().monospace());
                if ui.button("+").clicked() {
                    speed_steps += 1;
                }
                ui.separator();
                let plus = if synth_done { "" } else { "+" };
                ui.label(
                    egui::RichText::new(format!(
                        "{} / {}{}   {:>3}%",
                        clock(pos.min(total)),
                        clock(total),
                        plus,
                        percent
                    ))
                    .monospace(),
                );
                ui.separator();
                let loading = format!(
                    "Loading the voice... {:.0} s",
                    self.started.elapsed().as_secs_f32()
                );
                let hint = format!("Select text, then press {HOTKEY_NAME}.");
                let status = if setup != Setup::Idle {
                    ""
                } else if engines_ready == 0 {
                    loading.as_str()
                } else if !active {
                    hint.as_str()
                } else if finished {
                    "End of text."
                } else if paused {
                    "Paused."
                } else if buffering {
                    "Making audio..."
                } else {
                    ""
                };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if self.options { "Back to the text" } else { "Help and options" };
                    if ui.button(label).clicked() {
                        self.options = !self.options;
                        self.capture = None;
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(status).truncate());
                    });
                });
            });
            ui.add_space(2.0);
            bar_jump = self.progress_bar(ui, progress, active);
            if !notice.is_empty() {
                ui.colored_label(ui.visuals().warn_fg_color, &notice);
            }
            // First start: the voice model download.
            match &setup {
                Setup::Idle => {}
                Setup::Downloading { done, total } => {
                    let mb = |bytes: &u64| *bytes as f32 / 1_048_576.0;
                    ui.label(format!(
                        "First start: downloading the voice. {:.0} of {:.0} MB",
                        mb(done),
                        mb(total)
                    ));
                    ui.add(
                        egui::ProgressBar::new(*done as f32 / (*total).max(1) as f32)
                            .show_percentage(),
                    );
                }
                Setup::Checking => {
                    ui.label("Checking the download...");
                    ui.add(egui::ProgressBar::new(1.0));
                }
                Setup::Unpacking { done, total } => {
                    ui.label("Unpacking the voice. This takes about one minute.");
                    ui.add(
                        egui::ProgressBar::new(*done as f32 / (*total).max(1) as f32)
                            .show_percentage(),
                    );
                }
                Setup::Failed(error) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                    if ui.button("Try again").clicked() {
                        retry_setup = true;
                    }
                }
            }
            ui.add_space(4.0);
        });

        let show_options = self.options;
        egui::CentralPanel::default().show(ui, |ui| {
            if show_options {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Full text size on this screen.
                        for font in ui.style_mut().text_styles.values_mut() {
                            font.size = font.size.max(16.0);
                        }
                        ui.spacing_mut().item_spacing.y = 8.0;
                        ui.spacing_mut().interact_size.y = 26.0;

                        ui.heading("How to start a reading");
                        ui.label(format!(
                            "1. Select text in any program.\n\
                             2. Press {HOTKEY_NAME} together, then release them.\n\
                             Or click the Read button. It shows for 3 seconds after you select text with the mouse."
                        ));
                        ui.label(
                            "In the panel: click a sentence to go to it. Click the progress bar to go to that part of the text.",
                        );
                        ui.separator();

                        ui.heading("Voice and speed");
                        ui.horizontal(|ui| {
                            ui.label("Voice:");
                            egui::ComboBox::from_id_salt("voice")
                                .selected_text(tts::voice_name(voice))
                                .width(240.0)
                                .height(300.0)
                                .show_ui(ui, |ui| {
                                    for (id, name) in tts::VOICES {
                                        if ui.selectable_label(*id == voice, *name).clicked() {
                                            new_voice = Some(*id);
                                        }
                                    }
                                });
                            if ui
                                .button("Test")
                                .on_hover_text("Read a short sample with this voice")
                                .clicked()
                            {
                                test_voice = true;
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Default speed:");
                            let mut value = cfg.default_speed;
                            ui.add(
                                egui::DragValue::new(&mut value)
                                    .range(player::SPEED_MIN..=player::SPEED_MAX)
                                    .speed(0.02)
                                    .fixed_decimals(2)
                                    .suffix("x"),
                            );
                            let value = ((value / player::SPEED_STEP).round() * player::SPEED_STEP)
                                .clamp(player::SPEED_MIN, player::SPEED_MAX);
                            if value != cfg.default_speed {
                                cfg.default_speed = value;
                                cfg_changed = true;
                            }
                            ui.label("Each reading starts at this speed.");
                        });
                        ui.separator();

                        ui.heading("Program");
                        if ui
                            .checkbox(&mut cfg.read_button, "Show the Read button after a selection with the mouse")
                            .changed()
                        {
                            cfg_changed = true;
                        }
                        ui.checkbox(&mut autostart, "Start with Windows");
                        ui.separator();

                        let keys_heading = ui.heading("Keys in the panel");
                        // Test aid: show the key table.
                        if std::env::var("READALOUD_TEST_OPTIONS").as_deref() == Ok("keys") {
                            keys_heading.scroll_to_me(Some(egui::Align::TOP));
                        }
                        ui.label(
                            "To change a key: click the key button, then press the new key. \
                             The keys do not operate while this screen shows.",
                        );
                        let mut remove = None;
                        egui::Grid::new("keys")
                            .num_columns(5)
                            .spacing([12.0, 6.0])
                            .show(ui, |ui| {
                                let all: Vec<egui::Key> = cfg.keys.iter().map(|b| b.key).collect();
                                for (row, binding) in cfg.keys.iter_mut().enumerate() {
                                    let capturing = self.capture == Some(row);
                                    let label = if capturing {
                                        "Press a key..."
                                    } else {
                                        binding.key.name()
                                    };
                                    let button = egui::Button::new(label).selected(capturing);
                                    if ui.add_sized([120.0, 26.0], button).clicked() {
                                        self.capture = if capturing { None } else { Some(row) };
                                    }
                                    let mut kind = binding.action.kind();
                                    egui::ComboBox::from_id_salt(("kind", row))
                                        .width(270.0)
                                        .height(400.0)
                                        .selected_text(keys::KINDS[kind].1)
                                        .show_ui(ui, |ui| {
                                            for (k, (_, name)) in keys::KINDS.iter().enumerate() {
                                                ui.selectable_value(&mut kind, k, *name);
                                            }
                                        });
                                    if kind != binding.action.kind() {
                                        if let Some(action) = keys::Action::from_kind(kind, None) {
                                            binding.action = action;
                                            cfg_changed = true;
                                        }
                                    }
                                    match binding.action.value_edit() {
                                        Some(edit) => {
                                            let drag = egui::DragValue::new(edit.value)
                                                .range(edit.min..=edit.max)
                                                .speed(edit.step * 0.2)
                                                .fixed_decimals(edit.decimals)
                                                .suffix(edit.unit);
                                            if ui.add(drag).changed() {
                                                cfg_changed = true;
                                            }
                                        }
                                        None => {
                                            ui.label("");
                                        }
                                    }
                                    if ui.button("Remove").clicked() {
                                        remove = Some(row);
                                    }
                                    if all[..row].contains(&all[row]) {
                                        ui.colored_label(
                                            ui.visuals().warn_fg_color,
                                            "This key is in use above.",
                                        );
                                    }
                                    ui.end_row();
                                }
                            });
                        if let Some(row) = remove {
                            cfg.keys.remove(row);
                            self.capture = None;
                            cfg_changed = true;
                        }
                        ui.horizontal(|ui| {
                            if ui.button("Add a shortcut").clicked() {
                                cfg.keys.push(keys::Binding {
                                    key: egui::Key::F1,
                                    action: keys::Action::Forward(30.0),
                                });
                                self.capture = Some(cfg.keys.len() - 1);
                                cfg_changed = true;
                            }
                            if ui.button("Set all keys to the defaults").clicked() {
                                cfg.keys = keys::defaults();
                                self.capture = None;
                                cfg_changed = true;
                            }
                        });
                        ui.separator();
                        if ui
                            .button("Quit ReadAloud")
                            .on_hover_text("Stops the program. The hotkey does not operate until you start it again.")
                            .clicked()
                        {
                            quit = true;
                        }
                        ui.add_space(8.0);
                    });
                return;
            }

            let scroll_now = active && current != self.shown_sentence;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let highlight = ui.visuals().selection.bg_fill;
                        let strong = ui.visuals().strong_text_color();
                        for (i, (text, line_end)) in self.texts.iter().enumerate() {
                            let mut rich = egui::RichText::new(format!("{text} ")).size(17.0);
                            if i == current && !finished {
                                rich = rich.background_color(highlight).color(strong);
                            }
                            let response =
                                ui.add(egui::Label::new(rich).sense(egui::Sense::click()));
                            if response.clicked() {
                                jump_to = Some(i);
                            }
                            if i == current && scroll_now {
                                response.scroll_to_me(Some(egui::Align::Center));
                            }
                            if *line_end {
                                ui.end_row();
                            }
                        }
                    });
                });
            if scroll_now {
                self.shown_sentence = current;
            }
        });

        if cfg_changed {
            let default_speed = cfg.default_speed;
            settings::update(|s| {
                s.read_button = cfg.read_button;
                s.default_speed = cfg.default_speed;
                s.keys = cfg.keys.clone();
            });
            self.shared.st.lock().unwrap().default_speed = default_speed;
        }
        if autostart != autostart_before {
            install::set_autostart(autostart);
        }
        if retry_setup {
            self.shared.st.lock().unwrap().setup = Setup::Idle;
            setup::spawn(self.shared.clone());
        }
        if let Some(v) = new_voice {
            settings::update(|s| s.voice = v);
        }
        if test_voice {
            let v = new_voice.unwrap_or(voice);
            let name = tts::voice_name(v).split(" - ").next().unwrap_or("");
            self.shared.st.lock().unwrap().voice = v;
            self.shared
                .start(&format!("Hello. This is the voice {name}. {TEST_SENTENCE}"));
        } else if toggle_pause
            || restart
            || speed_steps != 0
            || jump_to.is_some()
            || bar_jump.is_some()
            || new_voice.is_some()
        {
            let mut st = self.shared.st.lock().unwrap();
            if toggle_pause {
                st.paused = !st.paused;
            }
            if restart {
                st.jump_to_sentence(0);
            }
            if speed_steps != 0 {
                st.change_speed(speed_steps);
            }
            if let Some(index) = jump_to {
                st.jump_to_sentence(index);
            }
            if let Some(part) = bar_jump {
                st.jump_to_fraction(part as f64);
            }
            if let Some(v) = new_voice {
                // The new voice starts at the current sentence.
                st.voice = v;
                if st.active {
                    let here = st.current_sentence();
                    st.rebase(here);
                }
            }
            drop(st);
            self.shared.cv.notify_all();
        }
        if quit {
            self.shared.stop();
            winui::quit();
        }
        if active {
            ctx.request_repaint_after(Duration::from_millis(60));
        } else if setup != Setup::Idle || engines_ready == 0 {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }
}
