//! Проверка слов по словарям Windows. Работает в своём потоке, чтобы не задерживать набор.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};

use windows::Win32::Globalization::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_IsPasswordPropertyId};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL};
use windows::core::{HSTRING, Result};

type Work = Box<dyn FnOnce() + Send>;

static THREAD: OnceLock<Sender<Work>> = OnceLock::new();

thread_local! {
    static CHECKERS: RefCell<Vec<(String, Option<ISpellChecker>)>> = const { RefCell::new(Vec::new()) };
}

pub fn in_speller(work: impl FnOnce() + Send + 'static) {
    let thread = THREAD.get_or_init(|| {
        let (tx, rx) = channel::<Work>();
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            rx.iter().for_each(|work| work());
        });
        tx
    });
    let _ = thread.send(Box::new(work));
}

fn tag(language: &str) -> &'static str {
    match language {
        "ru" => "ru-RU",
        "uk" => "uk-UA",
        _ => "en-US",
    }
}

fn checker(language: &str) -> Result<ISpellChecker> {
    unsafe {
        let factory: ISpellCheckerFactory = CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_ALL)?;
        factory.CreateSpellChecker(&HSTRING::from(tag(language)))
    }
}

/// Есть ли слово в словаре. None - словаря нет.
pub fn spelled(word: &str, language: &str) -> Option<bool> {
    CHECKERS.with_borrow_mut(|all| {
        if !all.iter().any(|c| c.0 == language) {
            all.push((language.into(), checker(language).ok()));
        }
        let checker = all.iter().find(|c| c.0 == language)?.1.as_ref()?;
        let mut mistake = None;
        let _ = unsafe { checker.Check(&HSTRING::from(word)).ok()?.Next(&mut mistake) };
        Some(mistake.is_none())
    })
}

fn explicitly_unprotected(value: &VARIANT) -> bool {
    unsafe { value.Anonymous.Anonymous.vt == VT_BOOL && value.Anonymous.Anonymous.Anonymous.boolVal.0 == 0 }
}

/// Проверка в потоке COM. При задержке или отсутствии явного ответа пропускаем ввод.
pub fn plain_field() -> bool {
    let (tx, rx) = channel();
    in_speller(move || {
        let ask = || unsafe {
            let ui: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).ok()?;
            let field = ui.GetFocusedElement().ok()?;
            let role = field.CurrentControlType().ok()?;
            if role != UIA_EditControlTypeId && role != UIA_DocumentControlTypeId { return None; }
            let value = field.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true).ok()?;
            if !explicitly_unprotected(&value) { return None; }
            field.CurrentHasKeyboardFocus().ok()?.as_bool().then_some(())
        };
        let _ = tx.send(ask().is_some());
    });
    rx.recv_timeout(std::time::Duration::from_millis(30)).unwrap_or(false)
}

/// Языки, для которых в Windows нет словаря.
pub fn no_spelling(languages: &[&'static str]) -> Vec<&'static str> {
    languages.iter().copied().filter(|l| checker(l).is_err()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_false_allows_text_input() {
        assert!(explicitly_unprotected(&VARIANT::from(false)));
        assert!(!explicitly_unprotected(&VARIANT::from(true)));
        assert!(!explicitly_unprotected(&VARIANT::default()));
        assert!(!explicitly_unprotected(&VARIANT::from(0i32)));
    }

    #[test]
    fn knows_words() {
        let (tx, rx) = channel();
        in_speller(move || tx.send((no_spelling(&["en", "ru"]), spelled("hello", "en"), spelled("ghbdtn", "en"), spelled("привет", "ru"), spelled("руддщ", "ru"))).unwrap());
        let (missing, hello, latin, russian, wrong) = rx.recv().unwrap();
        println!("нет словарей: {missing:?}");
        if missing.is_empty() {
            assert_eq!([hello, latin, russian, wrong], [Some(true), Some(false), Some(true), Some(false)]);
        }
    }
}
