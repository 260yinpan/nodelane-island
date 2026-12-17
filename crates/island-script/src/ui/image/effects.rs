use super::{ImageFit, Options, Pixels, Size, source_hash};
use mlua::{Error, Result};

#[derive(Clone, Copy)]
pub(super) struct Effects {
    blur: f32,
    brightness: f32,
    saturation: f32,
}

impl Effects {
    pub(super) fn parse(opts: &Options) -> Result<Option<Self>> {
        // 先按 Lua 精度判负，避免极小负数转成 f32 的 -0。
        let value = |name, default| {
            let n = opts
                .get(name)?
                .map(crate::ui::options::number)
                .transpose()?
                .unwrap_or(default);
            if !(0. ..=f64::from(f32::MAX)).contains(&n) {
                return Err(Error::runtime(format!(
                    "image {name} must be finite and nonnegative"
                )));
            }
            Ok(n as f32)
        };
        let blur = value("blur", 0.)?;
        let brightness = value("brightness", 1.)?;
        let saturation = value("saturation", 1.)?;
        let effects = Self {
            blur,
            brightness,
            saturation,
        };
        Ok((blur != 0. || brightness != 1. || saturation != 1.).then_some(effects))
    }

    pub(super) fn radii(
        self,
        (width, height): Pixels,
        natural: Pixels,
        size: Size,
        fit: ImageFit,
    ) -> Pixels {
        // cover 的笔刷可能大于内容框。按完整笔刷换算 DIP，拉伸图的两轴各自换算。
        let (w, h) = (natural.0 as f32, natural.1 as f32);
        let (sx, sy) = (size.width / w, size.height / h);
        let scale = match fit {
            ImageFit::Cover | ImageFit::Avatar => sx.max(sy),
            ImageFit::Contain => sx.min(sy),
            ImageFit::Stretch => 0.,
        };
        let (w, h) = if fit == ImageFit::Stretch {
            (size.width, size.height)
        } else {
            (w * scale, h * scale)
        };
        // 半径最多取整条扫描线，避免极大 DIP 或极小目标使工作量随参数无界增长。
        let radius = |n: u32, dip: f32| ((self.blur / dip * n as f32).round() as u32).min(n - 1);
        (radius(width, w), radius(height, h))
    }

    pub(super) fn hash(self, source: u64, radii: Pixels) -> u64 {
        // 同一原图和纹理尺寸也可能有不同的 DIP 目标，必须区分实际像素半径。
        source_hash((
            "image effects",
            source,
            radii,
            self.brightness.to_bits(),
            self.saturation.to_bits(),
        ))
    }

    pub(super) fn apply(self, bgra: &mut [u8], (w, h): Pixels, (rx, ry): Pixels) {
        let pixels = bgra.as_chunks_mut::<4>().0;
        if rx != 0 || ry != 0 {
            let (w, h) = (w as usize, h as usize);
            let mut line = vec![[0; 4]; w.max(h)];
            if rx != 0 {
                for row in pixels.chunks_exact_mut(w) {
                    blur_line(row, &mut line[..w], 1, rx as usize);
                }
            }
            if ry != 0 {
                for x in 0..w {
                    blur_line(&mut pixels[x..], &mut line[..h], w, ry as usize);
                }
            }
        }
        if self.brightness != 1. || self.saturation != 1. {
            for p in pixels {
                // 在预乘空间做线性混合，亮度与饱和度都不改变透明度。中间量用 f64 容纳极大倍率。
                let [b, g, r, a] = p.map(f64::from);
                let gray = g + 0.0722 * (b - g) + 0.2126 * (r - g);
                for channel in &mut p[..3] {
                    let c = gray + (f64::from(*channel) - gray) * f64::from(self.saturation);
                    *channel = (c * f64::from(self.brightness)).round().clamp(0., a) as u8;
                }
            }
        }
    }
}

// 三次滑动均值近似高斯模糊。边缘延拓，预乘 BGRA 同步滤波，避免透明边发黑。
// 每遍只暂存一行或一列；半径不超过 len-1，累加量上限为 32767×255。
fn blur_line(pixels: &mut [[u8; 4]], line: &mut [[u8; 4]], step: usize, radius: usize) {
    let last = line.len() - 1;
    let count = (2 * radius + 1) as u32;
    for _ in 0..3 {
        for (i, pixel) in line.iter_mut().enumerate() {
            *pixel = pixels[i * step];
        }
        let mut sum = line[0].map(|c| u32::from(c) * (radius as u32 + 1));
        for pixel in &line[1..=radius] {
            for c in 0..4 {
                sum[c] += u32::from(pixel[c]);
            }
        }
        for i in 0..=last {
            let prev = line[i.saturating_sub(radius)];
            let next = line[(i + radius + 1).min(last)];
            for c in 0..4 {
                pixels[i * step][c] = ((sum[c] + count / 2) / count) as u8;
                sum[c] = sum[c] + u32::from(next[c]) - u32::from(prev[c]);
            }
        }
    }
}
