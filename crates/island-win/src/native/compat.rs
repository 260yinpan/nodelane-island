use std::{
    sync::LazyLock,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::Dwm::DwmFlush,
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Threading::INFINITE,
        },
    },
    core::{s, w},
};

type WaitForClock = unsafe extern "system" fn(u32, *const HANDLE, u32) -> u32;

// 两个进程都静态导入 DCompositionCreateDevice，只有 Win11 才导出合成器时钟。
// 直接链接时钟会让 Win10 在进入 main 前就加载失败。
pub(crate) static CLOCK: LazyLock<Option<WaitForClock>> = LazyLock::new(|| {
    // SAFETY: dcomp.dll 随进程常驻；按 dcomp.h 的原型调用该具名导出。
    unsafe {
        let dll = GetModuleHandleW(w!("dcomp.dll")).ok()?;
        let wait = GetProcAddress(dll, s!("DCompositionWaitForCompositorClock"))?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            WaitForClock,
        >(wait))
    }
});

pub(crate) fn wait_for_frame(hz: u32) -> u32 {
    if let Some(wait) = *CLOCK {
        // SAFETY: 没有附加事件，沿用合成器原生的等待参数和返回状态。
        return unsafe { wait(0, std::ptr::null(), INFINITE) };
    }
    let start = Instant::now();
    // SAFETY: 在提交交换链的 UI 线程等待本进程的 DWM 更新。
    let flushed = unsafe { DwmFlush() };
    // 切换桌面或拔屏时 DWM 可能连续立即返回。只在活动帧补足节拍，避免忙转。
    let elapsed = start.elapsed();
    if flushed.is_err() || elapsed < Duration::from_millis(1) {
        // DEVMODE 的 0、1 表示驱动未报告刷新率。
        let hz = if hz <= 1 { 60 } else { hz };
        std::thread::sleep(Duration::from_secs_f64(1. / f64::from(hz)).saturating_sub(elapsed));
    }
    0
}

pub struct SystemFonts {
    pub ui: &'static str,
    pub symbol: &'static str,
    pub mono: &'static str,
}

// 两套系统字体与合成器时钟的分界同为 Build 22000，桌面、预览和偏好共用一次探测。
pub static FONTS: LazyLock<SystemFonts> = LazyLock::new(|| {
    if CLOCK.is_some() {
        SystemFonts {
            ui: "Segoe UI Variable",
            symbol: "Segoe Fluent Icons",
            mono: "Cascadia Mono",
        }
    } else {
        SystemFonts {
            ui: "Segoe UI",
            symbol: "Segoe MDL2 Assets",
            mono: "Consolas",
        }
    }
});
