# 宿主是微内核：业务能力移出内核

宿主内核只提供与具体业务无关的机制：
- Island 外形、弹簧与液态融合；Detached Blob 与 Placement。
- View 布局、绘制与内容 Transition。
- Arbiter、Channel 用户策略与系统上下文（Hidden、降低动态效果）。
- 插件运行时：发现、Header 与 Channel 解析、每插件线程与 VM、热重载、看门狗、Safe Mode、影子拷贝。
- 输入路由与事件回传。

电池、媒体、设备、通知等业务能力不进内核。

## 三层能力

| 层 | 内容 | 形式 | 版本 |
|---|---|---|---|
| **内核 API** | `island.activity` `island.alert` `island.ui` `island.on` `island.after/every` `island.wait` `island.log` `island.settings` `island.native*` | 宿主内建的 `island` 全局表 | Header `@api` |
| **标准库** | `island.http` `island.process` `island.utf8` | 随宿主分发的官方 Lua C 模块，`require "island.http"` | 各自独立版本 |
| **官方原生库** | `island.media` `island.power` `island.devices` `island.notifications` | 随宿主分发的官方 Lua C 模块，Rust `cdylib`，链接同一份 `lua51.dll` | 各自独立版本 |

标准库和官方原生库只用公开契约：Lua C API（`lua51.dll`）和 `island.h`。它们在自己的线程上订阅 WinRT 等系统事件，再通过 `island_post()` 投递给插件线程，第三方可以写出同等能力的库。官方库放在宿主目录的 `lib\` 下，`package.cpath` 默认包含该目录；插件目录内的同名模块优先。

- **获取宿主句柄**：库在 `luaopen_*` 中从全局 `island` 表调用 `native_api()` / `native_handle()`，取得 `IslandApi*` 与当前插件的 `IslandPlugin`。
- **生命周期**：库把自建线程挂在模块 userdata 上，在其 `__gc` 中停止并 join 线程。插件线程内的 `lua_close` 会先触发 `__gc`，再卸载 DLL。
- **数据交付**：库只通过 Lua 值和 `island_post()` 的字节串向插件交付数据。封面等图像以字节串交付，由插件以 `ui.image { bytes = s }` 在插件线程解码，内核不认识任何业务句柄类型。

`island.h` 追加 `busy_begin` / `busy_end`，并将 `ISLAND_ABI_VERSION` 递增到 `2`。库在阻塞等待期间调用它们，暂停该插件线程的 CPU 看门狗，替代原来由宿主内建 `island.http` 实现的特殊豁免。

## Considered Options

- **宿主内建服务线程（原方案）**：每接入一个 Windows 新 API，内核就要膨胀；第三方也无法以同等地位扩展。
- **全部交给插件用 FFI 自行实现**：WinRT 的异步、COM 激活与事件用 FFI 写很痛苦，每个插件都会重复造轮子。

## Consequences

- ARCHITECTURE「服务」一节改为「官方库」。Phase 3 的交付物变为 workspace 内的 `cdylib` 库加官方插件。
- 内核 crate 不依赖 `Windows.Media.*`、`Windows.Devices.*`、`Windows.System.Power`。这些依赖只出现在各官方库 crate 中。
- 媒体封面等图像由库以字节串交给插件，插件线程再经 `ui.image` 解码，UI 线程不变量不受影响。
- `island.notifications` 仍需要进程具备包身份（sparse package）。它属于官方库，但依赖 Phase 4 的签名与注册。
