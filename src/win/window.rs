//! Окно настроек на встроенном в Windows WebView2. Живёт в своём потоке и только пока открыто.

use std::num::NonZeroIsize;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::sync::mpsc::channel;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, w};
use wry::raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
use wry::{WebContext, WebViewBuilder};

use super::canvas::tray_icon;
use super::{alert, mics};
use crate::settings::{self, Settings};
use crate::ui::{self, Page};

pub type Window = HWND;

const WM_ASK: u32 = WM_APP;
const WM_BYE: u32 = WM_APP + 1;
const WM_PENDING: u32 = WM_APP + 2;
const TIMER_LEVEL: usize = 1;
const TIMER_MICS: usize = 2;
const TIMER_BYE: usize = 3;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static OPEN: AtomicBool = AtomicBool::new(false);

struct Host(NonZeroIsize);

impl HasWindowHandle for Host {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // окно живёт дольше страницы: она уничтожается вместе с циклом сообщений
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(self.0))) })
    }
}

pub fn notify_pending() {
    let h = HWND(WINDOW.load(Relaxed) as *mut _);
    if !h.0.is_null() {
        unsafe { let _ = PostMessageW(Some(h), WM_PENDING, WPARAM(0), LPARAM(0)); }
    }
}

/// Открывает окно или поднимает уже открытое.
pub fn open() {
    if OPEN.swap(true, Relaxed) {
        let h = HWND(WINDOW.load(Relaxed) as *mut _);
        unsafe {
            if IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
            let _ = PostMessageW(Some(h), WM_PENDING, WPARAM(0), LPARAM(0));
        }
        return;
    }
    std::thread::spawn(|| {
        let done = run();
        ui::cancel_review();
        WINDOW.store(0, Relaxed);
        OPEN.store(false, Relaxed);
        if let Err(e) = done {
            let why = settings::get().say(
                "Не удалось открыть настройки. Установи Microsoft Edge WebView2 Runtime с сайта Microsoft. Диктовка работает и без него.",
                "Could not open settings. Install Microsoft Edge WebView2 Runtime from the Microsoft site. Dictation works without it.",
            );
            alert(&format!("{why}\n\n{e}"));
        }
    });
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let inst = GetModuleHandleW(None)?.into();
        let icon = tray_icon(false)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: inst,
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("tinylis-settings"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let dpi = GetDpiForSystem() as i32;
        let px = |v: i32| v * dpi / 96;
        let (x, y) = (CW_USEDEFAULT, CW_USEDEFAULT);
        let window = CreateWindowExW(
            Default::default(), w!("tinylis-settings"), w!("tinylis"), WS_OVERLAPPEDWINDOW, x, y, px(880), px(640), None, None, Some(inst), None,
        )?;
        WINDOW.store(window.0 as isize, Relaxed);
        dress(&window, &settings::get());

        let (tx, asked) = channel();
        let cache = std::env::var_os("LOCALAPPDATA").map(|p| std::path::PathBuf::from(p).join("tinylis"));
        let mut context = WebContext::new(cache);
        let host = Host(NonZeroIsize::new(window.0 as isize).ok_or("нет окна")?);
        let handle = window.0 as isize;
        let web = ui::page(WebViewBuilder::new_with_web_context(&mut context), move |ask| {
            let _ = tx.send(ask);
            let _ = PostMessageW(Some(HWND(handle as *mut _)), WM_ASK, WPARAM(0), LPARAM(0));
        })
        .build(&host)?;

        let mut page = Page { web, window, meter: None };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            match (msg.message, msg.wParam.0) {
                (WM_PENDING, _) => page.pending(),
                (WM_BYE, _) => {
                    // страница успевает дослать недописанное слово словаря
                    page.call("flush", &());
                    SetTimer(Some(window), TIMER_BYE, 150, None);
                }
                (WM_TIMER, TIMER_LEVEL) if msg.hwnd == window => page.level(),
                (WM_TIMER, TIMER_MICS) if msg.hwnd == window => page.call("mics", &mics()),
                (WM_TIMER, TIMER_BYE) if msg.hwnd == window => DestroyWindow(window)?,
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            for ask in asked.try_iter() {
                page.hear(&ask);
            }
        }
        drop(page);
        let _ = DestroyIcon(icon);
        let _ = UnregisterClassW(w!("tinylis-settings"), Some(inst));
        CoUninitialize();
    }
    Ok(())
}

pub fn finish_review(&window: &HWND, target: isize) {
    if target != window.0 as isize && super::front() == window.0 as isize {
        unsafe { let _ = ShowWindow(window, SW_HIDE); }
    }
}

pub fn reveal(&window: &HWND) {
    unsafe {
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
    }
}

/// Включает и выключает опрос громкости и списка микрофонов.
pub fn meter(&window: &HWND, on: bool) {
    for (timer, every) in [(TIMER_LEVEL, 50), (TIMER_MICS, 1500)] {
        unsafe {
            let _ = KillTimer(Some(window), timer);
            if on {
                SetTimer(Some(window), timer, every, None);
            }
        }
    }
}

/// Заголовок окна в цвет темы.
pub fn dress(&window: &HWND, s: &Settings) {
    let dark = BOOL::from(s.dark());
    unsafe {
        let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, size_of::<BOOL>() as u32);
        let _ = SetWindowTextW(window, &HSTRING::from(s.say("Настройки tinylis", "tinylis settings")));
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CLOSE => {
                let _ = PostMessageW(Some(h), WM_BYE, WPARAM(0), LPARAM(0));
            }
            WM_DESTROY => PostQuitMessage(0),
            WM_GETMINMAXINFO => {
                let dpi = GetDpiForWindow(h) as i32;
                (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 760 * dpi / 96, y: 480 * dpi / 96 };
            }
            _ => return DefWindowProcW(h, msg, wp, lp),
        }
        LRESULT(0)
    }
}
