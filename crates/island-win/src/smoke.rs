use crate::{Error, Pixels, Scene, Smoke, Stats};
use island_core::{Island, Presentation};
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

enum Stage {
    Compact,
    Hover,
    Expanded,
    Collapsed,
    Idle {
        frame: u64,
        start: Duration,
        cpu: Duration,
    },
    Done,
}

pub(crate) struct Probe {
    options: Smoke,
    stage: Stage,
    frames: Vec<(&'static str, Pixels)>,
    previous: Stats,
}

pub(crate) const OUTSIDE_DOWN: u32 = WM_APP + 6;

impl Probe {
    pub fn new(options: Smoke) -> Self {
        Self {
            options,
            stage: Stage::Compact,
            frames: Vec::new(),
            previous: Stats::default(),
        }
    }

    pub fn expanded_stats(&self) -> bool {
        matches!(self.stage, Stage::Expanded)
    }
    pub fn captures(&self) -> bool {
        !matches!(self.stage, Stage::Idle { .. } | Stage::Done)
    }

    pub fn frame(
        &mut self,
        pixels: Pixels,
        scene: &Scene,
        island: &Island,
        input: HWND,
        stats: &Stats,
        now: Duration,
    ) -> Result<(), Error> {
        let frame = stats.frame;
        let center = scene.center_x.round() as u32;
        let bottom = (scene.top + scene.height).ceil() as u32;
        if pixels.bgra.len() != pixels.width as usize * pixels.height as usize * 4
            || center >= pixels.width
            || bottom + 2 >= pixels.height
        {
            return Err(Error::Check("unexpected readback extent"));
        }
        let sample = |x, y| &pixels.bgra[((y * pixels.width + x) * 4) as usize..][..4];
        let fill = sample(center, bottom - (4.0 * scene.dpi_scale) as u32);
        let shadow = sample(center, bottom + 2)[3];
        if fill != [0, 0, 0, 255]
            || !(1..255).contains(&shadow)
            || sample(0, pixels.height - 1)[3] != 0
        {
            return Err(Error::Check(
                "GPU readback failed black fill / shadow / clear canvas checks",
            ));
        }
        let b = island.blob();
        let mut bounds = RECT::default();
        // SAFETY: The probe drives the normal input HWND through its message queue.
        // Its hidden input window needs neither desktop cursor motion nor capture.
        unsafe {
            GetWindowRect(input, &mut bounds)?;
        }
        let cx = (bounds.right - bounds.left) / 2;
        let cy = (bounds.bottom - bounds.top) / 2;
        let client = LPARAM((((cy as u16 as u32) << 16) | cx as u16 as u32) as isize);
        let post = |message, key, point| {
            // SAFETY: All three posted message types contain only inline scalar coordinates.
            unsafe { PostMessageW(Some(input), message, WPARAM(key), point) }
        };
        let (name, next) = match self.stage {
            Stage::Compact => {
                post(WM_MOUSEMOVE, 0, client)?;
                ("Compact", Stage::Hover)
            }
            Stage::Hover => {
                if b.hover < 0.999 || island.presentation() != Presentation::Compact {
                    return Err(Error::Check("hover did not settle"));
                }
                post(WM_LBUTTONDOWN, 1, client)?;
                post(WM_LBUTTONUP, 0, client)?;
                ("Compact-Hover", Stage::Expanded)
            }
            Stage::Expanded => {
                if island.presentation() != Presentation::Expanded
                    || frame <= self.previous.frame + 2
                {
                    return Err(Error::Check("expansion did not render intermediate frames"));
                }
                post(
                    OUTSIDE_DOWN,
                    bounds.right as usize,
                    LPARAM(bounds.bottom as isize),
                )?;
                ("Expanded-M", Stage::Collapsed)
            }
            Stage::Collapsed => {
                if island.presentation() != Presentation::Compact {
                    return Err(Error::Check("outside button did not collapse"));
                }
                (
                    "Collapsed",
                    Stage::Idle {
                        frame,
                        start: now,
                        cpu: process_cpu()?,
                    },
                )
            }
            Stage::Idle { .. } | Stage::Done => {
                return Err(Error::Check("unexpected capture while idle"));
            }
        };
        let active = (stats.active_time - self.previous.active_time).as_secs_f64();
        let active_fps = if active > 0.0 {
            (stats.ticks - self.previous.ticks) as f64 / active
        } else {
            0.0
        };
        println!(
            "{name}: frame={frame} size={:.2}x{:.2} DIP dpi={:.0} interval_ms={:.2} active_fps={active_fps:.2} missed_periods={} dxgi_confirmed_misses={:?} dxgi_skipped={:?}",
            b.width,
            b.height,
            scene.dpi_scale * 96.0,
            stats.interval_ms,
            stats.dropped,
            stats.displayed.map(|s| s.misses),
            stats.displayed.map(|s| s.skipped),
        );
        if let Some(s) = stats.displayed {
            let previous = self.previous.displayed.unwrap_or_default();
            if let (Some(p), Some(r), Some(misses), Some(skipped)) = (
                s.presents.checked_sub(previous.presents),
                s.refreshes.checked_sub(previous.refreshes),
                s.misses.checked_sub(previous.misses),
                s.skipped.checked_sub(previous.skipped),
            ) {
                println!(
                    "DXGI {name}: sampled_delta_p={p} sampled_delta_r={r} misses={misses} skipped={skipped}"
                );
            }
        }
        self.previous = *stats;
        if self.options.directory.is_some() && !matches!(next, Stage::Idle { .. }) {
            self.frames.push((name, pixels));
        }
        self.stage = next;
        Ok(())
    }

    pub fn deadline(&self) -> Option<Duration> {
        match self.stage {
            Stage::Idle { start, .. } => Some(start + self.options.idle),
            Stage::Done => None,
            _ => Some(Duration::from_secs(30)),
        }
    }

    pub fn finished(&mut self, current: u64, now: Duration) -> Result<bool, Error> {
        if let Stage::Idle { frame, start, cpu } = self.stage {
            let elapsed = now - start;
            if elapsed >= self.options.idle {
                let percent = (process_cpu()? - cpu).as_secs_f64() / elapsed.as_secs_f64() * 100.0;
                println!(
                    "idle_ms={} frames_before={frame} frames_after={current} delta={} cpu_one_core={percent:.4}%",
                    elapsed.as_millis(),
                    current - frame
                );
                if current != frame {
                    return Err(Error::Check("presented while idle"));
                }
                self.stage = Stage::Done;
                return Ok(true);
            }
        } else if now >= Duration::from_secs(30) {
            return Err(Error::Check("smoke transition failed to settle"));
        }
        Ok(false)
    }

    pub fn export(self) -> Result<(), Error> {
        if !matches!(self.stage, Stage::Done) {
            return Err(Error::Check("smoke run interrupted"));
        }
        if let Some(directory) = self.options.directory {
            std::thread::Builder::new()
                .name("Island PNG export".into())
                .spawn(move || -> Result<(), Error> {
                    let _com = crate::native::Apartment::init()?;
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

fn write_png(path: &Path, mut pixels: Pixels) -> Result<(), Error> {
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
