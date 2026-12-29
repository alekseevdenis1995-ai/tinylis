//! Окно плашки и рисование на нём.
//! Живёт в своём потоке, чтобы рисование не задерживало клавиатурный хук.

use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::overlay::{self, CANVAS, HEIGHT, Icon, LIFT, Rect, Scene, Status};
use crate::settings::{self, Color, Palette, Settings};

static WINDOW: AtomicIsize = AtomicIsize::new(0);

pub fn show(status: Status) {
    let h = HWND(WINDOW.load(Relaxed) as *mut _);
    let _ = unsafe { PostMessageW(Some(h), WM_APP, WPARAM(status as usize), LPARAM(0)) };
}

fn rounded([left, top, right, bottom]: Rect, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left, top, right, bottom }, radiusX: radius, radiusY: radius }
}

/// Холст с прозрачностью и всё, чем на нём рисуют.
pub struct Art {
    rt: ID2D1DCRenderTarget,
    write: IDWriteFactory,
    font: IDWriteTextFormat,
    icons: IDWriteTextFormat,
    round: ID2D1StrokeStyle,
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    size: SIZE,
    pub look: Palette,
    pub settings: Settings,
}

impl Art {
    fn new(points: (f32, f32), dpi: f32, settings: &Settings) -> Result<Art> {
        let size = SIZE { cx: (points.0 * dpi / 96.0).ceil() as i32, cy: (points.1 * dpi / 96.0).ceil() as i32 };
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let rt = d2d.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            })?;
            let cap = D2D1_CAP_STYLE_ROUND;
            let round = d2d.CreateStrokeStyle(&D2D1_STROKE_STYLE_PROPERTIES { startCap: cap, endCap: cap, ..Default::default() }, None)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = |family: &str, weight, size| -> Result<IDWriteTextFormat> {
                let f = write.CreateTextFormat(&HSTRING::from(family), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("ru-RU"))?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                Ok(f)
            };
            let font = format(&settings.font, DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.0)?;
            let icons = format("Segoe MDL2 Assets", DWRITE_FONT_WEIGHT_NORMAL, 18.0)?;
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size.cx,
                    biHeight: -size.cy,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            SelectObject(dc, bitmap.into());
            rt.BindDC(dc, &RECT { left: 0, top: 0, right: size.cx, bottom: size.cy })?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(Art { rt, write, font, icons, round, dc, bitmap, bits: bits as *mut u8, size, look: settings.palette(), settings: settings.clone() })
        }
    }

    fn brush(&self, c: Color, a: f32) -> Result<ID2D1SolidColorBrush> {
        unsafe { self.rt.CreateSolidColorBrush(&D2D1_COLOR_F { r: c.0, g: c.1, b: c.2, a }, None) }
    }

    #[cfg(test)]
    pub fn plain(settings: &Settings) -> Art {
        Art::new(CANVAS, 96.0, settings).unwrap()
    }

    pub fn begin(&self) {
        unsafe {
            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F::default()));
        }
    }

    /// Уменьшает рисунок в `k` раз вокруг точки и сдвигает вниз.
    pub fn pose(&self, k: f32, (cx, cy): (f32, f32), dy: f32) {
        let m = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: cx * (1.0 - k), M32: cy * (1.0 - k) + dy };
        unsafe { self.rt.SetTransform(&m) };
    }

    pub fn fill(&self, at: Rect, radius: f32, c: Color, a: f32) -> Result<()> {
        unsafe { self.rt.FillRoundedRectangle(&rounded(at, radius), &self.brush(c, a)?) };
        Ok(())
    }

    pub fn ring(&self, at: Rect, radius: f32, c: Color, a: f32) -> Result<()> {
        unsafe { self.rt.DrawRoundedRectangle(&rounded(at, radius), &self.brush(c, a)?, 1.0, None) };
        Ok(())
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: Color, alpha: f32) -> Result<()> {
        let at = |p: (f32, f32)| Vector2 { X: p.0, Y: p.1 };
        unsafe { self.rt.DrawLine(at(a), at(b), &self.brush(c, alpha)?, width, &self.round) };
        Ok(())
    }

    /// Замкнутые контуры: залить или только обвести.
    pub fn shape(&self, loops: &[Vec<(f32, f32)>], outline: bool, c: Color, a: f32) -> Result<()> {
        unsafe {
            let path = self.rt.GetFactory()?.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.SetFillMode(D2D1_FILL_MODE_WINDING);
            for points in loops {
                let points: Vec<Vector2> = points.iter().map(|p| Vector2 { X: p.0, Y: p.1 }).collect();
                sink.BeginFigure(points[0], D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLines(&points[1..]);
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            }
            sink.Close()?;
            let brush = self.brush(c, a)?;
            if outline {
                self.rt.DrawGeometry(&path, &brush, 1.0, None);
            } else {
                self.rt.FillGeometry(&path, &brush, None);
            }
        }
        Ok(())
    }

    pub fn clip(&self, at: Rect) {
        unsafe { self.rt.PushAxisAlignedClip(&rounded(at, 0.0).rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
    }

    pub fn unclip(&self) {
        unsafe { self.rt.PopAxisAlignedClip() };
    }

    pub fn end(&self) -> Result<()> {
        unsafe {
            self.rt.SetTransform(&Matrix3x2::identity());
            self.rt.EndDraw(None, None)
        }
    }

    pub fn text(&self, text: &str, x: f32, cy: f32, c: Color, a: f32) -> Result<()> {
        self.write_with(&self.font, text, x, cy, c, a)
    }

    pub fn icon(&self, icon: Icon, x: f32, cy: f32, c: Color, a: f32) -> Result<()> {
        let glyph = match icon {
            Icon::Mic => "\u{E720}",
            Icon::Warn => "\u{E7BA}",
            Icon::Paste => "\u{E77F}",
        };
        self.write_with(&self.icons, glyph, x, cy, c, a)
    }

    pub fn width(&self, text: &str) -> f32 {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut m = DWRITE_TEXT_METRICS::default();
        let measured = unsafe { self.write.CreateTextLayout(&text, &self.font, 1000.0, HEIGHT).and_then(|l| l.GetMetrics(&mut m)) };
        measured.map_or(0.0, |()| m.width)
    }

    fn write_with(&self, font: &IDWriteTextFormat, text: &str, x: f32, cy: f32, c: Color, a: f32) -> Result<()> {
        let text: Vec<u16> = text.encode_utf16().collect();
        let area = D2D_RECT_F { left: x, top: cy - HEIGHT / 2.0, right: x + 1000.0, bottom: cy + HEIGHT / 2.0 };
        unsafe { self.rt.DrawText(&text, font, &area, &self.brush(c, a)?, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL) };
        Ok(())
    }

    fn pixels(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.size.cx * self.size.cy * 4) as usize) }
    }
}

impl Drop for Art {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

/// Значок для трея: те же столбики волны, во время записи - на цветном фоне.
pub fn tray_icon(recording: bool) -> Result<HICON> {
    let side = unsafe { GetSystemMetrics(SM_CXSMICON) } as f32;
    // значок лежит на панели задач, а не на плашке, поэтому тёмный при любой теме
    let look = Settings { theme: "dark".into(), plate: "wave".into(), ..Settings::default() };
    let mut art = Art::new((16.0, 16.0), side * 6.0, &look)?;
    unsafe {
        art.rt.BeginDraw();
        art.rt.Clear(Some(&D2D1_COLOR_F::default()));
        art.rt.FillRoundedRectangle(&rounded([0.0, 0.0, 16.0, 16.0], 4.5), &art.brush(if recording { art.look.voice } else { art.look.back }, 1.0)?);
        for (i, h) in [2.0, 4.5, 3.0].into_iter().enumerate() {
            let x = 4.5 + i as f32 * 3.5;
            art.rt.FillRoundedRectangle(&rounded([x - 1.0, 8.0 - h, x + 1.0, 8.0 + h], 1.0), &art.brush(art.look.ink, 1.0)?);
        }
        art.rt.EndDraw(None, None)?;
        // значкам нужен цвет, не умноженный на прозрачность
        for p in art.pixels().chunks_exact_mut(4).filter(|p| p[3] > 0) {
            for i in 0..3 {
                p[i] = (p[i] as u32 * 255 / p[3] as u32).min(255) as u8;
            }
        }
        let mask = CreateBitmap(art.size.cx, art.size.cy, 1, 1, None);
        let icon = CreateIconIndirect(&ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: art.bitmap, ..Default::default() });
        let _ = DeleteObject(mask.into());
        icon
    }
}

/// Поток плашки. `ready` вызывается, когда окно готово принимать состояния.
pub fn run(ready: impl FnOnce()) -> Result<()> {
    unsafe {
        let inst = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: inst, lpszClassName: w!("tinylis-overlay"), ..Default::default() });
        let ex = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED;
        let window = CreateWindowExW(ex, w!("tinylis-overlay"), w!("tinylis"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None)?;
        WINDOW.store(window.0 as isize, Relaxed);
        ready();
        let mut msg = MSG::default();
        // пока плашки нет, поток спит и ничего не тратит
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message != WM_APP {
                DispatchMessageW(&msg);
            } else if msg.wParam.0 != Status::Hidden as usize {
                play(window, Status::ALL[msg.wParam.0])?;
            }
        }
    }
    Ok(())
}

/// Показывает плашку, пока она не погаснет.
unsafe fn play(window: HWND, first: Status) -> Result<()> {
    unsafe {
        // настройки берём при каждом появлении, поэтому новые видны сразу
        let settings = settings::get();
        let (corner, dpi) = place(&settings);
        let art = Art::new(CANVAS, dpi, &settings)?;
        let mut animations = BOOL(1);
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut animations as *mut _ as *mut _), Default::default());
        let mut scene = Scene::new(!animations.as_bool());
        scene.set(first, &settings);
        let mut last = Instant::now();
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_APP {
                    scene.set(Status::ALL[msg.wParam.0], &settings);
                } else {
                    DispatchMessageW(&msg);
                }
            }
            let dt = last.elapsed().as_secs_f32().clamp(0.001, 0.05);
            last = Instant::now();
            scene.step(dt, overlay::level(), &art);
            if scene.gone() {
                break;
            }
            scene.draw(&art)?;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                SourceConstantAlpha: (scene.visible.x.clamp(0.0, 1.0) * 255.0) as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
                ..Default::default()
            };
            UpdateLayeredWindow(window, None, Some(&corner), Some(&art.size), Some(art.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA)?;
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            if DwmFlush().is_err() {
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        }
        let _ = ShowWindow(window, SW_HIDE);
    }
    Ok(())
}

/// По центру того монитора, где работает пользователь, снизу или сверху: угол холста и DPI.
unsafe fn place(s: &Settings) -> (POINT, f32) {
    unsafe {
        let monitor = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut dpi_y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let dpi = dpi as f32 * s.size.clamp(50, 200) as f32 / 100.0;
        let px = |v: f32| (v * dpi / 96.0) as i32;
        let area = info.rcWork;
        let y = if s.top { area.top } else { area.bottom - px(CANVAS.1 + LIFT) };
        (POINT { x: (area.left + area.right - px(CANVAS.0)) / 2, y }, dpi)
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, msg, wp, lp) }
}

/// Шрифты Windows, в которых есть кириллица, по алфавиту.
pub fn fonts() -> Vec<String> {
    let list = || -> Result<Vec<String>> {
        unsafe {
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let mut all = None;
            write.GetSystemFontCollection(&mut all, false)?;
            let Some(all) = all else { return Ok(Vec::new()) };
            let mut names = Vec::new();
            for i in 0..all.GetFontFamilyCount() {
                let family = all.GetFontFamily(i)?;
                let font = family.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)?;
                if font.IsSymbolFont().as_bool() || !font.HasCharacter('Ж' as u32)?.as_bool() {
                    continue;
                }
                let titles = family.GetFamilyNames()?;
                let (mut at, mut found) = (0, BOOL(0));
                titles.FindLocaleName(w!("en-us"), &mut at, &mut found)?;
                let at = if found.as_bool() { at } else { 0 };
                let mut name = vec![0; titles.GetStringLength(at)? as usize + 1];
                titles.GetString(at, &mut name)?;
                names.push(String::from_utf16_lossy(&name[..name.len() - 1]));
            }
            names.sort_by_key(|n| n.to_lowercase());
            Ok(names)
        }
    };
    list().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_usual_fonts() {
        let all = fonts();
        assert!(["Arial", "Segoe UI", "Verdana"].iter().all(|f| all.iter().any(|a| a == f)), "{all:?}");
        assert!(!all.iter().any(|f| f == "Segoe MDL2 Assets" || f == "Wingdings"));
    }

    /// Пишет ролик со всеми состояниями на светлом и тёмном фоне, 60 к/с, BGRA: target/demo.raw.
    #[test]
    #[ignore]
    fn film() {
        let mut art = Art::new(CANVAS, 192.0, &Settings::default()).unwrap();
        let pcm = crate::tests::wav("simple.wav");
        let mut s = Scene::new(false);
        let mut out = Vec::new();
        let script = [
            (Status::Hello, 2.0),
            (Status::Hidden, 0.4),
            (Status::Listening, 4.2),
            (Status::Working, 1.1),
            (Status::Done, 1.1),
            (Status::Listening, 1.0),
            (Status::NoMic, 1.6),
            (Status::Hidden, 0.4),
            (Status::Copied, 1.6),
            (Status::Hidden, 0.4),
            (Status::Listening, 3.0),
            (Status::Working, 0.8),
            (Status::Done, 1.1),
            (Status::Original, 1.6),
            (Status::Hidden, 0.4),
        ];
        art.settings.translate = "en".into();
        for (n, (status, seconds)) in script.into_iter().enumerate() {
            overlay::set_translating(n >= 10);
            s.set(status, &art.settings);
            for f in 0..(seconds * 60.0) as usize {
                let at = f * 16000 / 60;
                s.step(1.0 / 60.0, overlay::loudness(&pcm[at..at + 320]), &art);
                s.draw(&art).unwrap();
                let v = s.visible.x.clamp(0.0, 1.0);
                for back in [[245.0, 243.0, 242.0], [38.0, 30.0, 28.0]] {
                    for p in art.pixels().chunks_exact(4) {
                        let a = 1.0 - p[3] as f32 / 255.0 * v;
                        out.extend((0..3).map(|i| (p[i] as f32 * v + back[i] * a) as u8).chain([255]));
                    }
                }
            }
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/demo.raw");
        std::fs::write(path, out).unwrap();
        println!("{}x{}", art.size.cx, art.size.cy * 2);
    }
}
