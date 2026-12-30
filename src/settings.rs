//! Настройки: файл settings.json рядом со словарём, тексты на двух языках, темы.

use std::path::PathBuf;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use crate::{phrase, translate};
use crate::os::{self, EXTRA, KEYS, TRICKS};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Язык интерфейса: ru, en.
    pub ui: String,
    /// Язык речи: ru, en, uk.
    pub speech: String,
    #[cfg(windows)]
    pub follow_layout: bool,
    /// Клавиша из [`KEYS`] или [`EXTRA`].
    pub key: String,
    /// Нажать - начать, нажать ещё раз - закончить.
    pub toggle: bool,
    /// Убирать точку в конце.
    pub no_dot: bool,
    /// Убирать «эээ», паразитов и повторы.
    pub clean: bool,
    /// Писать известные названия латиницей: «в скайпе» - «в Skype».
    pub brands: bool,
    /// Выполнять голосовые команды: «новая строка», «удали последнее».
    pub commands: bool,
    /// Язык перевода из [`translate::LANGS`]; пусто - не переводить.
    pub translate: String,
    /// Переводить с одного нажатия, а с двух - нет.
    pub translate_always: bool,
    /// Чем исправлять раскладку последнего слова, из [`TRICKS`].
    pub fix: String,
    /// Исправлять раскладку самостоятельно, на лету.
    pub auto_fix: bool,
    /// Чем убирать последнюю вставку, из [`TRICKS`].
    pub undo: String,
    /// Особые правила для отдельных программ.
    pub apps: Vec<App>,
    /// auto, light, dark.
    pub theme: String,
    /// Плашка: light - чёрная с белым светом по краю, color - с цветным, wave - волна голоса.
    pub plate: String,
    /// Цвет света, волны и кнопок из [`accent`].
    pub accent: String,
    pub font: String,
    /// Размер плашки, проценты.
    pub size: u32,
    /// Плашка сверху экрана, а не снизу.
    pub top: bool,
    /// Идентификатор микрофона; пусто - выбранный в системе.
    pub mic: String,
    /// Сообщать о новых версиях.
    pub updates: bool,
    /// Обучение пройдено или пропущено.
    pub welcomed: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            ui: "ru".into(),
            speech: "ru".into(),
            #[cfg(windows)]
            follow_layout: false,
            key: KEYS[0].0.into(),
            toggle: false,
            no_dot: false,
            clean: true,
            brands: true,
            commands: true,
            translate: String::new(),
            translate_always: false,
            fix: "shift2".into(),
            auto_fix: false,
            undo: os::UNDO.into(),
            apps: Vec::new(),
            theme: "auto".into(),
            plate: "light".into(),
            accent: "coral".into(),
            font: os::FONT.into(),
            size: 100,
            top: false,
            mic: String::new(),
            updates: true,
            welcomed: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct App {
    pub name: String,
    /// Пусто - как обычно, dot - с точкой, nodot - без точки, chat - без точки и с маленькой буквы.
    pub style: String,
    /// Не исправлять здесь раскладку на лету.
    pub no_fix: bool,
}

/// Имя в файле, код в системе, подписи по-русски и по-английски.
pub type Key = (&'static str, u32, &'static str, &'static str);

pub type Color = (f32, f32, f32);

const fn rgb(c: u32) -> Color {
    ((c >> 16) as f32 / 255.0, (c >> 8 & 255) as f32 / 255.0, (c & 255) as f32 / 255.0)
}

/// Цвет волны: для тёмной плашки светлее, для светлой темнее, чтобы хватало контраста.
/// Те же значения записаны в ui.html.
fn accent(name: &str, dark: bool) -> Color {
    let (on_dark, on_light) = match name {
        "blue" => (0x5AA9FF, 0x1F6FD6),
        "green" => (0x4FCF8A, 0x178950),
        "violet" => (0xB394FF, 0x7447D8),
        "amber" => (0xFFB84D, 0xA86200),
        _ => (0xFF6B5E, 0xD93F31),
    };
    rgb(if dark { on_dark } else { on_light })
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub back: Color,
    pub ink: Color,
    pub voice: Color,
    pub ok: Color,
    pub warn: Color,
}

impl Settings {
    pub fn dark(&self) -> bool {
        match self.theme.as_str() {
            "light" => false,
            "dark" => true,
            _ => os::is_dark(),
        }
    }

    /// Плашка со светом по краю; она чёрная при любой теме.
    pub fn glows(&self) -> bool {
        self.plate != "wave"
    }

    pub fn palette(&self) -> Palette {
        let dark = self.glows() || self.dark();
        let voice = accent(&self.accent, dark);
        if dark {
            let (back, ink) = (rgb(if self.glows() { 0x131316 } else { 0x1B1B1F }), rgb(0xF4F3F0));
            let voice = if self.glows() && self.plate != "color" { ink } else { voice };
            Palette { back, ink, voice, ok: rgb(0x5BD08A), warn: rgb(0xFFB84D) }
        } else {
            Palette { back: rgb(0xFCFCFB), ink: rgb(0x1D1D21), voice, ok: rgb(0x178950), warn: rgb(0xA86200) }
        }
    }

    pub fn key_code(&self) -> u32 {
        self.key_row().1
    }

    fn key_row(&self) -> &'static Key {
        KEYS.iter().chain(EXTRA).find(|k| k.0 == self.key).unwrap_or(&KEYS[0])
    }

    /// Текст на языке интерфейса.
    pub fn say(&self, ru: &'static str, en: &'static str) -> &'static str {
        if self.ui == "en" { en } else { ru }
    }

    /// «Зажми правый Ctrl и говори».
    pub fn how_to(&self) -> String {
        let key = self.key_row();
        let key = self.say(key.2, key.3);
        match (self.ui == "en", self.toggle) {
            (false, false) => format!("Зажми {key} и говори"),
            (false, true) => format!("Нажми {key} и говори"),
            (true, false) => format!("Hold {key} and speak"),
            (true, true) => format!("Press {key} and speak"),
        }
    }

    /// Язык речи; незнакомое значение из файла не должно ронять распознавание.
    pub fn speech(&self) -> &'static str {
        #[cfg(windows)]
        if self.follow_layout && let Some(lang) = os::dictation_language() { return lang; }
        match self.speech.as_str() {
            "en" => "en",
            "uk" => "uk",
            _ => "ru",
        }
    }

    /// Язык перевода, если он выбран и отличается от языка речи.
    pub fn target(&self) -> Option<&'static str> {
        translate::LANGS.iter().map(|l| l.0).find(|&l| l == self.translate && l != self.speech())
    }

    pub fn translation_enabled(&self) -> bool {
        #[cfg(windows)]
        if self.follow_layout { return translate::LANGS.iter().any(|l| l.0 == self.translate); }
        self.target().is_some()
    }

    /// Язык, на котором пишут, кроме английского.
    pub fn native(&self) -> &'static str {
        if self.speech() == "uk" { "uk" } else { "ru" }
    }

    pub fn app(&self, name: &str) -> Option<&App> {
        self.apps.iter().find(|a| a.name.eq_ignore_ascii_case(name))
    }

    /// Код клавиши или жеста из [`TRICKS`]; 0 - выключено.
    pub fn trick(name: &str) -> u32 {
        TRICKS.iter().chain(EXTRA).find(|k| k.0 == name).map_or(0, |k| k.1)
    }

    /// Доводит распознанное до вида, который вставится в программу `app`.
    pub fn finish(&self, text: String, app: &str, translate: impl FnOnce(String) -> String) -> String {
        let text = if self.clean { phrase::clean(&text) } else { text };
        let mut text = translate(if self.commands { phrase::lines(&text) } else { text });
        let style = self.app(app).map_or("", |a| a.style.as_str());
        let no_dot = match style {
            "dot" => false,
            "nodot" | "chat" => true,
            _ => self.no_dot,
        };
        if no_dot && text.ends_with('.') && !text.ends_with("..") {
            text.pop();
        }
        if style == "chat" { phrase::decapitalize(&text) } else { text }
    }
}

static CURRENT: RwLock<Option<Settings>> = RwLock::new(None);

fn file() -> PathBuf {
    crate::data().join("settings.json")
}

/// Самый первый запуск: языки берём из системы и запоминаем, что программу уже открывали.
pub fn first_run() -> bool {
    if file().exists() {
        return false;
    }
    let (ui, speech) = languages(os::language());
    set(Settings { ui: ui.into(), speech: speech.into(), welcomed: false, ..Settings::default() }).is_ok()
}

/// Язык программы и речи по языку системы.
fn languages(system: &str) -> (&'static str, &'static str) {
    match system {
        "ru" | "be" => ("ru", "ru"),
        "uk" => ("ru", "uk"),
        _ => ("en", "en"),
    }
}

/// Действующие настройки; при первом обращении читаются из файла.
pub fn get() -> Settings {
    if let Some(s) = CURRENT.read().unwrap().as_ref() {
        return s.clone();
    }
    let text = std::fs::read_to_string(file()).unwrap_or_default();
    let s: Settings = serde_json::from_str(&text).unwrap_or_default();
    CURRENT.write().unwrap().insert(s).clone()
}

/// Применяет сразу, затем пишет в файл.
pub fn set(s: Settings) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(&s)?;
    *CURRENT.write().unwrap() = Some(s);
    std::fs::write(file(), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_and_broken_files_are_fine() {
        let s: Settings = serde_json::from_str(r#"{"theme":"dark","unknown":1}"#).unwrap();
        assert_eq!(s, Settings { theme: "dark".into(), ..Settings::default() });
        let odd = Settings { key: "нет такой".into(), speech: "xx".into(), ..Settings::default() };
        assert_eq!((odd.key_code(), odd.speech()), (KEYS[0].1, "ru"));
    }

    #[test]
    fn languages_come_from_system() {
        assert_eq!(["ru", "uk", "en", "de"].map(languages), [("ru", "ru"), ("ru", "uk"), ("en", "en"), ("en", "en")]);
    }

    #[test]
    fn finishes_for_each_program() {
        let app = |name: &str, style: &str| App { name: name.into(), style: style.into(), no_fix: false };
        let mut s = Settings { no_dot: true, apps: vec![app("Outlook", "dot"), app("Telegram", "chat")], ..Settings::default() };
        let cut = |s: &Settings, t: &str| s.finish(t.into(), "", |t| t);
        assert_eq!([cut(&s, "Да. Нет."), cut(&s, "Ну..."), cut(&s, "Как?")], ["Да. Нет", "Ну...", "Как?"]);
        assert_eq!(s.finish("Да.".into(), "outlook", |t| t), "Да.");
        s.no_dot = false;
        assert_eq!([s.finish("Да.".into(), "telegram", |t| t), s.finish("Да.".into(), "Word", |_| "Yes.".into())], ["да", "Yes."]);
        assert_eq!(cut(&s, "Раз новая строка два."), "Раз\nДва.");
        s.commands = false;
        assert_eq!(cut(&s, "Раз новая строка два."), "Раз новая строка два.");
    }

    #[test]
    fn enough_contrast() {
        let lum = |c: Color| {
            let f = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
            0.2126 * f(c.0) + 0.7152 * f(c.1) + 0.0722 * f(c.2)
        };
        let ratio = |a: Color, b: Color| (lum(a).max(lum(b)) + 0.05) / (lum(a).min(lum(b)) + 0.05);
        for (theme, plate) in [("light", "wave"), ("dark", "wave"), ("light", "color"), ("light", "light")] {
            for accent in ["coral", "blue", "green", "violet", "amber"] {
                let p = Settings { theme: theme.into(), accent: accent.into(), plate: plate.into(), ..Settings::default() }.palette();
                assert!(ratio(p.ink, p.back) > 7.0);
                for c in [p.voice, p.ok, p.warn] {
                    assert!(ratio(c, p.back) > 4.0, "{theme} {plate} {accent}: {}", ratio(c, p.back));
                }
            }
        }
    }
}
