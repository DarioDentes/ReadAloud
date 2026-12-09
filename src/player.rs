//! Reading state, speech jobs, and playback with live speed change.
//!
//! Speech is made at normal speed into one PCM buffer. Playback reads that
//! buffer through a WSOLA time-stretch, which changes the speed and keeps the
//! pitch. All positions are in samples of the normal-speed audio.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::tts::{self, Engine};

pub const SR: usize = tts::SAMPLE_RATE as usize;

/// WSOLA frame, output hop and search range, in samples.
const FRAME: usize = 600; // 25 ms
const HOP: usize = FRAME / 2;
const SEARCH: usize = 192; // 8 ms

pub const SPEED_MIN: f32 = 0.5;
pub const SPEED_MAX: f32 = 4.0;
pub const SPEED_STEP: f32 = 0.25;
pub const SPEED_DEFAULT: f32 = 2.0;

/// Speech jobs and threads for each job.
const WORKERS: usize = 2;
const THREADS_PER_WORKER: i32 = 4;
/// Speech jobs stop when this much audio is ready ahead of the position.
const MAX_AHEAD: usize = 15 * 60 * SR;
const GAP_SENTENCE: usize = SR / 10;
const GAP_PARAGRAPH: usize = SR * 3 / 10;

pub struct Sentence {
    pub text: String,
    /// Start in the PCM buffer. `None` until the audio is made.
    pub start: Option<usize>,
    pub line_end: bool,
    /// Characters of text before this sentence.
    pub char_start: usize,
    /// Loudness of the audio, one value for each 50 ms.
    pub env: Vec<u8>,
}

/// Samples for each loudness value.
const ENV_BIN: usize = SR / 20;

/// State of the voice model setup at the first start.
#[derive(Clone, PartialEq)]
pub enum Setup {
    Idle,
    Downloading { done: u64, total: u64 },
    Checking,
    Unpacking { done: u64, total: u64 },
    Failed(String),
}

pub struct State {
    pub setup: Setup,
    /// Changes for each new reading and for each stop.
    pub session: u64,
    /// Changes each time the speech jobs must start again.
    epoch: u64,
    /// First sentence that has audio in the PCM buffer.
    pub base: usize,
    pub total_chars: usize,
    pub active: bool,
    pub sentences: Vec<Sentence>,
    results: Vec<Option<Vec<f32>>>,
    next_claim: usize,
    appended: usize,
    pub pcm: Vec<f32>,
    pub pos: f64,
    pub speed: f32,
    /// Speed at the start of each reading. The user sets it.
    pub default_speed: f32,
    pub paused: bool,
    pub finished: bool,
    pub buffering: bool,
    prev: Option<usize>,
    tail: [f32; HOP],
    pub engines_ready: usize,
    pub notice: String,
    /// Voice load error. A new reading does not clear it.
    pub engine_error: String,
    pub voice: i32,
}

pub struct Shared {
    pub st: Mutex<State>,
    pub cv: Condvar,
    /// Shows the panel. The window code sets it.
    pub wake: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl Shared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            st: Mutex::new(State {
                setup: Setup::Idle,
                session: 0,
                epoch: 0,
                base: 0,
                total_chars: 0,
                active: false,
                sentences: Vec::new(),
                results: Vec::new(),
                next_claim: 0,
                appended: 0,
                pcm: Vec::new(),
                pos: 0.0,
                speed: SPEED_DEFAULT,
                default_speed: SPEED_DEFAULT,
                paused: false,
                finished: false,
                buffering: false,
                prev: None,
                tail: [0.0; HOP],
                engines_ready: 0,
                notice: String::new(),
                engine_error: String::new(),
                voice: 3, // af_heart
            }),
            cv: Condvar::new(),
            wake: std::sync::OnceLock::new(),
        })
    }

    /// Starts a new reading. It replaces the current one.
    pub fn start(&self, text: &str) {
        let mut st = self.st.lock().unwrap();
        st.session += 1;
        st.epoch += 1;
        st.base = 0;
        st.active = true;
        st.sentences = split_sentences(text);
        st.total_chars = st.sentences.last().map_or(0, |s| s.char_start + s.text.chars().count());
        st.results = st.sentences.iter().map(|_| None).collect();
        st.next_claim = 0;
        st.appended = 0;
        st.pcm.clear();
        st.pos = 0.0;
        st.speed = st.default_speed;
        st.paused = false;
        st.finished = false;
        st.buffering = false;
        st.prev = None;
        st.tail = [0.0; HOP];
        st.notice.clear();
        self.cv.notify_all();
    }

    pub fn stop(&self) {
        let mut st = self.st.lock().unwrap();
        st.session += 1;
        st.epoch += 1;
        st.active = false;
        st.sentences.clear();
        st.results.clear();
        st.pcm = Vec::new();
        self.cv.notify_all();
    }
}

impl State {
    pub fn synth_done(&self) -> bool {
        self.appended >= self.sentences.len()
    }

    pub fn current_sentence(&self) -> usize {
        let p = self.pos as usize;
        let mut cur = self.base.min(self.sentences.len().saturating_sub(1));
        for i in self.base..self.sentences.len() {
            match self.sentences[i].start {
                Some(start) if start <= p => cur = i,
                _ => break,
            }
        }
        cur
    }

    /// Makes the speech jobs start again at sentence irst.
    /// The audio of all other sentences is discarded.
    pub fn rebase(&mut self, first: usize) {
        self.epoch += 1;
        self.base = first.min(self.sentences.len());
        self.next_claim = self.base;
        self.appended = self.base;
        for r in self.results.iter_mut() {
            *r = None;
        }
        for s in self.sentences.iter_mut() {
            s.start = None;
            s.env.clear();
        }
        self.pcm.clear();
        self.pos = 0.0;
        self.prev = None;
        self.tail = [0.0; HOP];
        self.finished = false;
    }

    pub fn jump_to_sentence(&mut self, index: usize) {
        match self.sentences.get(index).map(|s| s.start) {
            Some(Some(start)) => self.seek_to(start as f64),
            Some(None) => self.rebase(index),
            None => {}
        }
    }

    /// Jumps to the sentence at raction (0.0 to 1.0) of the text.
    pub fn jump_to_fraction(&mut self, fraction: f64) {
        let target = (self.total_chars as f64 * fraction) as usize;
        let index = self
            .sentences
            .iter()
            .rposition(|s| s.char_start <= target)
            .unwrap_or(0);
        self.jump_to_sentence(index);
    }

    /// Position in the text, 0 to 100.
    pub fn percent(&self) -> u32 {
        if self.total_chars == 0 {
            return 0;
        }
        if self.finished {
            return 100;
        }
        let chars = self.sentences.get(self.current_sentence()).map_or(0, |s| s.char_start);
        (chars * 100 / self.total_chars) as u32
    }

    /// Characters of sentence `i`, with the space after it.
    fn sentence_chars(&self, i: usize) -> usize {
        let end = self.sentences.get(i + 1).map_or(self.total_chars, |n| n.char_start);
        end.saturating_sub(self.sentences[i].char_start).max(1)
    }

    /// Position in the text, 0.0 to 1.0, with the position in the sentence.
    pub fn progress(&self) -> f64 {
        if self.total_chars == 0 {
            return 0.0;
        }
        if self.finished {
            return 1.0;
        }
        let i = self.current_sentence();
        let Some(s) = self.sentences.get(i) else { return 0.0 };
        let part = match s.start {
            Some(start) => {
                let end = self.sentences.get(i + 1).and_then(|n| n.start).unwrap_or(self.pcm.len());
                if end > start {
                    ((self.pos - start as f64) / (end - start) as f64).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            None => 0.0,
        };
        let chars = s.char_start as f64 + part * self.sentence_chars(i) as f64;
        (chars / self.total_chars as f64).clamp(0.0, 1.0)
    }

    /// Changes when the audio in the buffer changes.
    pub fn audio_stamp(&self) -> (u64, usize) {
        (self.epoch, self.appended)
    }

    /// Loudness along the text, one value for each of `n` columns.
    /// Text that has no audio gives 0.
    pub fn envelope(&self, n: usize) -> Vec<u8> {
        let mut out = vec![0u8; n];
        if self.total_chars == 0 || n == 0 {
            return out;
        }
        let per_col = self.total_chars as f64 / n as f64;
        for (i, s) in self.sentences.iter().enumerate() {
            if s.start.is_none() || s.env.is_empty() {
                continue;
            }
            let chars = self.sentence_chars(i) as f64;
            let first = (s.char_start as f64 / per_col) as usize;
            let last = (((s.char_start as f64 + chars) / per_col).ceil() as usize).min(n);
            for col in first..last {
                // The part of this sentence that the column covers.
                let a = ((col as f64 * per_col - s.char_start as f64) / chars).clamp(0.0, 1.0);
                let b = (((col + 1) as f64 * per_col - s.char_start as f64) / chars).clamp(0.0, 1.0);
                let lo = ((a * s.env.len() as f64) as usize).min(s.env.len() - 1);
                let hi = ((b * s.env.len() as f64).ceil() as usize).clamp(lo + 1, s.env.len());
                let peak = s.env[lo..hi].iter().copied().max().unwrap_or(0);
                out[col] = out[col].max(peak);
            }
        }
        out
    }

    pub fn seek_to(&mut self, sample: f64) {
        let mut target = sample.max(0.0);
        if self.synth_done() {
            target = target.min(self.pcm.len() as f64);
        }
        self.pos = target;
        self.prev = None;
        self.tail = [0.0; HOP];
        self.finished = false;
    }

    pub fn seek_by(&mut self, seconds: f64) {
        // A step back at the start of the buffer goes to the sentence before.
        if seconds < 0.0 && self.base > 0 && self.pos < 0.3 * SR as f64 {
            self.rebase(self.base - 1);
            return;
        }
        self.seek_to(self.pos + seconds * SR as f64);
    }

    pub fn change_speed(&mut self, steps: i32) {
        let s = self.speed + steps as f32 * SPEED_STEP;
        self.speed = (s / SPEED_STEP).round() * SPEED_STEP;
        self.speed = self.speed.clamp(SPEED_MIN, SPEED_MAX);
    }

    /// Moves finished speech jobs into the PCM buffer, in text order.
    fn flush(&mut self) {
        while self.appended < self.sentences.len() {
            let Some(audio) = self.results[self.appended].take() else { break };
            let start = self.pcm.len();
            self.pcm.extend_from_slice(&audio);
            let s = &mut self.sentences[self.appended];
            s.start = Some(start);
            s.env = audio
                .chunks(ENV_BIN)
                .map(|c| {
                    let peak = c.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                    (peak * 255.0).min(255.0) as u8
                })
                .collect();
            let gap = if s.line_end { GAP_PARAGRAPH } else { GAP_SENTENCE };
            self.pcm.resize(self.pcm.len() + gap, 0.0);
            self.appended += 1;
        }
    }

    /// Makes one output hop at the current speed.
    fn render(&mut self, out: &mut [f32; HOP]) {
        out.fill(0.0);
        if !self.active || self.paused || self.finished {
            return;
        }
        let len = self.pcm.len();
        let p = self.pos as usize;
        if p + FRAME + SEARCH > len {
            if !self.synth_done() {
                self.buffering = true;
                return;
            }
            if p + FRAME > len {
                out.copy_from_slice(&self.tail);
                self.tail = [0.0; HOP];
                self.finished = true;
                return;
            }
        }
        self.buffering = false;

        let lo = p.saturating_sub(SEARCH);
        let hi = (p + SEARCH).min(len - FRAME);
        let chosen = match self.prev {
            Some(prev) => {
                let natural = prev + HOP;
                if natural >= lo && natural <= hi {
                    natural
                } else if natural + HOP <= len {
                    best_match(&self.pcm, natural, lo, hi)
                } else {
                    p.min(hi)
                }
            }
            None => p.min(hi),
        };

        let frame = &self.pcm[chosen..chosen + FRAME];
        for i in 0..HOP {
            let w = hann(i);
            out[i] = self.tail[i] + frame[i] * w;
            self.tail[i] = frame[i + HOP] * (1.0 - w);
        }
        self.prev = Some(chosen);
        self.pos += HOP as f64 * self.speed as f64;
    }
}

fn hann(i: usize) -> f32 {
    0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / FRAME as f32).cos()
}

/// Finds the start in `lo..=hi` whose audio is most like the audio at `natural`.
fn best_match(pcm: &[f32], natural: usize, lo: usize, hi: usize) -> usize {
    let target = &pcm[natural..natural + HOP];
    let mut best = lo;
    let mut best_score = f32::MIN;
    for c in lo..=hi {
        let cand = &pcm[c..c + HOP];
        let mut dot = 0.0f32;
        let mut energy = 1e-6f32;
        for i in 0..HOP {
            dot += cand[i] * target[i];
            energy += cand[i] * cand[i];
        }
        let score = dot / energy.sqrt();
        if score > best_score {
            best_score = score;
            best = c;
        }
    }
    best
}

/// Audio source for one reading. It ends when the reading is replaced or stopped.
pub struct Output {
    shared: Arc<Shared>,
    session: u64,
    buf: [f32; HOP],
    i: usize,
    /// 1.0, or 0.0 for the silent test.
    gain: f32,
}

impl Iterator for Output {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.i >= HOP {
            let mut st = self.shared.st.lock().unwrap();
            if st.session != self.session {
                return None;
            }
            st.render(&mut self.buf);
            self.i = 0;
        }
        let v = self.buf[self.i] * self.gain;
        self.i += 1;
        Some(v)
    }
}

impl rodio::Source for Output {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        1
    }
    fn sample_rate(&self) -> u32 {
        SR as u32
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Opens the default audio device for each reading and closes it afterwards.
pub fn spawn_audio(shared: Arc<Shared>) {
    std::thread::spawn(move || loop {
        let session = {
            let mut st = shared.st.lock().unwrap();
            while !st.active {
                st = shared.cv.wait(st).unwrap();
            }
            st.session
        };
        let stream = rodio::OutputStream::try_default();
        match &stream {
            Ok((_stream, handle)) => {
                let source = Output {
                    shared: shared.clone(),
                    session,
                    buf: [0.0; HOP],
                    i: HOP,
                    gain: if std::env::var_os("READALOUD_TEST_MUTE").is_some() { 0.0 } else { 1.0 },
                };
                if let Err(e) = handle.play_raw(source) {
                    shared.st.lock().unwrap().notice = format!("Audio error: {e}");
                }
            }
            Err(e) => shared.st.lock().unwrap().notice = format!("No audio device: {e}"),
        }
        let mut st = shared.st.lock().unwrap();
        while st.session == session {
            st = shared.cv.wait(st).unwrap();
        }
        drop(st);
        drop(stream);
    });
}

/// Starts the speech jobs. Each job has its own copy of the voice model.
pub fn spawn_workers(shared: Arc<Shared>) {
    for job in 0..WORKERS {
        let shared = shared.clone();
        std::thread::spawn(move || {
            // Load one model at a time, and try again after a failure.
            static LOAD: Mutex<()> = Mutex::new(());
            let mut engine = None;
            for attempt in 1..=3 {
                let _one = LOAD.lock().unwrap();
                let t = std::time::Instant::now();
                match Engine::load(&tts::model_dir(), THREADS_PER_WORKER) {
                    Ok(e) => {
                        crate::log::line(&format!(
                            "job {job}: voice loaded in {:.2} s (attempt {attempt})",
                            t.elapsed().as_secs_f32()
                        ));
                        engine = Some(e);
                        break;
                    }
                    Err(e) => {
                        crate::log::line(&format!("job {job}: load attempt {attempt} failed: {e}"));
                        shared.st.lock().unwrap().engine_error = e;
                    }
                }
            }
            let Some(engine) = engine else {
                // Show the error to the user.
                if let Some(wake) = shared.wake.get() {
                    wake();
                }
                return;
            };
            shared.st.lock().unwrap().engine_error.clear();
            shared.st.lock().unwrap().engines_ready += 1;
            loop {
                let (epoch, index, text, voice) = {
                    let mut st = shared.st.lock().unwrap();
                    loop {
                        let ahead = st.pcm.len().saturating_sub(st.pos as usize);
                        if st.active && st.next_claim < st.sentences.len() && ahead < MAX_AHEAD {
                            break;
                        }
                        st = shared
                            .cv
                            .wait_timeout(st, Duration::from_millis(250))
                            .unwrap()
                            .0;
                    }
                    let i = st.next_claim;
                    st.next_claim += 1;
                    (st.epoch, i, st.sentences[i].text.clone(), st.voice)
                };
                let audio = engine.speak(&text, voice);
                if audio.is_empty() {
                    crate::log::line(&format!("job {job}: no audio for sentence {index}"));
                }
                let mut st = shared.st.lock().unwrap();
                if st.epoch == epoch {
                    st.results[index] = Some(audio);
                    st.flush();
                }
            }
        });
    }
}

fn is_sentence_end(c: char) -> bool {
    matches!(c, '.' | '!' | '?')
}

/// Joins lines that a hard wrap broke, then splits the text into sentences.
fn split_sentences(text: &str) -> Vec<Sentence> {
    // 1. Paragraphs. A line end is a real break if the line is short, or ends
    //    a sentence, or an empty line follows.
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            if !current.is_empty() {
                paragraphs.push(std::mem::take(&mut current));
            }
            continue;
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(line);
        let last = line.chars().last().unwrap_or(' ');
        if line.chars().count() < 60 || is_sentence_end(last) || last == ':' {
            paragraphs.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        paragraphs.push(current);
    }

    // 2. Sentences. Very short pieces stay with the next piece.
    let mut out = Vec::new();
    for para in paragraphs {
        let chars: Vec<char> = para.chars().collect();
        let mut piece = String::new();
        let mut count = 0usize;
        for (i, &c) in chars.iter().enumerate() {
            piece.push(c);
            count += 1;
            let next_space = chars.get(i + 1).map_or(true, |n| n.is_whitespace());
            let cut = next_space
                && ((is_sentence_end(c) && count >= 25)
                    || (matches!(c, ',' | ';' | ':') && count >= 300)
                    || (c.is_whitespace() && count >= 400));
            if cut {
                push_piece(&mut out, &mut piece);
                count = 0;
            }
        }
        push_piece(&mut out, &mut piece);
        if let Some(last) = out.last_mut() {
            last.line_end = true;
        }
    }
    let mut chars = 0;
    for s in out.iter_mut() {
        s.char_start = chars;
        chars += s.text.chars().count() + 1;
    }
    out
}

fn push_piece(out: &mut Vec<Sentence>, piece: &mut String) {
    let text = piece.trim();
    if text.chars().any(|c| c.is_alphanumeric()) {
        out.push(Sentence {
            text: text.to_string(),
            start: None,
            line_end: false,
            char_start: 0,
            env: Vec::new(),
        });
    }
    piece.clear();
}

/// Silent check of the speech jobs and the speed change. It prints numbers.
pub fn selftest(text: &str) {
    let shared = Shared::new();
    spawn_workers(shared.clone());
    let t0 = std::time::Instant::now();
    while shared.st.lock().unwrap().engines_ready < WORKERS {
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("models loaded in {:.2} s", t0.elapsed().as_secs_f32());
    shared.start(text);
    shared.st.lock().unwrap().paused = true;
    let t0 = std::time::Instant::now();
    let mut first = None;
    loop {
        let st = shared.st.lock().unwrap();
        if first.is_none() && st.appended > 0 {
            first = Some(t0.elapsed());
        }
        if st.synth_done() {
            break;
        }
        drop(st);
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut st = shared.st.lock().unwrap();
    let audio = st.pcm.len() as f32 / SR as f32;
    let took = t0.elapsed().as_secs_f32();
    println!(
        "{} sentences, {:.1} s audio made in {:.2} s = {:.1}x real time, first sentence after {:.2} s",
        st.sentences.len(),
        audio,
        took,
        audio / took,
        first.unwrap().as_secs_f32()
    );
    st.paused = false;
    for speed in [1.0f32, 0.5, 2.0, 2.75, 4.0] {
        st.seek_to(0.0);
        st.speed = speed;
        let mut hop = [0.0f32; HOP];
        let (mut n, mut sum, mut peak) = (0usize, 0.0f64, 0.0f32);
        let t = std::time::Instant::now();
        while !st.finished {
            st.render(&mut hop);
            n += HOP;
            for v in hop {
                sum += (v * v) as f64;
                peak = peak.max(v.abs());
            }
        }
        println!(
            "speed {:.2}: output {:.1} s (expected {:.1}), rms {:.4}, peak {:.2}, render cost {:.1} ms",
            speed,
            n as f32 / SR as f32,
            audio / speed,
            (sum / n as f64).sqrt(),
            peak,
            t.elapsed().as_secs_f32() * 1000.0
        );
    }

    // Start the jobs again at the middle sentence, as a jump to audio that does not exist does.
    let middle = st.sentences.len() / 2;
    st.rebase(middle);
    shared.cv.notify_all();
    let base = st.base;
    drop(st);
    let t = std::time::Instant::now();
    loop {
        let st = shared.st.lock().unwrap();
        if st.synth_done() {
            println!(
                "restart at the middle: base sentence {} of {}, {:.1} s audio made in {:.2} s, percent {}",
                base,
                st.sentences.len(),
                st.pcm.len() as f32 / SR as f32,
                t.elapsed().as_secs_f32(),
                st.percent()
            );
            break;
        }
        drop(st);
        std::thread::sleep(Duration::from_millis(5));
    }
}