# AGENTS.md

Island：仅面向 **Windows 11（Build 22000+）** 的单实例 Rust 桌面灵动岛；宿主驱动全部外形与弹簧动效，LuaJIT 插件无条件信任、直调 C/C++。

> **文档原则**：只保留全局不变量、渐进披露索引与硬性门禁。能用类型系统、`#![forbid]`、Clippy、依赖图或自动化测试拦截的约束，一律落为硬性工具检查，不在此堆砌文字叮嘱。

## 渐进披露（按触及域精读唯一真相源）

| 触及范围 | 必读真相源 |
|---|---|
| 所有代码、注释、提交信息 | [GLOSSARY.md](GLOSSARY.md)（严格统一术语） |
| 阶段目标与退出条件 | [docs/ROADMAP.md](docs/ROADMAP.md) |
| crate 分层、线程、帧循环、渲染、窗口/命中测试、插件运行时与 Windows 陷阱 | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) |
| 尺寸（DIP）、颜色、字号、弹簧参数、状态转场、交互时序 | [docs/design/visual-and-motion.md](docs/design/visual-and-motion.md)（禁止在代码里自造数值） |
| 插件自由排版、可选呈现令牌与动作语义 | [docs/design/plugin-presentation.md](docs/design/plugin-presentation.md) · [sdk/lua/island/presentation.lua](sdk/lua/island/presentation.lua) |
| `Island 插件与偏好` 信息架构、两层偏好契约、视觉 Token 与交互规范 | [docs/design/preferences-and-plugins.md](docs/design/preferences-and-plugins.md) |
| 插件 Lua 签名 / C ABI / 概念与示例 | [sdk/lua/island.d.lua](sdk/lua/island.d.lua) · [sdk/include/island.h](sdk/include/island.h) · [docs/PLUGIN_API.md](docs/PLUGIN_API.md) |
| 既有技术选型（推翻须写新 ADR 并删旧文件） | [docs/adr/](docs/adr/) |
| Windows 桌面环境手工验收 | [docs/qa-checklist.md](docs/qa-checklist.md) 中关联条目 |

## 全局不变量（违反即缺陷）

1. **UI 线程只消费快照**：零 Lua、零文件/WIC 解码等阻塞 I/O、不等待插件线程，逐帧热路径零堆分配与日志格式化；图像须在插件线程经 `ui.image` 解码为 `Arc<DecodedImage>` 送入。
2. **单插件 = 单 LuaJIT VM = 单带 Win32 消息泵 OS 线程**：跨线程进入 Lua 的唯一入口是有界合并 `PluginEvent` 通道（原生线程经 `IslandApi::post`）；超时卡死旧代只放弃（泄漏），绝不跨线程 `lua_close` 或强杀线程。
3. **宿主拥有全部动画，空闲零帧零轮询**：全部可动属性（含降低动态效果）由宿主闭式解析弹簧驱动并支持打断速度续接，插件无逐帧 API；静止后 0 帧 0 唤醒（由 `desktop` 自检硬性断言），检测一律事件驱动，新增任何定时等待须在提交信息证明无法事件驱动。
4. **无条件信任 + 微内核边界**：插件不加权限检查、白名单或沙箱（[ADR-0003](docs/adr/0003-trusted-in-process-plugins.md)），靠线程隔离、看门狗、零分配崩溃归因与 Safe Mode 兜底；内核代码零具体业务分支，显示策略只认 Channel、Priority 与打扰等级（[ADR-0008](docs/adr/0008-display-model-channels-attached-expansion.md)、[ADR-0009](docs/adr/0009-microkernel-host.md)）。
5. **动态 `lua51.dll` 与契约同步**：`mlua` 仅启用 `luajit` 动态链接（`/MD`，禁 `vendored`，`Lua::unsafe_new_with` 创建 VM，[ADR-0002](docs/adr/0002-luajit-dynamic-lua51-dll.md)）。改 Lua 可见 API 须同提交同步 `sdk/lua/island.d.lua`、`docs/PLUGIN_API.md` 与示例；`island.h` 只追加字段并递增 `ISLAND_ABI_VERSION`。

## 机械约束与代码约定

- **分层与依赖方向**：`island → island-win, island-script → island-core`（`island-win` 与 `island-script` 互不依赖）；`island-core` 零外部依赖且 `#![forbid(unsafe_code)]`，core 坐标一律为 DIP（`f32`），仅在 `island-win` 绘制入口乘 DPI；`libs/*` 官方库零宿主 crate / `mlua` 依赖，只用 `lua51.dll` 与 `island.h`。新增外部依赖须在提交信息证明标准库与既有依赖无法满足。
- **FFI 与错误处理**：系统 API 只用 `windows` crate；`unsafe` 仅限 `island-win`、`island-script`、`libs/*` 的 FFI 边界，每块上方必写 `// SAFETY:`。库 crate 用 `thiserror`，`island` 二进制用 `anyhow`；非测试代码仅在逻辑不可达不变式处 `expect("原因")`。

## 硬性验证门禁（交付前必过并贴出结果）

首次检出先执行 `git submodule update --init -- third_party/luajit`（需 VS x64 C++ 工具与 Windows SDK；原地更换工具链后删 `target/<profile>/build/island-luajit`）。

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
cargo tree --locked --workspace -e normal --depth 1 --no-dedupe
# 核对：island-core 无任何依赖；island-win 与 island-script 互不依赖；libs/* 不依赖任何 island-* 或 mlua
```

按改动域附加硬证据：
- **渲染**：更新前后黄金图或实测截图。
- **动画 / 帧循环**：帧统计覆盖层或 PresentMon 数据（证明无丢帧、静止后 0 帧）。
- **插件运行时 / 官方库**：覆盖错误、超时或崩溃恢复路径的无头集成测试。

## 协作隔离

- 独立功能在独立 `git worktree` 中开发，一个 worktree 只做一件事。
- 落地后由未参与实现的 **QA / 审查角色**交叉验收（只读审查或只补测试与报告，不改业务代码）；视觉变更由**设计角色**对照视觉规格验收（只改规格文档，不改代码）。
