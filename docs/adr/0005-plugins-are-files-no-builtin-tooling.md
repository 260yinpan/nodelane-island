# 插件就是磁盘上的文件：外部编辑器 + 热重载，不内置编辑器或编译器

插件是插件目录中的一个 `.lua` 文件或一个含 `init.lua` 的文件夹，元数据写在源码顶部的 Header 注释块里（借鉴 Windhawk 的 `==WindhawkMod==`）。开发体验由“用任意编辑器保存 → 宿主热重载 → 立即在 Island 上看到效果”加上 `sdk/lua/island.d.lua` 的 LuaLS 补全构成。C/C++ 能力通过两条路径获得：LuaJIT FFI 调用任意 C ABI DLL，或标准 Lua C 模块（`require`）；两者都使用作者自行预编译的 DLL。

## Considered Options

- **像 Windhawk 那样内置编辑器与 clang 即时编译 C++**：Windhawk 必须这么做是因为它要把代码注入其他进程；Island 的插件在自己进程里，LuaJIT FFI 已覆盖绝大多数“调一个 C API”的需求，内置工具链会让安装包增大百 MB 并带来大量维护。
- **插件市场 / 安装器**：后续可做，但不是开发插件的前置条件。

## Consequences

不内置插件代码编辑器、编译器或插件市场，源码仍通过外部编辑器与热重载维护。配置与凭据分层持久化：非敏感偏好仍以 `config.toml` 为唯一文本载体，用户既可直接编辑 `[plugins.<id>]` 覆盖 Header 里声明的默认 Settings 与 Channel 策略，也可通过 Phase 4 的 `Island 插件与偏好` 双向无损管理（详见 [ADR-0011](0011-plugin-preferences-two-tier-contract.md)）。
