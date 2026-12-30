//! Всё, что касается Windows: клавиша, микрофон, вставка текста, значок в трее.

mod canvas;
mod speller;
mod window;

pub use canvas::{Art, fonts, show};
pub use speller::{in_speller, no_spelling, plain_field, spelled};
pub use window::{Window, dress, finish_review, meter, open, open as open_review, reveal};

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR, w};

pub use windows::core::Result;

use crate::keys::{self, Cmd, Stroke, TWICE};
use crate::overlay::Status;
use crate::settings::{self, Key};
use crate::update;

/// Клавиши на выбор: имя в файле, код Windows, подписи по-русски и по-английски.
pub const KEYS: &[Key] = &[
    ("rctrl", 0xA3, "правый Ctrl", "Right Ctrl"),
    ("caps", 0x14, "Caps Lock", "Caps Lock"),
    ("f8", 0x77, "F8", "F8"),
    ("f9", 0x78, "F9", "F9"),
    ("f10", 0x79, "F10", "F10"),
    ("scroll", 0x91, "Scroll Lock", "Scroll Lock"),
    ("pause", 0x13, "Pause", "Pause"),
];
/// Клавиши и жесты для исправления раскладки и отмены вставки.
pub const TRICKS: &[Key] = &[
    ("shift2", TWICE | LEFT_SHIFT, "Shift дважды", "Shift twice"),
    ("ctrl2", TWICE | 0xA2, "левый Ctrl дважды", "Left Ctrl twice"),
    ("pause", 0x13, "Pause", "Pause"),
    ("scroll", 0x91, "Scroll Lock", "Scroll Lock"),
    ("f8", 0x77, "F8", "F8"),
    ("f9", 0x78, "F9", "F9"),
    ("f10", 0x79, "F10", "F10"),
    ("off", 0, "выключено", "Off"),
];
/// Другие клавиши, которые можно назначить нажатием. Буквы и всё, что нужно для набора, сюда не входит.
pub const EXTRA: &[Key] = &[
    ("f1", 0x70, "F1", "F1"),
    ("f2", 0x71, "F2", "F2"),
    ("f3", 0x72, "F3", "F3"),
    ("f4", 0x73, "F4", "F4"),
    ("f5", 0x74, "F5", "F5"),
    ("f6", 0x75, "F6", "F6"),
    ("f7", 0x76, "F7", "F7"),
    ("f11", 0x7A, "F11", "F11"),
    ("f12", 0x7B, "F12", "F12"),
    ("f13", 0x7C, "F13", "F13"),
    ("f14", 0x7D, "F14", "F14"),
    ("f15", 0x7E, "F15", "F15"),
    ("f16", 0x7F, "F16", "F16"),
    ("f17", 0x80, "F17", "F17"),
    ("f18", 0x81, "F18", "F18"),
    ("f19", 0x82, "F19", "F19"),
    ("f20", 0x83, "F20", "F20"),
    ("f21", 0x84, "F21", "F21"),
    ("f22", 0x85, "F22", "F22"),
    ("f23", 0x86, "F23", "F23"),
    ("f24", 0x87, "F24", "F24"),
    ("caps", 0x14, "Caps Lock", "Caps Lock"),
    ("insert", 0x2D, "Insert", "Insert"),
    ("menu", 0x5D, "Menu", "Menu"),
    ("prtsc", 0x2C, "Print Screen", "Print Screen"),
    ("play", 0xB3, "Play/Pause", "Play/Pause"),
];
pub const UNDO: &str = "ctrl2";
pub const LEFT_SHIFT: u32 = 0xA0;
pub const RIGHT_SHIFT: u32 = 0xA1;
pub const ESC: u32 = VK_ESCAPE.0 as u32;
pub const FONT: &str = "Segoe UI";
/// Чем вставить текст из буфера.
pub const PASTE: &str = "Ctrl+V";

pub fn is_modifier(code: u32) -> bool {
    code == VK_RCONTROL.0 as u32
}

/// Имя класса окна и замка от второго запуска. У отладочной сборки своё, чтобы она не мешала рабочей.
const APP: PCWSTR = if cfg!(debug_assertions) { w!("tinylis-dev") } else { w!("tinylis") };
/// Метка собственных нажатий, чтобы хук их не принимал за пользовательские.
const OWN: usize = 0x7119_0715;
const CF_UNICODETEXT: u32 = 13;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static ICONS: [AtomicIsize; 2] = [AtomicIsize::new(0), AtomicIsize::new(0)];
/// Рассылается, когда проводник перезапустился и значки в трее пропали.
static TASKBAR: AtomicU32 = AtomicU32::new(0);

const WM_TRAY: u32 = WM_APP + 1;
const WM_SETTINGS: u32 = WM_APP + 2;
const MENU_SETTINGS: usize = 1;
const MENU_EXIT: usize = 2;
const MENU_UPDATE: usize = 3;
const MENU_SPEECH: usize = 10;
const SPEECH: [&str; 4] = ["layout", "ru", "en", "uk"];
static DICTATION_LAYOUT: AtomicU32 = AtomicU32::new(0);

fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}

pub fn single_instance() -> bool {
    unsafe { CreateMutexW(None, false, APP).is_ok() && GetLastError() != ERROR_ALREADY_EXISTS }
}

/// Ставит хук, плашку и значок, запускает `worker` в отдельном потоке и крутит цикл сообщений.
pub fn run(worker: impl FnOnce(Receiver<Cmd>) + Send + 'static) -> Result<()> {
    let first = settings::first_run();
    let rx = keys::init(&settings::get());
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;
        std::thread::spawn(|| canvas::run(|| show(Status::Hello)).expect("плашка"));
        let inst = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(tray_proc), hInstance: inst, lpszClassName: APP, ..Default::default() });
        let window = CreateWindowExW(WS_EX_TOOLWINDOW, APP, w!("tinylis"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None)?;
        WINDOW.store(window.0 as isize, Relaxed);
        for (slot, recording) in ICONS.iter().zip([false, true]) {
            slot.store(canvas::tray_icon(recording)?.0 as isize, Relaxed);
        }
        TASKBAR.store(RegisterWindowMessageW(w!("TaskbarCreated")), Relaxed);
        tray(NIM_ADD, false);
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), Some(inst), 0)?;
        // о щелчках мышью Windows сообщает сама: хук на мышь задерживал бы каждое её движение
        let mouse = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: RIDEV_INPUTSINK, hwndTarget: window };
        RegisterRawInputDevices(&[mouse], size_of::<RAWINPUTDEVICE>() as u32)?;
        std::thread::spawn(move || {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().expect("COM");
            worker(rx)
        });
        if first {
            open();
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            DispatchMessageW(&msg);
        }
        tray(NIM_DELETE, false);
    }
    Ok(())
}

pub fn alert(text: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("tinylis"), MB_OK | MB_ICONINFORMATION) };
}

/// Перекрашивает значок в трее на время записи.
pub fn tray_recording(on: bool) {
    unsafe { tray(NIM_MODIFY, on) };
}

/// Программу запустили второй раз: вместо неё открываем настройки уже работающей.
pub fn open_settings_of_running() {
    unsafe {
        if let Ok(window) = FindWindowW(APP, None) {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            let _ = PostMessageW(Some(window), WM_SETTINGS, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe fn tray(action: NOTIFY_ICON_MESSAGE, recording: bool) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd(WINDOW.load(Relaxed)),
        uID: 1,
        uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
        uCallbackMessage: WM_TRAY,
        hIcon: HICON(ICONS[recording as usize].load(Relaxed) as *mut _),
        ..Default::default()
    };
    let s = settings::get();
    let tip = if recording { s.say("Слушаю", "Listening").into() } else { s.how_to() };
    data.szTip.iter_mut().zip(tip.encode_utf16()).for_each(|(to, from)| *to = from);
    let _ = unsafe { Shell_NotifyIconW(action, &data) };
}

unsafe extern "system" fn tray_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_SETTINGS || msg == WM_TRAY && matches!(lp.0 as u32, WM_LBUTTONUP | NIN_BALLOONUSERCLICK) {
            open();
        } else if msg == WM_TRAY {
            if lp.0 as u32 == WM_RBUTTONUP {
                match menu(h) {
                    MENU_SETTINGS => open(),
                    MENU_EXIT => PostQuitMessage(0),
                    MENU_UPDATE => open(),
                    id if (MENU_SPEECH..MENU_SPEECH + SPEECH.len()).contains(&id) => {
                        let mut s = settings::get();
                        set_speech(&mut s, SPEECH[id - MENU_SPEECH]);
                        if let Err(e) = settings::set(s.clone()) {
                            alert(&format!("{}: {e}", s.say("Язык не сохранился", "Could not save language")));
                        }
                        keys::apply(&s);
                        crate::translate::prepare();
                        window::notify_pending();
                    }
                    _ => {}
                }
            }
        } else if msg == WM_INPUT {
            let (mut raw, mut size) = (RAWINPUT::default(), size_of::<RAWINPUT>() as u32);
            let from = HRAWINPUT(lp.0 as *mut _);
            GetRawInputData(from, RID_INPUT, Some(&mut raw as *mut _ as *mut _), &mut size, size_of::<RAWINPUTHEADER>() as u32);
            // нажатия левой, правой и средней кнопок
            if raw.header.dwType == RIM_TYPEMOUSE.0 && raw.data.mouse.Anonymous.Anonymous.usButtonFlags & 0x15 != 0 {
                keys::clicked();
            }
            return DefWindowProcW(h, msg, wp, lp);
        } else if msg == WM_CLOSE {
            PostQuitMessage(0); // так программу закрывает установщик
        } else if msg != 0 && msg == TASKBAR.load(Relaxed) {
            tray(NIM_ADD, false);
        } else {
            return DefWindowProcW(h, msg, wp, lp);
        }
        LRESULT(0)
    }
}

unsafe fn menu(h: HWND) -> usize {
    unsafe {
        let s = settings::get();
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        let _ = AppendMenuW(menu, MF_STRING, MENU_SETTINGS, &HSTRING::from(s.say("Настройки", "Settings")));
        if let Ok(languages) = CreatePopupMenu() {
            let selected = if s.follow_layout { "layout" } else { s.speech() };
            let labels = [s.say("По раскладке Windows", "Follow Windows keyboard layout"), "Русский", "English", "Українська"];
            for (i, label) in labels.into_iter().enumerate() {
                let flags = if SPEECH[i] == selected { MF_STRING | MF_CHECKED } else { MF_STRING };
                let _ = AppendMenuW(languages, flags, MENU_SPEECH + i, &HSTRING::from(label));
            }
            let _ = AppendMenuW(menu, MF_POPUP, languages.0 as usize, &HSTRING::from(s.say("Язык речи", "Speech language")));
        }
        if let Some(version) = update::ready() {
            let _ = AppendMenuW(menu, MF_STRING, MENU_UPDATE, &HSTRING::from(format!("{} {version}…", s.say("Новая версия", "New version"))));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT, &HSTRING::from(s.say("Выйти", "Quit")));
        let _ = SetMenuDefaultItem(menu, 0, 1);
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let _ = SetForegroundWindow(h); // иначе меню не закроется щелчком мимо
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, None, h, None);
        let _ = DestroyMenu(menu);
        chosen.0 as usize
    }
}

unsafe extern "system" fn key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let key = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        if code >= 0 && key.dwExtraInfo != OWN {
            let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            if keys::pressed(key.vkCode, down) || down && !non_text_key(key.vkCode) && keys::typed(|| stroke(key)) {
                return LRESULT(1);
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

fn non_text_key(code: u32) -> bool {
    let key = VIRTUAL_KEY(code as u16);
    matches!(key, VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN | VK_CAPITAL | VK_NUMLOCK | VK_SCROLL)
        || (VK_LSHIFT.0..=VK_RMENU.0).contains(&key.0)
}

/// Что напечатает клавиша в раскладке текущего окна.
unsafe fn stroke(key: &KBDLLHOOKSTRUCT) -> Stroke {
    let held = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) } < 0;
    let shift = held(VK_SHIFT);
    match VIRTUAL_KEY(key.vkCode as u16) {
        _ if held(VK_CONTROL) || held(VK_MENU) || held(VK_LWIN) || held(VK_RWIN) => Stroke::Other,
        VK_BACK => Stroke::Back,
        VK_RETURN if !shift => Stroke::Enter,
        _ => unsafe {
            let mut state = [0u8; 256];
            state[VK_SHIFT.0 as usize] = (shift as u8) << 7;
            state[VK_CAPITAL.0 as usize] = GetKeyState(VK_CAPITAL.0 as i32) as u8 & 1;
            let layout = GetKeyboardLayout(GetWindowThreadProcessId(focused(), None));
            let mut out = [0u16; 8];
            // 4 - не трогать состояние клавиатуры, иначе сломаются составные символы
            let n = ToUnicodeEx(key.vkCode, key.scanCode, &state, &mut out, 4, Some(layout));
            match (n, char::from_u32(out[0] as u32)) {
                (1, Some(c)) if !c.is_control() => Stroke::Char(c),
                _ => Stroke::Other,
            }
        },
    }
}

/// Поле, в которое идёт набор. У встроенного браузера оно в другом потоке, со своей раскладкой.
fn focused() -> HWND {
    let mut thread = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetGUIThreadInfo(0, &mut thread) };
    if thread.hwndFocus.is_invalid() { hwnd(front()) } else { thread.hwndFocus }
}

/// Окно, в котором сейчас работает пользователь.
pub fn front() -> isize {
    unsafe { GetForegroundWindow().0 as isize }
}

fn set_speech(s: &mut Settings, choice: &str) {
    s.follow_layout = choice == "layout";
    if !s.follow_layout { s.speech = choice.into(); }
}

fn layout_language(id: u32) -> Option<&'static str> {
    match id & 0x3ff {
        0x19 => Some("ru"),
        0x09 => Some("en"),
        0x22 => Some("uk"),
        _ => None,
    }
}

pub fn dictation_language() -> Option<&'static str> {
    layout_language(DICTATION_LAYOUT.load(Relaxed))
}

pub fn capture_layout(target: isize) {
    let id = unsafe {
        let field = if front() == target { focused() } else { hwnd(target) };
        let thread = GetWindowThreadProcessId(field, None);
        if thread == 0 { 0 } else { GetKeyboardLayout(thread).0 as usize as u32 }
    };
    DICTATION_LAYOUT.store(id, Relaxed);
}

pub fn title(target: isize) -> String {
    let mut buf = [0u16; 512];
    let n = unsafe { GetWindowTextW(hwnd(target), &mut buf) };
    String::from_utf16_lossy(&buf[..n as usize])
}

/// Имя программы, которой принадлежит окно: Telegram, chrome, WINWORD.
pub fn app(window: isize) -> String {
    unsafe {
        let mut id = 0;
        GetWindowThreadProcessId(hwnd(window), Some(&mut id));
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id) else { return String::new() };
        let (mut path, mut len) = ([0u16; 1024], 1024);
        let found = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        let path = PathBuf::from(String::from_utf16_lossy(&path[..if found.is_ok() { len as usize } else { 0 }]));
        path.file_stem().map_or(String::new(), |n| n.to_string_lossy().into())
    }
}

/// Программы, у которых сейчас открыты окна.
pub fn apps() -> Vec<String> {
    unsafe extern "system" fn add(window: HWND, all: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(window).as_bool() && GetWindowTextLengthW(window) > 0 {
                (*(all.0 as *mut Vec<String>)).push(app(window.0 as isize));
            }
        }
        true.into()
    }
    let mut all: Vec<String> = Vec::new();
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&mut all as *mut _ as isize)) };
    all.retain(|n| !n.is_empty() && !["tinylis", "ApplicationFrameHost", "TextInputHost", "explorer"].contains(&n.as_str()));
    all.sort_by_key(|n| n.to_lowercase());
    all.dedup();
    all
}

fn input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: OWN } } }
}

/// Нажатие клавиши, пока зажата `with`.
fn chord(with: Option<VIRTUAL_KEY>, key: VIRTUAL_KEY) -> Vec<INPUT> {
    let scan = |k: VIRTUAL_KEY| unsafe { MapVirtualKeyW(k.0 as u32, MAPVK_VK_TO_VSC) } as u16;
    let extended = if key == VK_INSERT { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) };
    let hold = |up| with.map(|k| input(k, scan(k), up));
    let press = [input(key, scan(key), extended), input(key, scan(key), extended | KEYEVENTF_KEYUP)];
    hold(KEYBD_EVENT_FLAGS(0)).into_iter().chain(press).chain(hold(KEYEVENTF_KEYUP)).collect()
}

fn send(list: &[INPUT]) -> bool {
    unsafe { SendInput(list, size_of::<INPUT>() as i32) as usize == list.len() }
}

/// Стирает `erase` символов перед курсором и печатает текст. Перенос строки - Shift+Enter: он не отправляет сообщение.
/// Сам Enter - только `enter`, когда его нажал пользователь.
pub fn replace(erase: usize, text: &str, enter: bool) -> bool {
    let mut list: Vec<INPUT> = (0..erase).flat_map(|_| chord(None, VK_BACK)).collect();
    for c in text.chars() {
        if c == '\n' {
            list.extend(chord(Some(VK_SHIFT), VK_RETURN));
        } else {
            let mut units = [0; 2];
            for &mut unit in c.encode_utf16(&mut units) {
                list.push(input(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE));
                list.push(input(VIRTUAL_KEY(0), unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            }
        }
    }
    if enter {
        list.extend(chord(None, VK_RETURN));
    }
    send(&list)
}

/// Печатает текст, если пользователь всё ещё в том же окне.
pub fn type_text(target: isize, text: &str) -> bool {
    front() == target && replace(0, text, false)
}

/// Включает в текущем окне раскладку с кириллицей или английскую, если такая установлена.
pub fn switch_layout(cyrillic: bool) {
    let language = match (cyrillic, settings::get().native()) {
        (false, _) => 0x09,
        (_, "uk") => 0x22,
        _ => 0x19,
    };
    unsafe {
        let mut all = [HKL::default(); 32];
        let n = GetKeyboardLayoutList(Some(&mut all)) as usize;
        let Some(layout) = all[..n].iter().find(|l| l.0 as usize & 0x3FF == language) else { return };
        let _ = PostMessageW(Some(focused()), WM_INPUTLANGCHANGEREQUEST, WPARAM(0), LPARAM(layout.0 as isize));
    }
}

/// Содержимое буфера обмена: формат и байты.
type Clip = Vec<(u32, Vec<u8>)>;

/// Открывает буфер обмена: его может на миг держать другая программа.
fn with_clipboard<T>(work: impl FnOnce() -> T) -> Option<T> {
    unsafe {
        (0..20).find(|_| OpenClipboard(Some(hwnd(WINDOW.load(Relaxed)))).is_ok() || { std::thread::sleep(Duration::from_millis(10)); false })?;
        let done = work();
        let _ = CloseClipboard();
        Some(done)
    }
}

fn read_clipboard() -> Clip {
    let read = || unsafe {
        let mut all = Vec::new();
        let mut format = EnumClipboardFormats(0);
        while format != 0 {
            // у картинок и метафайлов вместо памяти особые дескрипторы, Windows сама построит их из соседних форматов
            if ![2, 3, 9, 14].contains(&format) && !(0x80..=0x8F).contains(&format) && !(0x300..=0x3FF).contains(&format)
                && let Ok(data) = GetClipboardData(format)
            {
                let memory = HGLOBAL(data.0);
                let from = GlobalLock(memory) as *const u8;
                if !from.is_null() {
                    all.push((format, std::slice::from_raw_parts(from, GlobalSize(memory)).to_vec()));
                    let _ = GlobalUnlock(memory);
                }
            }
            format = EnumClipboardFormats(format);
        }
        all
    };
    with_clipboard(read).unwrap_or_default()
}

fn write_clipboard(clip: &Clip) {
    with_clipboard(|| unsafe {
        let _ = EmptyClipboard();
        for (format, bytes) in clip {
            if let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(memory) as *mut u8, bytes.len());
                let _ = GlobalUnlock(memory);
                let _ = SetClipboardData(*format, Some(HANDLE(memory.0)));
            }
        }
    });
}

fn text_clip(text: &str) -> Clip {
    vec![(CF_UNICODETEXT, text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect())]
}

pub fn copy(text: &str) {
    write_clipboard(&text_clip(text));
}

/// Меняет выделенный текст через буфер обмена и возвращает в буфер то, что там было.
pub fn fix_selection(change: impl Fn(&str) -> (String, bool)) -> Option<bool> {
    let saved = read_clipboard();
    let before = unsafe { GetClipboardSequenceNumber() };
    // не Ctrl+C: в терминале он прервал бы программу
    send(&chord(Some(VK_CONTROL), VK_INSERT));
    (0..40).find(|_| {
        std::thread::sleep(Duration::from_millis(10));
        unsafe { GetClipboardSequenceNumber() != before }
    })?;
    std::thread::sleep(Duration::from_millis(20));
    let clip = read_clipboard();
    let units = clip.iter().find(|c| c.0 == CF_UNICODETEXT).map(|c| c.1.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|u| *u != 0).collect::<Vec<_>>());
    let text = String::from_utf16_lossy(&units.unwrap_or_default());
    // без выделения редакторы кода копируют всю строку вместе с переносом
    let done = (!text.trim().is_empty() && !text.ends_with('\n')).then(|| {
        let (new, cyrillic) = change(&text);
        copy(&new);
        send(&chord(Some(VK_CONTROL), VIRTUAL_KEY(b'V' as u16)));
        std::thread::sleep(Duration::from_millis(300)); // программа забирает текст не сразу
        cyrillic
    });
    write_clipboard(&saved);
    done
}

/// Папка для словаря и настроек.
pub fn profile() -> PathBuf {
    std::env::var_os("APPDATA").unwrap_or_default().into()
}

/// Файл выпуска, которым обновляется эта система.
pub const PACKAGE: &str = "tinylis-setup.exe";

/// Обновляем только то, что поставил установщик: у переносной версии и отладочной сборки его следов нет.
pub fn updatable() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.with_file_name("unins000.exe").is_file())
}

/// curl входит в Windows 10 с версии 1803.
pub fn curl() -> Command {
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into()));
    let mut curl = Command::new(windows.join("System32\\curl.exe"));
    curl.creation_flags(CREATE_NO_WINDOW.0);
    curl
}

/// Папка для скачанного: её убирает удаление программы.
pub fn cache() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("tinylis")
}

pub fn notify_update(version: &str) {
    window::notify_pending();
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd(WINDOW.load(Relaxed)),
        uID: 1,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_INFO,
        ..Default::default()
    };
    let title = format!("tinylis {version}");
    let hint = settings::get().say("Вышла новая версия. Нажми, чтобы открыть окно загрузки.", "An update is available. Click to view download options.");
    data.szInfoTitle.iter_mut().zip(title.encode_utf16()).for_each(|(to, from)| *to = from);
    data.szInfo.iter_mut().zip(hint.encode_utf16()).for_each(|(to, from)| *to = from);
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
}

pub fn sha256(data: &[u8]) -> String {
    let mut sum = [0u8; 32];
    let _ = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut sum) };
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn reveal_package(path: &std::path::Path) {
    let _ = Command::new("explorer.exe").arg("/select,").arg(path).spawn();
}

/// Язык Windows: ru, uk, en и так далее.
pub fn language() -> &'static str {
    match unsafe { GetUserDefaultUILanguage() } & 0x3FF {
        0x19 => "ru",
        0x22 => "uk",
        0x23 => "be",
        _ => "en",
    }
}

pub fn is_dark() -> bool {
    let mut light = 1u32;
    let mut size = 4;
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let out = Some(&mut light as *mut u32 as *mut _);
    let _ = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, out, Some(&mut size)) };
    light == 0
}

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn autostart() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, w!("tinylis"), RRF_RT_REG_SZ, None, None, None).is_ok() }
}

pub fn set_autostart(on: bool) -> std::result::Result<(), String> {
    let done = unsafe {
        if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let line = HSTRING::from(format!("\"{}\"", exe.display()));
            let bytes = (line.len() as u32 + 1) * 2;
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN, w!("tinylis"), REG_SZ.0, Some(line.as_ptr() as *const _), bytes)
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("tinylis"))
        }
    };
    done.ok().map_err(|e| e.message())
}

fn devices() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Подключённые микрофоны: идентификатор и название.
pub fn mics() -> Vec<(String, String)> {
    let list = || -> Result<Vec<(String, String)>> {
        unsafe {
            let found = devices()?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            let mut all = Vec::new();
            for i in 0..found.GetCount()? {
                let device = found.Item(i)?;
                let id = device.GetId()?;
                let name = device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?;
                all.push((id.to_string().unwrap_or_default(), name.to_string()));
                CoTaskMemFree(Some(id.0 as *const _));
            }
            Ok(all)
        }
    };
    list().unwrap_or_default()
}

/// Микрофон. Windows сама приводит звук к 16 кГц, моно, f32.
pub struct Mic {
    client: IAudioClient,
    capture: IAudioCaptureClient,
}

impl Mic {
    /// Выбранный микрофон, а если его отключили или не выбирали - тот, что выбран в Windows.
    pub fn open(id: &str) -> Result<Mic> {
        let chosen = || unsafe { devices()?.GetDevice(&HSTRING::from(id)).and_then(|d| Mic::start(d, 0)) };
        if id.is_empty() { Mic::open_default(eCapture, 0) } else { chosen().or_else(|_| Mic::open_default(eCapture, 0)) }
    }

    fn open_default(flow: EDataFlow, flags: u32) -> Result<Mic> {
        Mic::start(unsafe { devices()?.GetDefaultAudioEndpoint(flow, eConsole)? }, flags)
    }

    fn start(device: IMMDevice, flags: u32) -> Result<Mic> {
        let format = WAVEFORMATEX {
            wFormatTag: 3, // IEEE float
            nChannels: 1,
            nSamplesPerSec: tinyasr::SAMPLE_RATE,
            nAvgBytesPerSec: tinyasr::SAMPLE_RATE * 4,
            nBlockAlign: 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let flags = flags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 5_000_000, 0, &format, None)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Mic { client, capture })
        }
    }

    /// Дописывает в `pcm` всё, что накопилось.
    pub fn read(&self, pcm: &mut Vec<f32>) -> Result<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    pcm.resize(pcm.len() + frames as usize, 0.0);
                } else {
                    pcm.extend_from_slice(std::slice::from_raw_parts(data as *const f32, frames as usize));
                }
                self.capture.ReleaseBuffer(frames)?;
            }
        }
        Ok(())
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn language_uses_layout_only_when_selected() {
        use super::*;
        assert_eq!(layout_language(0x0419), Some("ru"));
        assert_eq!(layout_language(0x0809), Some("en"));
        assert_eq!(layout_language(0x04220422), Some("uk"));
        assert_eq!(layout_language(0x0407), None);
        assert_eq!(layout_language(0), None);
        let old = DICTATION_LAYOUT.swap(0x0419, Relaxed);
        let mut s = Settings { speech: "en".into(), translate: "ru".into(), ..Settings::default() };
        assert_eq!(s.speech(), "en");
        set_speech(&mut s, "layout");
        assert_eq!((s.speech(), s.target(), s.translation_enabled()), ("ru", None, true));
        DICTATION_LAYOUT.store(0x0422, Relaxed);
        assert_eq!((s.speech(), s.target()), ("uk", Some("ru")));
        DICTATION_LAYOUT.store(0x0407, Relaxed);
        assert_eq!(s.speech(), "en");
        set_speech(&mut s, "ru");
        assert!(!s.follow_layout && s.speech() == "ru");
        DICTATION_LAYOUT.store(old, Relaxed);
    }

    use super::*;

    /// Печатает в собственное поле ввода; на секунду забирает фокус. Запускать вручную:
    /// cargo test types_into -- --ignored
    #[test]
    #[ignore]
    fn types_into_focused_window_only() {
        unsafe {
            let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE | WINDOW_STYLE(ES_MULTILINE as u32);
            let edit = CreateWindowExW(WS_EX_TOPMOST, w!("EDIT"), w!(""), style, 200, 200, 500, 150, None, None, None, None).unwrap();
            let pump = || {
                let mut msg = MSG::default();
                for _ in 0..30 {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            };
            let _ = SetForegroundWindow(edit);
            pump();
            let target = edit.0 as isize;
            assert!(!type_text(target + 2, "чужое окно"));
            assert!(type_text(target, "Привет, «мир»!\nHello 👍 "), "окно не получило фокус");
            pump();
            assert_eq!(title(target), "Привет, «мир»! Hello 👍 ");
            assert!(replace(8, "ghbdtn", false));
            pump();
            assert_eq!(title(target), "Привет, «мир»! ghbdtn");
            keys::inserted(target, 6);
            assert!(keys::undo() && !keys::undo(), "отмена срабатывает один раз");
            pump();
            assert_eq!(title(target), "Привет, «мир»! ");
            let _ = DestroyWindow(edit);
        }
    }

    /// Проверяет запись без микрофона: слушает то, что играет на колонках.
    /// Запускать вручную, пока что-то звучит: cargo test loopback -- --ignored --nocapture
    #[test]
    #[ignore]
    fn loopback() {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap() };
        let mic = Mic::open_default(eRender, AUDCLNT_STREAMFLAGS_LOOPBACK).unwrap();
        let mut pcm = Vec::new();
        for _ in 0..900 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            mic.read(&mut pcm).unwrap();
        }
        let peak = pcm.iter().fold(0f32, |m, s| m.max(s.abs()));
        println!("{} отсчётов, пик {peak}", pcm.len());
        assert!(peak > 0.0);
        pcm.iter_mut().for_each(|s| *s *= 0.5 / peak);
        let m = crate::load().unwrap();
        println!("{}", crate::recognize(&m, &pcm, "", &crate::dict::Dict::default(), "ru"));
    }
}
