# Island 插件与偏好：两层微内核偏好契约、凭据分离与真实业务预览

Island 的显示模型围绕 **Channel**、**打扰等级**、**Priority** 与 **Settings** 建立（[ADR-0008](0008-display-model-channels-attached-expansion.md)）。仅靠手改 `config.toml` 难以完成跨插件打扰治理、Dock 顺序编排、Safe Mode 排查恢复以及复杂插件（如多 AI 平台订阅额度监控）的账号管理、连接验证与样式实时预览。为此，Phase 4 引入独立的按需桌面窗口 **`Island 插件与偏好`**（设计规范见 [preferences-and-plugins.md](../design/preferences-and-plugins.md)），并确立以下架构契约：

## 核心决策

1. **独立按需窗口，呼出即建、关窗即毁**：
   - `Island 插件与偏好` 是常规可激活 Win11 窗口，承接所有键盘与文本输入，守住 Island 胶囊不抢焦点、无岛内文本输入与空闲 0 帧的红线（[ADR-0001](0001-windows-only-native-rendering.md)、[ADR-0004](0004-host-owns-all-animation.md)）。
   - 未打开时不创建隐藏窗口、不保留渲染表面与会话状态；关闭即销毁，内存与渲染回到零开销基线。
2. **摒弃隐式自动推断，建立「两层偏好契约」**：
   - **第一层：静态显式声明（Header，离线可读、零 Lua 执行）**
     - `==IslandPlugin==` 增加可选 `@icon`；`==Channels==` 显式补充 `label` 与 `description`，由宿主在 `渠道与打扰` 与全局 `打扰与渠道` 页**永久独占治理**，插件无法隐藏或绕过用户策略。
     - `==Settings==` 直接采用显式类型声明表格式（每项显式声明 `type`、`default`、`label` 与约束；支持 `toggle`、`number`、`slider`（含 `lte`/`gte` 通用关联约束）、`select`、`color`、`text`、`tags`、`secret_ref`、`custom`），**不再按 TOML 键名或值格式猜测界面形态**。宿主将合并后的扁平纯值传入插件的 `island.settings`，同时保持 `config.toml` 中用户覆盖简洁可读。
   - **第二层：运行期按需声明式偏好页（`island.preferences` + `island.prefs`）**
     - 复刻 `island.activity` + `island.ui` 的微内核范式：仅当偏好窗口打开且选中该插件时按需 `mount`，切走或关窗即发 `close` 销毁会话。
     - 插件在自有 LuaJIT VM 线程中维护会话状态、执行同步网络/本地探测（如 `island.http` 测试连接、本机 CLI 凭据扫描，阻塞期由 `busy_begin/end` 暂停看门狗）并返回由宿主全局构件表 `island.prefs`（简称 `p`）组合的高阶声明式页面树（含单排融合子页、页内原子草稿子视图 `p.subview`、摘要指标带、计量条、集合实体管理、`p.island_preview` 真纯黑胶囊预览、`p.secret` 加密输入以及直接复用第一层托管项的 `p.setting`/`p.settings_section`）。
     - 宿主独占全部布局、Fluent 视觉、高对比度映射、DPI 缩放与动效，**严禁插件像素级自绘、嵌入 WebView 或私自拉起独立窗口**。
   - **优雅降级**：停用或处于 Safe Mode 时不启动 VM，宿主仍提供离线身份、故障诊断、Channel 治理及第一层显式 `==Settings==`；未声明任何偏好契约的插件不盲猜表单，仅提供 `打开 config.toml` 与 `打开源码` 入口。
3. **三层持久化边界与两级提交**：
   - **`config.toml`**：仅存非敏感偏好与实体结构；标量项、拖拽排序、渠道策略与开关**即时生效**，后台防抖后以**保注释原位差分写回**（只记录相对默认值的覆盖，提供单项 `↺` 复原）；外部编辑语法错误时沿用上次有效配置并锁定界面写回。
   - **宿主原生本机凭据库（`island.secrets` + `p.secret`）**：由宿主直接提供支持（Windows CredMan / DPAPI，按插件 `@id` 隔离命名空间），专存 API Key / Token 等敏感凭据，**绝不以明文写入可分享的 `config.toml`**。
   - **`%LOCALAPPDATA%\Island\state\`**：存放易变运行态缓存（如上次同步快照、最近自报 Priority），与 `config.toml` 彻底解耦。
   - **复杂实体原子边界**：新建实体或修改密钥/端点在 `p.subview` 中维护内存草稿，测试连接期间不脏写配置文件与凭据库，确认后一次性原子提交；删除带凭据实体提供 `5 s` 延迟抹除撤销条。
4. **真实业务视图预览（`island.preview`，不做宿主合成兜底）**：
   - 类比移动端实时形态预览：插件通过可选的 `island.preview`（或在 `island.preferences` 中一体声明 `preview`），使用假数据（或当前运行态）经自身真实 `island.ui` 逻辑返回 `{ view = IslandViews, accent? = "#RRGGBB" }`，还原 Activity（`Compact` / `Minimal` / `Expanded`）与 Alert（`peek` / `banner` / `prominent`）的真实渲染效果。
   - **必须插件处于运行状态才能查看预览或触发顶部 Island 试发**；**不提供宿主通用占位模板兜底**——插件停用、隔离或未实现预览时，预览与试发入口置灰并明确告知原因。5 个官方插件全部实现真实预览。
5. **宿主偏好自由度**：
   - 全局键盘焦点环快捷键默认 `Win + Alt + I`，支持可选改绑（要求至少含 1 个主修饰键 `Win`/`Ctrl`/`Alt`、禁仅 `Shift` 与系统保留键、注册冲突红字提示与 `↺` 恢复默认）。
   - 降低动态效果提供三态策略：**`跟随系统`（默认） / `始终降低动态` / `始终完整动效`**，由同一 `reduced_motion: bool` 驱动 [visual-and-motion.md](../design/visual-and-motion.md) §5.1 既定临界阻尼弹簧预设。

## Considered Options

- **零配置自动推断 TOML 键值表单**：按字符串前缀或键名后缀猜测交互形态，耦合脆弱且无法表达多实体集合、条件显隐、连接验证与凭据隔离。
- **保留纯键值 `==Settings==` + 另拆 `==Schema==` 块**：项目尚未发版，双块维护易产生键名漂移；合并为单一显式声明式 `==Settings==` 更干净。
- **宿主合成通用占位 Alert 预览兜底**：虽可在停用态点按，但干瘪的占位文字无法反映插件真实排版、展开档位、强调色与 Settings 效果，背离“还原插件真实显示”的体验目标。
- **仅靠编辑 `config.toml` 无界面（旧 [ADR-0005](0005-plugins-are-files-no-builtin-tooling.md) 后果）**：保留外部编辑器与热重载仍正确，但缺乏可视化打扰治理与复杂插件日常操作入口。

## Consequences

- 修订 [ADR-0005](0005-plugins-are-files-no-builtin-tooling.md) 的 Consequences：继续坚持“不内置代码编辑器与编译器”，但由 `Island 插件与偏好` 与 `config.toml` 双向无损协同。
- `island-script` 需在 Phase 4 升级 Header 解析器支持显式 `==Settings==` 与 `==Channels==` 扩展字段、新增 `island.preferences` / `island.prefs` / `island.preview` / `island.secrets` 契约并同提交同步 [island.d.lua](../../sdk/lua/island.d.lua)、[PLUGIN_API.md](../PLUGIN_API.md)、5 个官方插件与 `sdk/examples/` 示例。
- `island` 二进制负责组装 `Island 插件与偏好` 窗口，隔离于 `island-win`（Island 顶层渲染热路径）与 `island-script`（插件运行时）之间，维持既有单向依赖图不变。
- `Island 插件与偏好` 窗口自身的底层 UI 渲染技术选型由 [ADR-0012](0012-native-d2d-preferences-window.md) 确立：纯原生 Win32 Mica + D2D/DirectWrite/DirectComposition 自绘 18 个策展构件，并混用原生 Win32 `EDIT` 子窗承接文本输入与只读日志。
