//! Перевод диктовки: какие языки есть, их загрузка с сервера Mozilla и путь через английский.

use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use serde::Serialize;

use crate::marian::Model;
use crate::settings::{self, Settings};
use crate::{os, update};

/// Код, названия по-русски и по-английски, буквы для плашки.
pub const LANGS: [(&str, &str, &str, &str); 11] = [
    ("en", "английский", "English", "ADFGHKQRSW"),
    ("ru", "русский", "Russian", "БДЖИФЦЧШЭЮЯ"),
    ("uk", "украинский", "Ukrainian", "ҐЄІЇЖЛФЦЩЮЯ"),
    ("de", "немецкий", "German", "ÄGKÖRSTÜWZ"),
    ("es", "испанский", "Spanish", "ÁDEÍLNÑÓRÚ"),
    ("fr", "французский", "French", "ÀBÇÉÈLÊÔQU"),
    ("it", "итальянский", "Italian", "ABCÈGILOÒZ"),
    ("pt", "португальский", "Portuguese", "ÃÁBÇÊLMÕÓU"),
    ("pl", "польский", "Polish", "ĄĆĘKŁŃÓŚŹŻ"),
    ("tr", "турецкий", "Turkish", "ÂBÇĞIİKÖŞÜ"),
    ("zh", "китайский", "Chinese", "你好文字语言中说话天"),
];

const SERVER: &str = "https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models";

/// Имя файла и сумма распакованного.
type File = (&'static str, &'static str);

/// Пара языков, папка на сервере, файлы: модель, словарь входа и, если он другой, словарь выхода.
const PAIRS: [(&str, &str, &[File]); 12] = [
    ("ru-en", "next26_RSpwfHrcSUC_rKTnhOEXzw", &[
        ("model.ruen.intgemm.alphas.bin", "aa0efa194b3dbd2da129ba0b8db8ef139126cb0914e57072f62061294746f1e2"),
        ("vocab.ruen.spm", "de8af5f87e231ee4016cec4bb482e6b584cb1ca34dcb624fc7b8398f25bb35df"),
    ]),
    ("en-ru", "retrain_base-memory_KJ23-iDVTcymG1ZldWY17w", &[
        ("model.enru.intgemm.alphas.bin", "184cb5cda528eeefc0f75f5d0035d787b71d74af135e3c5608d01ae02ecfb920"),
        ("vocab.enru.spm", "56ee63e14e8cb926c394242adc3ed7cc602644c3d33058cff2ce2959d52a6258"),
    ]),
    ("uk-en", "spring-2024_WEPBsc-zQWSDn34b5KFscw", &[
        ("model.uken.intgemm.alphas.bin", "2e7b8bc9d2569d8b4ae244e964cdc343a0aa3735cc83ecb664be84a37cb45f48"),
        ("vocab.uken.spm", "8b51480dfc4ca2d7a08d2bfdaa9e57353ca97e6cf3d5f9aba4c0179d3665bfc0"),
    ]),
    ("en-uk", "docmt-vocab_a2OVwdI-Sg-SBZ_0Joqb0w", &[
        ("model.enuk.intgemm.alphas.bin", "ed8bb4a811e1c45a259e91052080d25e5c8b4e2df0e59cb1521c04a57855ef97"),
        ("vocab.enuk.spm", "4dd6a91feff71e745395dcc0d52f885848ca0d843d5f70628ca51b3be1b70b45"),
    ]),
    ("en-de", "retrain_hr_fix_names_SCgGhxUPQ2WAECHLRtzrMg", &[
        ("model.ende.intgemm.alphas.bin", "8df29d9494d19f47fd5d97c6a73474c6f657e9f81c1a607c431d02befdf3810f"),
        ("vocab.ende.spm", "69f730becafa48e3bb2c244eab66456877c08959a02f2bd5519b5a3088b62f9c"),
    ]),
    ("en-es", "retrain_hr_fix_names_CUAEXUHoQum_cFqh-ZAryw", &[
        ("model.enes.intgemm.alphas.bin", "3b1c399511c01c84c36fae5c0524df44096288efdc8236e182b5c97d7ad2244c"),
        ("vocab.enes.spm", "5ae254fa9b15aa182e70fd2a6186b1333c63a29a48043a9224c6aa4fcac058ad"),
    ]),
    ("en-fr", "retrain_hr_NLIxDbE1TBGyOTI-zwZagw", &[
        ("model.enfr.intgemm.alphas.bin", "6322e296d4fecfe395a8d5723da4ec37ecbe6d7613bb1dfcf4b28e2a47498b68"),
        ("vocab.enfr.spm", "783abf3abe075afdf8d85d233994bef2c3a064e935ab1bed946820aff6ac002a"),
    ]),
    ("en-it", "retrain_hr_fix_names_GPSr_u8PSmC9fOx1ZDCHoA", &[
        ("model.enit.intgemm.alphas.bin", "248f47568788ecc351da7e5e07064d4153b4f71e011364ae2c931ffeec4d1cc2"),
        ("vocab.enit.spm", "3ef0211d4ae6db21440892f180f2019fe2bfc110a330ffa9d2eca9665e4f2bc5"),
    ]),
    ("en-pt", "retrain_hr_fix_names_Vnb0RUXTTd67hR-oLHM3eg", &[
        ("model.enpt.intgemm.alphas.bin", "07892fd2544ee79dcb643615d8f2debb9793fae16842e87c328e27a3dd26a770"),
        ("vocab.enpt.spm", "d9f46182823d5bbc84201252b2dfcac28f63e561f0ec827ed858f241864c9def"),
    ]),
    ("en-pl", "retrain_hr_fix_names_YmTlfuUsSKCbUp75UXaUuw", &[
        ("model.enpl.intgemm.alphas.bin", "b0b59716bcc8f46b8dc6ab5c32a2732acaad42a5a6d9ae9b472526a1bb0d71d4"),
        ("vocab.enpl.spm", "2000f182efa8ce5f69bc3f9e574666b5bc2c0af684eedd32f69d15aa9021ea85"),
    ]),
    ("en-tr", "spring-2024_LiFGeNrEQpKdNlziG2qP_A", &[
        ("model.entr.intgemm.alphas.bin", "ea3cd4ee09de190df265c78d84260e277a9a8a3ddff05eb55d72afe7fc0fdbf4"),
        ("vocab.entr.spm", "a220363d60391f7ce3df8ec9785424dbc00c24d5786d1a4308cf8ca3ed3385c2"),
    ]),
    ("en-zh", "llmaat_finetune10M_qe8_f2_ByQcSxGXQRqGi-UTxYE43g", &[
        ("model.enzh.intgemm.alphas.bin", "4e5accc141373565ddc8fa1565bceaa8d0c3482a82cab8131c719ebcc6c2157c"),
        ("srcvocab.enzh.spm", "bd9b65504acc6d9726dd281f7defc2adb7c2c22d0688fe2f84697de25197c8c5"),
        ("trgvocab.enzh.spm", "aded6993c36e440284d11cec3f6b8aef9c0e43188a772d80be342a713adf223d"),
    ]),
];

static BUSY: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicBool = AtomicBool::new(false);
static LOADED: Mutex<Vec<(&str, Model)>> = Mutex::new(Vec::new());

type Pair = &'static (&'static str, &'static str, &'static [File]);

/// Какие модели нужны по порядку: прямые есть только с английским.
fn route(from: &str, to: &str) -> Vec<Pair> {
    let steps = [(from != "en").then(|| format!("{from}-en")), (to != "en").then(|| format!("en-{to}"))];
    if from == to {
        return Vec::new();
    }
    steps.iter().flatten().filter_map(|step| PAIRS.iter().find(|p| p.0 == step)).collect()
}

fn path(pair: Pair, file: &File) -> PathBuf {
    os::cache().join("langs").join(pair.0).join(&file.1[..16]).with_extension(file.0)
}

fn missing(pairs: &[Pair]) -> Vec<(Pair, &'static File)> {
    pairs.iter().flat_map(|&p| p.2.iter().map(move |f| (p, f))).filter(|(p, f)| !path(p, f).is_file()).collect()
}

fn wanted(s: &Settings) -> Vec<Pair> {
    s.target().map_or(Vec::new(), |to| route(s.speech(), to))
}

#[derive(Serialize)]
pub struct State {
    ready: bool,
    failed: bool,
    /// Скачано из текущего файла, МБ.
    got: u64,
}

pub fn state(s: &Settings) -> State {
    let missing = missing(&wanted(s));
    let got = missing.first().and_then(|(p, f)| path(p, f).with_extension("part").metadata().ok()).map_or(0, |m| m.len() >> 20);
    State { ready: missing.is_empty(), failed: FAILED.load(Relaxed), got }
}

/// Скачивает недостающее для выбранного языка в отдельном потоке.
pub fn prepare() {
    if missing(&wanted(&settings::get())).is_empty() || BUSY.swap(true, Relaxed) {
        return;
    }
    FAILED.store(false, Relaxed);
    std::thread::spawn(|| {
        // язык могли сменить во время загрузки
        while let Some((pair, file)) = missing(&wanted(&settings::get())).first() {
            if !fetch(pair, file) {
                FAILED.store(true, Relaxed);
                break;
            }
        }
        BUSY.store(false, Relaxed);
    });
}

fn fetch(pair: Pair, file: &File) -> bool {
    let to = path(pair, file);
    let part = to.with_extension("part");
    let _ = std::fs::create_dir_all(to.with_file_name(""));
    let got = update::curl(&["-o", &part.to_string_lossy(), &format!("{SERVER}/{}/{}/exported/{}.gz", pair.0, pair.1, file.0)]).is_some();
    let mut data = Vec::new();
    let read = got && std::fs::File::open(&part).is_ok_and(|f| flate2::read::GzDecoder::new(f).take(1 << 27).read_to_end(&mut data).is_ok());
    // под своим именем файл появляется только целым
    let kept = read && os::sha256(&data) == file.1 && std::fs::write(&part, data).is_ok() && std::fs::rename(&part, &to).is_ok();
    if !kept {
        let _ = std::fs::remove_file(&part);
    }
    kept
}

/// Перевод на выбранный язык. None - модель ещё не скачана или файл испорчен.
pub fn text(s: &Settings, text: &str) -> Option<String> {
    let route = wanted(s);
    let mut loaded = LOADED.lock().unwrap();
    loaded.retain(|l| route.iter().any(|p| p.0 == l.0));
    let mut text = text.to_string();
    for pair in route {
        if !loaded.iter().any(|l| l.0 == pair.0) {
            let files = pair.2.iter().map(|f| std::fs::read(path(pair, f)).ok()).collect::<Option<Vec<_>>>()?;
            let mut files = files.into_iter();
            let (model, from) = (files.next()?, files.next()?);
            loaded.push((pair.0, Model::load(model, &from, &files.next().unwrap_or_else(|| from.clone()))?));
        }
        text = loaded.iter().find(|l| l.0 == pair.0)?.1.translate(&text);
    }
    Some(text)
}

/// Освобождает память, пока не диктуют.
pub fn rest() {
    LOADED.lock().unwrap().clear();
}

pub fn letters(lang: &str) -> &'static str {
    LANGS.iter().find(|l| l.0 == lang).map_or("", |l| l.3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_is_reachable() {
        let names = |from, to| route(from, to).iter().map(|p| p.0).collect::<Vec<_>>();
        assert_eq!(names("ru", "en"), ["ru-en"]);
        assert_eq!(names("uk", "de"), ["uk-en", "en-de"]);
        assert_eq!(names("en", "ru"), ["en-ru"]);
        assert_eq!(names("ru", "ru"), [""; 0]);
        for from in ["ru", "en", "uk"] {
            for (to, ..) in LANGS.iter().filter(|l| l.0 != from) {
                assert_eq!(route(from, to).len(), 1 + (from != "en" && *to != "en") as usize, "{from}-{to}");
            }
        }
    }

    /// Нужна сеть: скачивает самую лёгкую пару в папку LOCALAPPDATA.
    #[test]
    #[ignore]
    fn downloads_language() {
        let pair = PAIRS.iter().find(|p| p.0 == "uk-en").unwrap();
        let (name, _) = pair.2[1];
        assert!(!fetch(pair, &(name, "0000000000000000")), "чужая сумма");
        assert_eq!(missing(&[pair]).len(), 2);
        assert!(pair.2.iter().all(|f| fetch(pair, f)));
        assert!(missing(&[pair]).is_empty());
        let s = Settings { speech: "uk".into(), translate: "en".into(), ..Settings::default() };
        assert_eq!(text(&s, "Доброго дня!").unwrap(), "Good afternoon!");
    }

    /// Нужны скачанные модели, папка с ними: LOCALAPPDATA.
    #[test]
    #[ignore]
    fn translates_to_every_language() {
        let phrase = "Привет! Давай созвонимся завтра в десять утра, покажу новый макет. Если не получится, напиши мне.";
        for (to, name, ..) in LANGS.iter().filter(|l| l.0 != "ru") {
            let s = Settings { translate: to.to_string(), ..Settings::default() };
            let start = std::time::Instant::now();
            let first = text(&s, phrase).expect("модель не прочиталась");
            let (load, start) = (start.elapsed(), std::time::Instant::now());
            assert_eq!(text(&s, phrase).unwrap(), first);
            println!("{name}: {first}\n  первый раз {} мс, дальше {} мс", load.as_millis(), start.elapsed().as_millis());
            assert!(first.chars().count() > 20 && !first.contains("Привет"), "{first}");
        }
        let spoken = crate::recognize(&crate::load().unwrap(), &crate::tests::wav("long.wav"), "", &crate::dict::Dict::default(), "ru");
        println!("{spoken}\n  {}", text(&Settings { translate: "en".into(), ..Settings::default() }, &spoken).unwrap());
        for (from, to, phrase) in [("en", "ru", "Hey, let's meet tomorrow at the office. I will bring the documents."), ("uk", "en", "Доброго дня! Надішліть, будь ласка, рахунок до п'ятниці."), ("uk", "ru", "Доброго дня! Надішліть, будь ласка, рахунок до п'ятниці.")] {
            let s = Settings { speech: from.into(), translate: to.into(), ..Settings::default() };
            println!("{from}-{to}: {}", text(&s, phrase).unwrap());
        }
    }
}
