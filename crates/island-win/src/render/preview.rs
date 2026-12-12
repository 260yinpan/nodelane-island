//! 卡牌按需渲染一张静止的 Island，GPUI 只持有读回的像素。
use super::{Constants, Layers, Pipeline, Pixels, Stage, TextLayouts, created, device_loss};
use gpui::RenderImage;
use island_core::{
    activity::{InterruptionLevel, Presentation},
    prefs::PreviewResponse,
    stage::preview,
    view::Rect,
};
use std::sync::Arc;
use windows::{
    Win32::{
        Foundation::{E_INVALIDARG, E_UNEXPECTED},
        Graphics::Direct3D11::ID3D11Texture2D,
    },
    core::{Interface, Result},
};

pub(crate) struct PreviewRenderer {
    layouts: TextLayouts,
    pipeline: Option<Pipeline>,
}

pub(crate) fn render_image(width: u32, height: u32, mut bgra: Vec<u8>) -> Result<Arc<RenderImage>> {
    super::unpremultiply(&mut bgra);
    let buffer = image::RgbaImage::from_raw(width, height, bgra).ok_or(E_UNEXPECTED)?;
    Ok(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

impl PreviewRenderer {
    pub(crate) fn new() -> Result<Self> {
        Ok(Self {
            layouts: TextLayouts::new()?,
            pipeline: None,
        })
    }

    pub(crate) fn image(
        &mut self,
        response: &PreviewResponse,
        presentation: Presentation,
        level: Option<InterruptionLevel>,
        scale: f32,
        max_height: f32,
    ) -> Result<Arc<RenderImage>> {
        if !(1.0..=2.0).contains(&scale) || !max_height.is_finite() || max_height < 1. {
            return Err(E_INVALIDARG.into());
        }
        self.layouts.next_frame();
        let stage = preview::settled(response, presentation, level, self.layouts.clone());
        self.layouts.check()?;
        let stage = stage.ok_or(E_UNEXPECTED)?;
        let pixels = match self.render(&stage, scale, max_height) {
            Err(error) if device_loss(&error) => self.render(&stage, scale, max_height)?,
            result => result?,
        };

        render_image(pixels.width, pixels.height, pixels.bgra)
    }

    fn render(
        &mut self,
        stage: &Stage<TextLayouts>,
        scale: f32,
        max_height: f32,
    ) -> Result<Pixels> {
        let frame = stage.frame();
        let [cluster] = frame.clusters.as_slice() else {
            return Err(E_UNEXPECTED.into());
        };
        // blob.hlsl 的主阴影在 2σ 处归零，范围覆盖接触阴影；不带桌面交换链的分桶空白。
        let bounds = frame
            .blobs
            .iter()
            .map(|blob| {
                let shadow = blob.shadows.key;
                let mut rect = blob.contour.rect().outset(2. * shadow.sigma);
                rect.y += shadow.offset_y;
                rect
            })
            .reduce(Rect::union)
            .ok_or(E_UNEXPECTED)?;
        // 连同阴影按舞台高度直接栅格化，避免缩小 XL 时丢掉单像素强调色描边，也减少读回量。
        let scale = scale * (max_height / bounds.height).min(1.);
        let origin = ((bounds.x * scale).floor(), (bounds.y * scale).round());
        let size = (
            ((bounds.right() * scale).ceil() - origin.0) as u32,
            (bounds.height * scale).round() as u32,
        );
        let constants = Constants::from_cluster(frame, cluster, scale, origin);
        // 只交还成功完成读回的设备。发生设备丢失时，重试会从同一份静止帧重建。
        let mut gpu = match self.pipeline.take() {
            Some(gpu) => gpu,
            None => Pipeline::new(self.layouts.clone(), scale)?,
        };
        gpu.painter.prune_caches();
        // SAFETY: 当前上下文尚未开始绘制，内容层与 SDF 使用相同的物理像素密度。
        unsafe { gpu.painter.dc.SetDpi(96. * scale, 96. * scale) };
        let layers = Layers::new(&gpu.device, &gpu.painter.dc, size, constants.groups, scale)?;
        gpu.painter.cluster(
            stage,
            cluster,
            &constants,
            (origin.0 / scale, origin.1 / scale),
            &layers,
            None,
        )?;
        // SAFETY: 内容层已结束绘制，复用不再作为模糊输入的临时位图作为合成目标。
        // 读回前解绑，避免立即上下文继续持有本次预览的纹理。
        let texture: ID3D11Texture2D = unsafe {
            let texture = layers.scratch.GetSurface()?.cast::<ID3D11Texture2D>()?;
            let output =
                created(|out| gpu.device.CreateRenderTargetView(&texture, None, Some(out)))?;
            gpu.composite(size, &output, Some(&layers), &constants);
            gpu.context.OMSetRenderTargets(None, None);
            texture
        };
        let pixels = gpu.readback(&texture)?;
        self.pipeline = Some(gpu);
        Ok(pixels)
    }
}
