# 宿主是微内核：业务能力移出内核

宿主内核只提供与具体业务无关的机制：
- Island 外形、弹簧与液态融合；Detached Blob 与 Placement。
- View 布局、绘制与内容 Transition。
- Arbiter、Channel 用户策略与系统上下文（Hidden、降低动态效果）。
- 插件运行时：发现、Header 与 Channel 解析、每插件线程与 VM、热重载、看门狗、Safe Mode、影子拷贝。
- 输入路由与事件回传。

事件订阅、数据聚合、状态判断与动作执行归插件及其库。作者在 Slot 中自由组织 View；可选的 [island.presentation](../../sdk/lua/island/presentation.lua) 只用公开的 `island.ui` 组装普通 View，不参与仲裁。内核不推断业务意图，不改写作者选色或补造呈现。

## 三层能力

| 层 | 内容 | 形式 | 版本 |
|---|---|---|---|
| **内核 API** | [发布、View、事件、偏好与原生桥接](../PLUGIN_API.md#内核-api-与官方库) | 宿主内建的 `island` 全局表 | Header `@api` |
| **标准库** | `island.http` `island.process` `island.utf8` | 随宿主分发的官方 Lua C 模块，`require "island.http"` | 各自独立版本 |
| **官方原生库** | `island.media` `island.power` `island.devices` | 随宿主分发的官方 Lua C 模块，Rust `cdylib`，链接同一份 `lua51.dll` | 各自独立版本 |

标准库和官方原生库只用公开契约：Lua C API（`lua51.dll`）和 `island.h`。官方库放在宿主目录的 `lib\` 下，`package.cpath` 默认包含该目录；插件目录内的同名模块优先。

- **获取宿主句柄**：库在 `luaopen_*` 中从全局 `island` 表调用 `native_api()` / `native_handle()`，取得 `IslandApi*` 与当前插件的 `IslandPlugin`。
- **生命周期**：库把自建线程挂在模块 userdata 上，在其 `__gc` 中停止并 join 线程。插件线程内的 `lua_close` 会先触发 `__gc`，再卸载 DLL。
- **数据交付**：库通过 Lua 值和 `IslandApi::post` 的字节串向插件交付数据。封面等图像以字节串交付，由插件以 `ui.image { bytes = s }` 在插件线程解码。

库在插件线程上阻塞等待时，配对调用 `busy_begin` / `busy_end` 暂停该线程的 CPU 看门狗。

## Considered Options

- **宿主内建服务线程（原方案）**：每接入一个 Windows 新 API，内核就要膨胀；第三方也无法以同等地位扩展。
- **全部交给插件用 FFI 自行实现**：WinRT 的异步、COM 激活与事件用 FFI 写很痛苦，每个插件都会重复造轮子。

## Consequences

- 内核 crate 不依赖 `Windows.Media.*`、`Windows.Devices.*`、`Windows.System.Power`。这些依赖只出现在各官方库 crate 中。
