# AGENTS.md

Island：Rust 编写、仅支持 **Windows 11（Build 22000+）** 的单实例桌面灵动岛。Apple Dynamic Island 的外形与动效，LuaJIT 插件无条件信任、可直接调用 C/C++。阶段目标与退出条件见 [docs/ROADMAP.md](docs/ROADMAP.md)。

## 先读什么

| 你要做的事 | 先读 |
|---|---|
| 任何改动 | [GLOSSARY.md](GLOSSARY.md)：代码、注释、提交信息一律使用其中的术语 |
| 动 crate 边界、线程、帧循环、渲染、窗口、插件运行时 | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) |
| 动尺寸、颜色、字体、弹簧参数、状态转场、交互时序 | [docs/design/visual-and-motion.md](docs/design/visual-and-motion.md)：数值以它为准，代码里不发明新数值 |
| 动插件可见的 Lua API、Header、`island.h` | [docs/PLUGIN_API.md](docs/PLUGIN_API.md) |
| 想推翻一个技术选型 | [docs/adr/](docs/adr/)：先读对应 ADR；推翻需新写 ADR 并删除旧的 |
| 交付前验收 | [docs/qa-checklist.md](docs/qa-checklist.md) 中与改动相关的条目 |

## 不变量

违反任何一条都是缺陷，即使测试通过。

1. **UI 线程只消费快照**：它从不执行 Lua、从不做文件/图像解码等阻塞 I/O、从不等待插件线程；图像须在插件线程（经 `ui.image`）解码为 `Arc<DecodedImage>` 后随快照送入。
2. **一个插件 = 一个 LuaJIT VM = 一个带 Win32 消息泵的 OS 线程**。跨线程进入 Lua 的唯一入口是向该插件线程的有界合并通道投递 `PluginEvent`；超时卡死的旧代线程只放弃（泄漏），绝不跨线程调用 `lua_close` 或强杀线程。
3. **宿主拥有全部动画**：所有可动属性（含“降低动态效果”下的临界阻尼快弹簧）均由宿主闭式解析弹簧驱动，打断时从当前位置与速度续接；插件 API 不暴露逐帧驱动。
4. **空闲零帧零轮询**：`core.is_settled() == true` 时不渲染、不唤醒（集成测试断言静止后帧计数增量为 0）；系统状态检测一律走事件钩子，新增任何定时器都必须在提交信息中证明无法事件驱动。
5. **插件被无条件信任**：插件 API 里只加能力，不加权限检查、白名单或沙箱（[ADR-0003](docs/adr/0003-trusted-in-process-plugins.md)）。健壮性靠线程隔离、错误捕获、看门狗与 Safe Mode。
6. **LuaJIT 以 `lua51.dll` 动态链接**：mlua 只用 `luajit` 特性并以 dylib 链接（动态 UCRT `/MD`），保持 `vendored` 关闭；VM 用 `Lua::unsafe_new_with` 创建（[ADR-0002](docs/adr/0002-luajit-dynamic-lua51-dll.md)）。
7. **`island-core` 零 Windows 依赖**：可测试的逻辑都放这里，平台相关代码通过 trait 接缝注入；`cargo tree -p island-core -e normal -i windows` 必须为空。依赖方向：`island → island-win, island-script → island-core`。
8. **插件 API 是契约**：Phase 2 建立 `sdk/lua/island.d.lua` 后，改动 Lua 可见 API 须在同一提交内同步更新 `sdk/lua/island.d.lua`、概念文档 `docs/PLUGIN_API.md`（若涉及概念/示例）与至少一个示例；`island.h` 只追加字段并递增 `ISLAND_ABI_VERSION`。
9. **宿主是微内核**：内核只提供与业务无关的机制（外形、动画、布局、Arbiter、插件运行时、输入路由），代码里不出现具体业务（电池、媒体、设备……）的分支；业务能力一律是只用公开契约的官方库或插件（[ADR-0009](docs/adr/0009-microkernel-host.md)）。显示策略只认 Channel、Priority 与打扰等级（[ADR-0008](docs/adr/0008-display-model-channels-attached-expansion.md)）。

## 代码约定

- 只用 `windows` crate 访问系统 API。`unsafe` 仅出现在 `island-win` 与 `island-script` 的 FFI 边界，每个块上方写 `// SAFETY:` 说明前提。
- 库 crate 用 `thiserror` 定义错误，`island` 二进制用 `anyhow`。非测试代码只在真正不可能失败处 `expect("原因")`。
- 日志用 `tracing`；热路径（逐帧代码）里不分配、不格式化日志字符串，用 span 计时。
- 坐标在 core 中一律为 DIP（`f32`），只在 `island-win` 的绘制入口乘以 DPI 缩放。
- 新增依赖前确认标准库或现有依赖无法满足，并在提交信息中写明理由。

## 验证门槛

每次交付前全部通过，并在汇报中贴出结果：

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo tree -p island-core -e normal -i windows   # 必须无输出
```

Cargo 1.95 在所选依赖图完全没有 `windows` 时，反向查询的标准输出为空，并以退出码 101 报无匹配包。此时运行 `cargo tree -p island-core -e normal` 复核实际依赖；Phase 0 的正向树只有 `island-core` 自身。

- 动渲染：附更新前后的黄金图或截图。
- 动动画或帧循环：附帧统计覆盖层或 PresentMon 数据，证明无丢帧、空闲零帧。
- 动插件运行时：无头集成测试覆盖新行为，含出错路径。

首次检出后运行 `git submodule update --init -- third_party/luajit`（或以 `git clone --recurse-submodules` 克隆）。安装 Visual Studio 的 x64 C++ 工具和 Windows SDK 后，可直接在普通 PowerShell 运行 `cargo test --workspace`。

`crates/island-script/build.rs` 通过 `vswhere` 定位 `vcvars64.bat`，在当前 `OUT_DIR` 中用上游 `msvcbuild.bat` 的默认动态配置（`/MD`）构建固定的 LuaJIT v2.1。同一 profile 下的 Clippy 和测试按子模块版本、构建脚本和编译链接选项共用一对 `lua51.dll` 和 `lua51.lib`。`mlua-sys` 声明链接名，`island-script` 提供导入库搜索路径。构建脚本将 DLL 部署到可执行文件目录和 `deps` 测试目录，字节相同时跳过写入，无需设置 `PATH`。原地更换 MSVC 或 Windows SDK 后，清除该 profile 的 `build/island-luajit` 缓存以重新编译。

## 工作方式

- 独立功能在独立 git worktree 中开发，一个 worktree 只做一件事。
- 功能或 UI 落地后，由未参与实现的 QA 角色按验证门槛与 QA 清单交叉验收；QA 只写测试与报告，不改业务代码。
- 涉及视觉的改动由设计角色对照视觉规格验收；设计角色只改规格文档，不改代码。

## Windows 陷阱速查（详述均以 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) 为准）

动到相关代码前按项核对 ARCHITECTURE 对应章节：

- **点击穿透**（「窗口与输入」）：DComp 透明像素仍吃鼠标，且 `WS_EX_TRANSPARENT` 无 `WS_EX_LAYERED` 不生效；Hidden 态用 `ShowWindow(SW_HIDE)`。
- **零抢焦点与低级钩子**（「窗口与输入」）：常驻 `WS_EX_NOACTIVATE`；`WH_MOUSE_LL` 仅在 Expanded 期间挂在专用线程上，严禁阻塞回调。
- **内容裁剪与设备丢失**（「渲染管线」）：D2D 离屏纹理在 D3D11 SDF 着色器内按覆盖率遮罩合成；`DXGI_ERROR_DEVICE_REMOVED/RESET` 无状态整管线重建。
- **桌面事件**（「窗口与输入」）：处理 `TaskbarCreated` 重建托盘；全屏检测走 `SetWinEventHook` + `ABN_FULLSCREENAPP` 事件驱动。
- **FFI 回调与影子拷贝**（「插件运行时」与 [docs/PLUGIN_API.md](docs/PLUGIN_API.md)）：FFI 回调仅限本插件线程、调用方 `jit.off`、体内 `pcall`；跨线程用 `IslandApi::post`；插件目录全部 `*.dll` 整目录影子拷贝后再加载。
- **子进程与包身份**（「官方库」）：用 `require "island.process"` 代替闪黑框的 `os.execute`；`UserNotificationListener` 无 sparse package 包身份时直接报错，不做伪降级。
