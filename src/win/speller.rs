//! Проверка слов по словарям Windows. Работает в своём потоке, чтобы не задерживать набор.

use std::cell::RefCell;
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, channel};

use windows::Win32::Globalization::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern, IUIAutomationTextRange,
    TextPatternRangeEndpoint_End as END, TextPatternRangeEndpoint_Start as START, TextUnit_Character as CHARACTER,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_IsPasswordPropertyId, UIA_TextPatternId,
};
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

fn plain_focus(ui: &IUIAutomation) -> Option<IUIAutomationElement> {
    unsafe {
        let field = ui.GetFocusedElement().ok()?;
        let role = field.CurrentControlType().ok()?;
        if role != UIA_EditControlTypeId && role != UIA_DocumentControlTypeId { return None; }
        let value = field.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true).ok()?;
        if !explicitly_unprotected(&value) { return None; }
        field.CurrentHasKeyboardFocus().ok()?.as_bool().then_some(field)
    }
}

/// Проверка в потоке COM. При задержке или отсутствии явного ответа пропускаем ввод.
pub fn plain_field() -> bool {
    let (tx, rx) = channel();
    in_speller(move || {
        let ui = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL) }.ok();
        let _ = tx.send(ui.as_ref().and_then(plain_focus).is_some());
    });
    rx.recv_timeout(std::time::Duration::from_millis(30)).unwrap_or(false)
}

fn selection(pattern: &IUIAutomationTextPattern) -> Option<IUIAutomationTextRange> {
    unsafe {
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 { return None; }
        ranges.GetElement(0).ok()
    }
}

fn text_of(range: &IUIAutomationTextRange, limit: usize) -> Option<String> {
    let text = unsafe { range.GetText(limit as i32 + 1) }.ok()?;
    if text.len() > limit { return None; }
    String::from_utf16(&text).ok()
}

fn correction_range(original: &IUIAutomationTextRange) -> Option<(IUIAutomationTextRange, String, bool)> {
    unsafe {
        let range = original.Clone().ok()?;
        if range.CompareEndpoints(START, &range, END).ok()? != 0 {
            let text = text_of(&range, 65536)?;
            return Some((range, text, true));
        }
        let cursor = original.Clone().ok()?;
        let word = crate::layout::before_caret(|_| {
            cursor.MoveEndpointByRange(END, &cursor, START).ok()?;
            match cursor.MoveEndpointByUnit(START, CHARACTER, -1).ok()? {
                0 => Some(None),
                -1 => {
                    let text = text_of(&cursor, 2)?;
                    let mut chars = text.chars();
                    let c = chars.next()?;
                    chars.next().is_none().then_some(Some(c))
                }
                _ => None,
            }
        })?;
        let count = word.chars().count() as i32;
        if range.MoveEndpointByUnit(START, CHARACTER, -count).ok()? != -count { return None; }
        Some((range, word, false))
    }
}

pub fn fix_at_cursor(ukrainian: bool, unchanged: impl Fn() -> bool) -> Option<bool> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let run = || {
            let ui: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).ok()?;
            let field = plain_focus(&ui)?;
            let same_field = || plain_focus(&ui).is_some_and(|current| ui.CompareElements(&field, &current).is_ok_and(|v| v.as_bool())) && unchanged();
            if !unchanged() { return None; }
            let pattern: IUIAutomationTextPattern = field.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
            let original = selection(&pattern)?;
            let (range, text, selected) = correction_range(&original)?;
            let limit = if selected { 65536 } else { 64 };
            let (new, cyrillic) = crate::layout::correction(&text, selected, ukrainian)?;
            if !same_field() || !original.Compare(&selection(&pattern)?).ok()?.as_bool() || text_of(&range, limit)? != text { return None; }
            if !selected { range.Select().ok()?; }
            let current = selection(&pattern)?;
            if !range.Compare(&current).ok()?.as_bool() || !same_field() || text_of(&current, limit)? != text || !unchanged() { return None; }
            super::replace(0, &new.replace("\r\n", "\n").replace('\r', "\n"), false).then_some(cyrillic)
        };
        let result = run();
        CoUninitialize();
        result
    }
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
    fn corrects_range_in_a_private_edit_control() {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
        use windows::Win32::UI::WindowsAndMessaging::*;
        use windows::core::w;
        const EM_SETSEL: u32 = 0x00b1;
        const EM_REPLACESEL: u32 = 0x00c2;
        unsafe {
            let library = LoadLibraryExW(w!("msftedit.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).unwrap();
            let style = WS_POPUP | WINDOW_STYLE(ES_MULTILINE as u32);
            let edit = CreateWindowExW(Default::default(), w!("RICHEDIT50W"), w!("test ghbdtn,  next"), style, 0, 0, 300, 40, None, None, None, None).unwrap();
            let handle = edit.0 as isize;
            let run = std::thread::spawn(move || {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
                let edit = HWND(handle as *mut _);
                let ui: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL).unwrap();
                let field = ui.ElementFromHandle(edit).unwrap();
                let flag = field.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true).unwrap();
                assert!(explicitly_unprotected(&flag));
                let pattern: IUIAutomationTextPattern = field.GetCurrentPatternAs(UIA_TextPatternId).unwrap();
                for (start, end, expected, selected) in [(5, 11, "ghbdtn", true), (14, 14, "ghbdtn,  ", false)] {
                    SendMessageW(edit, EM_SETSEL, Some(WPARAM(start)), Some(LPARAM(end)));
                    let original = selection(&pattern).unwrap();
                    let (range, text, explicit) = correction_range(&original).unwrap();
                    assert_eq!((text.as_str(), explicit), (expected, selected));
                    assert_eq!(text_of(&range, 64).as_deref(), Some(expected));
                    assert!(original.Compare(&selection(&pattern).unwrap()).unwrap().as_bool());
                    if !selected {
                        range.Select().unwrap();
                        assert!(range.Compare(&selection(&pattern).unwrap()).unwrap().as_bool());
                        let (fixed, _) = crate::layout::correction(&text, false, false).unwrap();
                        let wide = HSTRING::from(fixed);
                        SendMessageW(edit, EM_REPLACESEL, None, Some(LPARAM(wide.as_ptr() as isize)));
                        assert_eq!(super::super::title(handle), "test привет,  next");
                    }
                }
                drop((pattern, field, ui));
                CoUninitialize();
            });
            while !run.is_finished() {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            DestroyWindow(edit).unwrap();
            windows::Win32::Foundation::FreeLibrary(library).unwrap();
            run.join().unwrap();
        }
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
