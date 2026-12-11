# 路线图

每个阶段以**退出条件**结束：全部满足才进入下一阶段。阶段内的功能各自开 worktree 开发，并经独立 QA 验收。

## Phase 0 — 曳光弹（技术风险前置）

目标：用最少代码打穿“窗口 → 外形 → 弹簧 → 输入”整条链路，暴露最难的 Windows 问题。

- Cargo workspace 与四个 crate 骨架；固定 `third_party/luajit` 子模块，配置 `.cargo/config.toml`（`LUA_INC`/`LUA_LIB`/`LUA_LIB_NAME=lua51`/`LUA_LINK=dylib`）与延迟加载/输出拷贝，使 `cargo test --workspace` 开箱通过（尚不接入插件运行时）。
- 置顶、不激活、逐像素透明的 DirectComposition 窗口（仅支持 Win11 22000+），位于主显示器顶部居中。
- D3D11 SDF 胶囊；点击后用弹簧在 compact ↔ expanded 两个尺寸间变形，可中途打断。
- 命中测试 spike：实测对比 ARCHITECTURE「窗口与输入」中的双窗口分离方案与单窗口 `SetWindowRgn` 方案（检验 48 DIP 阴影出血区裁剪与 DWM 同步开销），选定后写 ADR-0006。
- 帧统计覆盖层（帧时间、是否丢帧）。

退出条件：

- [ ] 144 Hz 显示器上变形全程无丢帧（PresentMon 证据），连续快速点击时动画从当前速度续接。
- [ ] Island 外形以外的区域点击穿透到下方窗口；外形内可点击；不抢焦点。
- [ ] 空闲 10 分钟 CPU < 0.1%、0 帧。
- [ ] 100% / 150% / 200% DPI 下尺寸正确，拖到另一显示器后正确重建。

## Phase 1 — 核心体验

- `island-core`：View 树、栈布局、`TextMeasurer`、Key 差分、内容过渡（numeric / blur / fade）、迁移身份匹配。
- 显示模型（[ADR-0008](adr/0008-display-model-channels-attached-expansion.md)）：Activity / Alert 模型、Channel 用户策略、两层 Arbiter（锚点层 / 展开层、peek / banner / prominent 抢占与排队）；compact / 同舱 minimal / expanded（S/M/L/XL）全部 Presentation；锚点 + 定点附着展开体与液态迁移。
- 无缝多单元融合与全桌面液桥（[ADR-0010](adr/0010-seamless-multi-segment-fusion.md)）：单条连续纯黑胶囊无缝承载 `1..N` 个单元（宽裕上限 `work_w - 288`、纯黑留白零分割线、悬停同心浅底、超限同舱精简与悬停舒展）；左键撕出单 Activity、右键/`Alt`+左键整条平移 Detached Blob、桌面任意两个胶囊间靠近拉桥与无缝合体；按分组持久化有序 Placement（持久化线程）；覆盖显示器的渲染窗口、覆盖工作区的输入窗口与按簇交换链，实测回填 ADR-0010。
- DirectWrite 文本、图像、Fluent 图标字形、进度与环。
- 用 Rust 硬编码的假 Activity 与假 Alert（含各打扰等级与 Channel 策略组合）驱动全部状态（尚无插件）。

退出条件：视觉规格中的每一条状态转场（含 2.6 拖动脱离与融合、2.7 附着展开与迁移、2.8 Alert 等级；全屏相关条目以模拟 Hidden 上下文验证）都可复现，且与规格数值一致（设计 + QA 共同验收）；core 测试覆盖弹簧、布局、两层仲裁与抢占、迁移身份匹配、液桥状态与 Placement 钳制；16 个 Detached Blob 同时运动时 UI 线程 p99 < 2 ms，全部静止后 0 帧。

## Phase 2 — 插件运行时

- 插件发现（跳过 `.island/` 与无 Header 文件）与 Header / Settings / Channels 解析；每插件 VM + 带 Win32 消息泵线程；Lua 表 → View 转换；有界合并通道；`config.toml` 的 Channel 策略覆盖与热重载。
- 内核 API：`island.activity`、`island.alert`（`on_end` 结局回传）、事件回传（最新 View 按钮回调、`presentation` 变化）、定时器、`island.wait`、日志。标准库 `island.http`、`island.process`、`island.utf8` 作为 workspace 内 `cdylib` 官方库交付（[ADR-0009](adr/0009-microkernel-host.md)）。
- 无闪烁热重载（1 s Activity 宽限期）、Safe Mode、CPU 看门狗与卡死线程放弃策略、无分配模块地址崩溃归因。
- 整目录 `*.dll` 影子拷贝（同时覆盖 `require` C 模块与 `island.native`）、`island.h`（ABI 2，含 `busy_begin/end`）、FFI 与 Lua C 模块（workspace 内 `cdylib` 测试夹具）各一个示例。
- `sdk/lua/island.d.lua`、`sdk/lib/lua51.lib` 与自动释放 `plugins/.luarc.json` + `plugins/.island/island.d.lua`。

退出条件：番茄钟示例原样可跑；故意写死循环 / 抛错 / 原生崩溃的三个夹具插件分别被看门狗、错误恢复、Safe Mode 正确处理（无头集成测试覆盖）；改动插件文件后 ≤ 300 ms 生效。

## Phase 3 — 官方库与官方插件

- 官方原生库（Rust `cdylib` Lua C 模块，只用公开契约）：`island.media`、`island.power`、`island.devices`。
- 官方插件：正在播放、充电/电量（含 peek / banner / prominent 三类 Channel）、计时器、设备连接 Alert、麦克风/摄像头占用（纯 FFI 实现，作为示范）。

退出条件：每个官方库与官方插件只用公开契约实现（不得调用宿主内部接口）；内核 crate 的依赖树中不出现 `Windows.Media.*`、`Windows.Devices.*`、`Windows.System.Power`。

## Phase 4 — 打磨

- 托盘菜单、开机自启、单实例（二次启动前置 `Island 插件与偏好`）、事件驱动全屏隐藏、降低动态效果（三态策略：默认跟随系统 / 始终降低动态 / 始终完整动效，复用快响应临界阻尼弹簧）。
- 延后交互与可访问性：多显示器策略（主屏 / 跟随光标 / 跟随前台窗口）、自绘右键紧凑菜单、全局快捷键（默认 `Win+Alt+I`，支持可选改绑与冲突检测）键盘焦点环导航、Windows 高对比度系统色映射。
- `Island 插件与偏好`（[ADR-0011](adr/0011-plugin-preferences-two-tier-contract.md)、[ADR-0012](adr/0012-native-d2d-preferences-window.md)、[preferences-and-plugins.md](design/preferences-and-plugins.md)）：独立按需 Win11 窗口（纯原生 Win32 Mica + D2D/DirectWrite/DComp 自绘与原生 `EDIT` 混合，呼出即建、关窗即毁）；跨插件类手机式 Channel 打扰治理与全屏穿透白名单、Dock 镜面拖拽 Priority 编排与 Detached Blob 归位、6 种插件运行/健康诊断与 Safe Mode 自愈；两层微内核偏好契约（Header 显式 `==Settings==`/`==Channels==` 声明 + 运行期按需 `island.preferences` / `island.prefs` 声明式高阶页面 + 宿主原生 `island.secrets` 本机加密凭据库 + `island.preview` 运行态真实业务视图预览，不做宿主合成兜底）；即时生效、防抖保注释差分写回与单项 `↺` 复原，并同步 5 个官方插件、`sdk/examples/` 示例与 LuaLS 契约。

退出条件：[qa-checklist.md](qa-checklist.md) 全部通过；通过 `Island 插件与偏好` 与直接编辑 `config.toml` 均能热生效且保持一致；关窗后 Island 空闲仍满足 0 帧与内存预算。

## Phase 5 — 分发

- 分发与信任链：统一动态 UCRT（`/MD`）及 VC++ 运行库检查/随附；便携 zip（`island.exe` + `lua51.dll`）与可选安装器；**代码签名**（降低 `WH_MOUSE_LL` + 动态加载 DLL + 全局热键引发的 SmartScreen / 杀软误报）。
- 可选：基于已签名证书注册 sparse package 获取包身份，解锁 `island.notifications`。

退出条件：便携 zip 与可选安装器在干净 Windows 11 环境中开箱运行、签名校验通过且无缺运行库报错（若启用 sparse package，包身份注册与 `island.notifications` 验证通过）。

## 暂不做

插件市场、内置编辑器/编译器、跨平台、Island 内文本输入、插件自定义着色器（候选：信任模型下可开放 HLSL 节点，待核心稳定后评估）。
