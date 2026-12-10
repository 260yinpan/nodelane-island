# 分离渲染窗口与输入窗口

Phase 0 采用方案 A。渲染窗口常驻主显示器工作区顶边，保留左右和底部各 48 DIP 的阴影画布。它使用 `WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT`。两个窗口均为置顶、不激活的工具窗口，响应 `MA_NOACTIVATE`。

输入窗口随当前 Blob 的包围盒移动。在这个窗口上以 `ExtCreateRegion` / `SetWindowRgn` 安装当前轮廓覆盖的像素行，区域相同时复用已安装的区域。矩形输入窗口的端帽外角也会拦截下方进程的点击，仅在应用内忽略这个点击无法补发给原目标。扫描线按物理像素中心取样；core 按同一 `L_n` 场的 `d ≤ 0` 判定悬停、按下和松开。Expanded 期间独立消息线程的 `WH_MOUSE_LL` 仅投递指针消息，收起时立即卸载。

## Windows 11 实测

Build 26200，主屏 2560 × 1600，150% DPI，165 Hz，Release。独立进程创建纯白底板。探针从合成后的桌面取样，用 USER32 查询目标，并向中心、端帽外角、下缘阴影各注入一次有标记的点击。底板通过消息回报实际收到的松键；测量前后比较前台 HWND。

| 指标 | A · 独立输入窗 | B · 渲染窗按 Blob 包围盒设置区域 |
|---|---:|---:|
| 中心点击 | 输入窗 | 渲染窗 |
| 端帽外角点击 | 底板进程 | 渲染窗 |
| 下缘阴影处点击 | 底板进程 | 底板进程 |
| 中心 / 下缘外 3 DIP 桌面灰度（纯白为 255） | 0 / 217 | 0 / 255 |
| 确认松键目标，点击后前台 HWND 保持 | 3/3，是 | 3/3，是 |
| 区域更新 p50 / p95，µs | 835.9 / 1684.2 | 653.4 / 1734.4 |
| Present 后 DwmFlush p50 / p95，ms | 5.13 / 19.13 | 5.17 / 18.97 |

每个候选方案测量 60 个形变采样，包括展开与中途收起。更新耗时包含构造并设置区域，A 还包含移动输入窗。DwmFlush 等待整个桌面的合成，仅在探针中用作测量围栏。B 的区域更新中位耗时较短，裁掉了出血区，矩形角落也拦截了点击。A 的独立渲染窗保留可见阴影，两处外形外的点击均到达底板。

从当前工作区复测时运行 `cargo run --release -p island -- --hit-test-spike`。需要可交互的输入桌面，约两秒的探针期间保持鼠标静止。普通启动使用 `cargo run --release -p island -- --stats`。

覆盖层的 `miss >=` 统计运动中两次连续 Present ID 之间多出的显示刷新周期。跳号采样无法判定中间各帧的显示时刻，因此累计值是下界。尚无有效 DXGI 采样时，`est. miss` 显示相对目标刷新周期的帧间隔估算。`--self-test` 同时输出 DXGI 的 Present ID、vblank 计数和这两项指标。[DXGI 翻转模型帧统计](https://learn.microsoft.com/windows/win32/direct3ddxgi/dxgi-flip-model)

在上述 165 Hz 主屏上，Release 一轮从悬停到展开再收起，应用线程的 `missed_periods` 始终为 0。DXGI 逐帧采样在三个阶段结束时累计确认了 9、26、38 个额外刷新周期。主屏在原生分辨率下提供 60 Hz 和 165 Hz；本次会话启动 PresentMon 的 ETW 跟踪返回 `access denied`。路线图中的 144 Hz 全程无丢帧验收仍待完成。

PNG 与空闲测试使用 `cargo run --release -p island -- --dump-frames target/phase0-screenshots --idle-seconds 600`。命令在正常消息循环中完成悬停、展开和收起，从后备缓冲回读三个静止呈现，并核对空闲期前后的累计帧号。进程 CPU 按一个逻辑核的满载百分比计算。
