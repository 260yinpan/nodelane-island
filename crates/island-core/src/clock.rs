//! 插件与宿主共用的单调时间轴。快照只保存锚点，丢帧或隐藏期间无需累加时间。
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

pub fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Clock {
    at: Duration,
    position_ms: f64,
    rate: f64,
}

impl Clock {
    /// `at` 和所有采样时刻均从进程的 `epoch()` 起算。
    pub fn new(at: Duration, position_ms: f64, rate: f64) -> Option<Self> {
        (position_ms.is_finite() && rate.is_finite() && rate >= 0.).then_some(Self {
            at,
            position_ms,
            rate,
        })
    }

    pub fn is_paused(self) -> bool {
        self.rate == 0.
    }

    pub fn now_ms(self, now: Duration) -> f64 {
        if self.is_paused() {
            return self.position_ms;
        }
        // 帧时间可能略早于插件创建快照的时刻。先求有符号差，避免长时间运行损失精度。
        let seconds = if now >= self.at {
            (now - self.at).as_secs_f64()
        } else {
            -(self.at - now).as_secs_f64()
        };
        (seconds * 1000.)
            .mul_add(self.rate, self.position_ms)
            .clamp(-f64::MAX, f64::MAX)
    }

    /// 反解目标位置对应的绝对时刻，早于进程起点的目标视作已到达。
    pub fn deadline(self, target_ms: f64) -> Option<Duration> {
        if self.is_paused() || !target_ms.is_finite() {
            return None;
        }
        let delta = target_ms - self.position_ms;
        // 方向相反的极大有限位置相减可能溢出，但换算成实际时间后仍可表示。
        let ms = if delta.is_finite() {
            delta / self.rate
        } else {
            target_ms / self.rate - self.position_ms / self.rate
        };
        let offset = Duration::try_from_secs_f64(ms.abs() / 1000.);
        if ms < 0. {
            Some(self.at.saturating_sub(offset.unwrap_or(Duration::MAX)))
        } else {
            self.at.checked_add(offset.ok()?)
        }
    }

    pub fn progress(self, from_ms: f64, to_ms: f64) -> Option<ProgressBinding> {
        if !from_ms.is_finite() || !to_ms.is_finite() || from_ms >= to_ms {
            return None;
        }
        // 同号时先减去区间靠近零的一端，避免大时间戳吞掉帧间增量；异号时平移反而可能溢出。
        let origin = if self.position_ms >= 0. {
            from_ms.max(0.)
        } else {
            to_ms.min(0.)
        };
        Some(ProgressBinding {
            clock: Self {
                position_ms: self.position_ms - origin,
                ..self
            },
            from_ms: from_ms - origin,
            to_ms: to_ms - origin,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProgressBinding {
    clock: Clock,
    from_ms: f64,
    to_ms: f64,
}

impl ProgressBinding {
    /// 快照内的备用读数以时钟锚点为准，同一绑定重复构建 View 时仍完全相等。
    pub fn initial(self) -> f32 {
        self.sample(self.clock.at)
    }

    /// 数值读数和跨进程静态预览没有需要唤醒的时刻。
    pub fn fixed(value: f32) -> Self {
        let value = if value.is_nan() {
            0.
        } else {
            value.clamp(0., 1.)
        };
        Self {
            clock: Clock {
                at: Duration::ZERO,
                position_ms: f64::from(value),
                rate: 0.,
            },
            from_ms: 0.,
            to_ms: 1.,
        }
    }

    pub fn sample(self, now: Duration) -> f32 {
        let position = self.clock.now_ms(now);
        let span = self.to_ms - self.from_ms;
        let fraction = if span.is_finite() {
            (position - self.from_ms) / span
        } else {
            // 仅在跨度溢出时等比缩小，避免对微小区间引入下溢。
            (position * 0.5 - self.from_ms * 0.5) / (self.to_ms * 0.5 - self.from_ms * 0.5)
        };
        fraction.clamp(0., 1.) as f32
    }

    pub fn deadline(self, fraction: f64) -> Option<Duration> {
        if !(0. ..=1.).contains(&fraction) {
            return None;
        }
        self.clock
            .deadline(self.from_ms * (1. - fraction) + self.to_ms * fraction)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn samples_and_deadlines_share_the_same_absolute_timeline() {
        let clock = Clock::new(ms(500), 1500., 2.).unwrap();
        let progress = clock.progress(1000., 3000.).unwrap();
        assert_eq!(clock.now_ms(ms(750)), 2000.);
        assert_eq!(clock.deadline(-500.), Some(Duration::ZERO));
        assert_eq!(progress.sample(ms(100)), 0.);
        for (fraction, time) in [(0., 250), (0.25, 500), (0.5, 750), (1., 1250)] {
            assert_eq!(progress.deadline(fraction), Some(ms(time)));
            assert_eq!(progress.sample(ms(time)), fraction as f32);
        }
        assert_eq!(progress.sample(Duration::MAX), 1.);
    }

    #[test]
    fn large_positions_keep_sub_tick_samples_and_deadlines() {
        // 2^53 处相邻的两个 Lua 数相差 2ms，仍需能对两者之间的时刻采样。
        let base = (1u64 << 53) as f64;
        for start in [base, -base - 2.] {
            let clock = Clock::new(ms(0), start, 1.).unwrap();
            let binding = clock.progress(start, start + 2.).unwrap();
            assert_eq!(binding.sample(ms(1)), 0.5);
            assert_eq!(binding.deadline(0.5), Some(ms(1)));
        }
    }

    #[test]
    fn paused_and_fixed_readings_never_request_a_wake() {
        let paused = Clock::new(ms(300), -0.5, 0.).unwrap();
        for binding in [
            paused.progress(-1., 1.).unwrap(),
            ProgressBinding::fixed(0.25),
        ] {
            assert_eq!(binding.sample(Duration::ZERO), 0.25);
            assert_eq!(binding.sample(Duration::MAX), 0.25);
            assert_eq!(binding.deadline(0.), None);
            assert_eq!(binding.deadline(1.), None);
        }
    }

    #[test]
    fn invalid_inputs_and_overflow_never_produce_nan_or_wrap_deadlines() {
        assert!(Clock::new(ms(0), 0., -1.).is_none());
        assert!(Clock::new(ms(0), f64::NAN, 1.).is_none());
        assert!(Clock::new(ms(0), 0., f64::INFINITY).is_none());
        let clock = Clock::new(Duration::MAX, 1., 1.).unwrap();
        assert!(clock.progress(2., 2.).is_none());
        assert!(clock.progress(0., f64::INFINITY).is_none());
        assert_eq!(clock.deadline(2.), None);
        let slow = Clock::new(ms(0), 0., f64::MIN_POSITIVE).unwrap();
        assert_eq!(slow.progress(0., 1.).unwrap().deadline(1.), None);
        let fast = Clock::new(ms(0), -f64::MAX, f64::MAX).unwrap();
        let binding = fast.progress(-f64::MAX, f64::MAX).unwrap();
        assert_eq!(binding.sample(ms(1)), 0.5);
        assert_eq!(binding.deadline(1.), Some(ms(2)));
        assert_eq!(binding.sample(ms(2)), 1.);
    }
}
