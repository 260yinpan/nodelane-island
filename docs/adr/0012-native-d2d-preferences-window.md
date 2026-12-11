# Island 插件与偏好窗口：纯原生 Win32 Mica + D2D / DirectWrite / DComp 自绘与原生 EDIT 混合

[ADR-0011](0011-plugin-preferences-two-tier-contract.md) 与 [preferences-and-plugins.md](../design/preferences-and-plugins.md) 将 **`Island 插件与偏好`** 锁定为独立按需 Win11 窗口（呼出即建、关窗即毁），仅渲染 4 类约 18 个宿主策展 Fluent 构件与同源真纯黑 Island 实景预览。本 ADR 确定其底层 UI 渲染技术栈：继续贯彻 [ADR-0001](0001-windows-only-native-rendering.md) 的纯 Rust 原生路线，**复用既有 `windows` crate 与 `island-win` D3D11/D2D/DirectWrite/DirectComposition 管线自绘策展构件，并仅在文本编辑与只读长日志处混用原生 Win32 `EDIT` 子窗**。

## 核心决策

1. **零新增重依赖、零外部运行时、零额外子进程**：
   - 完全复用工作区已锁定的 `windows` crate、`island-core` 与 `island-win` 渲染能力，不引入浏览器内核、Windows App SDK（WinUI 3）或第二套跨平台 GPU UI 框架；
   - 保持单进程极速冷开窗（目标 `< 30 ms`）、开窗期极低内存增量、关窗即彻底释放句柄与图形资源，并与 Phase 5 的轻量化便携 zip 分发完全契合。
2. **独立按需 OS 线程与事件驱动消息泵**：
   - `Island 插件与偏好` 打开时在**独立按需 OS 线程**上创建顶级可激活 Win32 窗口并运行独立消息泵，与顶部 Island 的 `60–240 Hz` 合成器帧循环物理隔离；
   - 窗口静止时阻塞在消息泵（零空闲帧），仅在输入、外部配置热同步、插件快照到达或 `120–180 ms` 临界阻尼过渡期间重绘；关闭窗口时销毁全部 `HWND`、D2D/D3D11/DComp 资源与子 `EDIT` 句柄并退出线程，内存与帧数回零。
3. **Win11 原生 Mica、自定义融合顶栏与高对比度**：
   - 通过 `DwmSetWindowAttribute(DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_MAINWINDOW)` 启用 Win11 原生 Mica 背景（低版本或系统禁用透明效果时按规范回退纯色）；
   - 通过 `WM_NCCALCSIZE` 与 `WM_NCHITTEST` 实现 `40 DIP` 融合顶栏并保留 Win11 原生窗口圆角、系统三键与 Snap Layouts；
   - 监听 `WM_SETTINGCHANGE` 与 `WM_DPICHANGED`，实时响应深/浅系统外观、`SPI_GETHIGHCONTRAST` 系统语义色映射（关闭 Mica 与阴影）及 `100%–250%` Per-Monitor V2 DPI。
4. **文本编辑混用原生 Win32 `EDIT` 子窗（根治 IME 与复杂编辑痛点）**：
   - 凡需中文/多语言 IME 候选窗、光标选区、系统剪贴板、撤销或密码掩码的输入槽（`p.text`、`p.secret`、搜索框、`p.tags` 行内输入、数字编辑）与只读过滤日志框，采用无边框 `WS_CHILD` 原生 `EDIT`（`ES_AUTOHSCROLL` / `ES_PASSWORD` / `ES_READONLY | ES_MULTILINE`）；
   - 通过 `WM_CTLCOLOREDIT` 与 `WM_SETFONT` 同步深/浅/高对比度配色及 `Segoe UI Variable` / `Cascadia Mono` 字体；输入槽内部衬以不透明实心底色规避 DComp 透明层与 GDI 子窗混合伪影，外圆角边框、悬停态与底缘 `2 DIP` 聚焦强调线由 D2D 统一绘制；滚动或切换视图时同步裁剪、定位或隐藏/销毁子窗。
5. **零拷贝同源真纯黑 Island 实景预览（`p.island_preview` 与 Dock 镜面条）**：
   - 直接复用 `island-core` 布局/弹簧与 `island-win` 既有的 Direct2D/DirectWrite 内容管线 + D3D11 SDF 着色器（`blob.hlsl`），在窗口内舞台背板之上原生绘制 `L2`/`L_n` 连续曲率纯黑胶囊、`1px` 物理内切描边与双层解析阴影；
   - 预览像素、对比度护栏与物理曲线与屏幕顶部真实 Island 100% 同源，无需 PNG 编码或跨进程图传，且支持窗内实时弹簧反馈。
6. **严守既有 crate 分层与单向依赖**：
   - **`island-core`**（零 Windows 依赖、`#![forbid(unsafe_code)]`）：承载偏好页面抽象模型（显式 Schema 校验、两层页面快照树、约束与 Priority 最小差分算法、纯 DIP 流式/栅格布局与键盘焦点/命中状态机），可在任意平台用单元测试与快照测试覆盖；
   - **`island-win`**：承载按需偏好窗口线程、Win32 Mica 窗框、D2D/DirectWrite 18 个策展构件绘制、原生 `EDIT` 子窗桥接、系统高对比度/外观监听与同源 SDF 实景预览；
   - **`island-script`**：承载 Header 显式 Schema 解析、`island.preferences` / `island.prefs` / `island.preview` 会话桥接与宿主原生 `island.secrets`（Windows CredMan / DPAPI）；
   - **`island` 二进制**：组装 `island-win` 与 `island-script`，执行防抖保注释差分写回 `config.toml` 与事件路由；`island-win` 与 `island-script` 继续保持零互依赖。

## Considered Options

- **Win32 Mica 窗 + 按需销毁系统 Edge WebView2（封闭渲染器）**：Win11 自带运行库且 CSS 排版与前端生态迭代极快，但冷开窗约 `250–500 ms`、开窗期拉起 `msedgewebview2.exe` 子进程占 `60–110 MB`、引入双语言前端栈与离屏图传桥接，与 Island 纯 Rust 单进程轻量瞬开的定位相悖。
- **WinUI 3 / XAML Islands（Windows App SDK）**：原生 Fluent 2 外观最省心，但 Win11 未预装 Windows App Runtime（便携分发需随附 `100+ MB` 运行库），且 Rust 经 C++/WinRT 集成复杂、单进程重复开关存在已知生命周期泄漏风险。
- **第三方 Rust GUI 框架（GPUI / iced / egui / slint）**：引入上百个外部 crate 与第二套 GPU 渲染后端（wgpu/Skia），在 Win11 Mica、高对比度语义色、中文 IME、按需关窗彻底销毁与零拷贝复用 D3D11 SDF 着色器方面均不如直接复用 `island-win`。

## Consequences

- 需要在 `island-core` 与 `island-win` 中实现一套克制、聚焦这 18 个策展构件的轻 UI 层（流式/栅格布局、滚动视口、下拉浮层、集合拖拽排序、色盘与 `2 DIP` 键盘焦点环），不追求通用 UI 框架完备性，严控抽象复杂度。
- `island-core` 单元测试覆盖 Schema 校验、双键 `lte`/`gte` 约束、Priority 最小差分重排、布局几何与焦点环流转；`island-win` 补充偏好页关键视图与高对比度离屏黄金图比对及开关窗句柄/显存归零回归测试。
- 所有 `unsafe` 仍严格收敛在 `island-win` / `island-script` 的 FFI 边界并附 `// SAFETY:` 注释，保持零外部 UI 运行库依赖。
