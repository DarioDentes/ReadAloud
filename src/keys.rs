//! Shortcut keys of the panel. The user can change them on the options screen.

use eframe::egui::Key;

use crate::player::{State, SPEED_MAX, SPEED_MIN};

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Back(f32),
    Forward(f32),
    Slower(f32),
    Faster(f32),
    SetSpeed(f32),
    DefaultSpeed,
    PlayPause,
    Restart,
    PrevSentence,
    NextSentence,
    RepeatSentence,
    Percent(f32),
    Close,
}

/// Word in the settings file, and name on the options screen.
pub const KINDS: [(&str, &str); 13] = [
    ("back", "Go back"),
    ("forward", "Go forward"),
    ("slower", "Slower"),
    ("faster", "Faster"),
    ("speed", "Set the speed to"),
    ("default_speed", "Set the default speed"),
    ("pause", "Pause or play"),
    ("restart", "Restart from the beginning"),
    ("prev", "Sentence before"),
    ("next", "Next sentence"),
    ("repeat", "Repeat this sentence"),
    ("percent", "Jump to this part of the text"),
    ("close", "Stop and close the panel"),
];

/// How the options screen edits the number of an action.
pub struct ValueEdit<'a> {
    pub value: &'a mut f32,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub decimals: usize,
    pub unit: &'static str,
}

impl Action {
    pub fn kind(&self) -> usize {
        match self {
            Action::Back(_) => 0,
            Action::Forward(_) => 1,
            Action::Slower(_) => 2,
            Action::Faster(_) => 3,
            Action::SetSpeed(_) => 4,
            Action::DefaultSpeed => 5,
            Action::PlayPause => 6,
            Action::Restart => 7,
            Action::PrevSentence => 8,
            Action::NextSentence => 9,
            Action::RepeatSentence => 10,
            Action::Percent(_) => 11,
            Action::Close => 12,
        }
    }

    /// An action of this kind. `value` is `None` for the usual number.
    pub fn from_kind(kind: usize, value: Option<f32>) -> Option<Action> {
        Some(match kind {
            0 => Action::Back(value.unwrap_or(5.0).clamp(0.5, 3600.0)),
            1 => Action::Forward(value.unwrap_or(5.0).clamp(0.5, 3600.0)),
            2 => Action::Slower(value.unwrap_or(0.25).clamp(0.05, 2.0)),
            3 => Action::Faster(value.unwrap_or(0.25).clamp(0.05, 2.0)),
            4 => Action::SetSpeed(value.unwrap_or(1.0).clamp(SPEED_MIN, SPEED_MAX)),
            5 => Action::DefaultSpeed,
            6 => Action::PlayPause,
            7 => Action::Restart,
            8 => Action::PrevSentence,
            9 => Action::NextSentence,
            10 => Action::RepeatSentence,
            11 => Action::Percent(value.unwrap_or(50.0).clamp(0.0, 99.0)),
            12 => Action::Close,
            _ => return None,
        })
    }

    pub fn value_edit(&mut self) -> Option<ValueEdit<'_>> {
        let edit = |value, min, max, step, decimals, unit| {
            Some(ValueEdit { value, min, max, step, decimals, unit })
        };
        match self {
            Action::Back(v) | Action::Forward(v) => edit(v, 0.5, 3600.0, 0.5, 1, " s"),
            Action::Slower(v) | Action::Faster(v) => edit(v, 0.05, 2.0, 0.05, 2, "x"),
            Action::SetSpeed(v) => edit(v, SPEED_MIN, SPEED_MAX, 0.25, 2, "x"),
            Action::Percent(v) => edit(v, 0.0, 99.0, 1.0, 0, " %"),
            _ => None,
        }
    }

    fn value(mut self) -> Option<f32> {
        self.value_edit().map(|e| *e.value)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Binding {
    pub key: Key,
    pub action: Action,
}

pub fn defaults() -> Vec<Binding> {
    let mut list = vec![
        Binding { key: Key::Q, action: Action::Back(3.0) },
        Binding { key: Key::W, action: Action::Forward(2.0) },
        Binding { key: Key::Z, action: Action::Back(10.0) },
        Binding { key: Key::X, action: Action::Forward(10.0) },
        Binding { key: Key::S, action: Action::Slower(0.25) },
        Binding { key: Key::D, action: Action::Faster(0.25) },
        Binding { key: Key::G, action: Action::DefaultSpeed },
        Binding { key: Key::Space, action: Action::PlayPause },
        Binding { key: Key::R, action: Action::Restart },
        Binding { key: Key::A, action: Action::PrevSentence },
        Binding { key: Key::F, action: Action::NextSentence },
        Binding { key: Key::E, action: Action::RepeatSentence },
        Binding { key: Key::Escape, action: Action::Close },
    ];
    let digits = [
        Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4,
        Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9,
    ];
    for (i, key) in digits.into_iter().enumerate() {
        list.push(Binding { key, action: Action::Percent(i as f32 * 10.0) });
    }
    list
}

/// One line of the settings file, for example "Q back 3".
pub fn to_line(b: &Binding) -> String {
    let word = KINDS[b.action.kind()].0;
    match b.action.value() {
        Some(v) => format!("{} {} {}", b.key.name(), word, v),
        None => format!("{} {}", b.key.name(), word),
    }
}

pub fn from_line(line: &str) -> Option<Binding> {
    let mut parts = line.split_whitespace();
    let key = Key::from_name(parts.next()?)?;
    let word = parts.next()?;
    let kind = KINDS.iter().position(|(w, _)| *w == word)?;
    let value = parts.next().and_then(|v| v.parse::<f32>().ok());
    Some(Binding { key, action: Action::from_kind(kind, value)? })
}

/// Does the action. Returns `true` if the panel must close.
pub fn apply(st: &mut State, action: Action) -> bool {
    let set_speed = |st: &mut State, speed: f32| {
        st.speed = ((speed * 100.0).round() / 100.0).clamp(SPEED_MIN, SPEED_MAX);
    };
    match action {
        Action::Back(s) => st.seek_by(-(s as f64)),
        Action::Forward(s) => st.seek_by(s as f64),
        Action::Slower(d) => {
            let speed = st.speed - d;
            set_speed(st, speed)
        }
        Action::Faster(d) => {
            let speed = st.speed + d;
            set_speed(st, speed)
        }
        Action::SetSpeed(v) => set_speed(st, v),
        Action::DefaultSpeed => st.speed = st.default_speed,
        Action::PlayPause => st.paused = !st.paused,
        Action::Restart => st.jump_to_sentence(0),
        Action::PrevSentence => {
            let here = st.current_sentence();
            st.jump_to_sentence(here.saturating_sub(1));
        }
        Action::NextSentence => {
            let here = st.current_sentence();
            st.jump_to_sentence(here + 1);
        }
        Action::RepeatSentence => {
            let here = st.current_sentence();
            st.jump_to_sentence(here);
        }
        Action::Percent(p) => st.jump_to_fraction(p as f64 / 100.0),
        Action::Close => return true,
    }
    false
}
