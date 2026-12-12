# 插件 API（内核 API 1，原生 ABI 2）

> Lua 签名见 [island.d.lua](../sdk/lua/island.d.lua) 和可选的 [island.presentation](../sdk/lua/island/presentation.lua)。原生 ABI 见 [island.h](../sdk/include/island.h)，术语见 [GLOSSARY.md](../GLOSSARY.md)。

## 设计原则

- **一个文件就是一个插件**。放入插件目录即生效，保存即热重载。
- **插件自由排版，宿主负责外形与动效**。作者组织 View、指定颜色、状态与动作，声明 Channel 和默认策略。用户可逐项覆盖，Arbiter 决定此刻显示什么。
- **宿主是微内核**。`island` 全局表只提供机制；媒体、电池、HTTP 等业务能力是用 `require` 加载的官方库，第三方库与它们地位相同。
- **无条件信任**。`ffi`、`io`、`os`、`debug`、`require` C 模块全部可用，宿主不设限。
- **阻塞是允许的**。每个插件有自己的线程，`require("island.http").get` 之类的调用直接同步返回。

## 目录与发现

```
%APPDATA%\Island\plugins\
  .luarc.json              仅缺失时由宿主创建；自定义配置请将 .island 加入 workspace.library
  .island\
    island.d.lua           宿主按内容变化同步的类型定义
    island/
      presentation.lua     与运行时共用带注解的 Lua 源码
      http.d.lua           require 的类型入口，引用 island.d.lua 中的签名
      process.d.lua
      utf8.d.lua
      media.d.lua
      power.d.lua
      devices.d.lua
  pomodoro.lua             单文件插件
  cpu-meter\               目录插件
    init.lua
    meter.dll              原生模块（FFI 或 Lua C 模块）
    icon.png
```

- 发行版按顺序发现 `island.exe` 同级的 `plugins\`、上述用户目录、`config.toml` 的 `plugin_dirs`。首个有效 `@id` 优先，冲突文件和优先来源在「插件」中列出。新来源准备失败时保留在用的旧代，交接成功后运行诊断按新来源重新记录。随包目录只读，入口在启动时发现，用户重扫只更新其配置；退出后整包更新。自行开发请使用用户目录和独立 `@id`。
- 忽略以 `.` 开头的文件与目录；扫描插件目录下的 `*.lua` 文件及含 `init.lua` 的子目录，**必须带有 `==IslandPlugin==` Header 才会被作为插件加载**（无 Header 的文件记 `warn` 日志并跳过）。
- `island.presentation` 通过 `package.preload` 按需加载。默认 `package.path` 在插件自身目录查找 Lua 源码，`package.cpath` 依次查本代**影子拷贝目录**和宿主 `lib\`。`require("./helper")` 按模块所在的搜索根解析；在默认模板前后追加的路径按排列顺序查找。通过 `require` 或 `ffi.load(island.native(...))` 加载的插件 DLL 均可在原目录中重新编译。

## Header

```lua
--[[
==IslandPlugin==
@id          battery             -- 小写字母、数字、连字符；全局唯一
@name        电池
@description 电量与充电提示
@version     0.1.0
@author      you
@icon        Battery
@api         1                   -- 目标内核 API 主版本；高于宿主支持版本则拒绝加载
==/IslandPlugin==

==Settings==
[low]
type = "slider"
label = "低电量预警阈值"
default = 20
min = 5
max = 60
step = 1
unit = "%"
==/Settings==

==Channels==
[level]                          # 电量常驻指示
label = "电量"
description = "按需查看电量与剩余时长。"
kind     = "activity"
resident = "on_demand"           # always | on_demand | off

[low]                            # 电量不足
label = "低电量预警"
description = "放电时达到预警阈值时提示。"
kind  = "alert"
level = "banner"                 # peek | banner | prominent

[critical]
kind  = "alert"
level = "prominent"

[charging]
kind  = "alert"
level = "peek"
==/Channels==
]]
```

- Header 必须是文件中第一个块注释；宿主只做文本解析，不执行代码。
- 可选 `@icon` 接受 `ui.symbol` 的语义名、单个 UTF-8 码位或插件内的相对图像路径。Channel 的 `label` 与 `description` 均可省略，缺省名称显示 Channel ID。
- `==Settings==` 使用 TOML，每个键各有一张声明表，必填 `type`、`default`、`label`，可附 `description`、`group`。解析失败时，发现结果保留路径与原因。宿主校验声明与默认值，再将覆盖后的纯值放入 `island.settings`。例如 `island.settings.low` 是数字。
- `==Channels==` 内是 TOML，声明插件会发出的各类 Activity 与 Alert 及其默认策略。同一插件内 Channel 名唯一（不分种类）。未声明 Channel 的插件隐含两个 Channel：`default`（Activity，`resident = "always"`）与 `alert`（Alert，`level = "banner"`）。引用未声明的 Channel 时按同种类的隐含 Channel 处理并记 `warn` 日志。`host` 为宿主保留。
- 用户在 `config.toml` 中覆盖：

```toml
[plugins.battery]
enabled  = true
priority = 40              # 宿主键：覆盖插件自报的 Priority

[plugins.battery.channels.level]
resident = "off"           # 电量完全不显示……

[plugins.battery.channels.low]
enabled = true             # ……但电量不足照常提醒

[plugins.battery.channels.critical]
break_fullscreen = true    # 仅 prominent 有效：全屏时也打断

[plugins.battery.settings]
low = 15                   # 插件键：与宿主键隔离，永不冲突
```

## 生命周期

### 第一层偏好契约

| `type` | 默认值与约束 |
|---|---|
| `toggle` | 布尔值 |
| `number` | 整数或浮点数。可指定 `min`、`max`、`step`、`unit`，以及引用其他数值键的 `lte`、`gte` |
| `slider` | 同 `number`，必填 `min` 和 `max`。例如 `low.gte = "critical"` 与 `critical.lte = "low"` 约束两道阈值 |
| `select` | 字符串或整数。必填 `options = [{ value = ..., label = "..." }, ...]`，可选 `style = "segmented"` 或 `"dropdown"`，省略时 4 项以内为分段选择，其余为下拉选择 |
| `color` | `#RRGGBB` 字符串，可附同格式的 `presets` 数组 |
| `text` | 字符串，可附 `placeholder`、按 Unicode 码位计数的 `max_length`、Rust 正则表达式 `pattern` |
| `tags` | 数组，必填 `item_type = "int"`、`"float"` 或 `"string"`。可附 `unit`、`unique`、`min`、`max`、`max_items` |
| `secret_ref` | 字符串，值是 Windows 凭据槽名，空串表示使用该 Settings 键名。可附 `placeholder` |
| `custom` | 任意 TOML 值，包括实体数组与嵌套表。静态偏好页显示只读摘要，运行期偏好页可编辑结构化值 |

`island.settings`、`settings` 事件与偏好会话只接收 Header 声明且通过校验的生效值。外部覆盖违反约束时，该键及其关联数值键使用 Header 默认值，宿主保留其余有效覆盖并记录原因。未声明键不能写入、复原或随草稿提交，磁盘上的无关项保留。

停用插件仍可读取 Header。宿主独占 Channel 治理及运行诊断，插件页面仅负责业务子页。

### 运行代次

| 时机 | 行为 |
|---|---|
| 加载 | 宿主将目录插件中的全部 `*.dll` 按相对路径拷贝到本代影子目录。对单文件插件，只拷贝同级、文件名不以 `.` 开头的 `*.dll`。插件线程随后在独立 LuaJIT VM 中执行顶层代码，此时 `island.settings` 已就绪 |
| 设置变更 | 若注册了 `island.on("settings", fn)` 则回调；否则整插件热重载。Channel 策略变更无需插件参与，宿主直接生效 |
| 热重载 / 卸载 | 同批旧代先全部收到卸载通知，各自在插件线程执行 `island.on("unload", fn)`，共享 1 s 退出期限。旧代退出即交接，超时放弃旧线程。热重载时，仍活跃的 Activity 从首次失去发布者起有 1 s 宽限期，只有同 `id` 重新发布才能接管，连续重载不续期。已调用 `act:finish()` 的 Activity 立即结束。停用或删除插件时，其 Activity 与 Alert 全部结束 |
| 启动失败 | 入口脚本编译失败，或顶层执行（含 `require`）抛出未处理的错误时，宿主停用本代，不再分发事件，仍执行已注册的 `unload` 回调。修复后可在「Island 插件与偏好」的插件详情中点击「重载」，或保存入口脚本触发热重载。仅修改 Settings 不会重启已停用的代次 |
| 运行中回调失败 | 普通 Lua 错误只中止本次回调。宿主记录错误，首次通过 `host` Channel 发出诊断 Alert。预览和凭据输入的错误处理见下文 |
| 原生异常 | LuaJIT 捕获的 C++ 异常传到宿主时，即使在预览或凭据输入中，也停用本代，只报告固定摘要。每代首次致命错误（含启动失败）有一次独立的诊断 Alert |
| CPU 看门狗 | 插件线程连续执行 2 秒仍未回到消息泵时，宿主在 `host` Channel 发出一次 banner Alert。宿主等待通道、配置写入时暂停计时。原生库可在本插件线程上用 `busy_begin` 暂停计时，最外层 `busy_end` 后重新计时 |
| Safe Mode | 各插件独立初始化。下次启动根据原生崩溃记录或可归因的初始化标记，在本次会话隔离对应插件，通过 `host` Channel 告知插件 ID。在插件详情重试时，先复验入口、启用状态与 Settings（含刚接受的待写修改），准备成功才解除隔离。启动和显式重试均在健康运行 5 秒后清除初始化标记 |

### 第二层偏好契约

`island.preferences { mount = function(ctx) ... end, preview = callback }` 在插件顶层登记回调。`preview` 可省略，也可单独用 `island.preview(callback)` 注册。选中插件时，宿主才在原插件线程调用 `mount`。它返回 `{ state?, view, actions?, close? }`。宿主调用 `view(state, session)` 获取 `p.page`。切换插件、关窗、重载或停用会撤销会话，调用可选 `close(session)` 并释放快照与动作路由。

`ctx.settings` 和 `ctx.config.get(key)` 提供当前生效的纯值。`ctx.config.set(key, value)`、`ctx.config.reset(key)` 向宿主提交当前插件的 Settings 写回意图，返回经过校验的生效值，失败抛出 Lua 错误。`ctx.settings` 在同一会话内保持表身份，生效值变更时宿主更新该表并重建视图。复杂表单的临时输入可保存在 `ctx.session` 中，点击保存后再提交。

普通 Settings 编辑每 120 ms 至多向监听 `settings` 的插件投递一次快照，在最后一次修改后静默 400 ms 写盘。写盘前会重读文件并按当前 Header 复验，只写差分、保留注释，恢复默认会删除覆盖键。待写期间卸载插件或修改 Header 使提交失效时，其他插件的有效提交仍可落盘。外部编辑造成 TOML 语法错误时，宿主保留原文件并报告错误行号。

**保存实体草稿**：在 `p.subview` 中用会话局部变量保留输入。取消按钮的 `on_click` 应复用 `on_close` 的动作名或同一个内联函数；与返回一样，即使输入无效也能丢弃草稿。测试连接期间不要调用写入接口。点击保存时调用一次 `ctx.config.commit { settings = { ... }, secrets = { [slot] = bytes } }`。`settings` 是非空的已声明键补丁，实体只保存槽名。可选的 `secrets` 中，字符串替换本插件的凭据，`false` 清除，省略的槽保持原样。不要把凭据放进页面、日志或错误文本。

`p.subview` 首次显示时记录生效值。热更新不重置草稿基线；若要保存的同一键已改变，提交报错，取消后重新编辑即可。子视图内（含嵌套行、分节）不能放立即写入的 `p.setting` / `p.settings_section`，请使用 `p.text`、`p.secret` 等输入构件。新建实体时分配未使用的槽，编辑和删除时读取该实体原有的槽。

显式提交在后台校验整批 Settings、写入凭据并原子替换 `config.toml`，完成后更新 `ctx.settings`，无返回值。校验、写槽或文件发布失败会抛出 Lua 错误，已改凭据逆序回滚，可保留草稿重试。CredMan 与文件系统没有共同的崩溃事务；回滚本身失败时会单独报告。

**删除与撤销**：用绑定当前实体的内联 `on_delete`，让旧页面上的操作随重建失效。传入移除实体后的 `settings` 和 `remove = { title = "工作账号", slots = { "account.1" } }`，不能同时传 `secrets`。宿主立即更新列表数据，显示 5 秒撤销条；撤销仅恢复本次改动的键，同键已更新时拒绝覆盖。即使关窗，宿主仍在到期时清理未被重新写入、未被磁盘或内存 Settings 引用的槽。配置不可读时等恢复后再试；正常退出后，下次启动继续清理。示例见 [account.lua](../sdk/examples/account.lua)。

`session:set(patch)` 浅合并状态并立即重建和投递不可变页面。视图函数报错或返回非法节点时，偏好窗口显示错误，并保留上一次成功的页面、状态和动作；旧页的 `commit` 不能覆盖尚未成功显示的外部改动。动作可引用 `actions` 中的键，或直接传 `function(payload, session)`。页面重建成功后，命名动作按新页解析，`p.secret` 的 `on_change` 只能转交同名凭据输入，旧内联动作失效并提示重新确认。输入动作失效或回调报错时，宿主撤销该会话已排队的后续动作，防止用旧值保存。

以下动作会在同步调用官方库之前发出忙碌快照，窗口可继续响应输入。

```lua
local p = island.prefs
island.preferences {
  mount = function(ctx)
    return {
      state = { testing = false },
      actions = {
        test = function(_, session)
          session:set { testing = true }
          local reply, err = require("island.http").get(ctx.config.get("endpoint"))
          session:set { testing = false, result = reply and tostring(reply.status) or err }
        end,
      },
      view = function(s)
        local rows = { p.action { label = "测试连接", loading = s.testing, on_click = "test" } }
        if s.result then rows[#rows + 1] = p.callout { title = s.result } end
        return p.page { tabs = {{ id = "service", title = "服务", children = rows }} }
      end,
    }
  end,
}
```

示例的 `endpoint` 由 Header 声明为 `text`。所有 `p` 构造器接受一张具名参数表，返回值只能用于构造页面。完整字段与类型见 [LuaLS 类型声明](../sdk/lua/island.d.lua)。

| 构件 | 参数与返回内容 |
|---|---|
| `page`, `subview` | `page { tabs, subview? }` 含 1–3 个 `{id,title,children,actions?}` 子页。`subview {title,on_close,children,footer_actions?}` 承载草稿 |
| `section`, `row`, `empty` | 分节接收 `title,description?,children,actions?,collapsible?`。行接收 `title,description?,icon?,badge?,modified?,on_reset?,trailing?`。空态接收 `icon,title,description,primary_action?,quick_picks?` |
| `summary_strip`, `meter`, `badge`, `callout` | 指标带接收 2–4 个 `items={ {label,value,sub?,tone?,icon?}, ... }`。计量条使用 `value,max?,text?,sub?,tone?,markers?`。徽章使用 `text,tone?,icon?`，反馈条使用 `title,tone?,message?,action?` |
| `island_preview` | `{view=IslandViews,accent?}`，直接送入插件生成的真实 Compact / Minimal / Expanded |
| `collection`, `entity_item`, `template_picker` | 集合使用 `items,empty?,reorderable?,on_reorder?`。实体行需要 `id,title`，可附图标、副标、徽章、计量条、开关、编辑、删除及快捷动作。模板选择器使用 `items={ {id,title,description?,icon?}, ... },on_select` |
| `setting`, `settings_section` | 嵌入静态托管项 `p.setting { key = "low" }` 或 `p.settings_section { keys = {"low","critical"}, title = "电量" }`，省略键列表时展示全部托管项 |
| `action`, `secret`, `range_pair` | 动作使用 `label,icon?,style?,loading?,disabled?,on_click`。凭据输入使用 `label,has_value,masked_hint?,placeholder?,on_change,on_clear`。关联阈值使用 `low,high,min?,max?,step?,unit?,on_change,on_reset?` |
| `toggle`, `slider`, `number`, `select`, `text`, `tags`, `color` | 共享 `value,label?,on_change`。数值项可设上下限、步长和单位，选择项传 `options`，文本可附 `validation_error`，标签传数组，颜色可附 `presets` |

`icon` 与 `ui.symbol` 共用符号名或单个字形。`tone` 取 `neutral`、`accent`、`positive`、`warning`、`destructive`。`action.style` 取 `primary`、`secondary`、`subtle`、`destructive`。

运行期 `p.slider` 与 `p.range_pair` 的 `min`、`max` 可省略。`range_pair` 的 `low` 和 `high` 必填且满足 `low <= high`。

### 真实业务预览与本机凭据

`preview(request)` 接受 `{kind="activity", channel=id}` 或 `{kind="alert", channel=id, level="peek"|"banner"|"prominent"}`。用当前状态或示例数据调用业务 View 构建函数，返回 `{view=IslandViews, accent?=IslandColor}`，内容要求与发布一致。某个 Channel 未实现可返回 `nil`。请求从入队起限时 300 ms，宿主分别报告未运行、未实现、超时和调用失败。预览只返回快照。

宿主请求预览时，普通回调错误或无效的 View 只让本次请求失败。窗口收到固定摘要，日志与诊断保留插件和预览类型（Activity / Alert），不含异常文本或堆栈，不触发桌面 Alert。后续请求仍可重试。若因原生异常停代，未完成的请求按未运行处理。

渠道卡滚入视口、切换打扰等级或插件应用新 Settings 时，宿主可在未调用 `mount` 的情况下请求预览。回调应只构建视图，不依赖偏好会话或产生业务副作用。切换 Activity 呈现复用同一次返回；只有用户手动「试发」才会重新请求 Alert 并交给桌面 Arbiter。

`ctx.secrets` 与全局 `island.secrets` 访问同一个 Windows 本机凭据库。运行中的插件可在后台访问；开始卸载后所有旧代调用均抛错，包含 `unload` 回调及超时后恢复的代码。

目标名为 `<来源>:<plugin_id>:<slot>`。随包来源固定为 `Island-bundled`；用户插件为 `Island-file-` 加入口文件绝对路径（UTF-16LE，不含终止符）的 SHA-256 小写十六进制摘要。原地更新保留凭据，改变入口路径或在随包和用户来源间切换时须重新填写。相同路径的脚本替换属于原地更新；这项隔离只防误用，不构成沙箱。非敏感 Settings 和渠道仍按 `@id` 保存。

| 签名 | 行为 |
|---|---|
| `get(slot) -> string \| nil` | 读取原始字节，槽不存在时返回 `nil` |
| `set(slot, value)` | 写入或替换，本机 Windows CredMan 接收至多 2560 字节 |
| `has(slot) -> boolean` | 判断槽是否存在 |
| `delete(slot) -> boolean` | 删除并报告是否存在 |
| `list() -> string[]` | 按名称排序返回本插件槽位 |

调用失败会抛出 Lua 错误。宿主报告凭据库错误、`p.secret.on_change` 及其同步触发的 `view` 错误时只使用固定摘要。配置文件只存槽引用。例如，先用 `local slot = island.settings.api_key` 读取槽名，再用 `island.secrets.get(slot ~= "" and slot or "api_key")` 读取凭据。凭据值只交给实际使用它的调用，避免将其拼入日志、异常、预览或页面快照。

## Activity 与 Alert

用 Activity 承载持续状态，用 Alert 提示一次变化。以下示例使用上文 Header 声明的 Channel：

```lua
local ui = island.ui
local function level(pct)
  local value = ui.text(pct .. "%", { key = "pct", style = "metric", transition = "numeric" })
  local icon = ui.symbol("Battery", { key = "icon" })
  return {
    compact = { leading = icon, trailing = value },
    minimal = icon,
    expanded = { size = "s", leading = icon, center = ui.text("电池"), trailing = value },
  }
end
local act = island.activity {
  id       = "main",      -- 插件内唯一，默认 "main"
  channel  = "level",     -- 默认 "default"
  priority = 50,          -- 0–100
  state    = { pct = 80 },
  view     = function(s) return level(s.pct) end,
}

local cur = act.state     -- 只读读取当前最新 state 表
act:set { pct = 79 }      -- 浅合并到 state，宿主随后调用 view 重新求值
act:finish()              -- 结束；宿主播放退出过渡

local function low(pct)
  local text = ui.text("电量不足 " .. pct .. "%")
  return { compact = { leading = text }, expanded = { size = "s", center = text } }
end
local a = island.alert {
  id       = "low",       -- 同 id 原地更新而不重复弹出；默认自动生成
  channel  = "low",       -- 默认 "alert"；打扰等级由 Channel 决定，单次调用不能改
  view     = low(20),
  on_end   = function(reason) end,  -- "timeout" | "user" | "preempted" | "suppressed" | "expired"（含义见 ADR-0008；dismiss() 与卸载不回传）
}
a:update { view = low(10) }
a:dismiss()               -- 主动结束
```

Alert 的 `view` 可以传表或返回表的函数。`a:update` 只替换提供的字段；传入 `view` 时整份替换。按钮和 `on_end` 随最新有效快照生效。`duration` 指定 `banner` 或 `prominent` 的停留秒数，`ttl` 指定 `banner` 的排队期限（秒）。默认值、上限和更新计时见[所属等级的时序](adr/0008-display-model-channels-attached-expansion.md#channel)。

`view` 返回的表：

```lua
{
  compact  = { leading = View, trailing = View },
  minimal  = View,
  expanded = { size = "m", leading = View, trailing = View, center = View, bottom = View },
}
```

`view` 在插件线程执行，结果作为不可变快照交给 UI。`expanded.size` 取 `"s"`（无 `bottom`）、`"m"`（默认）、`"l"`；强提醒用 XL。作者在各 Slot 内自由排版，未提供的 Slot 留空。

- **Activity** 各呈现可选。**Alert 发布、更新后的快照和预览**必须同时有 Compact 与 Expanded 内容：Compact 至少提供一侧，Expanded 至少提供一个可用 Slot。空容器、占位空白、空字符串和无绘制指令的画布不算内容。`peek` 用 Compact，`banner` / `prominent` 用 Expanded。缺项报错，更新失败保留原快照。
- **迁移**：同一 Activity 的锚点与展开体之间，只按相同的显式 `key` 和带 Key 容器内的相对子路径迁移。需要同时显示两份时不要共用 Key。重复 Key 只有树序第一项获得稳定身份，详见 [ADR-0008](adr/0008-display-model-channels-attached-expansion.md#附着展开与液态迁移)。
- **多页操作**：用 `state` 切换 `view` 即可（如播控 ↔ 播放列表），`size` 可随之切换档位，宿主负责形变。
- **拖动与无缝融合**：多个 Activity 在 Dock 或桌面任意位置的 Detached Blob 中会自动无缝融合成单条连续胶囊（超宽时低 Priority 项自动以 `minimal` 单元同舱呈现）。用户可以把 `always` 或临时显示中的 `on_demand` Activity 单独拖出，或在桌面任意位置与其他 Detached Blob 无缝合体。宿主为每个 Detached Blob 持久化 Placement，其中包含 Activity 排列顺序。插件对此零感知，也不能读取或设置位置。Alert 不可拖动。
- **Presentation 变化**：`island.on("presentation", fn(id, p))` 在 Activity 的 Presentation 变化时回调，`p` 取 `"compact" | "minimal" | "expanded"`，不可见时（排队、Hidden、`off`）为 `nil`，便于插件只在展开时加载重资源。热重载保留可见 Activity 时，新一代会收到它当前的 Presentation。

## View 词汇

```lua
local ui = island.ui
```

| 构造器 | 说明 |
|---|---|
| `ui.hstack{ spacing=, align=, ...children }` | 水平栈 |
| `ui.vstack{ ... }` / `ui.zstack{ ... }` | 垂直栈 / 层叠 |
| `ui.spacer(min?)` | 弹性空白 |
| `ui.text(str, { style=, color=, lines=, transition= })` | `style` 对应视觉规格的字号阶梯：`label` `metric` `title` `subtitle` `kpi` `caption`（`metric` `kpi` `caption` 自带等宽数字）；`transition`：`numeric`（数字滚动）`blur`（模糊替换）`fade`（淡入缩放） |
| `ui.image(src, { size=, corner= })` | `src`：插件内相对路径、`{ bytes = s }`、`{ hicon = ptr }`（官方库以字节串交付封面，用 `{ bytes = s }` 传入）；均在插件线程即时通过 WIC 解码拷贝（`HICON` 调用后插件可立即释放） |
| `ui.symbol(name, { size=, color=, badge= })` | 传内置语义名（见 `island.d.lua`）或单个 `Segoe Fluent Icons` 字形；未知名称报错。`size` 为正数字号。可选 `badge` 指定底色，按实际呈现使用封面尺寸、圆角与默认字号 |
| `ui.progress(v, { color= })` / `ui.ring(v, { color= })` | 线性 / 环形进度，`v ∈ [0,1]` |
| `ui.canvas(w, h, draw, opts?)` | 插件线程调用 `draw(g)` 记录本地 DIP 绘制指令。使用 `g:line(x1, y1, x2, y2, opts?)` 画线、`g:rect(x, y, w, h, opts?)` 填充圆角矩形、`g:path(points, opts?)` 描边、`g:fill(points, opts?)` 填充。点列中的每个点可写成 `{x=8, y=4}` 或 `{8, 4}`。指令可指定 `color`，描边可指定 `width`，矩形可指定 `corner`，路径可指定 `closed` |
| `ui.button(child, on_click, opts?)` | 可选 `accent` 用于浅底。点击只在同一插件代次、同一呈现的最新 View 中按 Key 或树路径查找回调。用不同 Key 区分对象和操作，回调内通过 `act.state` 核对当前状态 |

通用选项为 `key`、`padding`、`frame = { w=, h= }`、`opacity`。长度以 DIP 计。`frame.w = "fill"` 在水平栈中与其他弹性项平分扣除固定内容和间距后的剩余宽度。View、快照和预览的颜色接受 `#RRGGBB` / `#RRGGBBAA`，原色保留；按钮浅底与强提醒描边透明度叠乘指定的 alpha。Settings 的 `color` 只接受六位 RGB。

`padding = 4` 设置四边。`padding = {8, 4}` 和 `padding = {x=8, y=4}` 都将左右设为 8、上下设为 4。表中可用 `left`、`right`、`top`、`bottom` 单独覆盖对应边。

## 可选呈现模块

`local p = require "island.presentation"` 在当前 VM 首次使用时加载。可只取 `p.color`、`p.gap`、`p.size`，也可组合 `p.badge`、`p.titles`、`p.dial` 与 `p.actions`。`p.activity` 和 `p.alert` 返回普通 `IslandViews` 表，任何 Slot 都能替换：

```lua
local p, ui = require "island.presentation", island.ui
local views = p.activity {
  size = "m", icon = "Download", color = p.color.accent,
  title = "离线地图", compact_title = true, status = ui.text("64%"),
}
views.expanded.bottom = ui.progress(0.64, { key = "progress", color = p.color.accent })
```

模板中 `status` 放在 Compact 右侧，`trailing`、`bottom` 属于 Expanded。`p.actions` 接收一至三项，每项需要非空 `key`、`label` 或 `icon` 二选一，以及 `on_click`；设 `disabled = true` 时省略回调。签名与完整令牌见[模块源码](../sdk/lua/island/presentation.lua)，实测图与用例见[插件呈现](design/plugin-presentation.md)。

## 内核 API 与官方库

宿主是微内核（[ADR-0009](adr/0009-microkernel-host.md)）。`island` 全局表只包含内核 API，随 Header 的 `@api` 版本化：

| 内核 API | 用途 |
|---|---|
| `island.activity` / `island.alert` / `island.ui` | 发布与内容，见上文 |
| `island.preferences { mount = fn, preview? = fn }` / `island.prefs` | 按需挂载偏好会话，构建不可变业务页面 |
| `island.preview(fn)` | 注册 Activity 与 Alert 的真实业务预览 |
| `island.secrets.get/set/has/delete/list` | 访问当前插件的 Windows 本机凭据槽 |
| `island.after(ms, fn)` / `island.every(ms, fn)` | 定时器，返回可 `:cancel()` 的句柄 |
| `island.wait(handle, fn)` | 在插件线程消息泵上注册可等待 Win32 内核句柄（如 `RegNotifyChangeKeyValue` 事件），触发时回调 `fn`，返回可 `:cancel()` 句柄 |
| `island.on(event, fn)` | 订阅 `settings`、`unload`、`presentation`、库或原生模块投递的自定义事件，返回可 `:cancel()` 的句柄 |
| `island.log.debug/info/warn/error(...)` | 写入宿主日志（带插件 id）；`print` 等同 `info` |
| `island.settings` | 合并用户覆盖后的设置表 |
| `island.native(path)` | 返回该 DLL 在本代影子目录中的绝对路径供 `ffi.load` 使用（同目录附属 DLL 一并位于影子目录，允许边运行边重编译） |
| `island.native_api()` / `island.native_handle()` | 传给原生模块的 `IslandApi*` 与插件句柄，见下文 |

插件用 `require` 加载标准库与官方原生库。各库独立版本化，只使用公开契约。

| 官方库 | 用途 |
|---|---|
| `require "island.http"` | 同步 HTTP（默认 10 s 超时；等待期间暂停 CPU 看门狗） |
| `require "island.process"` | 启动进程时不创建控制台，避免 `os.execute` 闪出黑框，等待期间暂停看门狗 |
| `require "island.utf8"` | UTF-8 工具（LuaJIT 无内置 `utf8`） |
| `require "island.media"` | 正在播放：标题、艺术家、封面、进度、播放控制、变更事件 |
| `require "island.power"` | 电量、充电状态、变更事件 |
| `require "island.devices"` | 蓝牙/音频设备连接与断开事件 |

### 标准库

`cargo build -p island-utf8 -p island-http -p island-process` 在当前 profile 下生成 `island_utf8.dll`、`island_http.dll`、`island_process.dll`。分发时将这三个 Lua C 模块分别安装为宿主目录下的 `lib/island/{utf8,http,process}.dll`，由 `package.cpath` 中的 `lib/?.dll` 加载。

- `island.utf8` 提供 Lua 5.3 的 `charpattern`、`char`、`codes`、`codepoint`、`len` 和 `offset`。位置从第一个字节起按 1 计数，负数从末尾倒数。区间按字符的起始字节选取。`len` 遇到非法编码时返回 `nil, 首个出错字节的位置`。
- `island.http.request { url=..., method=..., headers=..., body=..., timeout_ms=... }` 同步访问 HTTP 或 HTTPS。默认方法为 `GET`，整次请求（含响应体读取）的默认超时为 10000 ms。`get(url, opts?)` 和 `post(url, body?, opts?)` 接受相同的请求头和超时选项。请求体和响应体均为字节串。收到响应即返回 `{ status, body, headers }`，包括 4xx、5xx。响应头以小写名称索引，同名取最后一个值。网络失败返回 `nil, err`，参数类型错误触发 Lua 错误。
- `island.process.run(cmd, opts?)` 启动进程时不创建控制台。传入 `{ prog, arg1, ... }` 时每项作为一个原样参数。传入字符串时按 Windows 命令行解析。需要 shell 内置命令时显式运行 `cmd.exe`。可设置 `cwd`、覆盖继承环境的 `env`、字节串 `stdin` 与 `timeout_ms`（默认 10000）。结果为 `{ ok, code, stdout, stderr }`，后两项保留原始字节，`ok` 表示退出码为零。超时终止本次调用的进程树并返回 `nil, "timeout"`，其他启动或 I/O 错误返回 `nil, err`。
- `island.process.spawn(cmd, opts?)` 接受相同的命令、工作目录、环境和标准输入。创建子进程后即返回 `{ pid = ... }`，启动失败返回 `nil, err`。`http` 和 `process.run` 在插件线程上成对调用 ABI 2 的 `busy_begin` / `busy_end`，覆盖等待期间的成功与失败路径。

### 官方原生库

三个 Lua C 模块分别安装为宿主目录下的 `lib/island/{media,power,devices}.dll`。三个库的 `watch(event?)` 都接受可选的事件名，默认与模块名相同。成功时返回可 `:cancel()` 的 `IslandSubscription`，失败时返回 `nil, err`。插件用 `island.on(event, fn)` 接收事件。

- **`island.media`** 的 `current()` 返回当前媒体会话的 `IslandMediaState`，无会话时返回 `nil`，读取失败时返回 `nil, err`。`position` 和 `duration` 以非负秒数表示，时长未知时为 0。若有封面，将编码字节串传给 `ui.image { bytes = state.cover }`。`watch()` 在媒体状态变化时投递 `"island.media"`，回调中可再次调用 `current()`。
  - 播控传入生成按钮的快照：`play(state)`、`pause(state)`、`toggle(state)`、`next(state)`、`previous(state)`、`seek(state, seconds)`。各自对应独立的 `can_*` 能力；`can_toggle` 仅表示原生切换。`seek` 的位置以秒计。
  - `session_id` 只在当前模块内标识系统会话，不持久化。同一应用的不同会话也要更换动作 Key。官方库核对快照所属的实际会话、`app_id`、`title`、`artist`、`album` 和 `status`。成功返回 `true`；会话或状态已变、无会话或命令失败返回 `false, err`。界面按播放器事件更新，见[正在播放](../plugins/media.lua)。
- **`island.power`** 的 `status()` 返回 `IslandPowerStatus`，读取失败时返回 `nil, err`。状态含电池是否存在、供电、充电与节电状态。有电池且系统报告电量时才提供 `percent`（0–100），可估算剩余放电时间时提供 `remaining_seconds`（正整数秒）。`watch()` 在电源状态变化时投递 `"island.power"`，回调中用 `status()` 读取新状态。
- **`island.devices`** 的 `list()` 返回 `IslandDevice[]`，读取失败时返回 `nil, err`。初始枚举不投递事件。`watch()` 只在枚举完成后的连接或断开事件入队时投递 `"island.devices"`。回调中调用 `poll()` 一次取走当前队列中的 `IslandDeviceEvent[]`，队列为空时返回空数组。每项含设备字段及 `action`（`"connected"` 或 `"disconnected"`）。

```lua
local devices = require "island.devices"
island.on("island.devices", function()
  for _, device in ipairs(devices.poll()) do
    island.log.info(device.action, device.name)
  end
end)
local watch = assert(devices.watch())
island.on("unload", function() watch:cancel() end)
```

## 调用 C / C++

原生模块应在模块内处理 C++ 异常。Windows x64 上，LuaJIT 将越过保护调用边界的 C++ 异常转成裸运行时错误 `"C++ exception"`。宿主只识别解开回调包装后与该值完全相同的错误；Lua 报错带有位置或堆栈时，即使正文相同也不会据此停代。LuaJIT 不提供额外的来源标记，宿主无法区分完全相同的裸错误，也无法识别插件自行捕获并吞掉或改写的异常。

### 1. LuaJIT FFI —— 无需编译，首选

```lua
local ffi = require "ffi"
ffi.cdef [[
  typedef struct { uint8_t ACLineStatus, BatteryFlag, BatteryLifePercent, SystemStatusFlag;
                   uint32_t BatteryLifeTime, BatteryFullLifeTime; } SYSTEM_POWER_STATUS;
  int GetSystemPowerStatus(SYSTEM_POWER_STATUS*);
]]
local st = ffi.new "SYSTEM_POWER_STATUS"
ffi.C.GetSystemPowerStatus(st)
island.log.info("battery", st.BatteryLifePercent)
```

自己的 C/C++ DLL：导出 `extern "C"` 函数，`ffi.load(island.native("meter.dll"))`。插件线程自带 Win32 消息泵（`MsgWaitForMultipleObjectsEx` + `QS_ALLINPUT`），因此通过 FFI 注册的 `SetWinEventHook(WINEVENT_OUTOFCONTEXT)` 回调和隐藏 `HWND` 的 `WndProc` 均能正常收到消息分发。

**LuaJIT FFI 回调三条铁律**：
1. 只能在创建该回调的同一插件线程上被调用（例如上述 Win32 消息泵分发的回调）；跨线程绝不可调。
2. 同步触发 FFI 回调的 C 函数，其直接 Lua 调用方必须关闭 JIT（`jit.off(caller_fn)`），否则会触发 LuaJIT `bad callback` panic。
3. 回调体内不得向外抛出未捕获的 Lua 错误（外层必须包 `pcall`），否则跨越 C 栈帧会直接终止进程。

### 2. Lua C 模块

`require "foo"` 自动从本代影子目录加载 `foo.dll`（导出 `luaopen_foo`）。模块基于 Lua 5.1 / LuaJIT 2.1 头文件编译，使用动态 UCRT（`/MD`），链接 **`sdk/lib/lua51.lib`**。构建 `island-script` 时会同步这份导入库，运行时绑定宿主同一份 `lua51.dll`。

目录插件保留 DLL 的相对路径。例如，`require "audio.meter"` 加载 `audio/meter.dll` 并调用 `luaopen_audio_meter`。若它导入 `codec.dll`，把两者放在同一个 `audio/` 目录即可。`ffi.load(island.native("audio/meter.dll"))` 也加载这一份副本。插件目录和 DLL 文件名都可以使用 Unicode。

最小示例的 `luaopen_add` 返回一个 Lua 函数。先运行 `cargo build -p island-script`，再到 `sdk/examples/lua_c` 按 C 源码开头的命令构建 `add.dll`。将它和 `init.lua` 放进同一个目录插件，Compact 会显示 `add(19, 23)` 的结果 `42`。[C 源码](../sdk/examples/lua_c/add.c) · [插件入口](../sdk/examples/lua_c/init.lua)

### 3. 原生线程回调宿主：`island.h`

原生代码**不能**在自己的线程里调用 Lua 或 FFI 回调（会破坏 VM）。宿主提供线程安全的异步事件投递。

包含 `island.h`，通过 `native_api()` 取得指向 `IslandApi` 的 lightuserdata，通过 `native_handle()` 取得可由 Lua number 精确表示的带代次 `uint64_t` 句柄。插件卸载后旧句柄失效。访问 ABI 2 字段前须确认 `api->abi_version >= 2 && api->size >= sizeof(IslandApi)`。后续版本只追加字段。

任意线程都可调用 `api->post(plugin, event, payload, len)`。宿主在返回前拷贝数据，返回 0 表示成功，负数表示失败。`payload == NULL && len == 0` 向 `island.on(event, fn)` 传 `nil`，非空指针传指定长度的字节串（包括长度为 0 的空串）。`api->log` 的 UTF-8 消息按 `ISLAND_LOG_DEBUG/INFO/WARN/ERROR`（0、1、2、3）分级。`busy_begin` 与 `busy_end` 必须在插件线程配对，可嵌套。

```lua
ffi.cdef [[ void meter_start(const void* api, uint64_t plugin); void meter_stop(void); ]]
local meter = ffi.load(island.native("meter.dll"))
meter.meter_start(island.native_api(), island.native_handle())
island.on("meter", function(payload) act:set { level = tonumber(payload) } end)
island.on("unload", function() meter.meter_stop() end)   -- 必须在卸载前停掉自建线程
```

## 可运行示例

- [番茄钟](../sdk/examples/pomodoro.lua)：自组 View、令牌、暂停与继续、完成提醒和偏好预览。
- [后台任务](../sdk/examples/tasks.lua)：下载、构建、导出三组模拟事件，覆盖批量进度、取消、失败重试与迟到回执。
- [电源 FFI](../sdk/examples/power_ffi.lua)：直接读取 Win32 电源状态。
- [原生模块](../sdk/examples/native_counter/init.lua)：后台线程投递事件，卸载时等待线程结束。按 [counter.c](../sdk/examples/native_counter/counter.c) 首行说明构建 DLL 后，将整个 `native_counter` 目录放入插件目录。

## 给插件作者的注意事项

- 语义是 **Lua 5.1 + LuaJIT**：没有 `//`、没有 `utf8` 库（用 `require "island.utf8"`），64 位整数用 `ffi.new("int64_t", …)`。
- `view` 应当是 state 的纯函数并且便宜；需要的数据先放进 state。
- 来源事件密集时先在插件侧合并，仅在可见内容变化时更新；动画由宿主驱动。
- 原生模块自建的线程必须在 `unload` 中停止，否则热重载卸载 DLL 时进程崩溃。
