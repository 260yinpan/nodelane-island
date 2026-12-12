//! 偏好窗口的整窗交换链与嵌入式 Island。只有整窗提交给 DComp，预览保留在 GPU。
use super::{
    Constants, Frame, Painter, Renderer, Surface, TextLayouts,
    content::{Layers, props, rect},
    created, finish_draw,
};
use island_core::{
    TOP_MARGIN,
    activity::{ExpandedTier, Presentation},
    geometry::bucket_pixels,
    prefs::{PreviewResponse, window::Preview},
    stage::preview::{PreviewStage, capsule},
    view::{HighContrastPalette, Rect, Size},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_UNEXPECTED, HWND, RECT},
        Graphics::{
            Direct2D::{Common::D2D_SIZE_U, *},
            Direct3D11::{ID3D11RenderTargetView, ID3D11Texture2D},
            Dxgi::{DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, IDXGISurface},
        },
    },
    core::{Interface, Result},
};
use windows_numerics::Matrix3x2;

pub(super) struct Page {
    painter: Painter,
    target: Option<ID2D1Image>,
    tiles: Vec<Tile>,
    start: Instant,
}

impl Renderer {
    pub fn preferences(hwnd: HWND, scale: f32, capture: bool) -> Result<Self> {
        // 窗口 visual 位于原生 EDIT 下方。只有截图用例复制后备缓冲，帧统计走正常路径。
        let mut gpu = Self::create(hwnd, scale, TextLayouts::new()?, capture, false)?;
        // SAFETY: 页面和预览同属偏好线程，复用 D2D 设备和缓存，裁剪栈仍由各自的上下文维护。
        let d2d = unsafe { gpu.painter.dc.GetDevice()? };
        gpu.page = Some(Box::new(Page {
            painter: Painter::new(&d2d, gpu.layouts.clone(), scale)?,
            target: None,
            tiles: Vec::new(),
            start: Instant::now(),
        }));
        Ok(gpu)
    }

    /// size 是客户区物理像素；仅加载指示器独自变化时，dirty 指定其所在按钮的 DIP 框。
    pub fn draw_preferences(
        &mut self,
        size: (u32, u32),
        dirty: Option<Rect>,
        draw: impl FnOnce(&mut Painter, &mut Previews) -> Result<()>,
    ) -> Result<()> {
        if size.0 == 0 || size.1 == 0 {
            return Ok(());
        }
        // 页面与簇各用自己的 D2D 上下文；簇的离屏绘制不能打断页面的裁剪栈。
        let mut page = self.page.take().ok_or(E_UNEXPECTED)?;
        let result = page.draw(self, size, dirty, draw);
        if result.is_err() {
            // 失败的帧未呈现，恢复后的首次绘制必须覆盖整个客户区。
            page.target = None;
        }
        self.page = Some(page);
        result
    }
}

impl Page {
    fn draw(
        &mut self,
        gpu: &mut Renderer,
        size: (u32, u32),
        dirty: Option<Rect>,
        draw: impl FnOnce(&mut Painter, &mut Previews) -> Result<()>,
    ) -> Result<()> {
        if gpu.pool.is_empty() {
            // FLIP_DISCARD 不允许局部提交；仅偏好窗口保留脏区外的已呈现像素。
            let mut s = Surface::new(
                &gpu.factory,
                &gpu.device,
                &gpu.composition,
                size,
                DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            )?;
            s.offset = Some((0., 0.));
            // SAFETY: 整窗只有一个 visual，在所属线程绑定并提交一次。
            unsafe {
                gpu.root.AddVisual(&s.visual, true, None)?;
                gpu.composition.Commit()?;
            }
            gpu.pool.push(s);
            gpu.order.push(0);
        }
        let s = &mut gpu.pool[0];
        let dc = self.painter.dc.clone();
        if s.size != size || s.buffers.is_none() {
            // ResizeBuffers 前须释放 D2D 对旧后备缓冲的引用。DPI 变化同样重建位图。
            self.target = None;
            s.resize(&gpu.context, size, true)?;
        }
        let dpi = gpu.scale;
        let dirty = if self.target.is_none() {
            let buffers = s.prepare(&gpu.device, &dc, 0, gpu.scale, gpu.capture)?;
            // SAFETY: 两个设备上下文共用该 DXGI 设备，后备缓冲仅作绘制目标。
            unsafe {
                dc.SetDpi(96. * gpu.scale, 96. * gpu.scale);
                self.target = Some(
                    dc.CreateBitmapFromDxgiSurface(
                        &buffers.back.cast::<IDXGISurface>()?,
                        Some(&props(
                            gpu.scale,
                            D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                        )),
                    )?
                    .into(),
                );
            }
            None
        } else if let Some(r) = dirty {
            // D2D 和 DXGI 必须覆盖完全相同的像素，特别是非整数 DPI 下的按钮边缘。
            let region = RECT {
                left: (r.x * dpi).floor().max(0.) as i32,
                top: (r.y * dpi).floor().max(0.) as i32,
                right: (r.right() * dpi).ceil().min(size.0 as f32) as i32,
                bottom: (r.bottom() * dpi).ceil().min(size.1 as f32) as i32,
            };
            if region.right <= region.left || region.bottom <= region.top {
                return Ok(());
            }
            Some(region)
        } else {
            None
        };
        if gpu.layouts.next_frame() {
            gpu.painter.prune_caches();
            self.painter.prune_caches();
        }
        let mut previews = Previews {
            gpu,
            tiles: &mut self.tiles,
            used: 0,
            now: self.start.elapsed(),
        };
        // SAFETY: 回调只借用本帧上下文。即使绘制失败，也配对 EndDraw 并解绑目标。
        unsafe {
            dc.SetTarget(self.target.as_ref());
            dc.BeginDraw();
            dc.SetTransform(&Matrix3x2::identity());
            if let Some(r) = dirty {
                let clip = Rect::new(
                    r.left as f32 / dpi,
                    r.top as f32 / dpi,
                    (r.right - r.left) as f32 / dpi,
                    (r.bottom - r.top) as f32 / dpi,
                );
                dc.PushAxisAlignedClip(&rect(clip), D2D1_ANTIALIAS_MODE_ALIASED);
            }
            let result = draw(&mut self.painter, &mut previews);
            if dirty.is_some() {
                dc.PopAxisAlignedClip();
            }
            let end = dc.EndDraw(None, None);
            dc.SetTarget(None);
            previews.tiles.truncate(previews.used);
            finish_draw(result, end)?;
        }
        gpu.layouts.check()?;
        gpu.present(0, dirty)
    }
}

pub(crate) struct Previews<'a> {
    gpu: &'a mut Renderer,
    tiles: &'a mut Vec<Tile>,
    used: usize,
    pub(super) now: Duration,
}

struct Tile {
    source: Source,
    texture: Option<Texture>,
}

enum Source {
    Capsule(Frame),
    Island {
        response: Arc<PreviewResponse>,
        scene: Box<PreviewStage<TextLayouts>>,
    },
}

impl Source {
    fn matches(&self, kind: &Preview, area: Rect, hc: Option<HighContrastPalette>) -> bool {
        match (self, kind) {
            (Self::Capsule(frame), Preview::Capsule) => {
                let shape = frame.blobs[0].contour.blob;
                shape.width == area.width
                    && shape.height == area.height
                    && frame.high_contrast == hc
            }
            (Self::Island { response, .. }, Preview::Island { response: next, .. }) => {
                Arc::ptr_eq(response, next) || response == next
            }
            _ => false,
        }
    }
}

struct Texture {
    size: (u32, u32),
    scale: f32,
    bitmap: ID2D1Bitmap1,
    output: ID3D11RenderTargetView,
    layers: Option<Layers>,
}

impl Texture {
    fn new(
        gpu: &Renderer,
        dc: &ID2D1DeviceContext,
        size: (u32, u32),
        scale: f32,
        groups: u32,
    ) -> Result<Self> {
        // SAFETY: 直接把页面设备上的可采样位图用作 D3D11 输出；两个视图持有同一张纹理。
        unsafe {
            let bitmap = dc.CreateBitmap(
                D2D_SIZE_U {
                    width: size.0,
                    height: size.1,
                },
                None,
                0,
                &props(gpu.scale, D2D1_BITMAP_OPTIONS_TARGET),
            )?;
            let texture: ID3D11Texture2D = bitmap.GetSurface()?.cast()?;
            let output =
                created(|out| gpu.device.CreateRenderTargetView(&texture, None, Some(out)))?;
            let layers = (groups > 0)
                .then(|| Layers::new(&gpu.device, &gpu.painter.dc, size, groups, scale))
                .transpose()?;
            Ok(Self {
                size,
                scale,
                bitmap,
                output,
                layers,
            })
        }
    }
}

impl Previews<'_> {
    pub fn draw(
        &mut self,
        dc: &ID2D1DeviceContext,
        area: Rect,
        kind: &Preview,
        reduced: bool,
        hc: Option<HighContrastPalette>,
    ) -> Result<bool> {
        if area.width <= 0. || area.height <= 0. {
            return Ok(false);
        }
        let gpu = &mut *self.gpu;
        let width = area.width.max(320.);
        // 滚动只移动目标框。已合成的纹理在页面 EndDraw 前不能被另一个预览覆写。
        if let Some(i) = self.tiles[self.used..]
            .iter()
            .position(|t| t.source.matches(kind, area, hc))
        {
            self.tiles.swap(self.used, self.used + i);
        } else {
            let source = match kind {
                Preview::Capsule => {
                    Source::Capsule(capsule(Size::new(area.width, area.height), hc))
                }
                Preview::Island { response, .. } => Source::Island {
                    response: response.clone(),
                    scene: Box::new(PreviewStage::new(
                        response,
                        width,
                        reduced,
                        gpu.layouts.clone(),
                    )),
                },
            };
            self.tiles.insert(
                self.used,
                Tile {
                    source,
                    texture: None,
                },
            );
        }
        let tile = &mut self.tiles[self.used];
        self.used += 1;
        let dpi = gpu.scale;
        let (frame, stage, size, scale, dirty) = match (&mut tile.source, kind) {
            (Source::Capsule(frame), _) => {
                let size = frame.clusters[0].bucket(dpi);
                (&*frame, None, size, dpi, false)
            }
            (Source::Island { scene, response }, Preview::Island { presentation, .. }) => {
                let dirty = scene.advance(width, *presentation, reduced, hc, self.now);
                let stage = scene.stage();
                // 先按窄屏规则重排，仍放不下时在光栅化前缩小，保留 1 物理像素描边。
                let mut height = 2. * TOP_MARGIN + 34.;
                if *presentation == Presentation::Expanded {
                    height += 6.
                        + ExpandedTier::from(response.views.expanded.size)
                            .dimensions(width)
                            .1;
                }
                let scale = dpi * (area.width / width).min(area.height / height);
                let size = (
                    bucket_pixels(area.width, dpi),
                    bucket_pixels(area.height, dpi),
                );
                (stage.frame(), Some(stage), size, scale, dirty)
            }
            _ => unreachable!("预览种类与已匹配的纹理一致"),
        };
        let cluster = &frame.clusters[0];
        let bounds = frame
            .blobs
            .iter()
            .map(|b| b.contour.rect())
            .reduce(Rect::union)
            .expect("预览始终有 Dock 或展开体");
        let half = (size.0 as f32 * 0.5, size.1 as f32 * 0.5);
        let y = bounds.center().1 * scale - half.1;
        if tile
            .texture
            .as_ref()
            .is_some_and(|t| t.size != size || t.scale != scale)
        {
            tile.texture = None;
        }
        if dirty || tile.texture.is_none() {
            let origin = (-half.0, if cluster.settled { y.round() } else { y });
            let constants = Constants::from_cluster(frame, cluster, scale, origin);
            let groups = if stage.is_some() { constants.groups } else { 0 };
            let texture = match tile.texture.take() {
                Some(t) if t.layers.as_ref().map_or(0, |l| l.targets.len()) >= groups as usize => t,
                _ => Texture::new(gpu, dc, size, scale, groups)?,
            };
            if let (Some(stage), Some(layers)) = (stage, &texture.layers) {
                gpu.layouts.check()?;
                gpu.painter.high_contrast = hc;
                // SAFETY: 内容上下文未打开绘制，缩放只影响当前预览的离屏内容。
                unsafe { gpu.painter.dc.SetDpi(96. * scale, 96. * scale) };
                gpu.painter.cluster(
                    stage,
                    cluster,
                    &constants,
                    (origin.0 / scale, origin.1 / scale),
                    layers,
                    None,
                )?;
            }
            // 纯外形无内容层；D3D11 对未绑定的纹理读取返回零。
            gpu.composite(size, &texture.output, texture.layers.as_ref(), &constants);
            // SAFETY: 将写入目标交还给页面作为 DrawBitmap 只读来源。
            unsafe { gpu.context.OMSetRenderTargets(None, None) };
            tile.texture = Some(texture);
        }
        let texture = tile.texture.as_ref().expect("预览纹理已合成");
        let top = if stage.is_some() {
            (area.center().1 * dpi).round() - half.1
        } else {
            (area.y * dpi).round() + y.round()
        };
        let destination = Rect::new(
            ((area.center().0 * dpi).round() - half.0) / dpi,
            top / dpi,
            size.0 as f32 / dpi,
            size.1 as f32 / dpi,
        );
        // SAFETY: 位图与页面属于同一 D2D 设备。舞台裁剪嵌套在调用方的滚动裁剪内；
        // Capsule 的框则是轮廓本身，阴影可以超出该框。
        unsafe {
            if stage.is_some() {
                dc.PushAxisAlignedClip(&rect(area), D2D1_ANTIALIAS_MODE_ALIASED);
            }
            dc.DrawBitmap(
                &texture.bitmap,
                Some(&rect(destination)),
                1.,
                D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                None,
                None,
            );
            if stage.is_some() {
                dc.PopAxisAlignedClip();
            }
        }
        Ok(stage.is_some_and(|s| !s.is_settled() || s.next_deadline().is_some()))
    }
}
