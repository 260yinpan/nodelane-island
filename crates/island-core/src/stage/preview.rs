//! 偏好窗口中的独立预览：沿用桌面 Stage 的布局、迁移与弹簧，不向插件回传事件。
use super::*;
use crate::{TOP_MARGIN, prefs::PreviewResponse};

/// 一份真实快照对应一个独立舞台。只读借出 Stage，避免把预览输入送到桌面。
pub struct PreviewStage<M> {
    stage: Stage<M>,
    id: ActivityId,
}

fn viewport(width: f32) -> Viewport {
    // 纵向始终允许 L 档向下附着；舞台过小时由绘制入口等比缩小，不触发向上翻转。
    let height = 2. * TOP_MARGIN + 34. + 6. + ExpandedTier::L.dimensions(width).1;
    let area = Rect::new(-width * 0.5, 0., width, height);
    Viewport {
        monitor: area,
        work: area,
    }
}

impl<M: TextMeasurer> PreviewStage<M> {
    pub fn new(response: &PreviewResponse, width: f32, reduced: bool, measurer: M) -> Self {
        let mut stage = Stage::new(viewport(width), reduced, measurer);
        let id = ActivityId::new("preview", DEFAULT_ACTIVITY_CHANNEL);
        // 仅投递给本地 Arbiter；在首次选定 Presentation 后再一次性做布局。
        stage.arbiter.command(
            HostCommand::Upsert(Box::new(ActivitySnapshot {
                id: id.clone(),
                channel: DEFAULT_ACTIVITY_CHANNEL.into(),
                priority: 50,
                accent: response.accent,
                views: response.views.clone(),
            })),
            Duration::ZERO,
        );
        Self { stage, id }
    }

    pub fn stage(&self) -> &Stage<M> {
        &self.stage
    }

    /// 返回本帧是否需要重绘纹理。切换时沿用正在运动的几何与内容轨道。
    pub fn advance(
        &mut self,
        width: f32,
        presentation: Presentation,
        reduced: bool,
        palette: Option<HighContrastPalette>,
        now: Duration,
    ) -> bool {
        let s = &mut self.stage;
        // 静止期间的时间不能计入刚启动的形变。
        let dt = if s.is_settled() && s.next_deadline().is_none() {
            0.
        } else {
            now.saturating_sub(s.now).as_secs_f32()
        };
        s.expire(now);
        if s.viewport.monitor.width != width {
            s.handle(Input::Viewport(viewport(width)), now);
        }
        if s.reduced != reduced {
            s.handle(Input::ReducedMotion(reduced), now);
        }
        if s.frame.high_contrast != palette {
            s.handle(Input::HighContrast(palette), now);
        }
        if s.presentation(&self.id) != Some(presentation) {
            s.preview_minimal = presentation == Presentation::Minimal;
            if presentation == Presentation::Expanded {
                s.arbiter.click_activity(&self.id, now);
            } else if s.arbiter.decision().expanded.is_some() {
                s.arbiter.close(now);
            }
            s.sync(None);
        }
        s.advance(dt, now)
    }
}

/// Dock 镜面、Idle 和取色器只需外形。使用桌面 Body 的阴影、描边与系统色映射。
pub fn capsule(size: Size, high_contrast: Option<HighContrastPalette>) -> Frame {
    let rect = Rect::new(-size.width * 0.5, 0., size.width, size.height);
    let body = Body::new(
        BlobId::Anchor(Anchor::Dock),
        BoxMotion::new(rect, size.height * 0.5),
        if size.height <= 24. { 0. } else { 1. },
    );
    let mut frame = Frame {
        high_contrast,
        ..Default::default()
    };
    let area = rect.outset(48.);
    frame.rebuild(
        &[body],
        Viewport {
            monitor: area,
            work: area,
        },
        false,
        false,
    );
    frame
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{TextStyle, View};
    use Presentation::{Compact, Expanded, Minimal};

    #[test]
    fn presentation_interrupts_motion_without_resetting_or_waking_a_settled_stage() {
        let response = PreviewResponse {
            views: ActivityViews {
                compact_leading: Some(View::text("Track", TextStyle::Label)),
                minimal: Some(View::symbol("Music")),
                expanded: ExpandedViews {
                    center: Some(View::text("Track", TextStyle::Title)),
                    ..Default::default()
                },
                ..Default::default()
            },
            accent: None,
        };
        let mut preview = PreviewStage::new(&response, 412., false, layout::Monospace);
        let mut now = Duration::ZERO;
        let anchor = BlobId::Anchor(Anchor::Dock);
        for (mode, width, reduced) in [
            (Compact, 412., false),
            (Minimal, 412., false),
            (Expanded, 320., true),
            (Compact, 320., true),
        ] {
            now += Duration::from_secs(30);
            assert!(preview.advance(width, mode, reduced, None, now));
            assert!(!preview.stage().is_settled());
            for _ in 0..300 {
                now += Duration::from_millis(10);
                if !preview.advance(width, mode, reduced, None, now) {
                    break;
                }
            }
            let s = preview.stage();
            assert!(s.is_settled() && s.next_deadline().is_none());
            assert_eq!(s.presentation(&preview.id), Some(mode));
            let frame = s.frame();
            assert_eq!(frame.clusters.len(), 1);
            match mode {
                Compact => assert_eq!(frame.blobs[0].contour.blob.width, 168.),
                Minimal => {
                    assert_eq!(frame.blobs[0].contour.blob.width, 34.);
                    assert_eq!(s.segments(&anchor).next().unwrap().rect.width, 26.);
                }
                Expanded => {
                    assert_eq!(frame.blobs[1].contour.blob.width, width - 32.);
                    assert_eq!(frame.clusters[0].folds().count(), 0);
                }
            }
            assert!(!preview.advance(width, mode, reduced, None, now));
        }

        preview.advance(320., Expanded, false, None, now);
        now += Duration::from_millis(80);
        preview.advance(320., Expanded, false, None, now);
        let current = preview.stage().frame().blobs[1].contour;
        preview.advance(320., Minimal, false, None, now);
        assert_eq!(preview.stage().frame().blobs[1].contour, current);
    }
}
