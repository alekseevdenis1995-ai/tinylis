//! Плашка состояния: волна голоса, распознавание, готово, сообщения. Холст и окно для неё даёт `os`.

use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use crate::os::{self, Art, Result};
use crate::settings::{Color, Palette, Settings};
use crate::translate;

/// Прямоугольник: слева, сверху, справа, снизу.
pub type Rect = [f32; 4];

#[derive(Clone, Copy)]
pub enum Icon {
    Mic,
    Warn,
    Paste,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Hidden,
    Hello,
    #[cfg(target_os = "macos")]
    Update,
    Listening,
    Working,
    Done,
    NoMic,
    Nothing,
    Copied,
    NoUndo,
    /// Перевести нечем, вставлено как сказано.
    Original,
}

impl Status {
    #[cfg(any(windows, test))]
    pub const ALL: [Status; 10] =
        [Status::Hidden, Status::Hello, Status::Listening, Status::Working, Status::Done, Status::NoMic, Status::Nothing, Status::Copied, Status::NoUndo, Status::Original];

    /// Значок и текст.
    fn note(self, s: &Settings) -> Option<(Icon, String)> {
        match self {
            Status::Hello => Some((Icon::Mic, s.how_to())),
            #[cfg(target_os = "macos")]
            Status::Update => Some((Icon::Mic, s.say("Новая версия в меню tinylis", "Update in the tinylis menu").into())),
            Status::NoMic => Some((Icon::Warn, s.say("Микрофон не найден, подключи его", "No microphone, plug one in").into())),
            Status::Nothing => Some((Icon::Warn, s.say("Не расслышал, повтори", "Didn’t catch that, try again").into())),
            Status::NoUndo => Some((Icon::Warn, s.say("Отменять нечего", "Nothing to undo").into())),
            Status::Original => Some((Icon::Warn, s.say("Перевод не готов, вставлен оригинал", "Translation isn’t ready, inserted as spoken").into())),
            Status::Copied => Some((Icon::Paste, format!("{} {}", s.say("Скопировано, вставь через", "Copied, paste with"), os::PASTE))),
            _ => None,
        }
    }

    /// Через сколько секунд плашка уходит сама.
    fn stay(self) -> f32 {
        match self {
            Status::Hidden | Status::Listening | Status::Working => f32::INFINITY,
            Status::Done => 0.6,
            Status::Hello => 3.5,
            _ => 2.5,
        }
    }
}

// размеры в точках при 100%
pub const CANVAS: (f32, f32) = (560.0, 96.0);
pub const HEIGHT: f32 = 44.0;
/// Подъём над панелью задач, чтобы не закрывать поле ввода чата.
pub const LIFT: f32 = 72.0;
const PAD: f32 = 18.0;
const BARS: usize = 18;
const STEP: f32 = 5.5;
const WAVE: f32 = BARS as f32 * STEP;
/// Раз в столько секунд волна сдвигается на столбик.
const BAR_TIME: f32 = 0.055;
/// Капли при распознавании: радиус средней и боковых, размах.
const DROP: (f32, f32, f32) = (12.5, 11.5, 34.0);

/// Окно, где буквы одного языка превращаются в буквы другого: ширина и шаг букв.
const STREAM: (f32, f32) = (176.0, 17.0);

static LEVEL: AtomicU32 = AtomicU32::new(0);
static TRANSLATING: AtomicBool = AtomicBool::new(false);

/// Высота столбика для куска записи, 0..1. Степень оставляет запас, чтобы громкая речь не упиралась в потолок.
pub fn loudness(pcm: &[f32]) -> f32 {
    let rms = (pcm.iter().map(|s| s * s).sum::<f32>() / pcm.len().max(1) as f32).sqrt();
    ((20.0 * rms.max(1e-6).log10() + 55.0) / 47.0).clamp(0.0, 1.0).powf(1.7)
}

pub fn set_level(level: f32) {
    LEVEL.store(level.to_bits(), Relaxed);
}

pub fn level() -> f32 {
    f32::from_bits(LEVEL.load(Relaxed))
}

/// Эту диктовку надо перевести.
pub fn translating() -> bool {
    TRANSLATING.load(Relaxed)
}

pub fn set_translating(on: bool) {
    TRANSLATING.store(on, Relaxed);
}

/// Пружина без отскока: цель можно менять на ходу, движение не дёргается.
#[derive(Default)]
pub struct Spring {
    pub x: f32,
    v: f32,
}

impl Spring {
    fn at(x: f32) -> Spring {
        Spring { x, v: 0.0 }
    }

    fn go(&mut self, target: f32, response: f32, dt: f32) {
        let w = TAU / response;
        let (d, e) = (self.x - target, (-w * dt).exp());
        let k = (self.v + w * d) * dt;
        self.v = (self.v - w * k) * e;
        self.x = target + (d + k) * e;
    }
}

pub struct Scene {
    status: Status,
    /// Секунд в текущем состоянии.
    age: f32,
    /// Сколько секунд длится запись.
    spoken: f32,
    /// В системе выключены анимации: остаются только проявление и волна.
    calm: bool,
    pub visible: Spring,
    width: Spring,
    wave: Spring,
    done: Spring,
    note: Spring,
    /// 0 - цвет голоса, 1 - нейтральный.
    cool: Spring,
    bars: VecDeque<f32>,
    phase: f32,
    live: Spring,
    loudest: f32,
    text: (Icon, String),
    height: Spring,
    /// 1 - плашка распалась на капли.
    split: Spring,
    /// Какую часть края занимает свет.
    arc: Spring,
    /// Где середина света, в кругах: целое число - снизу.
    turn: f32,
    translating: bool,
    /// Насколько вместо времени видны буквы и сколько их уже прошло.
    lang: Spring,
    stream: f32,
    /// Сдвиг вбок и его скорость: плашка вздрагивает, когда нет микрофона.
    shake: (f32, f32),
}

/// Точка на краю плашки: 0 и 1 - середина снизу.
fn edge(w: f32, h: f32, at: f32) -> (f32, f32) {
    let (r, side) = (h / 2.0, (w - h).max(0.0));
    let turn = PI * r;
    let d = at.rem_euclid(1.0) * 2.0 * (side + turn);
    let round = |x: f32, a: f32| (x + a.cos() * r, a.sin() * r);
    if d < side / 2.0 {
        (d, r)
    } else if d < side / 2.0 + turn {
        round(side / 2.0, PI / 2.0 - (d - side / 2.0) / r)
    } else if d < side * 1.5 + turn {
        (side + turn - d, -r)
    } else if d < side * 1.5 + 2.0 * turn {
        round(-side / 2.0, -PI / 2.0 - (d - side * 1.5 - turn) / r)
    } else {
        (d - 2.0 * (side + turn), r)
    }
}

/// Контуры слипающихся капель. Капля - центр, половина прямой части, радиус; все на одной высоте.
fn drops(all: &[(f32, f32, f32)]) -> Vec<Vec<(f32, f32)>> {
    let inside = |x: f32, y: f32| {
        let pull = |&(c, half, r): &(f32, f32, f32)| (r * r / (((x - c).abs() - half).max(0.0).powi(2) + y * y + 0.01)).powf(1.8);
        all.iter().map(pull).sum::<f32>() > 1.0
    };
    // граница между точкой внутри и точкой снаружи
    let border = |mut a: f32, mut b: f32, inside: &dyn Fn(f32) -> bool| {
        for _ in 0..14 {
            let mid = (a + b) / 2.0;
            if inside(mid) { a = mid } else { b = mid }
        }
        a
    };
    let reach = all.iter().map(|d| d.0.abs() + d.1 + d.2).fold(0.0, f32::max) * 1.4;
    let (mut found, mut from) = (Vec::new(), None);
    for i in -reach.ceil() as i32..=reach.ceil() as i32 {
        let x = i as f32;
        match (from, inside(x, 0.0)) {
            (None, true) => from = Some(border(x, x - 1.0, &|x| inside(x, 0.0))),
            (Some(left), false) => {
                let right = border(x - 1.0, x, &|x| inside(x, 0.0));
                // у краёв точки чаще: там контур круче
                let top: Vec<_> = (0..=48)
                    .map(|i| (left + right) / 2.0 - (i as f32 / 48.0 * PI).cos() * (right - left) / 2.0)
                    .map(|x| (x, -border(0.0, 60.0, &|y| inside(x, y))))
                    .collect();
                let bottom = top[1..48].iter().rev().map(|&(x, y)| (x, -y));
                found.push(top.iter().copied().chain(bottom).collect());
                from = None;
            }
            _ => {}
        }
    }
    found
}

/// Переносит контуры и раздвигает их наружу на `grow`.
fn moved(all: &[Vec<(f32, f32)>], (cx, cy): (f32, f32), grow: f32) -> Vec<Vec<(f32, f32)>> {
    let one = |p: &Vec<(f32, f32)>| {
        let n = p.len();
        let at = |i: usize| {
            let (a, b) = (p[(i + n - 1) % n], p[(i + 1) % n]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let k = grow / dx.hypot(dy).max(0.001);
            (cx + p[i].0 + dy * k, cy + p[i].1 - dx * k)
        };
        (0..n).map(at).collect()
    };
    all.iter().map(one).collect()
}

fn blend(a: Color, b: Color, k: f32) -> Color {
    let mix = |a: f32, b: f32| a + (b - a) * k;
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

impl Scene {
    pub fn new(calm: bool) -> Scene {
        Scene {
            status: Status::Hidden,
            age: 0.0,
            spoken: 0.0,
            calm,
            visible: Spring::default(),
            width: Spring::default(),
            wave: Spring::default(),
            done: Spring::default(),
            note: Spring::default(),
            cool: Spring::default(),
            bars: VecDeque::from([0.0; BARS]),
            phase: 0.0,
            live: Spring::default(),
            loudest: 0.0,
            text: (Icon::Mic, String::new()),
            height: Spring::at(HEIGHT),
            split: Spring::default(),
            arc: Spring::default(),
            turn: 0.0,
            translating: false,
            lang: Spring::default(),
            stream: 0.0,
            shake: (0.0, 0.0),
        }
    }

    pub fn set(&mut self, status: Status, s: &Settings) {
        self.status = status;
        self.age = 0.0;
        if status == Status::Listening {
            self.bars = VecDeque::from([0.0; BARS]);
            (self.spoken, self.phase, self.loudest) = (0.0, 0.0, 0.0);
            (self.live, self.cool) = (Spring::default(), Spring::default());
        }
        if status == Status::NoMic && s.glows() && !self.calm {
            self.shake.1 = 190.0;
        }
        if let Some(note) = status.note(s) {
            self.text = note;
        }
    }

    pub fn gone(&self) -> bool {
        self.status == Status::Hidden && self.visible.x < 0.004
    }

    fn unheard(&self) -> bool {
        self.status == Status::Listening && self.spoken > 1.5 && self.loudest < 0.04
    }

    /// Распознавание показывают капли, а не подпись.
    fn melts(&self, s: &Settings) -> bool {
        s.glows() && self.status == Status::Working && !self.calm && !self.translating
    }

    /// Время записи или подпись вместо него.
    fn label(&self, s: &Settings) -> String {
        if self.unheard() {
            s.say("Тебя не слышно", "Can’t hear you").into()
        } else if self.translating && (self.calm || !s.glows()) {
            format!("{} → {}", s.speech().to_uppercase(), s.target().unwrap_or_default().to_uppercase())
        } else if self.status == Status::Working && self.age > 0.6 {
            s.say("Распознаю", "Transcribing").into()
        } else {
            format!("{}:{:02}", self.spoken as u32 / 60, self.spoken as u32 % 60)
        }
    }

    /// Вместо времени идут буквы, см. [`Scene::draw_stream`].
    fn streams(&self, s: &Settings) -> bool {
        self.translating && s.glows() && !self.calm && !self.unheard()
    }

    fn done_text(&self, s: &Settings) -> &'static str {
        if self.translating { s.say("Переведено", "Translated") } else { s.say("Готово", "Done") }
    }

    pub fn step(&mut self, dt: f32, level: f32, art: &Art) {
        self.age += dt;
        let glows = art.settings.glows();
        // капли сначала сливаются, потом свет замыкается
        let more = if glows && self.status == Status::Done { 0.3 } else { 0.0 };
        if self.age > self.status.stay() + more {
            self.set(Status::Hidden, &art.settings);
        }
        let on = |b: bool| if b { 1.0 } else { 0.0 };
        let shown = self.status != Status::Hidden;
        let was_gone = self.visible.x < 0.004;
        // уходит быстрее, чем появляется
        self.visible.go(on(shown), if shown { 0.20 } else { 0.15 }, dt);
        if !shown {
            return; // содержимое не меняется, пока плашка гаснет
        }
        self.translating = translating() && art.settings.target().is_some();
        if self.status == Status::Listening {
            self.spoken += dt;
            self.loudest = self.loudest.max(level);
            self.live.go(level, 0.09, dt);
            self.phase += dt / BAR_TIME;
            while self.phase >= 1.0 {
                self.phase -= 1.0;
                self.bars.pop_front();
                self.bars.push_back(self.live.x.max(0.0));
            }
        }
        let melts = self.melts(&art.settings);
        let waving = matches!(self.status, Status::Listening | Status::Working) && !melts;
        let targets = [on(waving), on(self.status == Status::Done), on(self.status.note(&art.settings).is_some())];
        for (s, target) in [&mut self.wave, &mut self.done, &mut self.note].into_iter().zip(targets) {
            // старое успевает погаснуть раньше, чем проступит новое
            s.go(target, if target > 0.0 { 0.24 } else { 0.09 }, dt);
            if was_gone {
                *s = Spring::at(target); // плашка появляется уже с нужным содержимым
            }
        }
        let streams = waving && self.streams(&art.settings);
        self.lang.go(on(streams), 0.24, dt);
        self.stream += dt * if self.status == Status::Working { 13.0 } else { 2.0 + 7.0 * self.live.x.clamp(0.0, 1.0) };
        let width = if melts {
            0.0
        } else if streams {
            STREAM.0
        } else if glows && self.status == Status::Done {
            41.0 + art.width(self.done_text(&art.settings)) + 20.0
        } else if glows && waving {
            art.width(&self.label(&art.settings)).max(36.0) + 56.0
        } else if glows {
            art.width(&self.text.1) + 56.0
        } else if self.status == Status::Done {
            HEIGHT
        } else if waving {
            PAD + WAVE + 12.0 + art.width(&self.label(&art.settings)).max(28.0) + PAD
        } else {
            PAD + 28.0 + art.width(&self.text.1) + PAD + 2.0
        };
        self.width.go(width, 0.26, dt);
        let height = if melts { DROP.0 * 2.0 } else { HEIGHT };
        self.height.go(height, 0.26, dt);
        self.split.go(on(melts), 0.3, dt);
        let arc = match self.status {
            Status::Listening => 0.1 + 0.78 * self.live.x.clamp(0.0, 1.0),
            Status::Done => 1.0,
            _ => 0.22,
        };
        self.arc.go(arc, if self.status == Status::Listening { 0.14 } else { 0.4 }, dt);
        if waving || self.calm {
            // громкость голоса растёт снизу, туда свет и возвращается
            self.turn += (self.turn.round() - self.turn) * (dt * 10.0).min(1.0);
        } else {
            self.turn += dt * 0.62;
        }
        for _ in 0..4 {
            self.shake.1 -= (self.shake.0 * 620.0 + self.shake.1 * 11.0) * dt / 4.0;
            self.shake.0 += self.shake.1 * dt / 4.0;
        }
        if was_gone || self.calm {
            self.width = Spring::at(width);
        }
        if was_gone {
            (self.height, self.split, self.arc) = (Spring::at(height), Spring::at(on(melts)), Spring::at(arc.min(0.22)));
            self.turn = 0.0;
            self.lang = Spring::at(on(streams));
        }
        self.cool.go(on(self.status != Status::Listening), 0.2, dt);
    }

    pub fn draw(&self, art: &Art) -> Result<()> {
        let look = &art.look;
        let glows = art.settings.glows();
        let (cx, cy) = (CANVAS.0 / 2.0 + self.shake.0, CANVAS.1 / 2.0);
        let r = self.height.x / 2.0;
        let half = (self.width.x / 2.0).max(r);
        let split = self.split.x;
        art.begin();
        if !self.calm {
            art.pose(0.96 + 0.04 * self.visible.x, (cx, cy), 8.0 * (1.0 - self.visible.x));
        }
        let pill = |grow: f32, dy: f32| [cx - half - grow, cy - r - grow + dy, cx + half + grow, cy + r + grow + dy];
        let swing = (self.age * 0.65 * TAU).cos() * DROP.2 * split;
        let side = |x: f32| (x, 0.0, DROP.1 * split);
        let melted = if split > 0.01 { drops(&[(0.0, half - r, r), side(swing), side(-swing)]) } else { Vec::new() };
        for i in 0..16 {
            // к краю слои прозрачнее, поэтому у тени нет видимой границы
            let (grow, fade) = (i as f32 * 1.2, 1.0 - i as f32 / 16.0);
            let (black, alpha) = ((0.0, 0.0, 0.0), 0.028 * fade * fade);
            if melted.is_empty() {
                art.fill(pill(grow, 4.0), r + grow, black, alpha)?;
            } else {
                art.shape(&moved(&melted, (cx, cy + 4.0), grow), false, black, alpha)?;
            }
        }
        if melted.is_empty() {
            art.fill(pill(0.0, 0.0), r, look.back, 0.98)?;
            art.ring(pill(-0.5, 0.0), r - 0.5, look.ink, 0.14)?;
        } else {
            art.shape(&moved(&melted, (cx, cy), 0.0), false, look.back, 0.98)?;
            art.shape(&moved(&melted, (cx, cy), -0.5), true, look.ink, 0.14)?;
        }
        if glows {
            return self.draw_light(art, (cx, cy), half, r);
        }
        // содержимое не вылезает за края, пока ширина меняется
        art.clip(pill(0.0, 0.0));
        let left = cx - half + PAD;
        if self.wave.x > 0.01 {
            self.draw_wave(art, left, cy)?;
            art.text(&self.label(&art.settings), left + WAVE + 12.0, cy, look.ink, 0.86 * self.wave.x)?;
        }
        if self.note.x > 0.01 {
            let (icon, text) = &self.text;
            let color = if self.status == Status::Hello { look.ink } else { look.warn };
            art.icon(*icon, left - 1.0, cy, color, self.note.x)?;
            art.text(text, left + 28.0, cy, look.ink, self.note.x)?;
        }
        if self.done.x > 0.01 {
            self.draw_check(art, cx, cy, look.ok, 0.05)?;
        }
        art.unclip();
        art.end()
    }

    /// Свет по краю и содержимое чёрной плашки.
    fn draw_light(&self, art: &Art, (cx, cy): (f32, f32), half: f32, r: f32) -> Result<()> {
        let look = &art.look;
        let warns = self.unheard() || self.status != Status::Hello && self.note.x > 0.5;
        let beat = if self.unheard() && !self.calm { 0.6 + 0.4 * (self.age * 4.0).sin() } else { 1.0 };
        let hue = if warns { look.warn } else { look.voice };
        let bright = beat * (1.0 - self.split.x * 2.5).clamp(0.0, 1.0);
        if bright > 0.0 {
            const PARTS: usize = 60;
            let (w, h) = (half * 2.0 - 5.0, r * 2.0 - 5.0);
            let reach = self.arc.x.clamp(0.0, 1.0) / 2.0;
            let whole = ((self.arc.x - 0.9) / 0.09).clamp(0.0, 1.0);
            let at = |q: f32| {
                let p = edge(w, h, self.turn + q * reach);
                (cx + p.0, cy + p.1)
            };
            // от концов к середине: яркое ложится поверх бледного
            for i in 0..PARTS {
                let i = if i % 2 == 0 { i / 2 } else { PARTS - 1 - i / 2 };
                let q = i as f32 / PARTS as f32 * 2.0 - 1.0;
                let step = 2.0 / PARTS as f32;
                let tail = 1.0 - (q + step / 2.0).abs().powf(2.2) * (1.0 - whole);
                art.line(at(q), at(q + step), 2.0, blend(look.back, hue, bright * tail), 1.0)?;
            }
        }
        art.clip([cx - half + 5.0, cy - r, cx + half - 5.0, cy + r]);
        let middle = |text: &str, a: f32| art.text(text, cx - art.width(text) / 2.0, cy, look.ink, a);
        if self.wave.x > 0.01 {
            middle(&self.label(&art.settings), self.wave.x * (1.0 - self.lang.x * 2.0).clamp(0.0, 1.0))?;
            self.draw_stream(art, (cx, cy), half, self.wave.x * (self.lang.x * 2.0 - 1.0).clamp(0.0, 1.0))?;
        }
        if self.note.x > 0.01 {
            middle(&self.text.1, self.note.x)?;
        }
        if self.done.x > 0.01 {
            self.draw_check(art, cx - half + 25.0, cy, look.voice, 0.12)?;
            art.text(self.done_text(&art.settings), cx - half + 41.0, cy, look.ink, self.done.x)?;
        }
        art.unclip();
        art.end()
    }

    /// Буквы языка речи плывут к середине и за светлой чертой становятся буквами языка перевода.
    fn draw_stream(&self, art: &Art, (cx, cy): (f32, f32), half: f32, alpha: f32) -> Result<()> {
        if alpha <= 0.0 {
            return Ok(());
        }
        let Palette { ink, voice, .. } = art.look;
        let s = &art.settings;
        let live = if self.status == Status::Listening { self.live.x.clamp(0.0, 1.0) } else { 0.6 };
        let sides = [s.speech(), s.target().unwrap_or_default()].map(|l| translate::letters(l).chars().collect::<Vec<_>>());
        let reach = half - 14.0;
        let count = (reach / STREAM.1).ceil() as i32 + 1;
        for i in -count..=count {
            let x = (i as f32 + self.stream.fract()) * STREAM.1;
            let id = (self.stream as i32 - i) as usize;
            let far = (1.0 - x.abs() / reach).clamp(0.0, 1.0);
            let y = cy + (id as f32 * 2.4).sin() * (1.0 + 4.0 * live) * far;
            // у самой черты буква гаснет и по другую сторону загорается уже новой
            let light = (far * 2.2).min(1.0) * ((x.abs() - 2.0) / 7.0).clamp(0.0, 1.0) * alpha;
            for (letters, color, seen) in [(&sides[0], ink, if x < 0.0 { 0.55 } else { 0.0 }), (&sides[1], voice, if x < 0.0 { 0.0 } else { 1.0 })] {
                if seen * light > 0.01 && !letters.is_empty() {
                    let letter = letters[id.wrapping_mul(7) % letters.len()].to_string();
                    art.text(&letter, cx + x - art.width(&letter) / 2.0, y, color, seen * light)?;
                }
            }
        }
        let tall = 7.0 + 6.0 * live;
        for (wide, bright) in [(7.0, 0.10), (4.0, 0.18), (1.6, 0.95)] {
            art.line((cx, cy - tall), (cx, cy + tall), wide, voice, bright * alpha)?;
        }
        Ok(())
    }

    fn draw_wave(&self, art: &Art, x: f32, cy: f32) -> Result<()> {
        let mix = |a: f32, b: f32| a + (b - a) * self.cool.x;
        let Palette { voice, ink, .. } = art.look;
        let color = blend(voice, ink, self.cool.x);
        // при распознавании по застывшей волне бежит свет
        let beam = (self.age / 0.9).fract() * (BARS as f32 + 8.0) - 4.0;
        let bars = self.bars.iter().copied().chain([self.live.x]);
        for (i, level) in bars.enumerate() {
            let place = i as f32 - self.phase;
            let edge = ((place + 0.5) / 3.0).clamp(0.0, 1.0) * (BARS as f32 - place).clamp(0.0, 1.0);
            let light = 0.35 + 0.65 * (-(place - beam).powi(2) / 7.0).exp();
            let alpha = edge * mix(1.0, light) * self.wave.x;
            let (bx, h) = (x + (place + 0.5) * STEP, 1.5 + 12.5 * level.clamp(0.0, 1.0));
            art.fill([bx - 1.5, cy - h, bx + 1.5, cy + h], 1.5, color, alpha)?;
        }
        Ok(())
    }

    /// Галочка прорисовывается одним росчерком.
    fn draw_check(&self, art: &Art, cx: f32, cy: f32, color: Color, wait: f32) -> Result<()> {
        let p = if self.calm { 1.0 } else { 1.0 - (1.0 - ((self.age - wait) / 0.2).clamp(0.0, 1.0)).powi(4) };
        let at = |x: f32, y: f32| (cx + x, cy + y);
        let between = |a: (f32, f32), b: (f32, f32), k: f32| (a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k);
        let (a, b, c) = (at(-7.0, 0.5), at(-2.0, 5.5), at(7.5, -5.0));
        if p > 0.0 {
            art.line(a, between(a, b, (p / 0.35).min(1.0)), 2.6, color, self.done.x)?;
        }
        if p > 0.35 {
            art.line(b, between(b, c, (p - 0.35) / 0.65), 2.6, color, self.done.x)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(scene: &mut Scene, art: &Art, seconds: f32, level: f32) {
        for _ in 0..(seconds * 60.0) as usize {
            scene.step(1.0 / 60.0, level, art);
        }
    }

    #[test]
    fn messages_leave_by_themselves() {
        for (plate, status) in ["light", "wave"].into_iter().flat_map(|p| [Status::Hello, Status::Done, Status::NoMic, Status::Nothing, Status::Copied, Status::NoUndo, Status::Original].map(|s| (p, s))) {
            let art = Art::plain(&Settings { plate: plate.into(), ..Settings::default() });
            let mut s = Scene::new(false);
            s.set(status, &art.settings);
            play(&mut s, &art, status.stay() - 0.1, 0.0);
            assert!(!s.gone(), "{status:?} пропала рано");
            play(&mut s, &art, 0.7, 0.0);
            assert!(s.gone(), "{status:?} не ушла");
        }
    }

    #[test]
    fn drops_part_and_join() {
        let count = |x: f32| drops(&[(0.0, 0.0, 12.5), (x, 0.0, 11.5), (-x, 0.0, 11.5)]).len();
        assert_eq!([count(0.0), count(10.0), count(34.0)], [1, 1, 3]);
        // одна капля - та же плашка
        let one = drops(&[(0.0, 24.0, 22.0)]);
        assert!(one[0].iter().all(|&(x, y)| (((x.abs() - 24.0).max(0.0)).hypot(y) - 22.0).abs() < 0.05), "{one:?}");
    }

    #[test]
    fn edge_goes_around() {
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).hypot(a.1 - b.1) < 0.01;
        assert!(near(edge(92.0, 44.0, 0.0), (0.0, 22.0)) && near(edge(92.0, 44.0, 0.5), (0.0, -22.0)));
        assert!(near(edge(92.0, 44.0, 0.25), (46.0, 0.0)) && near(edge(92.0, 44.0, -0.25), (-46.0, 0.0)));
        assert!((0..1000).all(|i| {
            let (a, b) = (edge(92.0, 44.0, i as f32 / 1000.0), edge(92.0, 44.0, (i + 1) as f32 / 1000.0));
            (a.0 - b.0).hypot(a.1 - b.1) < 0.3
        }));
    }

    #[test]
    fn recording_stays_and_warns_when_silent() {
        let art = Art::plain(&Settings::default());
        let mut s = Scene::new(false);
        s.set(Status::Listening, &art.settings);
        play(&mut s, &art, 2.0, 0.0);
        assert_eq!(s.label(&art.settings), "Тебя не слышно");
        play(&mut s, &art, 63.5, 0.6);
        assert!(!s.gone());
        assert_eq!(s.label(&art.settings), "1:05");
    }

    #[test]
    fn texts_fit_canvas() {
        // Verdana - один из самых широких обычных шрифтов
        for (ui, toggle) in [("ru", false), ("en", true)] {
            let s = Settings { ui: ui.into(), toggle, font: "Verdana".into(), ..Settings::default() };
            let art = Art::plain(&s);
            for (_, text) in Status::ALL.into_iter().filter_map(|status| status.note(&s)) {
                assert!(art.width(&text) + 100.0 < CANVAS.0, "{text}");
            }
        }
    }
}
