use crate::{
    Error, Pixels, Smoke, Stats,
    native::Display,
    render::{Renderer, TextLayouts},
};
use island_core::{
    Stage,
    arbiter::Owner,
    geometry::Point,
    layout::{Identity, NodeId, Paint},
    scene::{Anchor, BlobId, SceneBlob},
    view::{Color, Rect},
};
use std::{path::Path, time::Duration};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Imaging::*,
        System::{
            Com::*,
            Threading::{GetCurrentProcess, GetProcessTimes},
        },
        UI::WindowsAndMessaging::*,
    },
    core::HSTRING,
};

pub(crate) const OUTSIDE_DOWN: u32 = WM_APP + 6;

pub(crate) struct Sample<'a> {
    pub stage: &'a Stage<TextLayouts>,
    pub renderer: &'a Renderer,
    pub display: Display,
    pub input: HWND,
    pub stats: &'a Stats,
    pub now: Duration,
}
impl Sample<'_> {
    fn blob(&self, id: BlobId) -> Option<&SceneBlob> {
        self.stage.frame().blobs.iter().find(|b| b.id == id)
    }
    fn primary(&self) -> Result<&SceneBlob, Error> {
        self.blob(BlobId::Anchor(Anchor::Primary))
            .ok_or(Error::Check("missing primary Blob"))
    }
    fn expanded(&self) -> Option<&SceneBlob> {
        self.stage
            .frame()
            .blobs
            .iter()
            .find(|b| matches!(b.id, BlobId::Expanded(_)) && b.interactive)
    }
    fn owner(&self) -> Option<&str> {
        match self.stage.arbiter().decision().primary.as_ref()? {
            Owner::Activity(id) | Owner::Alert(id) => Some(&id.id),
        }
    }
    fn post(&self, msg: u32, p: Point, key: usize) -> Result<(), Error> {
        let screen = self.display.screen(p);
        let (x, y) = if msg == WM_MOUSEWHEEL {
            (screen.x, screen.y)
        } else {
            (
                screen.x - self.display.work.left,
                screen.y - self.display.work.top,
            )
        };
        let packed = (u32::from(y as u16) << 16) | u32::from(x as u16);
        // SAFETY: Messages carry only scalar coordinates; they target our hidden
        // input HWND through the same message pump as real mouse input.
        unsafe {
            PostMessageW(Some(self.input), msg, WPARAM(key), LPARAM(packed as isize))?;
        }
        Ok(())
    }
    fn click(&self, p: Point) -> Result<(), Error> {
        self.post(WM_LBUTTONDOWN, p, 1)?;
        self.post(WM_LBUTTONUP, p, 0)
    }
    fn button(&self, key: &str) -> Result<(), Error> {
        let mut p = None;
        self.stage.draw_commands(|c| {
            if c.interactive
                && matches!(c.paint, Paint::Button)
                && matches!(c.node,NodeId::Stable(Identity::Key(k)) if &*k.0==key)
            {
                p = Some(c.rect.midpoint());
            }
        });
        self.click(p.ok_or(Error::Check("missing demo button"))?)
    }
    fn outside(&self) -> Result<(), Error> {
        self.post(OUTSIDE_DOWN, Point::default(), 0)
    }
    fn wheel(&self) -> Result<(), Error> {
        self.post(WM_MOUSEWHEEL, self.primary()?.contour.center, 120 << 16)
    }
    fn detached(&self) -> Option<&SceneBlob> {
        self.stage
            .frame()
            .blobs
            .iter()
            .find(|b| matches!(b.id, BlobId::Anchor(Anchor::Detached(_))))
    }
    fn landing(&self) -> Point {
        let v = self.display.viewport();
        let dock = v.dock();
        Point::new(dock.x + v.work.width * 0.10, dock.y + v.work.height * 0.25)
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Compact,
    Hover,
    Migration,
    Expanded,
    Blur,
    Track,
    TimerOpen,
    Timer,
    Digits,
    Reset,
    Solo,
    Absorbed,
    Wheel,
    Drag,
    Release,
    Download,
    Level,
    Console,
    Peek,
    AfterPeek,
    BannerConsole,
    Banner,
    FullscreenConsole,
    Hidden,
    Prominent,
    ReturnHidden,
    Restored,
    Fuse,
    Redock,
    Lift(u8),
    Park(u8),
    Three,
    Idle,
    Done,
}

pub(crate) struct Probe {
    options: Smoke,
    step: Step,
    timeout: Duration,
    frames: Vec<(&'static str, Pixels)>,
    idle: Option<(Duration, u64, u64, Duration)>,
}
impl Probe {
    pub fn new(options: Smoke) -> Self {
        Self {
            options,
            step: Step::Compact,
            timeout: Duration::from_secs(30),
            frames: Vec::new(),
            idle: None,
        }
    }
    fn save(&mut self, name: &'static str, s: &Sample<'_>) -> Result<Pixels, Error> {
        let p = s.renderer.capture(s.display.extent())?;
        if !p.bgra.chunks_exact(4).any(|v| v[3] == 255) {
            return Err(Error::Check("empty GPU readback"));
        }
        println!(
            "{name}: frame={} presents={} clusters={} blobs={} interval_ms={:.2} missed_periods={} display={:?}",
            s.stats.frame,
            s.renderer.presents,
            s.stage.frame().clusters.len(),
            s.stage.frame().blobs.len(),
            s.stats.interval_ms,
            s.stats.dropped,
            s.stats.displayed
        );
        Ok(p)
    }
    fn record(&mut self, name: &'static str, p: Pixels) {
        if self.options.directory.is_some() {
            self.frames.push((name, p));
        }
    }
    fn capture(&mut self, name: &'static str, s: &Sample<'_>) -> Result<(), Error> {
        let p = self.save(name, s)?;
        self.record(name, p);
        Ok(())
    }

    pub fn observe(&mut self, s: Sample<'_>) -> Result<bool, Error> {
        use Step::*;
        let settled = s.stage.is_settled();
        if s.now >= self.timeout && !matches!(self.step, Idle) {
            eprintln!(
                "smoke stuck at {:?} owner={:?} settled={settled}",
                self.step,
                s.owner()
            );
            return Err(Error::Check("desktop scenario timed out"));
        }
        let active = |name: &str| {
            s.expanded().is_some_and(|b|matches!(&b.owner,Some(Owner::Activity(id)|Owner::Alert(id)) if id.id.as_ref()==name))
        };
        let next = match self.step {
            Compact
                if settled
                    && s.owner() == Some("music")
                    && s.stage.arbiter().decision().minimal.is_some() =>
            {
                let p = self.save("Compact", &s)?;
                check_ink(&s, &p, &["image", "text", "canvas", "ring"])?;
                self.record("Compact", p);
                s.post(WM_MOUSEMOVE, s.primary()?.contour.center, 0)?;
                Hover
            }
            Hover if settled && s.primary()?.contour.blob.hover > 0.99 => {
                self.capture("Compact-Hover", &s)?;
                s.click(s.primary()?.contour.center)?;
                Migration
            }
            Migration if s.expanded().is_some_and(|b| b.contour.blob.height > 40.) => {
                let mut images = 0;
                s.stage
                    .draw_commands(|c| images += usize::from(matches!(c.paint, Paint::Image(_))));
                if images != 1 {
                    return Err(Error::Check("duplicate migrating image"));
                }
                self.capture("Migration", &s)?;
                Expanded
            }
            Expanded if settled && active("music") => {
                let p = self.save("Expanded-M", &s)?;
                let a = s.primary()?.contour;
                let b = s.expanded().expect("expanded music").contour;
                let bridge = Point::new(a.center.x, (a.rect().bottom() + b.rect().y) * 0.5);
                if (a.blob.width - 34.).abs() > 0.1
                    || a.sdf(bridge) <= 0.
                    || b.sdf(bridge) <= 0.
                    || pixel_at(&p, s.display, bridge)[3] < 245
                {
                    return Err(Error::Check(
                        "attached expansion liquid bridge or anchor missing",
                    ));
                }
                check_ink(&s, &p, &["image", "text", "symbol", "canvas", "button"])?;
                self.record("Expanded-M", p);
                s.button("next")?;
                Blur
            }
            Blur => {
                let mut titles = 0;
                s.stage.draw_commands(|c| {
                    titles += usize::from(
                        matches!(c.node,NodeId::Stable(Identity::Key(k)) if &*k.0=="title")
                            && c.blur > 0.15
                            && c.opacity > 0.08,
                    )
                });
                if titles < 2 {
                    return Ok(false);
                }
                let p = self.save("Blur", &s)?;
                let mut peak = 0;
                s.stage.draw_commands(|c| {
                    if matches!(c.node,NodeId::Stable(Identity::Key(k)) if &*k.0=="title") {
                        for x in 0..c.rect.width as i32 {
                            for y in 0..c.rect.height as i32 {
                                let px = pixel_at(
                                    &p,
                                    s.display,
                                    Point::new(c.rect.x + x as f32, c.rect.y + y as f32),
                                );
                                peak = peak.max(px[0]);
                            }
                        }
                    }
                });
                if peak < 24 {
                    return Err(Error::Check("blurred title disappeared from GPU readback"));
                }
                self.record("Blur", p);
                Track
            }
            Track if settled => {
                s.outside()?;
                TimerOpen
            }
            TimerOpen if settled && s.expanded().is_none() => {
                let minimal = s
                    .blob(BlobId::Anchor(Anchor::Minimal))
                    .ok_or(Error::Check("missing Minimal"))?;
                s.click(minimal.contour.center)?;
                Timer
            }
            Timer if settled && active("timer") => {
                s.button("clock")?;
                Digits
            }
            Digits => {
                let mut digit = false;
                s.stage
                    .draw_commands(|c| digit |= c.digit_window.is_some() && c.blur > 0.1);
                if !digit {
                    return Ok(false);
                }
                self.capture("Numeric", &s)?;
                s.button("reset")?;
                Reset
            }
            Reset if settled => {
                s.button("solo")?;
                Solo
            }
            Solo if settled
                && !active("timer")
                && s.owner() == Some("timer")
                && s.stage.arbiter().decision().minimal.is_none() =>
            {
                s.click(s.primary()?.contour.center)?;
                Absorbed
            }
            Absorbed if settled && active("timer") => {
                if s.blob(BlobId::Anchor(Anchor::Primary)).is_some()
                    || (s.expanded().expect("timer Expanded").contour.rect().y
                        - s.display.viewport().work.y
                        - 8.)
                        .abs()
                        > 0.05
                {
                    return Err(Error::Check("sole timer anchor was not absorbed"));
                }
                self.capture("Timer-Absorbed", &s)?;
                s.button("solo")?;
                Wheel
            }
            Wheel if settled && s.expanded().is_none() => {
                if s.owner() == Some("download") {
                    let start = s.primary()?.contour.center;
                    s.post(WM_LBUTTONDOWN, start, 1)?;
                    s.post(WM_MOUSEMOVE, s.landing(), 1)?;
                    Drag
                } else {
                    s.wheel()?;
                    return Ok(false);
                }
            }
            Drag if settled && s.stage.capturing() => {
                let p = s
                    .detached()
                    .ok_or(Error::Check("drag did not lift Activity"))?
                    .contour
                    .center;
                if p.distance(s.landing()) > 2. {
                    return Err(Error::Check("capture did not follow pointer"));
                }
                s.post(WM_CAPTURECHANGED, p, 0)?;
                Release
            }
            Release if !s.stage.capturing() && settled => {
                self.capture("Detached", &s)?;
                s.click(
                    s.detached()
                        .ok_or(Error::Check("capture loss discarded Placement"))?
                        .contour
                        .center,
                )?;
                Download
            }
            Download if settled && active("download") => {
                let p = self.save("Detached-Expanded", &s)?;
                check_ink(&s, &p, &["ring", "progress", "symbol", "text"])?;
                self.record("Detached-Expanded", p);
                s.outside()?;
                Level
            }
            Level if settled && s.expanded().is_none() => {
                if s.owner() == Some("level") {
                    s.click(s.primary()?.contour.center)?;
                    Console
                } else {
                    s.wheel()?;
                    return Ok(false);
                }
            }
            Console if settled && active("level") => {
                self.capture("Expanded-L", &s)?;
                s.button("charging")?;
                Peek
            }
            Peek if settled && s.owner() == Some("charging") => {
                self.capture("Peek", &s)?;
                AfterPeek
            }
            AfterPeek if settled && s.owner() != Some("charging") && s.expanded().is_none() => {
                if s.owner() == Some("level") {
                    s.click(s.primary()?.contour.center)?;
                    BannerConsole
                } else {
                    s.wheel()?;
                    return Ok(false);
                }
            }
            BannerConsole if settled && active("level") => {
                s.button("low")?;
                Banner
            }
            Banner if settled && active("low") => {
                self.capture("Expanded-S", &s)?;
                s.outside()?;
                FullscreenConsole
            }
            FullscreenConsole if settled => {
                if active("level") {
                    s.button("fullscreen")?;
                    Hidden
                } else if s.expanded().is_none() {
                    if s.owner() == Some("level") {
                        s.click(s.primary()?.contour.center)?;
                    } else {
                        s.wheel()?;
                    }
                    return Ok(false);
                } else {
                    return Ok(false);
                }
            }
            Hidden if settled && s.stage.arbiter().hidden() && s.stage.frame().blobs.is_empty() => {
                println!("Hidden: no visible Blob");
                Prominent
            }
            Prominent if settled && active("critical") => {
                let p = self.save("Prominent-XL", &s)?;
                let b = s.expanded().expect("critical has expansion");
                if !s.stage.arbiter().hidden()
                    || s.detached().is_some()
                    || (b.contour.blob.height - 260.).abs() > 0.05
                {
                    return Err(Error::Check("fullscreen prominent exception"));
                }
                let r = b.contour.rect();
                let edge = Point::new(r.center().0 + r.width * 0.25, r.y + 0.5 / s.display.scale);
                let px = pixel_at(&p, s.display, edge);
                if px[2] < 90 || px[2] < px[0].saturating_mul(2) {
                    return Err(Error::Check("prominent accent hairline"));
                }
                self.record("Prominent-XL", p);
                s.button("dismiss")?;
                ReturnHidden
            }
            ReturnHidden if settled && s.stage.frame().blobs.is_empty() => Restored,
            Restored if settled && !s.stage.arbiter().hidden() && s.detached().is_some() => {
                self.capture("Restored", &s)?;
                let start = s.detached().expect("restored Detached Blob").contour.center;
                s.post(WM_LBUTTONDOWN, start, 1)?;
                s.post(WM_MOUSEMOVE, s.display.viewport().dock(), 1)?;
                Fuse
            }
            Fuse if settled && s.stage.capturing() => {
                s.post(WM_LBUTTONUP, s.display.viewport().dock(), 0)?;
                Redock
            }
            Redock if settled && s.detached().is_none() && !s.stage.capturing() => {
                self.capture("Fused", &s)?;
                s.post(WM_MOUSEMOVE, s.primary()?.contour.center, 0)?;
                Lift(0)
            }
            Lift(i) if settled => {
                let expected = ["music", "timer", "download"][i as usize];
                if s.owner() != Some(expected) {
                    s.wheel()?;
                    return Ok(false);
                }
                let v = s.display.viewport();
                let p = Point::new(
                    v.work.x + v.work.width * (0.36 + 0.14 * f32::from(i)),
                    v.work.y + v.work.height * (0.24 + 0.17 * f32::from(i)),
                );
                s.post(WM_LBUTTONDOWN, s.primary()?.contour.center, 1)?;
                s.post(WM_MOUSEMOVE, p, 1)?;
                Park(i)
            }
            Park(i) if settled && s.stage.capturing() => {
                let drag = s
                    .stage
                    .frame()
                    .blobs
                    .iter()
                    .find(|b| b.z.0 == 2)
                    .ok_or(Error::Check("missing lifted Activity"))?;
                s.post(WM_LBUTTONUP, drag.contour.center, 0)?;
                if i == 2 { Three } else { Lift(i + 1) }
            }
            Three if settled && !s.stage.capturing() && s.owner().is_none() => {
                if s.stage.frame().clusters.len() != 4 || s.stage.arbiter().detached().count() != 3
                {
                    return Err(Error::Check("three Detached Blobs and Idle Dock required"));
                }
                self.capture("Three-Detached", &s)?;
                self.idle = Some((s.now, s.stats.frame, s.renderer.presents, process_cpu()?));
                Idle
            }
            Idle => {
                let (start, frame, presents, cpu) = self.idle.expect("idle baseline");
                let elapsed = s.now - start;
                if elapsed < self.options.idle {
                    return Ok(false);
                }
                let df = s.stats.frame - frame;
                let dp = s.renderer.presents - presents;
                println!(
                    "idle_ms={} frames_before={frame} frames_after={} delta={df} present_delta={dp} cpu_one_core={:.4}%",
                    elapsed.as_millis(),
                    s.stats.frame,
                    (process_cpu()? - cpu).as_secs_f64() / elapsed.as_secs_f64() * 100.
                );
                if df != 0 || dp != 0 {
                    return Err(Error::Check("submitted a settled cluster"));
                }
                Done
            }
            _ => return Ok(false),
        };
        self.step = next;
        self.timeout = s.now + Duration::from_secs(20);
        Ok(matches!(next, Done))
    }
    pub fn deadline(&self) -> Option<Duration> {
        Some(
            self.idle
                .map_or(self.timeout, |(start, ..)| start + self.options.idle),
        )
    }
    pub fn export(self) -> Result<(), Error> {
        if !matches!(self.step, Step::Done) {
            return Err(Error::Check("desktop scenario interrupted"));
        }
        if let Some(directory) = self.options.directory {
            std::thread::Builder::new()
                .name("Island PNG export".into())
                .spawn(move || -> Result<(), Error> {
                    let _apartment = crate::native::Apartment::init()?;
                    std::fs::create_dir_all(&directory)?;
                    for (name, pixels) in self.frames {
                        write_png(&directory.join(format!("{name}.png")), pixels)?;
                    }
                    Ok(())
                })?
                .join()
                .map_err(|_| Error::Check("PNG export thread panicked"))??;
        }
        Ok(())
    }
}

fn pixel_at(p: &Pixels, d: Display, point: Point) -> [u8; 4] {
    let x = (point.x * d.scale).floor() as i32 - p.left;
    let y = (point.y * d.scale).floor() as i32 - p.top;
    if x < 0 || y < 0 || x >= p.width as i32 || y >= p.height as i32 {
        return [0; 4];
    }
    let i = (y as usize * p.width as usize + x as usize) * 4;
    p.bgra[i..i + 4].try_into().expect("BGRA pixel")
}

fn check_ink(s: &Sample<'_>, p: &Pixels, kinds: &[&str]) -> Result<(), Error> {
    for &kind in kinds {
        let mut found = false;
        s.stage.draw_commands(|c| {
            let name = match c.paint {
                Paint::Image(_) => "image",
                Paint::Text(_) => "text",
                Paint::Symbol(_) => "symbol",
                Paint::Progress(_) => "progress",
                Paint::Ring(_) => "ring",
                Paint::Button => "button",
                Paint::Canvas(_) => "canvas",
            };
            if found || name != kind || !c.interactive {
                return;
            }
            let Rect {
                x,
                y,
                width,
                height,
            } = c.rect;
            for dy in 0..height.ceil() as i32 {
                for dx in 0..width.ceil() as i32 {
                    let px = pixel_at(
                        p,
                        s.display,
                        Point::new(x + dx as f32 + 0.5, y + dy as f32 + 0.5),
                    );
                    let threshold = if kind == "button" || kind == "ring" {
                        Color::SURFACE_SUBTLE.a / 2
                    } else {
                        65
                    };
                    if px[3] == 255 && px[..3].iter().any(|&v| v > threshold) {
                        found = true;
                        return;
                    }
                }
            }
        });
        if !found {
            eprintln!("missing {kind} pixels");
            return Err(Error::Check("View missing from GPU readback"));
        }
    }
    Ok(())
}

fn process_cpu() -> windows::core::Result<Duration> {
    let (mut created, mut exited, mut kernel, mut user) = Default::default();
    // SAFETY: The process pseudo-handle is always valid and all four out-pointers are writable.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )?;
    }
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Ok(Duration::from_nanos((ticks(kernel) + ticks(user)) * 100))
}

pub(crate) fn write_png(path: &Path, mut pixels: Pixels) -> Result<(), Error> {
    // PNG carries straight alpha; the swap chain supplies premultiplied BGRA.
    for px in pixels.bgra.chunks_exact_mut(4) {
        let a = u32::from(px[3]);
        if (1..255).contains(&a) {
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    // SAFETY: COM is initialized on this thread; WIC owns the stream. The BGRA buffer
    // covers every row at the specified stride and remains live until WritePixels returns.
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(path.as_os_str()), GENERIC_WRITE.0)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or(Error::Check("WIC returned no PNG frame"))?;
        frame.Initialize(None)?;
        frame.SetSize(pixels.width, pixels.height)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        if format != GUID_WICPixelFormat32bppBGRA {
            return Err(Error::Check("WIC rejected straight BGRA"));
        }
        frame.WritePixels(pixels.height, pixels.width * 4, &pixels.bgra)?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}
