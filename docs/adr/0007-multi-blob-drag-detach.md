# 多 Blob：拖动 Activity 脱离与融合

撤销“同屏最多 1 个主 Blob + 1 个 Minimal Blob”的上限。**Dock** 仍是顶部居中的主 Blob 与 Minimal Blob，排队与滚轮轮换规则不变。用户可以把 Dock 中可见的 live Activity（`always`，或临时显示中的 `on_demand`）拖出，成为 **Detached Blob**，数量不设产品上限。拖动时，两个形状之间先拉出液桥，桥断开即脱离；拖回 Dock 并在液桥接上时松手即融合。Detached Blob 的 **Placement** 按 Activity 持久化，下次出现时从 Dock 液态分离并飞回原位。插件 API 不变：位置归用户所有，插件无法读取或设置 Placement。

Expanded-S/M/L 的固定宽度与三档高度保持不变；`Expanded-XL` 由 [ADR-0008](0008-display-model-channels-attached-expansion.md) 新增。

## 渲染与输入

- **渲染窗口覆盖目标显示器整个显示器区域**（而非工作区），保持 `WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT` 整窗穿透。这样，贴近任务栏的 Blob 阴影不会被硬裁。Blob 的停放与钳制仍以工作区为界。此条修订 [ADR-0006](0006-split-render-and-input-windows.md) 中“渲染窗口固定为最大 Expanded + 48 DIP 出血区”的尺寸，双窗口分离的结论不变。
- **每个簇（cluster）对应一个 DirectComposition visual 和一条交换链**。按以下关系分配绘制表面。
  - Dock 内的 Blob 恒属同一簇。
  - 展开体与其锚点同簇。
  - 与 Dock 相连的拖动或飞行 Blob 并入 Dock 簇。
  
  交换链尺寸为簇包围盒加出血区，按 64 物理像素分桶向上取整。平移只改 visual 偏移；只有跨桶时才调用 `ResizeBuffers`，缩小在静止后执行。簇合并时由较大的交换链承载，拆分时从池中取出交换链，最多保留 4 条空闲交换链。静止的簇不提交，空闲仍为零帧。
- **着色器**：每簇最多 8 个 Blob。展开体与锚点、仍保持拖动连接的 Blob 对使用显式耦合边。深重叠时边宽为零，距离场取精确并集，跨过 −24 DIP 后平滑过渡到二次 `smooth-min`。描边与透明度随距离场使用同一插值权重。无连接的 Blob 各自计算覆盖率、内切描边与阴影，按 Z 序叠放。降低动态效果时清除全部耦合边。
- **输入**：仍使用一个输入窗口，尺寸扩大到工作区。区域为全部 Blob 区域的并集：静止时取精确 SDF 扫描行，运动中取内接或包围矩形，沿用 ADR-0006 的策略。拖动期间输入窗持有 `SetCapture`，不随帧更新区域，松手后再同步。`WM_CAPTURECHANGED` 视为在当前位置松手。
- **持久化**：Placement 写入 `%LOCALAPPDATA%\Island\state\placement.toml`，由持久化线程读写，UI 线程只投递消息。每次松手或融合时立即写入一次，不设防抖定时器。

## Considered Options

- **整屏单交换链**：4K 下三缓冲约占 95 MB 显存，每次 Present 都覆盖整屏，违背内存与帧预算。
- **每个 Detached Blob 一个顶层窗口**：液桥要求两个 SDF 在同一表面内做 `smooth-min`，跨窗口无法绘制；HWND 数量和 Z 序同步也会增加。
- **只允许在 Dock 内排序、不允许脱离**：达不到“每个 Activity 都能单独成为一个 Blob”的目标。

## Consequences

- Arbiter 的输入增加 Detached 集合；Detached Activity 不参与 Dock 的主 Blob 和 Minimal Blob 竞争。
- Alert 永远出现在 Dock，不可拖动。全局同一时刻最多一个展开体：展开任一 Blob 会收起其他 Blob；Alert 与用户展开态的先后由 [ADR-0008](0008-display-model-channels-attached-expansion.md) 的展开层仲裁决定。
- `WH_MOUSE_LL` 仍只在存在 Expanded 时安装。拖动依靠 capture，不需要全局钩子。
- Phase 1 增加一项 spike：在显示器尺寸的渲染窗口上测量簇交换链的创建、分桶 `ResizeBuffers` 与 visual 偏移提交开销。另测 16 个 Detached Blob 同时运动时 UI 线程 p99 是否仍低于 2 ms。数据回填本 ADR。

## Phase 1 实测（2026-12-11）

Windows 11 Pro x64 Build 28000.2704，Ryzen 7 5800X（8 核 16 线程），AMD Radeon RX 6900 XT（驱动 32.0.21030.2001），Cargo 1.95.0，release 构建。主显示器为 5120×1440、96 DPI、120 Hz。渲染窗口覆盖 5120×1440，输入窗口覆盖 5120×1392 工作区。

`--cluster-spike` 通过 `Input::Restore` 恢复 16 个带文本与 Ring 的 Detached Blob。等待飞行结束后，交替改变工作区上边界 12 次。每帧通过真实 HWND 分发消息、推进 Stage、更新簇的 visual 或交换链并同步输入窗 HRGN。只有 16 个中心都比上一帧移动的样本进入 p99。帧区间从合成器等待返回后开始，到输入区域更新结束。

UI 线程 CPU 时间使用 ETW 的 QPC 时钟，将帧区间内该线程被切出的时间扣除。使用管理员 PowerShell 可同时取得 CPU 时间和墙钟耗时。普通权限无法启用内核调度事件时，命令报告墙钟上界。若 ETW 丢失事件，测量报错。[ETW CSwitch](https://learn.microsoft.com/en-us/windows/win32/etw/cswitch)

| 测量项 | 样本 | p50（µs） | p99（µs） |
|---|---:|---:|---:|
| 16 个 Detached Blob 同时运动，UI 线程 CPU | 840 | 611.7 | 1061.9 |
| 同一批帧，墙钟耗时 | 840 | 681.0 | 1250.4 |
| 消息分发与 Stage | 840 | 21.5 | 120.7 |
| 渲染与合成提交 | 840 | 52.1 | 353.6 |
| 输入区域更新 | 840 | 594.7 | 1006.2 |
| 创建三缓冲交换链、visual 并绑定内容 | 17 | 430.9 | 1802.0 |
| 跨 64 物理像素分桶的 `ResizeBuffers` | 113 | 399.2 | 595.8 |
| 一帧的全部 visual 偏移调用与一次 `Commit` | 1424 | 40.4 | 66.9 |

创建、调整分桶与偏移的计数含初次从 Dock 飞往 Placement 的阶段。调整分桶单独计时 DXGI 调用。拆分沿用池中的交换链，缩小延迟至静止。静止后以 `MsgWaitForMultipleObjectsEx` 阻塞，观测 1002 ms，帧数和 Present 增量均为 0。工作区变化期间共有 888 个运动帧，16 个 Detached Blob 的交换链 Present 增量为 0，Dock 提交了 156 次。

资源稳定性用例独立运行 155 轮拖出与融合，每轮均验证 Placement 的产生和清除。在第 55、105、155 轮融合静止、GPU 与合成提交完成后采样。三次采样的交换链和 visual 的 COM 身份均相同，每条交换链使用 3 个缓冲区和 1 层 D2D 内容纹理。最后 50 轮共 8000 次 Present。

| 资源 | 第 55 轮（63.35 s） | 第 105 轮（120.93 s） | 第 155 轮（178.51 s） |
|---|---:|---:|---:|
| 交换链及 visual 对数 | 2 | 2 | 2 |
| 物理像素分桶 | 192×128、320×128 | 192×128、320×128 | 192×128、320×128 |
| 进程句柄 / GDI / USER 对象 | 1099 / 6 / 17 | 1101 / 6 / 18 | 1097 / 6 / 18 |
| DXGI 本地显存（字节） | 13,828,096 | 10,158,080 | 10,158,080 |
| DXGI 非本地显存（字节） | 3,747,840 | 3,747,840 | 3,747,840 |

第 55 至 105 轮间增加了 2 个进程句柄、1 个 USER 对象。另一次独立采样中也观察到这一步增长，发生在约第 94 秒，枚举到的普通窗口和消息专用窗口集合在前后相同。增长来源尚未定位。最后 50 轮未见进程句柄、GDI、USER 或显存增长。

完整桌面演示收于三个 Detached Blob 和 Idle Dock。本轮连续观测 600014 ms，帧计数保持 2488，Present 增量为 0，按单核折算的进程 CPU 占用为 0.0000%。

本次合成器时钟报告 `STATUS_GRAPHICS_PRESENT_OCCLUDED`。诊断程序按显示器报告的刷新率推进，每次绘制和读回均使用上述硬件。物理显示的丢帧数须在 DWM 提供递增的 displayed / refresh 计数时核验。帧统计覆盖层在缺少该计数时标记 `est. miss`。[合成器时钟返回值](https://learn.microsoft.com/en-us/windows/win32/api/dcomp/nf-dcomp-dcompositionwaitforcompositorclock)

在工作区根目录执行以下命令可复测。

```powershell
cargo run --release -p island -- --cluster-spike
cargo run --release -p island -- --dump-frames target/phase1-frames
cargo run --release -p island -- --stats --dump-frames target/phase1-stats
cargo run --release -p island -- --self-test --idle-seconds 600
cargo test -p island-win --lib render::tests::fifty_detach_fuse_cycles_reuse_gpu_pool_and_windows_handles -- --ignored --exact --test-threads=1 --nocapture
```
