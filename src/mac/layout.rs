//! Исправление раскладки: переключение, выделенный текст и проверка слов словарями macOS.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Mutex;

use objc2_app_kit::*;
use objc2_application_services::{AXError, AXIsProcessTrusted, AXUIElement, AXValue, AXValueType};
use objc2_core_foundation::*;
use objc2_foundation::*;

use super::on_main;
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

fn attribute(element: &AXUIElement, key: &'static str) -> Result<CFRetained<CFType>, AXError> {
    let mut value = std::ptr::null();
    let result = unsafe { element.copy_attribute_value(&CFString::from_static_str(key), NonNull::from(&mut value)) };
    if result != AXError::Success { return Err(result); }
    let ptr = NonNull::new(value.cast_mut()).ok_or(AXError::NoValue)?;
    Ok(unsafe { CFRetained::from_raw(ptr) })
}

fn plain_focus() -> Option<CFRetained<CFType>> {
    unsafe {
        if IsSecureEventInputEnabled() != 0 || !AXIsProcessTrusted() { return None; }
        let system = AXUIElement::new_system_wide();
        system.set_messaging_timeout(0.03);
        let focus = attribute(&system, "AXFocusedUIElement").ok()?;
        let field = focus.downcast_ref::<AXUIElement>()?;
        field.set_messaging_timeout(0.03);
        let role = attribute(field, "AXRole").ok()?.downcast_ref::<CFString>()?.to_string();
        if !matches!(role.as_str(), "AXTextField" | "AXTextArea") { return None; }
        let allowed = match attribute(field, "AXSubrole") {
            Ok(kind) => kind.downcast_ref::<CFString>().is_some_and(|v| matches!(v.to_string().as_str(), "AXSearchField" | "AXStandardTextField")),
            Err(AXError::NoValue | AXError::AttributeUnsupported) => role == "AXTextArea",
            Err(_) => false,
        };
        allowed.then_some(focus)
    }
}

pub fn plain_field() -> bool {
    plain_focus().is_some()
}

fn selection(field: &AXUIElement) -> Option<CFRange> {
    let value = attribute(field, "AXSelectedTextRange").ok()?;
    let mut range = CFRange::new(0, 0);
    let ok = unsafe { value.downcast_ref::<AXValue>()?.value(AXValueType::CFRange, NonNull::from(&mut range).cast()) };
    (ok && range.location >= 0 && (0..=65536).contains(&range.length)).then_some(range)
}

fn range_value(mut range: CFRange) -> Option<CFRetained<AXValue>> {
    unsafe { AXValue::new(AXValueType::CFRange, NonNull::from(&mut range).cast()) }
}

fn text_of(field: &AXUIElement, range: CFRange) -> Option<String> {
    let parameter = range_value(range)?;
    let mut value = std::ptr::null();
    let key = CFString::from_static_str("AXStringForRange");
    unsafe {
        if field.copy_parameterized_attribute_value(&key, &parameter, NonNull::from(&mut value)) != AXError::Success { return None; }
        let text: CFRetained<CFType> = CFRetained::from_raw(NonNull::new(value.cast_mut())?);
        let text = text.downcast_ref::<CFString>()?.to_string();
        (text.encode_utf16().count() == range.length as usize).then_some(text)
    }
}

pub fn fix_at_cursor(ukrainian: bool, unchanged: impl Fn() -> bool) -> Option<bool> {
    let focus = plain_focus()?;
    let field = focus.downcast_ref::<AXUIElement>()?;
    let same_field = || unchanged() && plain_focus().is_some_and(|current| *current == *focus);
    let original = selection(field)?;
    if !unchanged() { return None; }
    let mut range = original;
    let selected = original.length > 0;
    let text = if selected {
        text_of(field, original)?
    } else {
        let word = crate::layout::before_caret(|distance| {
            let at = original.location - distance as isize;
            if at < 0 { return Some(None); }
            Some(Some(text_of(field, CFRange::new(at, 1))?.chars().next()?))
        })?;
        range.length = word.encode_utf16().count() as isize;
        range.location -= range.length;
        word
    };
    let (new, cyrillic) = crate::layout::correction(&text, selected, ukrainian)?;
    let selection_key = CFString::from_static_str("AXSelectedTextRange");
    let text_key = CFString::from_static_str("AXSelectedText");
    unsafe {
        let mut writable = 0u8;
        if field.is_attribute_settable(&text_key, NonNull::from(&mut writable)) != AXError::Success || writable == 0 { return None; }
        if !same_field() || selection(field)? != original || text_of(field, range)? != text { return None; }
        let set_range = |r| {
            let value = range_value(r)?;
            (field.set_attribute_value(&selection_key, &value) == AXError::Success).then_some(())
        };
        if !selected { set_range(range)?; }
        if !same_field() || selection(field)? != range || text_of(field, range)? != text || !unchanged() { return None; }
        if field.set_attribute_value(&text_key, &CFString::from_str(&new)) != AXError::Success {
            if !selected && same_field() && selection(field)? == range { set_range(original)?; }
            return None;
        }
    }
    Some(cyrillic)
}
