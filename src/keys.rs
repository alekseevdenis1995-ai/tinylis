//! Что означает нажатие: запись, исправление раскладки, отмена вставки. Сами нажатия приходят из `os`.
//! Слово для автораскладки собирается только в проверенном поле и при явном включении.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::settings::{self, Settings};
use crate::{layout, os};

#[derive(Debug, PartialEq)]
pub enum Cmd {
    /// Клавиша нажата; окно, в котором это случилось.
    Start(isize),
    Stop,
    Cancel,
    /// Клавишу быстро нажали второй раз: переключить перевод у начатой записи.
    Translate,
}

static TX: OnceLock<Sender<Cmd>> = OnceLock::new();
static KEY: AtomicU32 = AtomicU32::new(0);
static TOGGLE: AtomicBool = AtomicBool::new(false);
static HELD: AtomicBool = AtomicBool::new(false);
/// Пока клавиша зажата, другие не нажимали, то есть это не сочетание.
static ALONE: AtomicBool = AtomicBool::new(false);
/// Идёт запись, начатая в режиме «нажать - нажать».
static RECORDING: AtomicBool = AtomicBool::new(false);
/// Выбран язык перевода, поэтому двойное нажатие что-то значит.
static TRANSLATE: AtomicBool = AtomicBool::new(false);
static DOUBLE: Mutex<Double> = Mutex::new(Double { down: None, tapped: None });

/// Бит в коде из [`os::TRICKS`]: не отдельная клавиша, а двойное нажатие модификатора.
pub const TWICE: u32 = 1 << 31;
static FIX: AtomicU32 = AtomicU32::new(0);
static UNDO: AtomicU32 = AtomicU32::new(0);
static AUTO: AtomicBool = AtomicBool::new(false);
/// Клавиша исправления или отмены зажата: повторы от удержания не считаем.
static TRICK_HELD: AtomicBool = AtomicBool::new(false);
static TAPS: Mutex<Taps> = Mutex::new(Taps { down: None, last: None });
static LAST: Mutex<Last> = Mutex::new(Last::new());

/// Программы, где слова часто не из словаря: здесь раскладка на лету не исправляется.
const CODE_APPS: [&str; 22] = [
    "code", "cursor", "windsurf", "devenv", "idea64", "pycharm64", "webstorm64", "phpstorm64", "clion64", "goland64", "rider64", "sublime_text", "windowsterminal",
    "cmd", "powershell", "pwsh", "mintty", "putty", "alacritty", "terminal", "iterm2", "xcode",
];

pub fn init(s: &Settings) -> Receiver<Cmd> {
    let (tx, rx) = channel();
    TX.set(tx).ok();
    KEY.store(s.key_code(), Relaxed);
    TOGGLE.store(s.toggle, Relaxed);
    TRANSLATE.store(s.translation_enabled(), Relaxed);
    tricks(s);
    rx
}

fn tricks(s: &Settings) {
    FIX.store(Settings::trick(&s.fix), Relaxed);
    UNDO.store(Settings::trick(&s.undo), Relaxed);
    let mut last = LAST.lock().unwrap();
    if AUTO.swap(s.auto_fix, Relaxed) != s.auto_fix || !s.auto_fix {
        last.keep.clear();
    }
    last.forget();
}

fn send(cmd: Cmd) {
    TX.get().map(|tx| tx.send(cmd));
}

/// Назначение клавиши в настройках: ближайшее нажатие уходит туда, а не в программы.
enum Bind {
    Off,
    /// Ждём нажатия: для исправления и отмены (true) или для диктовки. Окно продлевает срок, пока открыто.
    Wait(bool, Instant),
    /// Код нужен, только пока назначаемую клавишу держат.
    Got(&'static str, Option<u32>, Instant),
    /// Ждём, пока её отпустят, чтобы удержание не начало диктовку.
    Release(u32),
}

static BIND: Mutex<Bind> = Mutex::new(Bind::Off);

/// Вызывается, пока окно ждёт клавишу. Some - имя нажатой, esc - передумали, no - такая не подходит.
pub fn bind(trick: bool) -> Option<&'static str> {
    let mut bind = BIND.lock().unwrap();
    let got = match *bind {
        Bind::Got(name, code, _) => Some((name, code)),
        _ => None,
    };
    *bind = match got {
        Some((_, Some(code))) => Bind::Release(code),
        Some((_, None)) => Bind::Off,
        None => Bind::Wait(trick, Instant::now() + Duration::from_millis(500)),
    };
    got.map(|g| g.0)
}

fn caught(code: u32, down: bool, now: Instant) -> bool {
    let mut bind = BIND.lock().unwrap();
    match *bind {
        Bind::Wait(trick, until) if now < until => {
            if down {
                let row = if trick {
                    let twice = TWICE | if code == os::RIGHT_SHIFT { os::LEFT_SHIFT } else { code };
                    os::TRICKS.iter().chain(os::EXTRA).find(|k| k.1 == code || k.1 == twice)
                } else {
                    os::KEYS.iter().chain(os::EXTRA).find(|k| k.1 == code)
                };
                let name = if code == os::ESC { "esc" } else { row.map_or("no", |k| k.0) };
                *bind = Bind::Got(name, Some(code), until);
            }
            down
        }
        Bind::Got(name, held, until) if now < until => {
            if !down && held == Some(code) {
                *bind = Bind::Got(name, None, until);
            }
            true
        }
        Bind::Release(held) if held == code => {
            if !down {
                *bind = Bind::Off;
            }
            true
        }
        _ => {
            *bind = Bind::Off;
            false
        }
    }
}

/// Два коротких нажатия клавиши диктовки. Второе можно держать.
struct Double {
    down: Option<Instant>,
    tapped: Option<Instant>,
}

impl Double {
    /// true - это второе нажатие подряд.
    fn press(&mut self, now: Instant) -> bool {
        self.down = Some(now);
        self.tapped.take().is_some_and(|t| now - t < Duration::from_millis(400))
    }

    /// true - нажали коротко.
    fn release(&mut self, now: Instant) -> bool {
        let short = self.down.take().is_some_and(|d| now - d < Duration::from_millis(300));
        self.tapped = short.then_some(now);
        short
    }
}

/// Разбирает нажатие или отпускание. true - другим программам его не показывать.
pub fn pressed(code: u32, down: bool) -> bool {
    handle(code, down, true)
}

#[cfg(any(target_os = "macos", test))]
pub fn listen_only(code: u32, down: bool) {
    handle(code, down, false);
}

#[cfg(any(target_os = "macos", test))]
pub fn shortcut(down: bool) {
    let code = KEY.load(Relaxed);
    handle(code, down, code == 0x10000);
}

#[cfg(any(target_os = "macos", test))]
pub fn from_menu(recording: bool) {
    if crate::ui::reviewing() { return; }
    send(if recording { Cmd::Stop } else { Cmd::Start(0) });
}

fn handle(code: u32, down: bool, tricks: bool) -> bool {
    if crate::ui::reviewing() { return false; }
    if caught(code, down, Instant::now()) {
        return true;
    }
    let hot = KEY.load(Relaxed);
    // удержание присылает повторные нажатия, нужно только первое
    let fresh = code == hot && down && !HELD.swap(true, Relaxed);
    #[cfg(all(target_os = "macos", not(test)))]
    if fresh {
        os::signal("key");
    }
    let released = code == hot && !down && HELD.swap(false, Relaxed);
    let start = || send(Cmd::Start(if tricks { os::front() } else { 0 }));
    let translate = TRANSLATE.load(Relaxed);
    let double = fresh && DOUBLE.lock().unwrap().press(Instant::now()) && translate;
    let short = released && DOUBLE.lock().unwrap().release(Instant::now()) && translate;
    if TOGGLE.load(Relaxed) {
        if fresh {
            ALONE.store(!double || !RECORDING.load(Relaxed), Relaxed);
            if double && RECORDING.load(Relaxed) {
                send(Cmd::Translate); // первое нажатие уже начало запись, второе её не кончает
            }
        } else if released && ALONE.load(Relaxed) {
            if RECORDING.fetch_not(Relaxed) { send(Cmd::Stop) } else { start() };
        } else if down && code != hot {
            ALONE.store(false, Relaxed);
            if code == os::ESC && RECORDING.swap(false, Relaxed) {
                send(Cmd::Cancel);
                return true; // Esc отменяет запись и не закрывает чат
            }
        }
    } else if fresh {
        start();
        if double {
            send(Cmd::Translate);
        }
    } else if released {
        send(if short { Cmd::Cancel } else { Cmd::Stop }); // короткое нажатие - начало двойного, а не речь
    } else if down && code != hot && HELD.load(Relaxed) {
        send(Cmd::Cancel);
    }
    if code != hot {
        return tricks && trick(code, down);
    }
    // Ctrl нужен другим программам, а F9 или Caps Lock в них попадать не должны
    !os::is_modifier(hot)
}

/// Клавиши исправления раскладки и отмены вставки.
fn trick(code: u32, down: bool) -> bool {
    let twice = TWICE | if code == os::RIGHT_SHIFT { os::LEFT_SHIFT } else { code };
    let tapped = if [FIX.load(Relaxed), UNDO.load(Relaxed)].contains(&twice) {
        TAPS.lock().unwrap().tap(code, down, Instant::now()).map(|c| c | TWICE)
    } else {
        *TAPS.lock().unwrap() = Taps { down: None, last: None };
        None
    };
    for (key, work) in [(&FIX, fix as fn()), (&UNDO, || { undo(); })] {
        let key = key.load(Relaxed);
        let alone = key != 0 && key == code;
        if alone && down && !TRICK_HELD.swap(true, Relaxed) || tapped == Some(key) {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30)); // пусть система увидит, что клавишу отпустили
                work();
            });
        }
        if alone {
            TRICK_HELD.fetch_and(down, Relaxed);
            return true;
        }
    }
    false
}

/// Двойные нажатия модификаторов, между которыми ничего другого не нажимали.
struct Taps {
    down: Option<(u32, Instant)>,
    last: Option<(u32, Instant)>,
}

impl Taps {
    fn tap(&mut self, code: u32, down: bool, now: Instant) -> Option<u32> {
        let code = if code == os::RIGHT_SHIFT { os::LEFT_SHIFT } else { code };
        if down {
            if self.down.is_none_or(|d| d.0 != code) {
                self.last = self.last.filter(|l| l.0 == code);
                self.down = Some((code, now));
            }
            return None;
        }
        let quick = self.down.take().is_some_and(|d| d.0 == code && now - d.1 < Duration::from_millis(300));
        let second = quick && self.last.is_some_and(|l| now - l.1 < Duration::from_millis(450));
        self.last = (quick && !second).then_some((code, now));
        second.then_some(code)
    }
}

/// Что пользователь набрал.
#[derive(Clone, Copy)]
pub enum Stroke {
    Char(char),
    Back,
    Enter,
    /// Стрелки, сочетания, Tab и всё, после чего неизвестно, где курсор.
    Other,
}

/// Последнее набранное слово (с пробелами после него) и последняя вставка.
struct Last {
    revision: u64,
    word: String,
    window: isize,
    /// Начало слова мы не видели, до пробела его не трогаем.
    broken: bool,
    /// Слово, которое исправили на лету: если вернут, больше не исправляем.
    fixed: Option<String>,
    /// Слово, проверенное по словарям: как набрано, на что заменить и кириллица ли это.
    verdict: Option<(String, String, bool)>,
    keep: Vec<String>,
    /// Окно и число символов последней диктовки, пока после неё ничего не нажимали.
    inserted: Option<(isize, usize)>,
}

impl Last {
    const fn new() -> Last {
        Last { revision: 0, word: String::new(), window: 0, broken: false, fixed: None, verdict: None, keep: Vec::new(), inserted: None }
    }

    fn forget(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.word = String::new();
        self.window = 0;
        (self.broken, self.fixed, self.verdict, self.inserted) = (false, None, None, None);
    }

    /// Запоминает набранное. Some - слово закончено и его пора заменить.
    fn typed(&mut self, stroke: Stroke, front: impl Fn() -> isize) -> Option<(usize, String, bool)> {
        self.revision = self.revision.wrapping_add(1);
        self.inserted = None;
        let ends = matches!(stroke, Stroke::Char(' ') | Stroke::Enter);
        match stroke {
            Stroke::Other => self.forget(),
            Stroke::Back => {
                self.broken |= self.word.pop().is_none();
                self.fixed = None;
            }
            _ if ends && self.broken => self.forget(),
            _ if ends && self.verdict.as_ref().is_some_and(|v| v.0 == self.word) && front() == self.window => {
                let (old, new, cyrillic) = self.verdict.take()?;
                self.word = if let Stroke::Enter = stroke { String::new() } else { format!("{new} ") };
                let count = old.chars().count();
                self.fixed = Some(old);
                return Some((count, new, cyrillic));
            }
            Stroke::Enter => self.forget(),
            Stroke::Char(' ') if self.word.is_empty() => {}
            Stroke::Char(c) => {
                if c != ' ' && self.word.ends_with(' ') || self.word.len() > 200 {
                    self.forget();
                }
                if self.word.is_empty() {
                    self.window = front();
                }
                self.word.push(c);
            }
        }
        None
    }
}

/// Принимает набранное. true - нажатие показывать не надо: слово и сам символ уже вставлены исправленными.
pub fn typed(decode: impl FnOnce() -> Stroke) -> bool {
    checked_input(|| {
        let window = os::front();
        if window == 0 { return None; }
        let app = os::app(window);
        if app.is_empty() || CODE_APPS.contains(&app.to_lowercase().as_str()) || settings::get().app(&app).is_some_and(|a| a.no_fix) {
            return None;
        }
        (os::plain_field() && window == os::front()).then_some(window)
    }, decode)
}

fn checked_input(field: impl FnOnce() -> Option<isize>, decode: impl FnOnce() -> Stroke) -> bool {
    let window = if AUTO.load(Relaxed) && !crate::ui::reviewing() { field() } else { None };
    let mut last = LAST.lock().unwrap();
    let Some(window) = window.filter(|_| AUTO.load(Relaxed) && !crate::ui::reviewing()) else {
        last.forget();
        return false;
    };
    if last.window != window { last.forget(); }
    let stroke = decode();
    if let Some((count, word, cyrillic)) = last.typed(stroke, || window) {
        let enter = matches!(stroke, Stroke::Enter);
        os::replace(count, &if enter { word } else { word + " " }, enter);
        os::switch_layout(cyrillic);
        return true;
    }
    if matches!(stroke, Stroke::Char(_) | Stroke::Back) && !last.broken && !last.word.ends_with(' ') && !last.word.is_empty() {
        let revision = last.revision;
        drop(last);
        os::in_speller(move || judge(revision));
    }
    false
}

/// Решает по словарям, набрано ли слово не в той раскладке. Ответ нужен к пробелу, поэтому спрашиваем после каждой буквы.
fn judge(revision: u64) {
    let current = {
        let last = LAST.lock().unwrap();
        if last.revision != revision || !AUTO.load(Relaxed) || last.keep.contains(&last.word) { return; }
        last.word.clone()
    };
    let word = current.as_str();
    let s = settings::get();
    let native = s.native();
    let Some((typed, other, cyrillic)) = layout::suspicious(word, native == "uk") else { return };
    let (from, to) = if cyrillic { ("en", native) } else { (native, "en") };
    if (typed.is_empty() || os::spelled(&typed, from) == Some(false)) && os::spelled(&other, to) == Some(true) {
        let new = layout::swap(word, native == "uk").0;
        let mut last = LAST.lock().unwrap();
        if last.revision == revision && last.word == word && AUTO.load(Relaxed) {
            last.verdict = Some((current, new, cyrillic));
        }
    }
}

/// Без автораскладки текст запрашивается только по команде, без сохранения в LAST.
fn fix() {
    let target = os::front();
    if FIX.load(Relaxed) == 0 || target == 0 || crate::ui::reviewing() {
        LAST.lock().unwrap().forget();
        return;
    }
    let ukrainian = settings::get().native() == "uk";
    let auto = AUTO.load(Relaxed);
    if auto && (!os::plain_field() || os::front() != target) {
        LAST.lock().unwrap().forget();
        return;
    }
    let mut last = LAST.lock().unwrap();
    if !auto || !AUTO.load(Relaxed) || last.word.is_empty() || target != last.window {
        last.forget();
        let revision = last.revision;
        drop(last);
        let unchanged = || FIX.load(Relaxed) != 0 && target == os::front() && LAST.lock().unwrap().revision == revision;
        if let Some(cyrillic) = os::fix_at_cursor(ukrainian, unchanged) {
            os::switch_layout(cyrillic);
        }
        return;
    }
    let (new, cyrillic) = layout::swap(&last.word, ukrainian);
    os::replace(last.word.chars().count(), &new, false);
    os::switch_layout(cyrillic);
    if let Some(old) = last.fixed.take() {
        last.keep.push(old);
    }
    last.word = new;
}

/// Щелчок мышью: курсор мог уйти в другое место.
pub fn clicked() {
    LAST.lock().unwrap().forget();
    *TAPS.lock().unwrap() = Taps { down: None, last: None };
}

/// Диктовка вставила `count` символов.
pub fn inserted(window: isize, count: usize) {
    let mut last = LAST.lock().unwrap();
    last.forget();
    last.inserted = Some((window, count));
}

/// Стирает последнюю диктовку, если после неё ничего не нажимали. false - стирать нечего.
pub fn undo() -> bool {
    let inserted = LAST.lock().unwrap().inserted.take();
    let Some((_, count)) = inserted.filter(|i| i.0 == os::front()) else { return false };
    os::replace(count, "", false);
    true
}

/// Запись кончилась, в том числе из-за ошибки микрофона: следующее нажатие начнёт новую.
pub fn recording_ended() {
    RECORDING.store(false, Relaxed);
}

#[cfg(target_os = "macos")]
pub fn reset() {
    let held = HELD.swap(false, Relaxed);
    let recording = RECORDING.swap(false, Relaxed);
    TRICK_HELD.store(false, Relaxed);
    *DOUBLE.lock().unwrap() = Double { down: None, tapped: None };
    *BIND.lock().unwrap() = Bind::Off;
    clicked();
    if held || recording { send(Cmd::Cancel); }
}

/// Подхватывает изменённые настройки. Идущая запись отменяется, если сменилась клавиша или режим.
pub fn apply(s: &Settings) {
    let key = KEY.swap(s.key_code(), Relaxed) != s.key_code();
    if TOGGLE.swap(s.toggle, Relaxed) != s.toggle || key {
        HELD.store(false, Relaxed);
        RECORDING.store(false, Relaxed);
        send(Cmd::Cancel);
    }
    TRANSLATE.store(s.translation_enabled(), Relaxed);
    tricks(s);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Состояние клавиш общее, поэтому такие проверки идут по одной.
    static ONE: Mutex<()> = Mutex::new(());

    #[test]
    fn binding_takes_one_key() {
        let _one = ONE.lock().unwrap();
        let f7 = os::EXTRA.iter().find(|k| k.0 == "f7").unwrap().1;
        let now = Instant::now();
        assert_eq!(bind(false), None);
        assert!(caught(f7, true, now) && caught(f7, true, now));
        assert_eq!(bind(false), Some("f7"));
        assert!(caught(f7, true, now) && caught(f7, false, now), "удержание и отпускание никому не видны");
        assert!(!caught(f7, true, now), "дальше клавиша обычная");
        bind(false);
        assert!(caught(f7, true, now) && caught(f7, false, now));
        assert_eq!(bind(false), Some("f7"));
        assert!(!caught(f7, true, now), "клавишу отпустили до ответа окну, следующее нажатие должно сработать");
        for (trick, code, name) in [(true, os::RIGHT_SHIFT, "shift2"), (false, os::RIGHT_SHIFT, "no"), (true, os::ESC, "esc"), (false, 0xFFFF, "no")] {
            bind(trick);
            caught(code, true, now);
            assert_eq!(bind(trick), Some(name));
            caught(code, false, now);
        }
        bind(false);
        assert!(!caught(f7, true, now + Duration::from_secs(1)), "окно закрыли - клавиатура свободна");
    }

    #[test]
    fn double_taps() {
        let mut taps = Taps { down: None, last: None };
        let start = Instant::now();
        let mut all = |list: &[(u32, bool, u64)]| list.iter().filter_map(|&(c, d, ms)| taps.tap(c, d, start + Duration::from_millis(ms))).collect::<Vec<_>>();
        let (l, r) = (os::LEFT_SHIFT, os::RIGHT_SHIFT);
        assert_eq!(all(&[(l, true, 0), (l, false, 80), (r, true, 200), (r, false, 280), (l, true, 400), (l, false, 450)]), [l], "третье нажатие - начало новой пары");
        assert_eq!(all(&[(l, true, 2000), (l, false, 2080), (l, true, 2900), (l, false, 2980)]), [0; 0], "слишком медленно");
        assert_eq!(all(&[(l, true, 5000), (l, true, 5400), (l, false, 5500), (l, true, 5600), (l, false, 5650)]), [0; 0], "удержание");
        assert_eq!(all(&[(l, true, 8000), (65, true, 8020), (65, false, 8040), (l, false, 8060), (l, true, 8100), (l, false, 8140)]), [0; 0], "заглавная буква");
    }

    #[test]
    fn disabled_and_unverified_fields_never_decode_input() {
        let _one = ONE.lock().unwrap();
        let off = Settings::default();
        let on = Settings { auto_fix: true, ..off.clone() };
        for fix in ["off", "shift2"] {
            tricks(&Settings { fix: fix.into(), ..off.clone() });
            inserted(7, 3);
            assert!(!checked_input(|| panic!("queried focus"), || panic!("decoded a key")));
            assert!(LAST.lock().unwrap().inserted.is_none());
        }
        tricks(&on);
        {
            let mut last = LAST.lock().unwrap();
            last.word = "example".into();
            last.fixed = Some("example".into());
            last.verdict = Some(("example".into(), "other".into(), true));
        }
        assert!(!checked_input(|| None, || panic!("decoded protected input")));
        let last = LAST.lock().unwrap();
        assert!(last.word.is_empty() && last.fixed.is_none() && last.verdict.is_none());
        drop(last);
        let pending = {
            let mut last = LAST.lock().unwrap();
            last.word = "example".into();
            last.keep.push("example".into());
            last.revision
        };
        assert!(!checked_input(|| { tricks(&off); Some(7) }, || panic!("disabled during check")));
        judge(pending);
        let last = LAST.lock().unwrap();
        assert!(last.keep.is_empty() && last.word.is_empty() && last.verdict.is_none());
        drop(last);
        tricks(&on);
        let mut decoded = false;
        assert!(!checked_input(|| Some(7), || { decoded = true; Stroke::Other }));
        assert!(decoded);
        tricks(&off);
    }

    #[test]
    fn remembers_last_word() {
        let mut last = Last::new();
        let put = |last: &mut Last, text: &str| text.chars().filter_map(|c| last.typed(if c == '<' { Stroke::Back } else { Stroke::Char(c) }, || 7)).collect::<Vec<_>>();
        put(&mut last, "раз два ");
        assert_eq!((last.word.as_str(), last.window), ("два ", 7));
        put(&mut last, "<<ое");
        assert_eq!(last.word, "двое");
        last.typed(Stroke::Other, || 7);
        put(&mut last, "<хвост");
        assert!(last.broken, "стирали то, чего не видели");
        put(&mut last, " ");
        assert!(!last.broken && last.word.is_empty());

        put(&mut last, "ghbdtn");
        last.verdict = Some(("ghbdtn".into(), "привет".into(), true));
        assert_eq!(put(&mut last, " "), [(6, "привет".into(), true)]);
        assert_eq!((last.word.as_str(), last.fixed.as_deref()), ("привет ", Some("ghbdtn")));
        put(&mut last, "vbh");
        last.verdict = Some(("vb".into(), "ми".into(), true));
        assert!(put(&mut last, " ").is_empty(), "ответ про другое слово не годится");
    }

    #[test]
    fn holding_and_pressing() {
        let _one = ONE.lock().unwrap();
        let hold = Settings { key: "f9".into(), ..Settings::default() };
        let press = Settings { toggle: true, ..hold.clone() };
        let (hot, other) = (hold.key_code(), 0xFFFF);
        let rx = init(&hold);
        let got = || rx.try_iter().map(|c| if matches!(c, Cmd::Start(_)) { 's' } else if c == Cmd::Stop { 'e' } else if c == Cmd::Translate { 't' } else { 'c' }).collect::<String>();

        assert!(pressed(hot, true) && pressed(hot, true) && pressed(hot, false)); // с повтором, другим не видна
        assert_eq!(got(), "se");
        pressed(hot, true);
        assert!(!pressed(other, true));
        pressed(hot, false);
        assert_eq!(got(), "sce", "сочетание отменяет запись");

        shortcut(true);
        shortcut(true);
        shortcut(false);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Cmd::Start(0), Cmd::Stop]);
        listen_only(hot, true);
        listen_only(other, true);
        listen_only(hot, false);
        assert_eq!(got(), "sce");
        from_menu(false);
        from_menu(true);
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Cmd::Start(0), Cmd::Stop]);

        apply(&press);
        got();
        for _ in 0..2 {
            pressed(hot, true);
            pressed(hot, false);
        }
        assert_eq!(got(), "se");
        shortcut(true);
        shortcut(false);
        shortcut(true);
        shortcut(false);
        assert_eq!(got(), "se");
        assert!(!pressed(os::ESC, true), "без записи Esc нужен другим");
        pressed(hot, true);
        pressed(hot, false);
        assert!(pressed(os::ESC, true));
        assert_eq!(got(), "sc");
        pressed(hot, true);
        pressed(other, true);
        pressed(hot, false);
        assert_eq!(got(), "", "сочетание запись не начинает");

        let tap = || {
            pressed(hot, true);
            pressed(hot, false);
        };
        apply(&Settings { translate: "en".into(), ..press });
        (tap(), tap());
        assert_eq!(got(), "st", "два нажатия - запись с переводом");
        std::thread::sleep(Duration::from_millis(420));
        tap();
        assert_eq!(got(), "e");
        apply(&Settings { translate: "en".into(), ..hold });
        got();
        std::thread::sleep(Duration::from_millis(420));
        tap();
        pressed(hot, true);
        assert_eq!(got(), "scst", "первое короткое нажатие не распознаётся");
        std::thread::sleep(Duration::from_millis(320));
        pressed(hot, false);
        assert_eq!(got(), "e");
        std::thread::sleep(Duration::from_millis(420));
        pressed(hot, true);
        std::thread::sleep(Duration::from_millis(320));
        pressed(hot, false);
        pressed(hot, true);
        assert_eq!(got(), "ses", "после фразы сразу новая фраза, без перевода");
        pressed(hot, false);
        apply(&Settings::default());
    }
}
