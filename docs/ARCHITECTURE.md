# 架构

> 术语以 [GLOSSARY.md](../GLOSSARY.md) 为准；视觉与动效数值以 [design/visual-and-motion.md](design/visual-and-motion.md) 为准；为什么这样选见 [adr/](adr/)。

## 一句话

一个仅面向 **Windows 11（Build 22000+）** 的单实例单岛 Rust 进程：**UI 线程**只做窗口、布局、弹簧动画和绘制；每个**插件**独占一个 LuaJIT VM 和一个带 Win32 消息泵的 OS 线程，只产出声明式的 **Activity 快照**；两者之间只有有界合并消息，没有共享可变状态。

## 目标与预算

| 指标 | 预算 | 如何验证 |
|---|---|---|
| 空闲（无动画） | 0 帧/秒，CPU < 0.1%，无轮询定时器 | Process Explorer / ETW 观察 10 分钟 |
| 动画帧 | UI 线程 CPU p99 < 2 ms（4K@200%），Rust 侧稳态逐帧零堆分配（文本布局与解码位图按内容缓存） | `tracing` span + 自带帧统计覆盖层 |
| 刷新率 | 跟随所在显示器（60–240 Hz），无丢帧 | PresentMon |
| 冷启动 | 进程启动到 Island 可见 < 300 ms（插件随后异步加载） | 启动日志时间戳 |
| 内存 | 宿主 0 插件时私有内存 < 40 MB；每个插件 VM 基线 < 2 MB | 任务管理器 / VMMap |
| 插件到屏幕 | 快照到达后 ≤ 1 帧开始过渡 | 帧统计覆盖层 |

## 分层与 crate

```
crates/
  island-core/    纯逻辑，零 Windows 依赖，任何平台可 cargo test
                  Activity 模型 · Arbiter · View 树 · 布局 · 弹簧 · 场景差分
  island-script/  mlua + LuaJIT：插件发现、Header 解析、每插件线程、
                  Lua 表 ↔ View 转换、事件回调、热重载、Safe Mode、island.h ABI
  island-win/     Win32 窗口 · DirectComposition · D3D11/D2D/DirectWrite 渲染 ·
                  输入与命中测试 · 显示器/DPI/全屏检测 · WinRT 服务（媒体、电池…）
  island/         二进制：组装、托盘、配置、单实例、日志
sdk/
  lua/island.d.lua   LuaLS 类型定义（编辑器补全即“开发工具”）
  include/island.h   原生模块回调宿主的 C ABI
  examples/          可直接复制的最小插件
plugins/             官方插件，同时是插件 API 的狗粮
```

依赖方向只允许：`island → island-win, island-script → island-core`。`island-win` 与 `island-script` 互不依赖。

**接缝（seam）**：

- `island-core::TextMeasurer` trait：布局需要测量文本；生产实现是 DirectWrite（在 `island-win`），测试实现是等宽假实现。
- `island-core::Clock`：弹簧推进用的时间源；测试中手动拨动。
- `island-script` 对外只暴露 `PluginHost`：输入 `PluginEvent`，输出 `HostCommand`。可以不开窗口做“无头”集成测试。

## 线程模型

```mermaid
flowchart LR
  subgraph UI["UI 线程（唯一）"]
    pump["Win32 消息泵"] --> arb["Arbiter"]
    arb --> layout["布局 + 差分"]
    layout --> spring["弹簧推进"]
    spring --> render["D3D11 SDF 外形 + D2D 内容"]
    render --> dcomp["DirectComposition 提交"]
  end
  subgraph P1["插件线程 ×N（每插件一个）"]
    vm["LuaJIT VM"]
  end
  subgraph S["服务线程"]
    winrt["WinRT 订阅：媒体/电池/蓝牙…"]
  end
  native["原生模块自建线程"] -- "island_post()" --> P1
  S -- "PluginEvent" --> P1
  P1 -- "HostCommand（按 Activity 合并）" --> UI
  UI -- "PluginEvent（点击/悬停/展开）" --> P1
```

规则：

1. **UI 线程从不执行 Lua、从不做文件/图像解码等阻塞工作**。所有图像（文件、字节流、`HICON`、媒体封面）均在插件线程或服务线程经 WIC 解码并预缩放到不可变的预乘 BGRA 缓冲 `Arc<DecodedImage>`（按内容哈希去重），UI 线程只上传 GPU 纹理。
2. **一个插件 = 一个 VM = 一个带消息泵的线程**。插件线程阻塞在 `MsgWaitForMultipleObjectsEx` 上，同时等待有界合并 `PluginEvent` 通道、`island.wait(handle, fn)` 注册的内核句柄以及 `QS_ALLINPUT`（分发 Win32 消息），使 FFI 下的 `SetWinEventHook(OUTOFCONTEXT)`、隐藏消息窗口、`RegNotifyChangeKeyValue` 等均无需轮询即可工作。插件写同步阻塞代码只会卡住它自己。
3. **双向有界合并邮箱**：插件发往 UI 线程的快照按 Activity 合并（1 kHz 刷新也不会淹没 UI）；发往插件线程的 `PluginEvent` 通道同样有界并按事件种类合并，插件卡死时丢弃最旧事件而不会无限积压内存。
4. **跨线程进入 Lua 只有一条路**：向插件线程的通道投递 `PluginEvent`。原生代码通过 `island.h` 的 `island_post()` 做到这一点；LuaJIT FFI 回调绝不能在其他线程被调用。

## 帧循环

- 平时 UI 线程阻塞在 `MsgWaitForMultipleObjectsEx` 上：等 Win32 消息或插件快照的事件句柄。**没有动画就没有帧。**
- 有活动弹簧时以 `DCompositionWaitForCompositorClock` 等待合成器节拍，醒来先排空输入消息，再推进闭式解析弹簧、插值布局、绘制并调用 `Present(1, 0)`。所有弹簧静止后退出动画循环。
- 动画全部由宿主的弹簧完成，而不是 DirectComposition 的关键帧动画：弹簧可被随时打断并从当前速度续接（见 [ADR-0004](adr/0004-host-owns-all-animation.md)）。当系统开启“降低动态效果”（`SPI_GETCLIENTAREAANIMATION == false`）时，复用同一套弹簧管线，切换为快响应临界阻尼预设（`0.12 s / 1.00`、`k_meta = 0`、无缩放与模糊），不引入第二套动画机制。

## 渲染管线

D3D11 设备以 `D3D11_CREATE_DEVICE_BGRA_SUPPORT` 创建，使用 `DXGI_FORMAT_B8G8R8A8_UNORM` 与预乘 alpha（`DXGI_ALPHA_MODE_PREMULTIPLIED`）FLIP swapchain，每帧两步完成：

1. **离屏内容（Direct2D + DirectWrite）**：将各 **Slot** 的 View 绘制到离屏预乘纹理；内容过渡（`numeric` 数字滚动、`blur` 模糊替换、`fade` 淡入缩放）用 D2D effect 完成。
2. **SDF 外形与合成（D3D11 像素着色器单次 pass）**：一个全屏三角形，同时解析评估 1–2 个 **Blob**（主 Blob 与可选 Minimal Blob，支持 `L2` 胶囊/圆、`L_n` 连续曲率超椭圆与 `smooth-min` 液态融合）、双层环境阴影、物理 `1px` 内切微亮描边，并将离屏内容纹理乘以实时 SDF 覆盖率遮罩输出到 swapchain 后备缓冲。这样避免用 D2D 几何近似超椭圆/metaball 造成的亚像素漏边。
3. **提交**：窗口带 `WS_EX_NOREDIRECTIONBITMAP`，三缓冲 swapchain 挂在 DirectComposition visual 上。设置根 visual 后提交一次 `Commit`。全屏三角形每帧覆盖整个后备缓冲，使用 `FLIP_DISCARD`，驱动明确拒绝此描述时回退到三缓冲 `FLIP_SEQUENTIAL`。Phase 0 在第一次绘制帧统计时创建离屏内容纹理及 DirectWrite 资源。

GPU 设备丢失（`DXGI_ERROR_DEVICE_REMOVED/RESET/HUNG`）时整条管线重建，布局/弹簧状态来自 core，位图从 CPU 侧 `Arc<DecodedImage>` 重新上传，渲染层无独占状态。

## 窗口与输入

- 单实例单 **Island**：同一时刻只停靠在一个目标显示器顶部居中（Phase 0–3 固定主显示器；跟随光标/前台窗口策略归入 Phase 4）。
- **命中测试是第一号技术风险**：DirectComposition 窗口的透明像素默认仍拦截鼠标；同时 Win32 中 `WS_EX_TRANSPARENT` **只有配合 `WS_EX_LAYERED` 才能跨进程点击穿透**，且穿透后窗口收不到 `WM_MOUSEMOVE`（因此“按光标位置切换穿透样式”要么轮询要么常驻全局钩子，直接淘汰）。Phase 0 的 spike 在以下两个可行方案中实测并选定一个，结论写成 ADR-0006：
  - **方案 A（首选验证）：渲染窗口与输入窗口分离**。渲染窗口固定为“最大 Expanded + 48 DIP 阴影出血区”，带 `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT`，整窗永久穿透、阴影永不被裁切；另建一个不可见的 `WS_POPUP` 输入窗口（`WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP`），矩形随活跃 Blob 并集包围盒更新并转发鼠标消息，core 内再按精确 SDF（`d ≤ 0`）判定悬停/按下/点击语义。
  - **方案 B：单窗口 `SetWindowRgn`**。按活跃 Blob 包围盒更新窗口区域（spike 需实测 Win11 下 `SetWindowRgn` 是否裁切 DComp 48 DIP 阴影出血区，以及形变期更新频率的 DWM 同步开销）。
- Phase 0 采用方案 A。独立输入窗静止时按 SDF 像素扫描线设置精确区域。展开中分段调整内接矩形包围盒，轮廓越过指针时同步，弹簧静止后安装最终轮廓。对照数据与复测命令见 [ADR-0006](adr/0006-split-render-and-input-windows.md)。
- `Hidden` 态：收起弹簧静止后直接 `ShowWindow(SW_HIDE)`，唤醒前 `ShowWindow(SW_SHOWNA)`。
- “点击外部立即收起”：仅在 Expanded 期间安装 `WH_MOUSE_LL`。专用线程以原子单槽合并移动消息，按键按下逐个投递，收起后立即卸载。
- 键盘导航、自绘右键弹窗与高对比度系统色映射统一归入 Phase 4：平时窗口永不激活（`MA_NOACTIVATE`），绝不抢前台焦点。
- Per-Monitor-V2 DPI；处理 `WM_DPICHANGED`、`WM_DISPLAYCHANGE`、显示器热插拔、`TaskbarCreated`（Explorer 重启）、睡眠唤醒。
- **事件驱动全屏检测**（零轮询）：通过 `SetWinEventHook`（`EVENT_SYSTEM_FOREGROUND`、`EVENT_OBJECT_LOCATIONCHANGE`）与 AppBar 通知 `ABN_FULLSCREENAPP` 触发检查，事件到达时判定前台窗口是否完全覆盖目标显示器并核对 `SHQueryUserNotificationState`。

## Activity 与 Arbiter

插件发出 `HostCommand::Upsert(ActivitySnapshot)` 或 `HostCommand::End(id)`。快照包含 Priority、种类（`live` / `alert`）和四份 View：`compact_leading`、`compact_trailing`、`minimal`、`expanded`（含 `size` 档位与四个 Slot）。

Arbiter 是 core 中的纯函数：`(活动集合, 用户交互状态, 配置) → 每个 Activity 的 Presentation`。

- 同屏最多 **1 个主 Blob + 1 个 Minimal Blob**：Priority 高者占主 Blob（Compact），次高者进 Minimal Blob，其余排队不可见；同 Priority 时后到者优先。
- **自动展开与 Alert 规则**：
  - v1 中 `live` Activity **永不自动展开**，只有 `Alert` 到达时自动进入 `Expanded`。
  - `Alert` 持续插件声明的 `duration`（默认 `3000 ms`）；光标悬停在 `Expanded` 内时暂停倒计时，移出后继续（保底剩余 `450 ms`）；到期或点击外部时 **`Alert` 直接结束（finish）** 并恢复原先呈现，不会降级留存为 `Compact`。
  - 当 Island 处于 `Hidden`（如全屏游戏/视频）时，新到达的 `Alert` 直接静默丢弃并记 `debug` 日志，不在退出全屏后补弹。
- 单击主 Blob 展开主 Activity（悬停只做微放大，不展开）；单击 Minimal Blob 展开次 Activity；点击外部或移出后收起；滚轮轮换排队中的 Activity。时序见视觉规格「PC 交互规范」。
- 配置可固定某插件为最高优先级，或屏蔽某插件的 Alert。

## 插件运行时

详见 [PLUGIN_API.md](PLUGIN_API.md)。架构层面的要点：

- **LuaJIT 动态链接与统一 CRT**：`island.exe`、`lua51.dll` 与插件 C 模块统一使用动态 UCRT（`/MD`）并共享同一份 `lua51.dll`，防止双 Lua 运行时或跨模块 `FILE*` 崩溃（[ADR-0002](adr/0002-luajit-dynamic-lua51-dll.md)）。
- **发现与隔离目录**：忽略 `.` 开头的子目录（宿主在 `plugins/.island/island.d.lua` 释放并按宿主版本覆盖类型定义）以及无 `==IslandPlugin==` Header 的 `.lua` 文件（记 `warn` 日志）。
- **无条件信任**：VM 用 `Lua::unsafe_new_with(StdLib::ALL, …)` 创建，`ffi`、`debug`、`io`、`os`、`package.loadlib` 全开；不做沙箱、不做权限弹窗（[ADR-0003](adr/0003-trusted-in-process-plugins.md)）。
- **整目录 DLL 影子拷贝**：Windows 锁定已加载的 DLL。每次加载/重载某代（generation）插件前，宿主确认文件无链接器写锁（防抖 150 ms 后若被占用则短暂重试至多 500 ms），将插件目录内全部 `*.dll` 按相对路径复制到 `%LOCALAPPDATA%\Island\shadow\<plugin>\<gen>\`，用 `AddDllDirectory` / `LOAD_WITH_ALTERED_SEARCH_PATH` 注册依赖搜索目录，并将 `package.cpath`（`require` C 模块）与 `island.native()` 统一指向该影子目录，保证主模块及其附属 DLL 均可边运行边重编译。
- **健壮性代替安全性**：
  - 普通 Lua 错误只终止该次回调，记日志并在 Island 上给出一次性 Alert，插件继续运行；但在 Windows x64 下被 LuaJIT `pcall` 捕获的原生 `"C++ exception"` 说明 C++ 状态可能已损坏，宿主将其视为致命错误并停用该代插件。
  - **无分配崩溃归因**：异常处理程序使用预先打开的状态文件句柄（零堆分配），优先用 `GetModuleHandleExW(FROM_ADDRESS)` 反查故障指令地址所属模块——若路径落在 `shadow\<plugin>\` 下则直接归因给该插件（因此**原生模块自建后台线程**上的崩溃也能准确归因），否则回退查固定容量的 `线程 ID → 插件 ID` 表。
  - **Safe Mode**：启动期按序记录每个插件的初始化状态位，健康运行 5 秒后清除；下次启动（用户重开、自启或运行满 60 秒后的 `RegisterApplicationRestart`）若发现残留初始化标记或崩溃归因记录，自动停用肇事插件并发 Alert 告知，不会连坐其他插件。
  - **看门狗与卡死放弃**：宿主提供的阻塞 I/O（如 `island.http`、`island.process`，自带超时）等待期间暂停 CPU 看门狗；若插件在纯 Lua/FFI 中卡死超过 2 秒未回到消息泵，记日志并发一次性宿主提示（不影响 UI 帧率）。由于 LuaJIT JIT trace 无法从外部安全打断、强杀线程会破坏进程锁，当热重载/卸载等待 `on_unload` 与线程退出超过 1 秒时，宿主将该代标记为失效、丢弃其通道并**放弃（泄漏）该卡死线程与 VM**（绝不跨线程调用 `lua_close`，其影子目录留到进程退出后再清理），随即在新线程启动新一代。正常退出则按 `on_unload` → 插件线程内 `lua_close` → 线程结束 → 删除旧代影子目录执行。
- **无闪烁热重载**：热重载时旧代已发布的 Activity 保留 1 秒宽限期，新一代在 1 秒内发出同 `id` 快照即原地平滑过渡；超时未重发的 Activity 自动结束。

## 服务（WinRT 等宿主能力）

LuaJIT FFI 能直接调用任何 C 风格 Win32 API，但 WinRT（异步、COM 激活、事件）用 FFI 写很痛苦。所以只有“WinRT 重、且很多插件都要”的能力由宿主在服务线程上实现，以 `island.media`、`island.power` 等模块暴露给插件：

| 模块 | 来源 | 备注 |
|---|---|---|
| `island.media` | `GlobalSystemMediaTransportControlsSessionManager` | 正在播放、封面、进度、控制 |
| `island.power` | `Windows.System.Power` / `GetSystemPowerStatus` | 电量、充电 |
| `island.devices` | `DeviceWatcher`（蓝牙/音频端点） | 连接/断开 |
| `island.notifications` | `UserNotificationListener` | **需要包身份**（sparse package），推迟到 Phase 4 |

其余一切（麦克风/摄像头占用、CPU、窗口事件、键盘状态……）由插件用 FFI 或原生模块自行实现，不进宿主。

## 配置与目录

| 路径 | 内容 |
|---|---|
| `%APPDATA%\Island\config.toml` | 全局设置、`[plugins.<id>]`（`enabled`/`priority`）与 `[plugins.<id>.settings]` 设置覆盖、额外插件目录 |
| `%APPDATA%\Island\plugins\` | 默认插件目录 |
| `%LOCALAPPDATA%\Island\logs\` | 日志、崩溃记录 |
| `%LOCALAPPDATA%\Island\state\` | Safe Mode 标记 |
| `%LOCALAPPDATA%\Island\shadow\` | 原生 DLL 影子拷贝 |

配置文件同样被热重载。没有设置界面：编辑 TOML 即生效（托盘菜单提供“打开配置”“打开插件目录”“重载全部”）。

## 测试策略

| 层 | 方式 |
|---|---|
| `island-core` | 单元测试 + 属性测试（弹簧收敛且可打断续接、布局不越出 Slot、Arbiter 决策确定）；布局结果用 `insta` 快照 |
| `island-script` | 无头集成测试：加载 `tests/fixtures/plugins/*`，断言产出的 `HostCommand` 序列；覆盖错误恢复、热重载、Safe Mode |
| `island-win` | 离屏渲染到 WIC 位图做黄金图比对（容差比较）；外形 SDF 与文本基线必测 |
| 整机 | [docs/qa-checklist.md](qa-checklist.md) 手工清单：多显示器、DPI 切换、全屏、睡眠唤醒、Explorer 重启、设备丢失 |
