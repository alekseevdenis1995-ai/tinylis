//! Всё, что касается macOS: клавиша, микрофон, вставка текста, значок в строке меню.

mod canvas;
mod layout;
mod mic;
mod window;

pub use canvas::{Art, fonts, show};
pub use layout::{fix_selection, in_speller, no_spelling, plain_field, spelled, switch_layout};
pub use mic::{Mic, mics};
pub use window::{Window, dress, finish_review, meter, open, open_review, reveal};

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::ptr::NonNull;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use block2::RcBlock;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::{Code, HotKey, Modifiers}};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_application_services::{AXError, AXIsProcessTrusted, AXIsProcessTrustedWithOptions, AXUIElement, kAXTrustedCheckOptionPrompt};
use objc2_core_foundation::*;
use objc2_core_graphics::*;
use objc2_foundation::*;

use crate::keys::{self, Cmd, Stroke, TWICE};
use crate::overlay::Status;
use crate::settings::{self, Key};
use crate::update;

pub type Result<T> = std::result::Result<T, String>;

/// Клавиши на выбор: имя в файле, код macOS, подписи по-русски и по-английски.
pub const KEYS: &[Key] = &[
    ("ropt", 61, "правый ⌥ Option", "Right ⌥ Option"),
    ("system", 0x10000, "Control + Shift + Пробел", "Control + Shift + Space"),
    ("rcmd", 54, "правый ⌘ Command", "Right ⌘ Command"),
    ("rctrl", 62, "правый ⌃ Control", "Right ⌃ Control"),
    ("f8", 100, "F8", "F8"),
    ("f9", 101, "F9", "F9"),
    ("f10", 109, "F10", "F10"),
];
/// Клавиши и жесты для исправления раскладки и отмены вставки.
pub const TRICKS: &[Key] = &[
    ("shift2", TWICE | LEFT_SHIFT, "⇧ Shift дважды", "⇧ Shift twice"),
    ("ctrl2", TWICE | 59, "левый ⌃ Control дважды", "Left ⌃ Control twice"),
    ("opt2", TWICE | 58, "левый ⌥ Option дважды", "Left ⌥ Option twice"),
    ("f8", 100, "F8", "F8"),
    ("f9", 101, "F9", "F9"),
    ("f10", 109, "F10", "F10"),
    ("off", 0, "выключено", "Off"),
];
/// Другие клавиши, которые можно назначить нажатием. Буквы и всё, что нужно для набора, сюда не входит.
pub const EXTRA: &[Key] = &[
    ("f1", 122, "F1", "F1"),
    ("f2", 120, "F2", "F2"),
    ("f3", 99, "F3", "F3"),
    ("f4", 118, "F4", "F4"),
    ("f5", 96, "F5", "F5"),
    ("f6", 97, "F6", "F6"),
    ("f7", 98, "F7", "F7"),
    ("f11", 103, "F11", "F11"),
    ("f12", 111, "F12", "F12"),
    ("f13", 105, "F13", "F13"),
    ("f14", 107, "F14", "F14"),
    ("f15", 113, "F15", "F15"),
    ("f16", 106, "F16", "F16"),
    ("f17", 64, "F17", "F17"),
    ("f18", 79, "F18", "F18"),
    ("f19", 80, "F19", "F19"),
];
pub const UNDO: &str = "ctrl2";
pub const LEFT_SHIFT: u32 = 56;
pub const RIGHT_SHIFT: u32 = 60;
pub const ESC: u32 = 53;
/// Системный шрифт: обычного имени у него нет.
pub const FONT: &str = "System";
/// Чем вставить текст из буфера.
pub const PASTE: &str = "⌘V";
/// Метка собственных нажатий, чтобы перехват их не принимал за пользовательские.
const OWN: i64 = 0x7119_0715;

fn modifier_down(code: u32, flags: CGEventFlags) -> Option<bool> {
    let (left, l, r, mask) = match code {
        59 | 62 => (59, 0x1, 0x2000, CGEventFlags::MaskControl),
        LEFT_SHIFT | RIGHT_SHIFT => (LEFT_SHIFT, 0x2, 0x4, CGEventFlags::MaskShift),
        55 | 54 => (55, 0x8, 0x10, CGEventFlags::MaskCommand),
        58 | 61 => (58, 0x20, 0x40, CGEventFlags::MaskAlternate),
        _ => return None,
    };
    // Если клавиатура не передала биты сторон, берём общий флаг и код изменившейся клавиши.
    let bit = if flags.0 & (l | r) == 0 { mask.0 } else if code == left { l } else { r };
    Some(flags.0 & bit != 0)
}

pub fn is_modifier(code: u32) -> bool {
    modifier_down(code, CGEventFlags(0)).is_some()
}

thread_local! {
    static ITEM: OnceCell<Retained<NSStatusItem>> = const { OnceCell::new() };
    static TAP: RefCell<Option<(CFRetained<CFMachPort>, bool)>> = const { RefCell::new(None) };
    static SHORTCUT: RefCell<Option<GlobalHotKeyManager>> = const { RefCell::new(None) };
    static RECORDING: Cell<bool> = const { Cell::new(false) };
    static DELEGATE: OnceCell<Retained<Delegate>> = const { OnceCell::new() };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        /// Программу открыли второй раз: показываем настройки уже работающей.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _app: &NSApplication, _visible: bool) -> bool {
            open();
            false
        }
    }

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, _window: &NSWindow) -> bool {
            window::close();
            false
        }
    }

    impl Delegate {
        #[unsafe(method(dictate:))]
        fn dictate(&self, _sender: Option<&AnyObject>) {
            dictate();
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: Option<&AnyObject>) {
            open();
        }

        #[unsafe(method(update:))]
        fn update(&self, _sender: Option<&AnyObject>) {
            open();
        }
    }
);

fn main_thread() -> MainThreadMarker {
    MainThreadMarker::new().expect("вызвано не из главного потока")
}

/// Выполняет в главном потоке: окна и меню macOS разрешает трогать только там.
fn on_main(work: impl Fn() + Send + 'static) {
    unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&RcBlock::new(work)) };
}

/// Повторяет `work` в главном потоке, в том числе пока открыто меню.
fn every(seconds: f64, repeats: bool, work: impl Fn(&NSTimer) + 'static) -> Retained<NSTimer> {
    let block = RcBlock::new(move |timer: NonNull<NSTimer>| work(unsafe { timer.as_ref() }));
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(seconds, repeats, &block);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        timer
    }
}

/// Вторую копию macOS не запускает сама, а сообщает первой, см. `reopen`.
pub fn single_instance() -> bool {
    true
}

pub fn open_settings_of_running() {}

/// Ставит плашку, значок и перехват клавиши, запускает `worker` в отдельном потоке и крутит цикл событий.
pub fn run(worker: impl FnOnce(Receiver<Cmd>) + Send + 'static) -> Result<()> {
    let first = settings::first_run();
    let rx = keys::init(&settings::get());
    let mtm = main_thread();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate: Retained<Delegate> = unsafe { msg_send![super(Delegate::alloc(mtm).set_ivars(())), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    DELEGATE.with(|d| d.set(delegate).ok());
    app.setMainMenu(Some(&edit_menu(mtm)));

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    ITEM.with(|i| i.set(item).ok());
    GlobalHotKeyEvent::set_event_handler(Some(|event: GlobalHotKeyEvent| {
        if event.id == shortcut().id() {
            keys::shortcut(event.state == HotKeyState::Pressed);
        }
    }));
    std::thread::spawn(move || worker(rx));
    let missing = access();
    refresh_tray();
    let configured = missing.keyboard == "full" || missing.keyboard == "shortcut" && settings::get().key == "system";
    if first || missing.mic.is_some() || !configured {
        open();
    }
    if first && !missing.trusted {
        unsafe {
            let ask = CFDictionary::from_slices(&[kAXTrustedCheckOptionPrompt], &[CFBoolean::new(true)]);
            AXIsProcessTrustedWithOptions(Some(ask.as_opaque()));
        }
    }
    let previous = std::cell::Cell::new(missing);
    every(1.0, true, move |_| {
        let missing = access();
        if previous.replace(missing) != missing {
            refresh_tray();
            window::page(|page| page.call("access", &missing));
        }
    });
    app.run();
    Ok(())
}

pub fn alert(text: &str) {
    let mtm = main_thread();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("tinylis"));
    alert.setInformativeText(&NSString::from_str(text));
    alert.runModal();
}

/// Перекрашивает значок в строке меню на время записи.
pub fn tray_recording(on: bool) {
    on_main(move || {
        RECORDING.set(on);
        refresh_tray();
        window::page(|p| {
            p.meter = None;
            p.call("recording", &on);
        });
    });
}

pub fn recording() -> bool {
    RECORDING.get()
}

pub fn dictate() {
    if !recording() && mic::access().is_some() {
        grant(false);
    } else {
        keys::from_menu(recording());
    }
}

pub fn elapsed(seconds: u64) {
    on_main(move || {
        if !recording() { return; }
        let time = format!("{}:{:02}", seconds / 60, seconds % 60);
        ITEM.with(|item| {
            if let Some(button) = item.get().and_then(|i| i.button(main_thread())) {
                button.setTitle(&NSString::from_str(&format!(" ● {time}")));
            }
        });
        window::page(|p| p.call("elapsed", &time));
    });
}

pub fn mic_error(error: String) {
    on_main(move || {
        let s = settings::get();
        let text = format!("{} ({error})", s.say("Не удалось записать звук", "Recording failed"));
        window::page(|p| p.call("fail", &text));
    });
}

pub fn signal(state: &'static str) {
    on_main(move || window::page(|page| page.call("signal", &state)));
}

/// Файл выпуска, которым обновляется эта система.
pub const PACKAGE: &str = "tinylis.dmg";

pub fn updatable() -> bool {
    true
}

pub fn curl() -> Command {
    Command::new("/usr/bin/curl")
}

pub fn notify_update(_: &str) {
    on_main(|| {
        refresh_tray();
        window::page(|p| p.call("release", &update::state()));
        canvas::notify_update();
    });
}

pub fn cache() -> PathBuf {
    profile().join("tinylis")
}

pub fn sha256(data: &[u8]) -> String {
    unsafe extern "C" {
        fn CC_SHA256(data: *const c_void, len: u32, sum: *mut u8) -> *mut u8;
    }
    let mut sum = [0u8; 32];
    unsafe { CC_SHA256(data.as_ptr().cast(), data.len() as u32, sum.as_mut_ptr()) };
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn reveal_package(path: &std::path::Path) {
    let _ = Command::new("/usr/bin/open").arg("-R").arg(path).spawn();
}

pub fn refresh_tray() {
    let recording = RECORDING.get();
    let mtm = main_thread();
    let s = settings::get();
    let how = if SHORTCUT.with_borrow(Option::is_some) {
        s.say("⌃ Control + ⇧ Shift + Пробел", "⌃ Control + ⇧ Shift + Space").to_string()
    } else if TAP.with_borrow(Option::is_some) {
        s.how_to()
    } else {
        s.say("Диктовка через меню", "Dictate from the menu").to_string()
    };
    ITEM.with(|item| {
        let Some(item) = item.get() else { return };
        if let Some(button) = item.button(mtm) {
            let label = if recording { " ● 0:00".into() } else { update::ready().map_or(String::new(), |v| format!(" ↑ {v}")) };
            button.setTitle(&NSString::from_str(&label));
            let picture = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str("waveform"), Some(&NSString::from_str("tinylis")));
            button.setImage(picture.as_deref());
            button.setContentTintColor(recording.then(NSColor::systemRedColor).as_deref());
            let tip = if recording { s.say("Слушаю", "Listening") } else { &how };
            button.setToolTip(Some(&NSString::from_str(tip)));
        }
        let menu = NSMenu::new(mtm);
        let hint = entry(mtm, &how, None, "");
        hint.setEnabled(false);
        menu.addItem(&hint);
        let title = if recording { s.say("Остановить диктовку", "Stop dictation") } else { s.say("Диктовать в буфер обмена", "Dictate to clipboard") };
        let dictate = entry(mtm, title, Some(sel!(dictate:)), "");
        DELEGATE.with(|d| unsafe { dictate.setTarget(d.get().map(|d| d.as_ref())) });
        menu.addItem(&dictate);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let settings = entry(mtm, s.say("Настройки…", "Settings…"), Some(sel!(openSettings:)), ",");
        DELEGATE.with(|d| unsafe { settings.setTarget(d.get().map(|d| d.as_ref())) });
        menu.addItem(&settings);
        if let Some(version) = update::ready() {
            let update = entry(mtm, &format!("{} {version}…", s.say("Новая версия", "New version")), Some(sel!(update:)), "");
            DELEGATE.with(|d| unsafe { update.setTarget(d.get().map(|d| d.as_ref())) });
            menu.addItem(&update);
        }
        menu.addItem(&entry(mtm, s.say("Выйти", "Quit"), Some(sel!(terminate:)), "q"));
        item.setMenu(Some(&menu));
    });
}

fn entry(mtm: MainThreadMarker, title: &str, action: Option<objc2::runtime::Sel>, key: &str) -> Retained<NSMenuItem> {
    unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(title), action, &NSString::from_str(key)) }
}

/// Невидимое меню: без него в окне настроек не работают ⌘C, ⌘V и ⌘W.
fn edit_menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let edit = NSMenu::new(mtm);
    for (title, action, key) in [
        ("Undo", sel!(undo:), "z"),
        ("Cut", sel!(cut:), "x"),
        ("Copy", sel!(copy:), "c"),
        ("Paste", sel!(paste:), "v"),
        ("Select All", sel!(selectAll:), "a"),
        ("Close", sel!(performClose:), "w"),
        ("Quit", sel!(terminate:), "q"),
    ] {
        edit.addItem(&entry(mtm, title, Some(action), key));
    }
    let holder = NSMenuItem::new(mtm);
    holder.setSubmenu(Some(&edit));
    let bar = NSMenu::new(mtm);
    bar.addItem(&holder);
    bar
}

#[derive(Clone, Copy, PartialEq, serde::Serialize)]
pub struct Access {
    keyboard: &'static str,
    trusted: bool,
    mic: Option<&'static str>,
}

fn shortcut() -> HotKey {
    HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::Space)
}

pub fn access() -> Access {
    let trusted = unsafe { AXIsProcessTrusted() };
    let can_listen = trusted || CGPreflightListenEventAccess();
    let mut active = can_listen && TAP.with_borrow(|tap| tap.as_ref().is_some_and(|(t, full)| *full == trusted && t.is_valid() && CGEvent::tap_is_enabled(t)));
    if !active {
        if let Some((tap, _)) = TAP.take() {
            tap.invalidate();
            keys::reset();
        }
        active = can_listen && listen(trusted);
    }
    let system = settings::get().key == "system";
    if !active || system {
        if SHORTCUT.with_borrow(Option::is_none) {
            SHORTCUT.set(GlobalHotKeyManager::new().ok().filter(|m| m.register(shortcut()).is_ok()));
        }
    } else if SHORTCUT.take().is_some() {
        keys::reset();
    }
    let keyboard = match (active && !system, trusted, SHORTCUT.with_borrow(Option::is_some)) {
        (true, true, _) => "full",
        (true, false, _) => "passive",
        (false, _, true) => "shortcut",
        (false, _, false) => "menu",
    };
    Access { keyboard, trusted, mic: mic::access() }
}

pub fn grant(input: bool) {
    let pane = match (input, mic::access()) {
        (true, _) => {
            if !CGPreflightListenEventAccess() && CGRequestListenEventAccess() {
                return;
            }
            "Privacy_ListenEvent"
        }
        (_, Some("requestMic")) => return mic::request(),
        (_, Some(_)) => "Privacy_Microphone",
        _ => "Privacy_Accessibility",
    };
    let _ = Command::new("/usr/bin/open").arg(format!("x-apple.systempreferences:com.apple.preference.security?{pane}")).spawn();
}

fn listen(full: bool) -> bool {
    let mask = |events: &[CGEventType]| events.iter().fold(0, |all, e| all | 1u64 << e.0);
    let mut events = mask(&[CGEventType::KeyDown, CGEventType::KeyUp, CGEventType::FlagsChanged]);
    let options = if full {
        events |= mask(&[CGEventType::LeftMouseDown, CGEventType::RightMouseDown, CGEventType::OtherMouseDown]);
        CGEventTapOptions::Default
    } else {
        CGEventTapOptions::ListenOnly
    };
    let tap = unsafe {
        CGEvent::tap_create(CGEventTapLocation::SessionEventTap, CGEventTapPlacement::HeadInsertEventTap, options, events, Some(on_key), std::ptr::null_mut())
    };
    let Some(tap) = tap else { return false };
    let Some(source) = CFMachPort::new_run_loop_source(None, Some(&tap), 0) else { return false };
    CFRunLoop::main().expect("цикл событий").add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    CGEvent::tap_enable(&tap, true);
    if !CGEvent::tap_is_enabled(&tap) {
        tap.invalidate();
        return false;
    }
    TAP.set(Some((tap, full)));
    if mic::access().is_none() && !RECORDING.get() {
        show(Status::Hello);
    }
    true
}

unsafe extern "C-unwind" fn on_key(_: CGEventTapProxy, kind: CGEventType, event: NonNull<CGEvent>, _: *mut c_void) -> *mut CGEvent {
    let pass = event.as_ptr();
    if matches!(kind, CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput) {
        TAP.with_borrow(|tap| {
            if let Some((tap, _)) = tap {
                CGEvent::tap_enable(tap, true);
            }
        });
        return pass;
    }
    if matches!(kind, CGEventType::LeftMouseDown | CGEventType::RightMouseDown | CGEventType::OtherMouseDown) {
        keys::clicked();
        return pass;
    }
    let event = Some(unsafe { event.as_ref() });
    if CGEvent::integer_value_field(event, CGEventField::EventSourceUserData) == OWN {
        return pass;
    }
    let code = CGEvent::integer_value_field(event, CGEventField::KeyboardEventKeycode) as u32;
    if code == 49 && SHORTCUT.with_borrow(Option::is_some) && CGEvent::flags(event).contains(CGEventFlags::MaskControl | CGEventFlags::MaskShift) {
        return pass;
    }
    let down = match kind {
        CGEventType::KeyDown => true,
        CGEventType::KeyUp => false,
        _ => match modifier_down(code, CGEvent::flags(event)) {
            Some(down) => down,
            None => return pass, // Fn и Caps Lock
        },
    };
    if TAP.with_borrow(|tap| matches!(tap, Some((_, false)))) {
        keys::listen_only(code, down);
        return pass;
    }
    if keys::pressed(code, down) || kind == CGEventType::KeyDown && keys::typed(|| stroke(event, code)) { std::ptr::null_mut() } else { pass }
}

/// Что напечатает нажатие.
fn stroke(event: Option<&CGEvent>, code: u32) -> Stroke {
    let held = |flags: CGEventFlags| CGEvent::flags(event).0 & flags.0 != 0;
    if held(CGEventFlags::MaskCommand) || held(CGEventFlags::MaskControl) || held(CGEventFlags::MaskAlternate) {
        return Stroke::Other;
    }
    match code {
        51 => Stroke::Back,
        36 | 76 if !held(CGEventFlags::MaskShift) => Stroke::Enter,
        _ => {
            let (mut out, mut n) = ([0u16; 8], 0);
            unsafe { CGEvent::keyboard_get_unicode_string(event, 8, &mut n, out.as_mut_ptr()) };
            match (n, char::from_u32(out[0] as u32)) {
                // стрелки и F1-F12 приходят символами из этой служебной области
                (1, Some(c)) if !c.is_control() && !('\u{F700}'..='\u{F8FF}').contains(&c) => Stroke::Char(c),
                _ => Stroke::Other,
            }
        }
    }
}

/// Обычные окна сверху вниз: номер, номер программы и её имя.
fn windows() -> Vec<(isize, i32, String)> {
    let option = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(option, kCGNullWindowID) else { return Vec::new() };
    // так эта функция описана у Apple: массив словарей со строковыми ключами
    let list: &CFArray<CFDictionary<CFString, CFType>> = unsafe { &*(&*list as *const CFArray).cast() };
    let number = |window: &CFDictionary<CFString, CFType>, key: &CFString| window.get(key)?.downcast_ref::<CFNumber>()?.as_i64();
    let read = |w: CFRetained<CFDictionary<CFString, CFType>>| unsafe {
        (number(&w, kCGWindowLayer)? == 0).then_some(())?;
        let name = w.get(kCGWindowOwnerName).and_then(|n| Some(n.downcast_ref::<CFString>()?.to_string()));
        Some((number(&w, kCGWindowNumber)? as isize, number(&w, kCGWindowOwnerPID)? as i32, name.unwrap_or_default()))
    };
    list.iter().filter_map(read).collect()
}

fn front_window() -> Option<(isize, i32, String)> {
    windows().into_iter().next()
}

/// Имя программы, которой принадлежит окно.
pub fn app(window: isize) -> String {
    windows().into_iter().find(|w| w.0 == window).map_or(String::new(), |w| w.2)
}

/// Программы, у которых сейчас открыты окна.
pub fn apps() -> Vec<String> {
    let mut all: Vec<String> = windows().into_iter().map(|w| w.2).filter(|n| !n.is_empty() && n != "tinylis").collect();
    all.sort_by_key(|n| n.to_lowercase());
    all.dedup();
    all
}

/// Окно, в котором сейчас работает пользователь.
pub fn front() -> isize {
    front_window().map_or(0, |w| w.0)
}

/// Заголовок окна; если пользователь уже ушёл в другое - пусто.
pub fn title(target: isize) -> String {
    if target == 0 {
        return String::new();
    }
    let read = || {
        let (_, pid, _) = front_window().filter(|w| w.0 == target)?;
        let ask = |of: &AXUIElement, name: &'static str| -> Option<CFRetained<CFType>> {
            let mut value: *const CFType = std::ptr::null();
            let done = unsafe { of.copy_attribute_value(&CFString::from_static_str(name), NonNull::from(&mut value)) };
            (done == AXError::Success).then_some(())?;
            Some(unsafe { CFRetained::from_raw(NonNull::new(value.cast_mut())?) })
        };
        let app = unsafe { AXUIElement::new_application(pid) };
        unsafe { app.set_messaging_timeout(0.3) }; // зависшая программа не должна задерживать диктовку
        let window = ask(&app, "AXFocusedWindow")?;
        let title = ask(window.downcast_ref::<AXUIElement>()?, "AXTitle")?;
        Some(title.downcast_ref::<CFString>()?.to_string())
    };
    read().unwrap_or_default()
}

/// Отправляет нажатие клавиши, при `text` - с этими символами вместо её собственных.
fn press(code: u16, flags: CGEventFlags, text: &[u16]) -> bool {
    for down in [true, false] {
        let Some(event) = CGEvent::new_keyboard_event(None, code, down) else { return false };
        if !text.is_empty() {
            unsafe { CGEvent::keyboard_set_unicode_string(Some(&event), text.len() as _, text.as_ptr()) };
        }
        CGEvent::set_flags(Some(&event), flags); // зажатая клавиша не должна превратить текст в сочетание
        CGEvent::set_integer_value_field(Some(&event), CGEventField::EventSourceUserData, OWN);
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    }
    std::thread::sleep(Duration::from_millis(4)); // иначе часть программ теряет куски
    true
}

/// Стирает `erase` символов перед курсором и печатает текст. Перенос строки - Shift+Enter: он не отправляет сообщение.
/// Сам Enter - только `enter`, когда его нажал пользователь.
pub fn replace(erase: usize, text: &str, enter: bool) -> bool {
    let plain = CGEventFlags(0);
    let mut done = (0..erase).all(|_| press(51, plain, &[]));
    for (i, line) in text.split('\n').enumerate() {
        done &= i == 0 || press(36, CGEventFlags::MaskShift, &[]);
        done &= parts(line).iter().all(|part| press(0, plain, part));
    }
    done && (!enter || press(36, plain, &[]))
}

/// Печатает текст, если пользователь всё ещё в том же окне.
pub fn type_text(target: isize, text: &str) -> bool {
    target != 0 && front() == target && unsafe { AXIsProcessTrusted() } && replace(0, text, false)
}

/// За одно нажатие macOS передаёт не больше 20 единиц UTF-16. Символ из двух единиц не разрываем.
fn parts(text: &str) -> Vec<Vec<u16>> {
    let mut all: Vec<Vec<u16>> = Vec::new();
    for c in text.chars() {
        let mut unit = [0; 2];
        let unit = c.encode_utf16(&mut unit);
        match all.last_mut() {
            Some(last) if last.len() + unit.len() <= 20 => last.extend_from_slice(unit),
            _ => all.push(unit.to_vec()),
        }
    }
    all
}

pub fn copy(text: &str) {
    let text = text.to_string();
    on_main(move || {
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        board.setString_forType(&NSString::from_str(&text), unsafe { NSPasteboardTypeString });
    });
}

/// Папка для словаря и настроек.
pub fn profile() -> PathBuf {
    home().join("Library/Application Support")
}

fn home() -> PathBuf {
    std::env::var_os("HOME").unwrap_or_default().into()
}

/// Язык macOS: ru, uk, en и так далее.
pub fn language() -> &'static str {
    let first = NSLocale::preferredLanguages().firstObject().map(|l| l.to_string()).unwrap_or_default();
    ["ru", "uk", "be"].into_iter().find(|l| first.split('-').next() == Some(l)).unwrap_or("en")
}

pub fn is_dark() -> bool {
    let style = NSUserDefaults::standardUserDefaults().stringForKey(&NSString::from_str("AppleInterfaceStyle"));
    style.is_some_and(|s| s.to_string() == "Dark")
}

fn agent() -> PathBuf {
    home().join("Library/LaunchAgents/com.tinylis.app.plist")
}

pub fn autostart() -> bool {
    agent().exists()
}

pub fn set_autostart(on: bool) -> Result<()> {
    if !on {
        return std::fs::remove_file(agent()).map_err(|e| e.to_string());
    }
    let app = NSBundle::mainBundle().bundlePath().to_string();
    let app = app.replace('&', "&amp;").replace('<', "&lt;");
    let text = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>com.tinylis.app</string>
<key>ProgramArguments</key><array><string>/usr/bin/open</string><string>{app}</string></array>
<key>RunAtLoad</key><true/>
</dict></plist>
"#
    );
    let file = agent();
    std::fs::create_dir_all(file.parent().unwrap()).and_then(|()| std::fs::write(file, text)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_flags_with_and_without_side_bits() {
        for (left, right, l, r, mask) in [
            (59, 62, 1, 0x2000, CGEventFlags::MaskControl),
            (56, 60, 2, 4, CGEventFlags::MaskShift),
            (55, 54, 8, 16, CGEventFlags::MaskCommand),
            (58, 61, 32, 64, CGEventFlags::MaskAlternate),
        ] {
            for (code, other) in [(right, l), (left, r)] {
                assert_eq!(modifier_down(code, mask), Some(true));
                assert_eq!(modifier_down(code, CGEventFlags(0)), Some(false));
                assert_eq!(modifier_down(code, CGEventFlags(mask.0 | l | r)), Some(true));
                assert_eq!(modifier_down(code, CGEventFlags(mask.0 | other)), Some(false));
            }
        }
        assert_eq!(modifier_down(63, CGEventFlags::MaskAlternate), None);
    }

    #[test]
    fn long_text_is_split_between_symbols() {
        let text = "Привет, «мир»! 👍👍👍👍👍👍👍👍👍👍👍👍 конец";
        let all = parts(text);
        assert!(all.iter().all(|p| p.len() <= 20 && String::from_utf16(p).is_ok()));
        assert_eq!(all.concat(), text.encode_utf16().collect::<Vec<_>>());
    }
}
