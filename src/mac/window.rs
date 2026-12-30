//! Окно настроек на встроенном в macOS WebKit. Живёт в главном потоке и только пока открыто.

use std::cell::RefCell;
use std::ptr::NonNull;

use objc2::MainThreadOnly;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::*;
use objc2_foundation::*;
use wry::WebViewBuilder;
use wry::raw_window_handle::{AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};

use super::{DELEGATE, every, main_thread, mics, on_main};
use crate::settings::{self, Settings};
use crate::ui::{self, Page};

pub type Window = Retained<NSWindow>;

struct Open {
    page: Page,
    timers: Vec<Retained<NSTimer>>,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

struct Host(Retained<NSView>);

impl HasWindowHandle for Host {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let view = NonNull::from(&*self.0).cast();
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::AppKit(AppKitWindowHandle::new(view))) })
    }
}

pub(super) fn page(work: impl FnOnce(&mut Page)) {
    OPEN.with_borrow_mut(|open| {
        if let Some(open) = open {
            work(&mut open.page);
        }
    });
}

/// Открывает окно или поднимает уже открытое.
pub fn open() {
    if let Some(window) = OPEN.with_borrow(|open| open.as_ref().map(|o| o.page.window.clone())) {
        window.deminiaturize(None);
        reveal(&window);
        page(|p| p.pending());
        return;
    }
    if let Err(e) = create() {
        ui::cancel_review();
        super::alert(&format!("{}: {e}", settings::get().say("Не удалось открыть настройки", "Could not open settings")));
    }
}

pub fn open_review() {
    on_main(open);
}

pub fn finish_review(window: &Window, target: isize) {
    if window.windowNumber() != target && window.isKeyWindow() {
        NSApplication::sharedApplication(main_thread()).hide(None);
    }
}

fn create() -> Result<(), Box<dyn std::error::Error>> {
    let mtm = main_thread();
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable;
    let size = NSRect::new(NSPoint::ZERO, NSSize::new(880.0, 640.0));
    let window = unsafe {
        let window = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), size, style, NSBackingStoreType::Buffered, false);
        window.setReleasedWhenClosed(false);
        window
    };
    window.setContentMinSize(NSSize::new(760.0, 480.0));
    window.center();
    DELEGATE.with(|d| window.setDelegate(d.get().map(|d| ProtocolObject::from_ref(&**d))));
    dress(&window, &settings::get());

    let host = Host(window.contentView().ok_or("нет содержимого окна")?);
    // ответ откладываем: страница может прислать сообщение, пока OPEN занят
    let web = ui::page(WebViewBuilder::new(), |ask| on_main(move || page(|p| p.hear(&ask)))).build(&host)?;
    OPEN.set(Some(Open { page: Page { web, window, meter: None }, timers: Vec::new() }));
    Ok(())
}

/// Закрывает окно, дав странице дослать недописанное слово словаря.
pub fn close() {
    ui::cancel_review();
    page(|p| p.call("flush", &()));
    every(0.15, false, |_| {
        if let Some(open) = OPEN.take() {
            open.timers.iter().for_each(|t| t.invalidate());
            open.page.window.setDelegate(None);
            open.page.window.close();
            // без окон программе нечего делать в Dock
            NSApplication::sharedApplication(main_thread()).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        }
    });
}

pub fn reveal(window: &Window) {
    let app = NSApplication::sharedApplication(main_thread());
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    #[allow(deprecated)] // замена есть только с macOS 14
    app.activateIgnoringOtherApps(true);
    window.makeKeyAndOrderFront(None);
}

/// Включает и выключает опрос громкости и списка микрофонов.
pub fn meter(_: &Window, on: bool) {
    // вызывается из страницы, когда OPEN занят
    on_main(move || {
        OPEN.with_borrow_mut(|open| {
            let Some(open) = open else { return };
            open.timers.drain(..).for_each(|t| t.invalidate());
            if on {
                open.timers.push(every(0.05, true, |_| page(Page::level)));
                open.timers.push(every(1.5, true, |_| page(|p| p.call("mics", &mics()))));
            }
        });
    });
}

/// Заголовок и цвет рамки окна.
pub fn dress(window: &Window, s: &Settings) {
    window.setTitle(&NSString::from_str(s.say("Настройки tinylis", "tinylis settings")));
    let name = match s.theme.as_str() {
        "light" => Some(unsafe { NSAppearanceNameAqua }),
        "dark" => Some(unsafe { NSAppearanceNameDarkAqua }),
        _ => None, // как в macOS, в том числе когда тему сменят
    };
    window.setAppearance(name.and_then(NSAppearance::appearanceNamed).as_deref());
}
