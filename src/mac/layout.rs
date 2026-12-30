//! Исправление раскладки: переключение, выделенный текст и проверка слов словарями macOS.

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::Duration;

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::*;
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement};
use objc2_core_foundation::*;
use objc2_core_graphics::CGEventFlags;
use objc2_foundation::*;

use super::{on_main, press};
use crate::settings;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceCategory: &'static CFString;
    static kTISCategoryKeyboardInputSource: &'static CFString;
    static kTISPropertyInputSourceIsSelectCapable: &'static CFString;
    static kTISPropertyInputSourceLanguages: &'static CFString;
    fn TISCreateInputSourceList(properties: *const c_void, all: u8) -> *const CFArray<CFType>;
    fn TISGetInputSourceProperty(source: &CFType, key: &CFString) -> *const c_void;
    fn TISSelectInputSource(source: &CFType) -> i32;
    fn IsSecureEventInputEnabled() -> u8;
}

/// Включает раскладку с кириллицей или английскую, если такая установлена.
pub fn switch_layout(cyrillic: bool) {
    let language = if cyrillic { settings::get().native() } else { "en" };
    // эти функции macOS разрешает только в главном потоке
    on_main(move || unsafe {
        let keys = [kTISPropertyInputSourceCategory, kTISPropertyInputSourceIsSelectCapable];
        let yes = CFBoolean::new(true);
        let only = CFDictionary::<CFString, CFType>::from_slices(&keys, &[kTISCategoryKeyboardInputSource.as_ref(), yes.as_ref()]);
        let Some(list) = std::ptr::NonNull::new(TISCreateInputSourceList((&*only as *const CFDictionary<CFString, CFType>).cast(), 0).cast_mut()) else { return };
        let list = CFRetained::from_raw(list);
        let speaks = |source: &CFRetained<CFType>| {
            let all = TISGetInputSourceProperty(source, kTISPropertyInputSourceLanguages) as *const CFArray<CFString>;
            // первым идёт основной язык раскладки
            all.as_ref().and_then(|all| all.get(0)).is_some_and(|first| first.to_string() == language)
        };
        if let Some(source) = list.iter().find(speaks) {
            TISSelectInputSource(&source);
        }
    });
}

type Saved = Vec<Vec<(Retained<NSString>, Retained<NSData>)>>;

fn read_board(board: &NSPasteboard) -> Saved {
    let item = |i: Retained<NSPasteboardItem>| i.types().iter().filter_map(|t| Some((t.clone(), i.dataForType(&t)?))).collect();
    board.pasteboardItems().map_or(Vec::new(), |all| all.iter().map(item).collect())
}

fn write_board(board: &NSPasteboard, saved: &Saved) {
    board.clearContents();
    let items = saved.iter().map(|types| {
        let item = NSPasteboardItem::init(NSPasteboardItem::alloc());
        for (kind, data) in types {
            item.setData_forType(data, kind);
        }
        ProtocolObject::from_retained(item)
    });
    board.writeObjects(&NSArray::from_retained_slice(&items.collect::<Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>>>()));
}

/// Меняет выделенный текст через буфер обмена и возвращает в буфер то, что там было.
pub fn fix_selection(change: impl Fn(&str) -> (String, bool)) -> Option<bool> {
    let (c, v) = (8, 9); // клавиши C и V
    let board = NSPasteboard::generalPasteboard();
    let saved = read_board(&board);
    let before = board.changeCount();
    press(c, CGEventFlags::MaskCommand, &[]);
    (0..40).find(|_| {
        std::thread::sleep(Duration::from_millis(10));
        board.changeCount() != before
    })?;
    std::thread::sleep(Duration::from_millis(20));
    let kind = unsafe { NSPasteboardTypeString };
    let text = board.stringForType(kind).map(|t| t.to_string()).unwrap_or_default();
    // без выделения редакторы кода копируют всю строку вместе с переносом
    let done = (!text.trim().is_empty() && !text.ends_with('\n')).then(|| {
        let (new, cyrillic) = change(&text);
        board.clearContents();
        board.setString_forType(&NSString::from_str(&new), kind);
        press(v, CGEventFlags::MaskCommand, &[]);
        std::thread::sleep(Duration::from_millis(300)); // программа забирает текст не сразу
        cyrillic
    });
    write_board(&board, &saved);
    done
}

/// Словари macOS работают в главном потоке.
pub fn in_speller(work: impl FnOnce() + Send + 'static) {
    let work = Mutex::new(Some(work));
    on_main(move || {
        if let Some(work) = work.lock().unwrap().take() {
            work();
        }
    });
}

/// Есть ли слово в словаре. None - словаря нет.
pub fn spelled(word: &str, language: &str) -> Option<bool> {
    no_spelling(&[language]).is_empty().then(|| {
        let (word, language) = (NSString::from_str(word), NSString::from_str(language));
        let checker = NSSpellChecker::sharedSpellChecker();
        let mistake = unsafe { checker.checkSpellingOfString_startingAt_language_wrap_inSpellDocumentWithTag_wordCount(&word, 0, Some(&language), false, 0, std::ptr::null_mut()) };
        mistake.length == 0
    })
}

/// Языки, для которых в macOS нет словаря.
pub fn no_spelling<'a>(languages: &[&'a str]) -> Vec<&'a str> {
    let known: Vec<String> = NSSpellChecker::sharedSpellChecker().availableLanguages().iter().map(|l| l.to_string()).collect();
    languages.iter().copied().filter(|l| !known.iter().any(|k| k == l)).collect()
}

pub fn plain_field() -> bool {
    fn attribute(element: &AXUIElement, key: &'static str) -> Result<CFRetained<CFType>, AXError> {
        let mut value = std::ptr::null();
        let result = unsafe { element.copy_attribute_value(&CFString::from_static_str(key), std::ptr::NonNull::from(&mut value)) };
        if result != AXError::Success { return Err(result); }
        let ptr = std::ptr::NonNull::new(value.cast_mut()).ok_or(AXError::NoValue)?;
        Ok(unsafe { CFRetained::from_raw(ptr) })
    }
    unsafe {
        if IsSecureEventInputEnabled() != 0 || !AXIsProcessTrusted() { return false; }
        let system = AXUIElement::new_system_wide();
        system.set_messaging_timeout(0.03);
        let Ok(focus) = attribute(&system, "AXFocusedUIElement") else { return false };
        let Some(field) = focus.downcast_ref::<AXUIElement>() else { return false };
        field.set_messaging_timeout(0.03);
        let Ok(role) = attribute(field, "AXRole") else { return false };
        let Some(role) = role.downcast_ref::<CFString>() else { return false };
        if !matches!(role.to_string().as_str(), "AXTextField" | "AXTextArea") { return false; }
        match attribute(field, "AXSubrole") {
            Ok(kind) => kind.downcast_ref::<CFString>().is_some_and(|v| matches!(v.to_string().as_str(), "AXSearchField" | "AXStandardTextField")),
            Err(AXError::NoValue | AXError::AttributeUnsupported) => role.to_string() == "AXTextArea",
            Err(_) => false,
        }
    }
}
