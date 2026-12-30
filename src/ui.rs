//! Окно настроек: страница ui.html во встроенном браузере системы. Само окно создаёт `os`.

use serde::{Deserialize, Serialize};
use std::sync::{Mutex, mpsc};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use wry::{WebView, WebViewBuilder};

use crate::os::{self, EXTRA, KEYS, Mic, TRICKS, Window};
use crate::settings::{self, Key, Settings};
use crate::{dict, history, keys, overlay, translate, update};

/// Что присылает страница.
#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "lowercase")]
enum Ask {
    Ready,
    Updates,
    Download { version: String },
    Review { id: u32, text: String, action: Decision },
    #[cfg(target_os = "macos")]
    Grant { input: bool },
    #[cfg(target_os = "macos")]
    Dictate,
    Set { settings: Settings },
    Autostart { on: bool },
    Dict { rows: Vec<(String, String)> },
    /// Показывать громкость: открыта страница микрофона.
    Meter { on: bool },
    /// Открыт список программ, нужны запущенные.
    Apps,
    /// Скачан ли язык перевода.
    Lang,
    History,
    Copy { text: String },
    Clear,
    /// Окно ждёт клавишу для диктовки или (`trick`) для исправления и отмены.
    Bind { trick: bool },
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Decision {
    Translate,
    Original,
    Cancel,
}

struct Draft {
    id: u32,
    target: isize,
    text: String,
    source: &'static str,
    lang: &'static str,
    reply: mpsc::Sender<(String, bool)>,
}

static DRAFT: Mutex<Option<Draft>> = Mutex::new(None);
static NEXT: AtomicU32 = AtomicU32::new(1);

pub fn reviewing() -> bool {
    DRAFT.lock().unwrap().is_some()
}

pub fn cancel_review() {
    DRAFT.lock().unwrap().take();
}

pub fn review(text: String, source: &'static str, lang: &'static str, target: isize) -> Option<(String, bool)> {
    let (reply, result) = mpsc::channel();
    let id = NEXT.fetch_add(1, Relaxed);
    *DRAFT.lock().unwrap() = Some(Draft { id, target, text, source, lang, reply });
    os::open_review();
    result.recv().ok()
}

/// Страница; `ask` получает её сообщения, их надо передать в [`Page::hear`].
pub fn page<'a>(web: WebViewBuilder<'a>, ask: impl Fn(String) + 'static) -> WebViewBuilder<'a> {
    let back = if settings::get().dark() { (0x22, 0x22, 0x26, 255) } else { (0xF6, 0xF6, 0xF7, 255) };
    web.with_html(include_str!("ui.html"))
        .with_background_color(back)
        .with_navigation_handler(|url| url.starts_with("about:") || url.starts_with("data:"))
        .with_ipc_handler(move |message| ask(message.into_body()))
}

pub struct Page {
    pub web: WebView,
    pub window: Window,
    pub meter: Option<Mic>,
}

impl Page {
    pub fn pending(&self) {
        self.call("release", &update::state());
        #[cfg(windows)]
        {
            let s = settings::get();
            self.call("speechMode", &(s.speech, s.follow_layout));
        }
        let draft = DRAFT.lock().unwrap().as_ref().map(|d| (d.id, d.text.clone(), d.lang, d.target == 0, d.source));
        if let Some(draft) = draft {
            self.call("review", &draft);
        }
    }

    pub fn call(&self, name: &str, value: &impl Serialize) {
        let value = serde_json::to_string(value).unwrap_or("null".into());
        let _ = self.web.evaluate_script(&format!("app.{name}({value})"));
    }

    pub fn hear(&mut self, message: &str) {
        match serde_json::from_str(message) {
            Ok(ask) => self.answer(ask),
            Err(e) => self.call("fail", &e.to_string()),
        }
    }

    fn answer(&mut self, ask: Ask) {
        match ask {
            Ask::Review { id, text, action } => {
                let Some(draft) = DRAFT.lock().unwrap().take_if(|d| d.id == id) else { return };
                os::finish_review(&self.window, draft.target);
                if action != Decision::Cancel && !text.trim().is_empty() {
                    let _ = draft.reply.send((text.trim().to_owned(), action == Decision::Translate));
                }
            }
            Ask::Updates => self.call("release", &update::state()),
            Ask::Download { version } => {
                update::download(version);
                self.call("release", &update::state());
            }
            #[cfg(target_os = "macos")]
            Ask::Grant { input } => os::grant(input),
            #[cfg(target_os = "macos")]
            Ask::Dictate => {
                self.meter = None;
                os::dictate();
            }
            Ask::Ready => {
                let names = |keys: &[Key]| keys.iter().map(|&(id, _, ru, en)| (id, ru, en)).collect::<Vec<_>>();
                self.call("init", &serde_json::json!({
                    "settings": settings::get(),
                    "version": update::VERSION,
                    "autostart": os::autostart(),
                    "keys": names(KEYS),
                    "tricks": names(TRICKS),
                    "extra": names(EXTRA),
                    "missing": os::no_spelling(&["en", "ru", "uk"]),
                    "fonts": os::fonts(),
                    "mics": os::mics(),
                    "langs": translate::LANGS.map(|l| (l.0, l.1, l.2)),
                    "rows": dict::rows(&dict::read()),
                }));
                #[cfg(target_os = "macos")]
                {
                    self.call("access", &os::access());
                    self.call("recording", &os::recording());
                }
                self.pending();
                os::reveal(&self.window);
                let _ = self.web.focus();
            }
            Ask::Set { settings: new } => {
                let mic_changed = new.mic != settings::get().mic;
                if let Err(e) = settings::set(new.clone()) {
                    self.call("fail", &format!("{}: {e}", new.say("Настройки не сохранились", "Settings were not saved")));
                }
                keys::apply(&new);
                translate::prepare();
                #[cfg(windows)]
                os::tray_recording(false);
                #[cfg(target_os = "macos")]
                {
                    self.call("access", &os::access());
                    os::refresh_tray();
                }
                os::dress(&self.window, &new);
                if mic_changed && self.meter.is_some() {
                    self.meter = Mic::open(&new.mic).ok();
                }
            }
            Ask::Autostart { on } => {
                if let Err(e) = os::set_autostart(on) {
                    self.call("fail", &e);
                }
                self.call("autostart", &os::autostart());
            }
            Ask::Dict { rows } => {
                if let Err(e) = dict::write(&dict::with_rows(&dict::read(), &rows)) {
                    self.call("fail", &format!("{}: {e}", settings::get().say("Словарь не сохранился", "Dictionary was not saved")));
                }
            }
            Ask::Meter { on } => {
                self.meter = None;
                os::meter(&self.window, on);
            }
            Ask::Bind { trick } => self.call("bound", &keys::bind(trick)),
            Ask::Apps => self.call("apps", &os::apps()),
            Ask::Lang => self.call("lang", &translate::state(&settings::get())),
            Ask::History => self.call("history", &history::all()),
            Ask::Copy { text } => os::copy(&text),
            Ask::Clear => {
                history::clear();
                self.call("history", &history::all());
            }
        }
    }

    /// Громкость за последние 50 мс. Микрофон открывается здесь же, поэтому подключённый на ходу оживает сам.
    pub fn level(&mut self) {
        #[cfg(target_os = "macos")]
        if os::recording() {
            self.meter = None;
            self.call("level", &overlay::level());
            return;
        }
        if self.meter.is_none() {
            self.meter = Mic::open(&settings::get().mic).ok();
        }
        let mut pcm = Vec::new();
        if self.meter.as_ref().is_some_and(|m| m.read(&mut pcm).is_err()) {
            self.meter = None;
        }
        self.call("level", &if pcm.is_empty() { 0.0 } else { overlay::loudness(&pcm) });
    }
}
