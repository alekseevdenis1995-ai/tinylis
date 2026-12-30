//! Окно плашки и рисование на нём. Всё живёт в главном потоке.

use std::cell::{Cell, RefCell};
use std::time::Instant;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadOnly, define_class, msg_send};
use objc2_app_kit::*;
use objc2_core_graphics::CGContext;
use objc2_foundation::*;

use super::{FONT, Result, every, main_thread, on_main};
use crate::overlay::{self, CANVAS, Icon, LIFT, Rect, Scene, Status};
use crate::settings::{self, Color, Palette, Settings};

/// Шрифт и цвета плашки. Рисует в то место, которое сейчас перерисовывает macOS.
pub struct Art {
    font: Retained<NSFont>,
    /// Размер плашки, 1 - обычный.
    scale: f64,
    pub look: Palette,
    pub settings: Settings,
}

fn color(c: Color, a: f32) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(c.0 as f64, c.1 as f64, c.2 as f64, a as f64)
}

fn area([left, top, right, bottom]: Rect) -> NSRect {
    NSRect::new(NSPoint::new(left as f64, top as f64), NSSize::new((right - left) as f64, (bottom - top) as f64))
}

fn rounded(at: Rect, radius: f32) -> Retained<NSBezierPath> {
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(area(at), radius as f64, radius as f64)
}

fn save() {
    NSGraphicsContext::saveGraphicsState_class();
}

fn restore() {
    NSGraphicsContext::restoreGraphicsState_class();
}

fn zoom(k: f64, dx: f64, dy: f64) {
    if let Some(now) = NSGraphicsContext::currentContext() {
        let cg = now.CGContext();
        CGContext::translate_ctm(Some(&cg), dx, dy);
        CGContext::scale_ctm(Some(&cg), k, k);
    }
}

impl Art {
    fn new(settings: &Settings) -> Art {
        let plain = || NSFont::systemFontOfSize_weight(14.0, unsafe { NSFontWeightSemibold });
        let named = |name: &str| {
            // 8 из 15 - полужирный
            NSFontManager::sharedFontManager(main_thread()).fontWithFamily_traits_weight_size(&NSString::from_str(name), NSFontTraitMask(0), 8, 14.0)
        };
        let font = if settings.font == FONT { plain() } else { named(&settings.font).unwrap_or_else(plain) };
        Art { font, scale: settings.size.clamp(50, 200) as f64 / 100.0, look: settings.palette(), settings: settings.clone() }
    }

    #[cfg(test)]
    pub fn plain(settings: &Settings) -> Art {
        // тесты идут не в главном потоке, поэтому шрифт системный
        Art::new(&Settings { font: FONT.into(), ..settings.clone() })
    }

    pub fn begin(&self) {
        save();
        zoom(self.scale, 0.0, 0.0);
    }

    /// Уменьшает рисунок в `k` раз вокруг точки и сдвигает вниз.
    pub fn pose(&self, k: f32, (cx, cy): (f32, f32), dy: f32) {
        zoom(k as f64, (cx * (1.0 - k)) as f64, (cy * (1.0 - k) + dy) as f64);
    }

    pub fn fill(&self, at: Rect, radius: f32, c: Color, a: f32) -> Result<()> {
        color(c, a).setFill();
        rounded(at, radius).fill();
        Ok(())
    }

    pub fn ring(&self, at: Rect, radius: f32, c: Color, a: f32) -> Result<()> {
        color(c, a).setStroke();
        rounded(at, radius).stroke();
        Ok(())
    }

    pub fn line(&self, a: (f32, f32), b: (f32, f32), width: f32, c: Color, alpha: f32) -> Result<()> {
        let path = NSBezierPath::bezierPath();
        path.setLineWidth(width as f64);
        path.setLineCapStyle(NSLineCapStyle::Round);
        path.moveToPoint(NSPoint::new(a.0 as f64, a.1 as f64));
        path.lineToPoint(NSPoint::new(b.0 as f64, b.1 as f64));
        color(c, alpha).setStroke();
        path.stroke();
        Ok(())
    }

    /// Замкнутые контуры: залить или только обвести.
    pub fn shape(&self, loops: &[Vec<(f32, f32)>], outline: bool, c: Color, a: f32) -> Result<()> {
        let path = NSBezierPath::bezierPath();
        for points in loops {
            let mut points = points.iter().map(|p| NSPoint::new(p.0 as f64, p.1 as f64));
            path.moveToPoint(points.next().unwrap_or(NSPoint::ZERO));
            points.for_each(|p| path.lineToPoint(p));
            path.closePath();
        }
        if outline {
            color(c, a).setStroke();
            path.stroke();
        } else {
            color(c, a).setFill();
            path.fill();
        }
        Ok(())
    }

    pub fn clip(&self, at: Rect) {
        save();
        NSBezierPath::bezierPathWithRect(area(at)).addClip();
    }

    pub fn unclip(&self) {
        restore();
    }

    pub fn end(&self) -> Result<()> {
        restore();
        Ok(())
    }

    fn style(&self, c: Color, a: f32) -> Retained<NSDictionary<NSAttributedStringKey, AnyObject>> {
        let ink = color(c, a);
        let (font, ink): (&AnyObject, &AnyObject) = (self.font.as_ref(), ink.as_ref());
        unsafe { NSDictionary::from_slices(&[NSFontAttributeName, NSForegroundColorAttributeName], &[font, ink]) }
    }

    fn measure(&self, text: &str) -> NSSize {
        unsafe { NSString::from_str(text).sizeWithAttributes(Some(&self.style((0.0, 0.0, 0.0), 1.0))) }
    }

    pub fn width(&self, text: &str) -> f32 {
        self.measure(text).width as f32
    }

    pub fn text(&self, text: &str, x: f32, cy: f32, c: Color, a: f32) -> Result<()> {
        let at = NSPoint::new(x as f64, cy as f64 - self.measure(text).height / 2.0);
        unsafe { NSString::from_str(text).drawAtPoint_withAttributes(at, Some(&self.style(c, a))) };
        Ok(())
    }

    pub fn icon(&self, icon: Icon, x: f32, cy: f32, c: Color, a: f32) -> Result<()> {
        let name = match icon {
            Icon::Mic => "mic",
            Icon::Warn => "exclamationmark.triangle",
            Icon::Paste => "doc.on.clipboard",
        };
        let paint = NSImageSymbolConfiguration::configurationWithPaletteColors(&NSArray::from_retained_slice(&[color(c, 1.0)]));
        let size = NSImageSymbolConfiguration::configurationWithPointSize_weight(15.0, unsafe { NSFontWeightMedium });
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None);
        let Some(image) = image.and_then(|i| i.imageWithSymbolConfiguration(&size.configurationByApplyingConfiguration(&paint))) else {
            return Ok(());
        };
        let size = image.size();
        // место под значок - 18 точек, как на Windows
        let at = NSRect::new(NSPoint::new(x as f64 + (18.0 - size.width) / 2.0, cy as f64 - size.height / 2.0), size);
        unsafe { image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(at, NSRect::ZERO, NSCompositingOperation::SourceOver, a as f64, true, None) };
        Ok(())
    }
}

/// Плашка на экране.
struct Plate {
    panel: Retained<NSPanel>,
    view: Retained<View>,
    scene: Scene,
    art: Art,
    last: Instant,
}

thread_local! {
    static PLATE: RefCell<Option<Plate>> = const { RefCell::new(None) };
    /// Идёт показ: кадры рисует таймер.
    static PLAYING: Cell<bool> = const { Cell::new(false) };
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct View;

    impl View {
        /// Ось Y вниз, как в общем коде рисования.
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw(&self, _dirty: NSRect) {
            PLATE.with_borrow(|plate| {
                if let Some(p) = plate {
                    let _ = p.scene.draw(&p.art);
                }
            });
        }
    }
);

pub fn show(status: Status) {
    let state = match status {
        Status::Listening => "listening",
        Status::Working => "working",
        Status::NoMic => "mic",
        Status::Nothing => "nothing",
        Status::Copied => "copied",
        Status::Hidden => "hidden",
        Status::Done | Status::Original => "done",
        Status::Hello | Status::NoUndo | Status::Update => "",
    };
    super::signal(state);
    on_main(move || play(status));
}

pub fn notify_update() {
    if !PLAYING.get() {
        play(Status::Update);
    }
}

fn play(status: Status) {
    if PLAYING.get() {
        PLATE.with_borrow_mut(|plate| {
            if let Some(p) = plate {
                p.scene.set(status, &p.art.settings);
            }
        });
        return;
    }
    if status == Status::Hidden {
        return;
    }
    // настройки берём при каждом появлении, поэтому новые видны сразу
    let settings = settings::get();
    let mut scene = Scene::new(NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion());
    scene.set(status, &settings);
    PLATE.with_borrow_mut(|plate| {
        let (panel, view) = plate.take().map_or_else(create, |p| (p.panel, p.view));
        let art = Art::new(&settings);
        panel.setFrame_display(place(&art), false);
        panel.setAlphaValue(0.0);
        *plate = Some(Plate { panel, view, scene, art, last: Instant::now() });
    });
    PLAYING.set(true);
    every(1.0 / 60.0, true, |timer| {
        if !tick() {
            PLAYING.set(false);
            timer.invalidate();
        }
    });
}

/// Следующий кадр. false - плашка погасла.
fn tick() -> bool {
    let Some((panel, view, alpha)) = PLATE.with_borrow_mut(|plate| {
        let p = plate.as_mut()?;
        let dt = p.last.elapsed().as_secs_f32().clamp(0.001, 0.05);
        p.last = Instant::now();
        p.scene.step(dt, overlay::level(), &p.art);
        let alpha = (!p.scene.gone()).then(|| p.scene.visible.x.clamp(0.0, 1.0));
        Some((p.panel.clone(), p.view.clone(), alpha))
    }) else {
        return false;
    };
    // дальше macOS может сразу вызвать рисование, поэтому PLATE уже отпущен
    let Some(alpha) = alpha else {
        panel.orderOut(None);
        return false;
    };
    panel.setAlphaValue(alpha as f64);
    view.setNeedsDisplay(true);
    if !panel.isVisible() {
        panel.orderFrontRegardless();
    }
    true
}

/// Прозрачное окно поверх всех, которое не забирает фокус и пропускает щелчки.
fn create() -> (Retained<NSPanel>, Retained<View>) {
    let mtm = main_thread();
    let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
    let panel: Retained<NSPanel> = unsafe {
        msg_send![NSPanel::alloc(mtm), initWithContentRect: NSRect::ZERO, styleMask: style, backing: NSBackingStoreType::Buffered, defer: false]
    };
    let view: Retained<View> = unsafe { msg_send![super(View::alloc(mtm).set_ivars(())), initWithFrame: NSRect::ZERO] };
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    panel.setIgnoresMouseEvents(true);
    panel.setHidesOnDeactivate(false);
    panel.setLevel(NSStatusWindowLevel);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary | NSWindowCollectionBehavior::Stationary,
    );
    panel.setContentView(Some(&view));
    (panel, view)
}

/// По центру того экрана, где работает пользователь, снизу или сверху.
fn place(art: &Art) -> NSRect {
    let mtm = main_thread();
    let free = NSScreen::mainScreen(mtm).map_or(NSRect::ZERO, |s| s.visibleFrame());
    let size = NSSize::new(CANVAS.0 as f64 * art.scale, CANVAS.1 as f64 * art.scale);
    let x = free.origin.x + (free.size.width - size.width) / 2.0;
    // на экране macOS ось Y смотрит вверх
    let y = if art.settings.top { free.origin.y + free.size.height - size.height } else { free.origin.y + LIFT as f64 * art.scale };
    NSRect::new(NSPoint::new(x, y), size)
}

/// Шрифты macOS, в которых есть кириллица, по алфавиту; первым - системный.
pub fn fonts() -> Vec<String> {
    let manager = NSFontManager::sharedFontManager(main_thread());
    let cyrillic = |name: &NSString| {
        let font = manager.fontWithFamily_traits_weight_size(name, NSFontTraitMask(0), 5, 14.0);
        font.is_some_and(|f| f.coveredCharacterSet().longCharacterIsMember('Ж' as u32))
    };
    let mut names: Vec<String> = manager.availableFontFamilies().iter().filter(|n| cyrillic(n)).map(|n| n.to_string()).filter(|n| !n.starts_with('.')).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.insert(0, FONT.into());
    names
}
