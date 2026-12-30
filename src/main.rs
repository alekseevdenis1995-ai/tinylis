//! Диктовка в любое окно: зажать клавишу, сказать, отпустить.

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod dict;
mod history;
mod keys;
mod layout;
mod marian;
mod overlay;
mod phrase;
mod settings;
mod translate;
mod ui;
mod update;
#[cfg(windows)]
mod win;
#[cfg(windows)]
use win as os;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as os;

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use dict::{Dict, forms};
use keys::Cmd;
use os::{Mic, show};
use overlay::Status;
use tinyasr::{DEFAULT_BEAM, Files, Models, Transcription};

/// Короче этого - случайное нажатие (отсчёты, 0,3 с).
const MIN_SAMPLES: usize = 16_000 * 3 / 10;

fn main() {
    if let Err(e) = run() {
        os::alert(&e);
    }
}

fn run() -> Result<(), String> {
    if !os::single_instance() {
        os::open_settings_of_running();
        return Ok(());
    }
    std::fs::create_dir_all(data()).map_err(|e| format!("{}: {e}", data().display()))?;
    let models = load()?;
    update::watch();
    translate::prepare();
    os::run(move |rx| worker(rx, &models)).map_err(|e| e.to_string())
}

/// Папка словаря и настроек: профиль пользователя, а если dict.txt лежит рядом с exe - то там (переносная версия).
pub fn data() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    match exe.parent() {
        Some(dir) if dir.join("dict.txt").is_file() => dir.into(),
        _ => os::profile().join("tinylis"),
    }
}

/// Модели лежат внутри exe, поэтому программа состоит из одного файла.
fn load() -> Result<Models, String> {
    let files = Files { asr: include_bytes!("../models/en-ru-uk.tzf"), vad: include_bytes!("../models/silero_vad.onnx") };
    let mut m = Models::load(files)?;
    m.set_threads(4);
    Ok(m)
}

fn worker(rx: Receiver<Cmd>, models: &Models) {
    loop {
        let target = match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(Cmd::Start(target)) => target,
            Ok(_) => continue,
            Err(RecvTimeoutError::Timeout) => {
                translate::rest();
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let settings = settings::get();
        #[cfg(windows)]
        if settings.follow_layout {
            os::capture_layout(target);
            if settings.target().is_some() { translate::prepare(); }
        }
        let recorded = record(&rx, &settings);
        keys::recording_ended();
        os::tray_recording(false);
        let pcm = match recorded {
            Ok(Some(pcm)) if pcm.len() >= MIN_SAMPLES => pcm,
            Ok(_) => {
                show(Status::Hidden);
                continue;
            }
            Err(_error) => {
                show(Status::NoMic);
                #[cfg(target_os = "macos")]
                os::mic_error(_error);
                continue;
            }
        };
        show(Status::Working);
        let mut dict = Dict::parse(&dict::read());
        if settings.brands {
            dict = dict.with_brands();
        }
        let text = recognize(models, &pcm, &os::title(target), &dict, settings.speech());
        if settings.commands && phrase::is_undo(&text) {
            show(if keys::undo() { Status::Done } else { Status::NoUndo });
            continue;
        }
        let mut original = false;
        let mut cancelled = false;
        let mut reviewed = false;
        let app = if target == 0 { String::new() } else { os::app(target) };
        let mut text = settings.finish(text, &app, |text| {
            let Some(lang) = settings.target().filter(|_| overlay::translating() && !text.is_empty()) else {
                return text;
            };
            show(Status::Hidden);
            let Some((text, translate)) = ui::review(text, settings.speech(), lang, target) else {
                cancelled = true;
                return String::new();
            };
            reviewed = true;
            if !translate { return text; }
            show(Status::Working);
            translate::text(&settings, &text).unwrap_or_else(|| {
                original = true;
                translate::prepare();
                text
            })
        });
        if cancelled { continue; }
        if text.is_empty() {
            show(Status::Nothing);
            continue;
        }
        history::add(&text);
        if !text.ends_with('\n') {
            text.push(' ');
        }
        if reviewed && target != 0 {
            for _ in 0..15 {
                if os::front() == target { break; }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        if target != 0 && os::type_text(target, &text) {
            keys::inserted(target, text.chars().count());
            show(if original { Status::Original } else { Status::Done });
        } else {
            os::copy(text.trim_end());
            show(Status::Copied);
        }
    }
}

/// Пишет до команды «стоп». None - отмена.
fn record(rx: &Receiver<Cmd>, s: &settings::Settings) -> os::Result<Option<Vec<f32>>> {
    overlay::set_translating(s.target().is_some() && s.translate_always);
    overlay::set_level(0.0);
    os::tray_recording(true);
    let mic = Mic::open(&s.mic)?;
    show(Status::Listening);
    #[cfg(target_os = "macos")]
    let mut last_sound = std::time::Instant::now();
    let mut pcm = Vec::new();
    loop {
        std::thread::sleep(Duration::from_millis(10));
        let had = pcm.len();
        mic.read(&mut pcm)?;
        if pcm.len() > had {
            overlay::set_level(overlay::loudness(&pcm[had..]));
        }
        #[cfg(target_os = "macos")]
        {
            if pcm.len() > had {
                last_sound = std::time::Instant::now();
                if pcm.len() / 16000 != had / 16000 {
                    os::elapsed((pcm.len() / 16000) as u64);
                }
            } else if last_sound.elapsed() > Duration::from_secs(4) {
                return Err(s.say("от микрофона нет данных", "no microphone data").into());
            }
        }
        match rx.try_recv() {
            Ok(Cmd::Stop) => break,
            Ok(Cmd::Cancel) => return Ok(None),
            Ok(Cmd::Translate) => overlay::set_translating(s.target().is_some() && !overlay::translating()),
            _ => {}
        }
    }
    // клавишу часто отпускают на последнем слоге
    std::thread::sleep(Duration::from_millis(150));
    mic.read(&mut pcm)?;
    #[cfg(target_os = "macos")]
    if pcm.is_empty() && last_sound.elapsed() >= Duration::from_secs(1) {
        return Err(s.say("от микрофона нет данных", "no microphone data").into());
    }
    Ok(Some(pcm))
}

fn recognize(models: &Models, pcm: &[f32], title: &str, dict: &Dict, lang: &str) -> String {
    let mut t = Transcription::new(models, lang, DEFAULT_BEAM).expect("в модели есть ru, en и uk");
    let title = title.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3);
    let hints: Vec<String> = title.chain(dict.hints.iter().map(String::as_str)).flat_map(forms).collect();
    t.set_context_phrases(&hints.iter().map(String::as_str).collect::<Vec<_>>(), 0.0);
    t.push(pcm);
    t.finish();
    let words: Vec<String> = t.flatten().map(|w| w.text).collect();
    dict.apply(&words.join(" "))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn wav(name: &str) -> Vec<f32> {
        let b = std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join(name)).unwrap();
        let data = b.windows(4).position(|w| w == b"data").unwrap() + 8;
        b[data..].chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0).collect()
    }

    fn hear(name: &str, title: &str, dict: &str) -> String {
        let m = load().unwrap();
        let pcm = wav(name);
        let t = std::time::Instant::now();
        let text = recognize(&m, &pcm, title, &Dict::parse(dict), "ru");
        println!("{name}: {:.1} с звука за {} мс: {text}", pcm.len() as f32 / 16000.0, t.elapsed().as_millis());
        text
    }

    #[test]
    fn plain_speech() {
        let t = hear("simple.wav", "", "");
        assert!(t.starts_with("Привет") && t.contains("начинайте без меня"), "{t}");
    }

    #[test]
    fn several_sentences() {
        let t = hear("long.wav", "", "");
        assert!(t.starts_with("Добрый день") && t.contains("договор") && t.contains("новую версию"), "{t}");
    }

    #[test]
    fn context_and_dict() {
        assert!(!hear("terms.wav", "", "").contains("Бекмурзаеву"));
        let t = hear("terms.wav", "Заур Бекмурзаев – (3)", "Сигматон\nфлоутик = Flowtik");
        assert!(t.contains("Зауру Бекмурзаеву") && t.contains("в Сигматоне") && t.contains("Flowtik"), "{t}");
    }

    #[test]
    fn model_has_offered_languages() {
        let m = load().unwrap();
        assert!(["ru", "en", "uk"].iter().all(|l| m.langs().contains(l)), "{:?}", m.langs());
    }

    #[test]
    fn silence_gives_nothing() {
        let m = load().unwrap();
        assert_eq!(recognize(&m, &vec![0.0; 32000], "Чат", &Dict::default(), "ru"), "");
    }
}
