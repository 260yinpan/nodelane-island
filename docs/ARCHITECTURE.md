# 架构

> 术语以 [GLOSSARY.md](../GLOSSARY.md) 为准；视觉与动效数值以 [design/visual-and-motion.md](design/visual-and-motion.md) 为准；为什么这样选见 [adr/](adr/)。

## 一句话

一个仅面向 **Windows 11（Build 22000+）** 的单实例单岛 Rust 进程：**UI 线程**只做窗口、布局、弹簧动画和绘制；每个**插件**独占一个 LuaJIT VM 和一个带 Win32 消息泵的 OS 线程，只产出声明式的 **Activity 与 Alert 快照**；两者之间只有有界合并消息，没有共享可变状态。

## 目标与预算

| 指标 | 预算 | 如何验证 |
|---|---|---|
| 空闲（无动画） | 0 帧/秒，CPU < 0.1%，无轮询定时器 | Process Explorer / ETW 观察 10 分钟 |
| 动画帧 | UI 线程 CPU p99 < 2 ms（4K@200%），Rust 侧稳态逐帧零堆分配（文本布局与解码位图按内容缓存） | `tracing` span + 自带帧统计覆盖层 |
| 刷新率 | 跟随所在显示器（60–240 Hz），无丢帧 | PresentMon |
| 冷启动 | 进程启动到 Island 可见 < 300 ms（插件随后异步加载） | 启动日志时间戳 |
| 宿主私有内存 | Release、0 插件：启动空闲 < 40 MiB；预热后空闲 < 48 MiB | 首次打开偏好前、连续开关 6 次并关窗静置 60–90 s 后，分别记录进程 `PrivateUsage`（[实测](adr/0013-gpui-preferences-window.md)） |
| 插件内存 | 每个插件 VM 基线 < 2 MB | VMMap |
| 插件到屏幕 | 快照到达后 ≤ 1 帧开始过渡 | 帧统计覆盖层 |

## 分层与 crate

```
crates/
  island-core/    纯逻辑，零 Windows 依赖，任何平台可 cargo test
                  Activity 模型 · Alert 与 Channel 策略 · Arbiter · View 树 · 布局 · 弹簧 ·
                  场景差分与迁移 · 多 Blob 几何、附着展开与拖动脱离/融合 · 偏好值契约与校验
  island-script/  mlua + LuaJIT：插件发现、Header 显式 Schema 与 Channel 解析、每插件线程、
                  Lua 表 ↔ View / 偏好页转换、island.secrets、热重载、Safe Mode、island.h ABI
  island-win/     Win32 窗口 · DirectComposition · D3D11/D2D/DirectWrite 渲染 ·
                  输入与命中测试 · 显示器/DPI/全屏检测 · GPUI 偏好窗口与同源离屏预览
  island/         二进制：组装、托盘、Island 插件与偏好、配置、Placement 持久化、单实例、日志
libs/               官方库（Rust cdylib 编译的 Lua C 模块，只用公开契约）：
                    island-http · island-process · island-utf8 · island-media · island-power · …
sdk/
  lua/island.d.lua   LuaLS 类型定义（编辑器补全即“开发工具”）
  include/island.h   原生模块回调宿主的 C ABI
  examples/          可直接复制的最小插件
plugins/             官方插件，同时是插件 API 的狗粮
```

依赖方向只允许：`island → island-win, island-script → island-core`。`island-win` 与 `island-script` 互不依赖。`libs/` 下的官方库不依赖任何宿主 crate，只通过 `lua51.dll` 与 `sdk/include/island.h` 与宿主交互（[ADR-0009](adr/0009-microkernel-host.md)）。

**接缝（seam）**：

- `island-core::TextMeasurer` trait：布局需要测量文本；生产实现是 DirectWrite（在 `island-win`），测试实现是等宽假实现。
- `island_core::Stage::advance`：宿主传入帧间隔与当前时间；测试中可手动推进。
- `island-script` 的 `PluginHost` 接收 `PluginEvent`、输出 `HostCommand`。`Supervisor` 协调生命周期与重扫，`PluginRouter` 路由动作、订阅诊断和打开偏好会话。均可无头集成测试。

## 线程模型

```mermaid
flowchart LR
  subgraph UI["Island UI 线程"]
    pump["Win32 消息泵"] --> arb["Arbiter"]
    arb --> layout["布局 + 差分"]
    layout --> spring["弹簧推进"]
    spring --> render["D3D11 SDF 外形 + D2D 内容"]
    render --> dcomp["DirectComposition 提交"]
  end
  subgraph P1["插件线程 ×N（每插件一个）"]
    vm["LuaJIT VM"]
  end
  subgraph S["官方库 / 原生模块自建线程"]
    winrt["WinRT 订阅：媒体/电池/蓝牙…"]
  end
  S -- "island_post()" --> P1
  P1 -- "HostCommand（按 Activity / Alert 合并）" --> UI
  UI -- "PluginEvent（点击/展开/Alert 结局）" --> P1
  prefs["偏好窗口线程（按需）"] -- "命令" --> service["偏好后台服务（按需）"]
  service -- "不可变快照" --> prefs
  service -- "PluginEvent（会话/动作/预览）" --> P1
  P1 -- "页面/预览" --> service
  service -- "宿主偏好与托管项" --> writer["配置写入线程"]
  P1 -- "Settings 与实体草稿" --> writer
  writer -- "PluginEvent（Settings）" --> P1
```

规则：

1. **UI 线程从不执行 Lua、从不做文件/图像解码等阻塞工作**。所有图像（文件、字节流、`HICON`、媒体封面）均在插件线程（经 `ui.image`）经 WIC 解码并预缩放到不可变的预乘 BGRA 缓冲 `Arc<DecodedImage>`（按缩放前源数据哈希去重），UI 线程只上传 GPU 纹理。
2. **一个插件 = 一个 VM = 一个带消息泵的线程**。插件线程阻塞在 `MsgWaitForMultipleObjectsEx` 上，同时等待有界合并 `PluginEvent` 通道、`island.wait(handle, fn)` 注册的内核句柄以及 `QS_ALLINPUT`（分发 Win32 消息），使 FFI 下的 `SetWinEventHook(OUTOFCONTEXT)`、隐藏消息窗口、`RegNotifyChangeKeyValue` 等均无需轮询即可工作。插件写同步阻塞代码只会卡住它自己。
3. **双向有界合并邮箱**：插件发往 UI 线程的快照按 Activity 合并（1 kHz 刷新也不会淹没 UI）；发往插件线程的 `PluginEvent` 通道同样有界并按事件种类合并，插件卡死时丢弃最旧事件而不会无限积压内存。
4. **跨线程进入 Lua 只有一条路**：向插件线程的通道投递 `PluginEvent`。原生代码通过 `island.h` 的 `island_post()` 做到这一点；LuaJIT FFI 回调绝不能在其他线程被调用。

## 帧循环

- 平时 UI 线程阻塞在 `MsgWaitForMultipleObjectsEx` 上：等 Win32 消息或插件快照的事件句柄。**没有动画就没有帧。**
- 有活动弹簧时以 `DCompositionWaitForCompositorClock` 等待合成器节拍，醒来先排空输入消息，再推进闭式解析弹簧、插值布局、绘制并调用 `Present(1, 0)`。所有弹簧静止后退出动画循环。
- 动画全部由宿主的弹簧完成，而不是 DirectComposition 的关键帧动画：弹簧可被随时打断并从当前速度续接（见 [ADR-0004](adr/0004-host-owns-all-animation.md)）。降低动态效果默认跟随系统 `SPI_GETCLIENTAREAANIMATION`（Phase 4 支持在 `Island 插件与偏好` 中按三态覆盖：`跟随系统` / `始终降低动态` / `始终完整动效`），生效时复用同一套弹簧管线，切换为快响应临界阻尼预设（`0.12 s / 1.00`、`k_meta = 0`、无缩放与模糊），不引入第二套动画机制。

## 渲染管线

D3D11 设备以 `D3D11_CREATE_DEVICE_BGRA_SUPPORT` 创建，使用 `DXGI_FORMAT_B8G8R8A8_UNORM` 与预乘 alpha（`DXGI_ALPHA_MODE_PREMULTIPLIED`）FLIP swapchain，每帧两步完成：

1. **离屏内容（Direct2D + DirectWrite）**：将各 **Slot** 的 View 绘制到离屏预乘纹理；内容过渡（`numeric` 数字滚动、`blur` 模糊替换、`fade` 淡入缩放）用 D2D effect 完成。
2. **SDF 外形与合成（D3D11 像素着色器单次 pass）**。每簇绘制一个全屏三角形，解析评估至多 8 个 **Blob** 的 `L2` 胶囊、圆或 `L_n` 连续曲率超椭圆。正宽耦合边以 `smooth-min` 融合，已连接的 Blob 在深重叠处以零宽边取精确并集。没有耦合边的分量按 Z 序叠放。着色器计算双层环境阴影与物理 `1px` 内切描边，将离屏内容纹理乘以实时 SDF 覆盖率后合成到 swapchain 后备缓冲。[ADR-0010](adr/0010-seamless-multi-segment-fusion.md)
3. **提交**：渲染窗口带 `WS_EX_NOREDIRECTIONBITMAP` 并覆盖目标显示器的整个 `rcMonitor`；每簇一条三缓冲 swapchain 挂在各自的 DirectComposition visual 上，尺寸为簇包围盒加出血区并按 64 物理像素分桶，平移只改 visual 偏移，静止的簇不提交。设置根 visual 后提交一次 `Commit`。全屏三角形每帧覆盖整个后备缓冲，使用 `FLIP_DISCARD`，驱动明确拒绝此描述时回退到三缓冲 `FLIP_SEQUENTIAL`。Phase 0 在第一次绘制帧统计时创建离屏内容纹理及 DirectWrite 资源。

GPU 设备丢失（`DXGI_ERROR_DEVICE_REMOVED/RESET/HUNG`）时整条管线重建，布局/弹簧状态来自 core，位图从 CPU 侧 `Arc<DecodedImage>` 重新上传，渲染层无独占状态。

## 窗口与输入

- 单实例单 **Island**：按主显示器、光标或前台窗口选择唯一目标显示器。**Dock** 停靠在其顶部居中，**Detached Blob** 依据 Placement 在同一显示器的工作区重排。
- 渲染窗口覆盖目标显示器整个显示器区域（贴近任务栏的阴影不被裁切），输入窗口覆盖工作区（[ADR-0010](adr/0010-seamless-multi-segment-fusion.md) 修订 ADR-0006 的尺寸）。输入窗只包含可交互 Blob、它们之间的液桥和菜单。拖动期间输入窗持有 `SetCapture`，不逐帧更新区域，`WM_CAPTURECHANGED` 视为在当前位置松手。
- **命中测试是第一号技术风险**：DirectComposition 窗口的透明像素默认仍拦截鼠标；同时 Win32 中 `WS_EX_TRANSPARENT` **只有配合 `WS_EX_LAYERED` 才能跨进程点击穿透**，且穿透后窗口收不到 `WM_MOUSEMOVE`（因此“按光标位置切换穿透样式”要么轮询要么常驻全局钩子，直接淘汰）。Phase 0 的 spike 在以下两个可行方案中实测并选定一个，结论写成 ADR-0006：
  - **方案 A（首选验证）：渲染窗口与输入窗口分离**。渲染窗口固定为“最大 Expanded + 48 DIP 阴影出血区”（尺寸已由 ADR-0010 修订为覆盖显示器），带 `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT`，整窗永久穿透、阴影永不被裁切；另建一个不可见的 `WS_POPUP` 输入窗口（`WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP`），矩形随活跃 Blob 并集包围盒更新（现覆盖工作区并以区域并集限定）并转发鼠标消息，core 内再按精确 SDF（`d ≤ 0`）判定悬停/按下/点击语义。
  - **方案 B：单窗口 `SetWindowRgn`**。按活跃 Blob 包围盒更新窗口区域（spike 需实测 Win11 下 `SetWindowRgn` 是否裁切 DComp 48 DIP 阴影出血区，以及形变期更新频率的 DWM 同步开销）。
- Phase 0 采用方案 A（历史对照数据与复测命令见 [ADR-0006](adr/0006-split-render-and-input-windows.md)）。运动与静止均按物理像素中心的 SDF 设置输入区域。退场 Blob 及其液桥只参与绘制，从收起首帧起交还外圈点击。按簇缓存命中轮廓，亚像素变化未改变该簇的像素区域时复用已安装的区域。
- `Hidden` 态：收起弹簧静止后直接 `ShowWindow(SW_HIDE)`，唤醒前 `ShowWindow(SW_SHOWNA)`。
- Expanded 打开时，专用线程安装 `WH_MOUSE_LL` 并订阅外部 WinEvent。移动消息合并，鼠标按下与窗口交互分别投递，收起时一并卸载钩子。只接受可见外部窗口自身的事件，菜单还可由其菜单或系统菜单对象报告。捕获、移动尺寸和菜单事件的窗口进程必须与光标下根窗口的进程相同。前台激活要求顶层窗口，两者进程不同时再核对当前前台窗口。
- UI 线程按当帧轮廓和该点的实际窗口判定岛内外。岛外鼠标按下立即收起。用户展开的 Activity 在阅读保护区内会忽略窗口交互，保护区包括锚点与展开体的容错框，以及指针尚未移开时的原点击点。展开中的 Alert 仅响应与光标下进程相关的激活、捕获或移动尺寸，菜单事件保留 Alert 的停留期限。
- 只在输入窗内移动、按下或滚动时订阅一次 `TME_LEAVE`。释放捕获、区域变化或收到 `WM_MOUSELEAVE` 后复核当前光标；此时 `WindowFromPoint` 命中不代表鼠标已进入，立即重挂可能使离开消息循环投递。没有跟踪时普通胶囊清除悬停，用户展开的 Activity 和层叠通知合并 `EVENT_OBJECT_LOCATIONCHANGE` 的 `OBJID_CURSOR` 事件，覆盖低级钩子未收到移动的阅读保护区。指针静止时不轮询。越出容错框后只等待 `450 ms` 收起期限，到期复核一次。
- Island 的指针交互和自绘紧凑菜单不激活窗口（`MA_NOACTIVATE`）。显式全局快捷键进入键盘导航，`Esc` 归还前台焦点，`Ctrl+,` 或应用键向偏好窗口交接焦点。快捷键注册由 Island 消息泵确认，改绑冲突时保留已生效的绑定。
- Per-Monitor-V2 DPI；处理 `WM_DPICHANGED`、`WM_DISPLAYCHANGE`、显示器热插拔、`TaskbarCreated`（Explorer 重启）、睡眠唤醒。
- **事件驱动全屏检测**（零轮询）：通过 `SetWinEventHook`（`EVENT_SYSTEM_FOREGROUND`、`EVENT_OBJECT_LOCATIONCHANGE`）与 AppBar 通知 `ABN_FULLSCREENAPP` 触发检查，事件到达时判定前台窗口是否完全覆盖目标显示器并核对 `SHQueryUserNotificationState`。

## Activity、Alert 与 Arbiter

显示模型见 [ADR-0008](adr/0008-display-model-channels-attached-expansion.md)。插件发出的命令：

- `HostCommand::Upsert(ActivitySnapshot)` / `HostCommand::End(id)`：快照包含所属 Channel、Priority 和四份 View，即 `compact_leading`、`compact_trailing`、`minimal`、`expanded`（含 `size` 档位与四个 Slot）。
- `HostCommand::Alert(AlertSnapshot)` / `HostCommand::Dismiss(id)`：Alert 带所属 Channel、`duration`、`ttl` 和 View。

宿主在 UI 线程向插件回传 `PluginEvent::AlertEnded(id, reason)`。

Arbiter 是 core 中的纯函数：`(Activity 集合, Alert 队列, Channel 用户策略, Detached 分组集合, 用户交互状态, 系统上下文) → 锚点层与展开层的决策`。

- **Channel 策略**：插件在 Header 中声明 Channel 及其默认值，用户在 `config.toml` 中覆盖。Activity Channel 的常驻程度为 `always`、`on_demand` 或 `off`；Alert Channel 有打扰等级 `peek` / `banner` / `prominent`、`enabled` 和 `break_fullscreen`。
- **锚点层（单胶囊无缝多单元，[ADR-0010](adr/0010-seamless-multi-segment-fusion.md)）**：取消一左一右分裂的独立 Minimal Blob。**Dock** 以**单条连续纯黑胶囊**（宽度上限放宽为 `max(320, work_area_width - 288) DIP`）无缝并排承载全部未脱离的可见**单元（Segment）**，平时单元间纯黑留白不画分割线，悬停某单元时浮现同心浅底；仅当完整单元总宽超过上限时，低 Priority 非悬停单元在同一胶囊内部收窄为 `22 × 22` 同舱 `Minimal` 单元（悬停时原地横向舒展）。`peek` Alert 作为临时首单元无缝滑入 Dock `1.5 s`；`on_demand` Activity 共用一个由 Arbiter 管理的临时单元。全空时为 Idle。
- **展开层（全局最多一个展开体）**：抢占顺序为 `prominent` > 用户展开 > `banner`，同级先进先出。单击某单元时，展开体对准**该单元水平中心**以液桥附着在锚点下方；同一 Activity 内同一元素在该单元与展开体之间迁移，胶囊内其余单元留在原位照常实时更新。所有 Alert 都附着在 Dock 上。
- **Alert 时序**：同 `id` 原地更新。`peek` 停留 `1.5 s`。`banner` 停留 `3 s`，悬停暂停，移出后保底剩余 `450 ms`；排队超过 `ttl` 作废。`prominent` 等待用户操作，最长 `30 s`。Alert 结束不降级为常驻 Activity。Hidden 期间 Alert 丢弃并回传 `suppressed`；用户开启 `break_fullscreen` 的 `prominent` Channel 例外。
- **全桌面对等 Detached Blob**：Dock 与桌面任意位置的 Detached Blob 均可无缝容纳 `1..N` 个单元。左键拖多单元胶囊内某单元将该 Activity 单独液态撕出；左键拖单单元 Detached Blob 或右键/`Alt`+左键拖任意 Detached Blob 整条平移。拖动靠近 Dock **或桌面任意另一个静止 Detached Blob** 均拉出 `smooth-min` 液桥，松手按落点插槽无缝合为单条连续胶囊。Alert 不可拖动。几何与时序见视觉规格 2.6 节。
- **Placement**：按 Detached Blob 分组持久化工作区归一化坐标 `(fx, fy)` 及其内部有序 `ActivityId` 列表，由持久化线程读写 `%LOCALAPPDATA%\Island\state\placement.toml`。每次松手或融合时立即写入一次，UI 线程只投递消息。带 Placement 的分组再次出现时，自 Dock 液态分离并飞向该位置；合入 Dock 即清除其脱离 Placement。
- **交互**：单击单元定点附着展开，再次单击已展开单元、点击外部或移出后收起，单击同胶囊另一单元水平切换展开。单击 Idle、Dock 滚轮、层叠通知与隐藏 Idle 时的聚焦快捷键共用按需候选和顺序。Dock 三点复用唯一的用户展开体；背弧在同一 SDF 合成中绘制，不占用额外 Blob，也不参与命中。仅点前景时按 `ActivityId` 切换 Compact，不发布 Alert 或写回策略。入口与归还时序见[视觉规格 §3.1](design/visual-and-motion.md#31-dock-按需唤出与层叠通知)。
- 配置可覆盖插件 Priority，并按 Channel 调整常驻程度与打扰等级。

## 插件运行时

详见 [PLUGIN_API.md](PLUGIN_API.md)。架构层面的要点：

- **LuaJIT 动态链接与统一 CRT**：`island.exe`、`lua51.dll` 与插件 C 模块统一使用动态 UCRT（`/MD`）并共享同一份 `lua51.dll`，防止双 Lua 运行时或跨模块 `FILE*` 崩溃（[ADR-0002](adr/0002-luajit-dynamic-lua51-dll.md)）。
- **发现与隔离目录**：忽略 `.` 开头的子目录（宿主在 `plugins/.island/island.d.lua` 释放并按宿主版本覆盖类型定义）以及无 `==IslandPlugin==` Header 的 `.lua` 文件（记 `warn` 日志）。
- **无条件信任**：VM 用 `Lua::unsafe_new_with(StdLib::ALL, …)` 创建，`ffi`、`debug`、`io`、`os`、`package.loadlib` 全开；不做沙箱、不做权限弹窗（[ADR-0003](adr/0003-trusted-in-process-plugins.md)）。
- **整目录 DLL 影子拷贝**：Windows 锁定已加载的 DLL。每次加载/重载某代（generation）插件前，宿主确认文件无链接器写锁（防抖 150 ms 后若被占用则短暂重试至多 500 ms），将插件目录内全部 `*.dll` 按相对路径复制到 `%LOCALAPPDATA%\Island\shadow\<plugin>\<gen>\`，用 `AddDllDirectory` / `LOAD_WITH_ALTERED_SEARCH_PATH` 注册依赖搜索目录，并将 `package.cpath`（`require` C 模块）与 `island.native()` 统一指向该影子目录，保证主模块及其附属 DLL 均可边运行边重编译。`package.cpath` 末尾追加宿主 `lib\` 目录以加载官方库，插件目录内同名模块优先。
- **健壮性代替安全性**：
  - 普通 Lua 错误只终止该次回调，记日志并在 Island 上给出一次性 Alert（保留的 `host` Channel，banner），插件继续运行；但在 Windows x64 下被 LuaJIT `pcall` 捕获的原生 `"C++ exception"` 说明 C++ 状态可能已损坏，宿主将其视为致命错误并停用该代插件。
  - **无分配崩溃归因**：异常处理程序使用预先打开的状态文件句柄（零堆分配），优先用 `GetModuleHandleExW(FROM_ADDRESS)` 反查故障指令地址所属模块——若路径落在 `shadow\<plugin>\` 下则直接归因给该插件（因此**原生模块自建后台线程**上的崩溃也能准确归因），否则回退查固定容量的 `线程 ID → 插件 ID` 表。
  - **Safe Mode**：启动期按序记录每个插件的初始化状态位，健康运行 5 秒后清除；下次启动（用户重开、自启或运行满 60 秒后的 `RegisterApplicationRestart`）若发现残留初始化标记或崩溃归因记录，自动停用肇事插件并发 Alert 告知，不会连坐其他插件。
  - **看门狗与卡死放弃**：库在阻塞等待期间（如 `island.http`、`island.process`，自带超时）通过 `island.h` 的 `busy_begin/busy_end` 暂停该插件的 CPU 看门狗；若插件在纯 Lua/FFI 中卡死超过 2 秒未回到消息泵，记日志并发一次性宿主提示（不影响 UI 帧率）。由于 LuaJIT JIT trace 无法从外部安全打断、强杀线程会破坏进程锁，当热重载/卸载等待 `on_unload` 与线程退出超过 1 秒时，宿主将该代标记为失效、丢弃其通道并**放弃（泄漏）该卡死线程与 VM**（绝不跨线程调用 `lua_close`，其影子目录留到进程退出后再清理），随即在新线程启动新一代。正常退出则按 `on_unload` → 插件线程内 `lua_close` → 线程结束 → 删除旧代影子目录执行。
- **无闪烁热重载**：热重载时旧代已发布的 Activity 保留 1 秒宽限期，新一代在 1 秒内发出同 `id` 快照即原地平滑过渡；超时未重发的 Activity 自动结束。

## 官方库（业务能力在内核之外）

宿主是微内核（[ADR-0009](adr/0009-microkernel-host.md)）：内核只提供与业务无关的机制和内核 API。业务能力由随宿主分发的**官方库**提供。官方库是 Rust `cdylib` 编译的 Lua C 模块，放在宿主目录 `lib\` 下，插件用 `require` 加载。它们只用公开契约（`lua51.dll` 的 Lua C API 与 `island.h`）：在自己的线程上订阅系统事件，再经 `island_post()` 投递给插件线程。第三方可以用同样的方式写出同等地位的库。

| 库 | 层 | 来源 | 备注 |
|---|---|---|---|
| `island.http` | 标准库 | WinHTTP | 同步请求，默认超时 10 s，阻塞期间调用 `busy_begin/end` 暂停看门狗 |
| `island.process` | 标准库 | `CreateProcessW` | 无控制台窗口，代替 `os.execute` |
| `island.utf8` | 标准库 | 纯 Lua / C | LuaJIT 无内置 `utf8` |
| `island.media` | 官方原生库 | `GlobalSystemMediaTransportControlsSessionManager` | 正在播放、封面、进度、控制 |
| `island.power` | 官方原生库 | `Windows.System.Power` / `GetSystemPowerStatus` | 电量、充电 |
| `island.devices` | 官方原生库 | `DeviceWatcher`（蓝牙/音频端点） | 连接/断开 |
| `island.notifications` | 官方原生库 | `UserNotificationListener` | **需要包身份**（sparse package），推迟到 Phase 5 |

其余一切（麦克风/摄像头占用、CPU、窗口事件、键盘状态……）由插件用 FFI 或原生模块自行实现。内核 crate 不依赖任何业务 WinRT 命名空间。

## 配置与目录

| 路径 | 内容 |
|---|---|
| `%APPDATA%\Island\config.toml` | 全局设置、`[plugins.<id>]`（`enabled`/`priority`）、`[plugins.<id>.channels.<channel>]` Channel 策略覆盖与 `[plugins.<id>.settings]` 设置覆盖、额外插件目录 |
| `%APPDATA%\Island\plugins\` | 默认插件目录 |
| `%LOCALAPPDATA%\Island\logs\` | 日志、崩溃记录 |
| `%LOCALAPPDATA%\Island\state\` | Safe Mode 标记、`placement.toml`（Detached Blob 的 Placement）、`credential-cleanup.toml`（正常退出时尚待清理的凭据槽与版本）及最近自报 Priority 等运行态缓存 |
| `%LOCALAPPDATA%\Island\shadow\` | 原生 DLL 影子拷贝 |
| Windows 凭据库（CredMan / DPAPI） | 宿主 `island.secrets` 按插件 `@id` 隔离托管的敏感凭据（API Key / Token），绝不明文写入 `config.toml` |

## Island 插件与偏好

- 托盘、紧凑菜单、宿主诊断 Alert、键盘导航和二次启动都向同一窗口投递打开目标。首次打开才创建独立 GPUI 消息泵与后台服务。GPUI 负责窗口、控件、输入、裁剪和焦点；关窗释放服务订阅、偏好会话和图形资源。
- 后台服务同时等待命令、诊断、选中插件的页面和预览事件。快照携带已处理的末条命令序号；托管 Settings 每键只保留最新的待确认值，避免旧快照覆盖连续编辑。诊断生产者只置位，读者按需构建快照；页面和预览回包共享 `Arc<[Plugin]>`。扫描未完成或有发现错误时禁止清理 Placement。离线 `@icon` 在服务线程复用 WIC 解码。
- 全局渠道、全屏穿透计数及总览只纳入正在运行的插件（含告警）；离线治理保留在插件详情。可见卡片在原 VM 线程独立请求 `preview`，无需挂载插件偏好页。后台服务通过独立 Stage 与桌面 SDF 渲染并读回静态快照；手动试发另行请求并交给桌面 Arbiter。
- 偏好窗口打开且静止时要求 0 新增绘制，单独计量官方 Windows 后端的垂直同步唤醒。关窗释放后端，桌面 Island 的空闲预算和零唤醒约束照常执行。
- 紧凑菜单和窗口共用后台配置写入器。宿主策略重扫叠加已接受的未落盘编辑；普通 Settings 按 `120 ms` 节流推送，插件处理后才刷新预览，`400 ms` 防抖保注释差分写盘。外部编辑触发重扫，语法错时保留上次有效值并锁定写回。
- `p.subview` 草稿只在显式 `ctx.config.commit` 时合并校验，凭据与 TOML 分流，文件发布失败时恢复凭据。删除的 `5 s` 撤销期由写入线程管理，独立于偏好窗口。清理失败等下次成功重扫再试；正常退出仅结转插件 ID、槽名、凭据版本和期限，下次启动取得 Header 后再复核。详见 [两层契约](adr/0011-plugin-preferences-two-tier-contract.md)、[GPUI 窗口](adr/0013-gpui-preferences-window.md) 与 [交互规范](design/preferences-and-plugins.md)。

## 测试策略

| 层 | 方式 |
|---|---|
| `island-core` | 单元测试 + 属性测试（弹簧收敛且可打断续接、布局不越出 Slot、Arbiter 决策确定、两层仲裁与 Alert 抢占、迁移身份匹配、拖动脱离/融合阈值与 Placement 钳制、静止 Blob 互不重叠）；布局结果用 `insta` 快照 |
| `island-script` | 无头集成测试：加载 `tests/fixtures/plugins/*`，断言产出的 `HostCommand` 序列；覆盖错误恢复、热重载、Safe Mode |
| `island-win` | 离屏渲染到 WIC 位图做黄金图比对（容差比较）；外形 SDF 与文本基线必测 |
| 整机 | [docs/qa-checklist.md](qa-checklist.md) 手工清单：多显示器、DPI 切换、全屏、睡眠唤醒、Explorer 重启、设备丢失 |
