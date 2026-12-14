# 插件 API（内核 API 1，原生 ABI 2）

> Lua 签名见 [island.d.lua](../sdk/lua/island.d.lua)、[island.presentation](../sdk/lua/island/presentation.lua) 和 [island.forms](../sdk/lua/island/forms.lua)。原生 ABI 见 [island.h](../sdk/include/island.h)，术语见 [GLOSSARY.md](../GLOSSARY.md)。

## 设计原则

- **源码与安装分开**。开发时可用单个 `.lua` 文件或含 `init.lua` 的目录，发布时打成签名的 [`.island` 包](design/plugin-publishing.md#打包与发布)。
- **插件自由排版，宿主负责外形与动效**。作者组织 View、指定颜色、状态与动作，声明 Channel 和默认策略。用户可逐项覆盖，Arbiter 决定此刻显示什么。
- **宿主是微内核**。`island` 全局表只提供通用机制，业务由插件及其自带模块实现。
- **无条件信任**。`ffi`、`io`、`os`、`debug`、`require` C 模块全部可用，宿主不设限。
- **阻塞是允许的**。每个插件有自己的线程，可以同步调用原生模块。

## 目录与发现

正式模式只按安装记录加载受管插件。通过[商店或本地导入](design/updates-and-store.md#插件商店)安装；程序旁的 `plugins\` 用于发行方选配的初装包。

仅 Debug 或 `dev-tools` 构建支持 `island --dev-plugins DIR`。`DIR` 是开发源码的**父目录**，仅本次启动监听该目录，保存即热重载。同一 `@id` 的受管插件优先，开发时请使用独立 ID。

```text
DIR\
  quota.lua                单文件插件
  cpu-meter\               目录插件
    init.lua
    meter.dll              原生模块（FFI 或 Lua C 模块）
    icon.png
```

- 开发目录忽略以 `.` 开头的文件与目录。入口须有 `==IslandPlugin==` Header。使用 LuaLS 时手动将仓库的 `sdk/lua` 加入 `workspace.library`。
- 宿主通过 `package.preload` 按需提供两个公开入口：`require "island.presentation"` 和 `require "island.forms"`。无需随包复制 SDK。`island.forms` 的子模块和自动生成的动作名属于内部实现。
- 默认 `package.path` 在插件自身目录查找 Lua 源码，`package.cpath` 只查该插件本代的**影子拷贝目录**。`require("./helper")` 按模块所在的搜索根解析。将 DLL 及其依赖放入含 `init.lua` 的目录并一起打包。用 `require` 或 `ffi.load(island.native(...))` 加载后，可在原目录重新编译。

## Header

```lua
--[[
==IslandPlugin==
@id          quota               -- 小写字母、数字、连字符；同一宿主内唯一
@name        配额
@description 剩余配额与用量提醒
@version     0.1.0
@author      you
@icon        Download
@api         1                   -- 目标内核 API 主版本
@tags        配额 用量 提醒
@license     MIT
@source      https://example.org/you/quota
@min_host    0.1.0
==/IslandPlugin==

==Settings==
[low]
type = "slider"
label = "配额不足预警阈值"
default = 20
min = 5
max = 60
step = 1
unit = "%"
==/Settings==

==Channels==
[level]                          # 配额常驻指示
label = "配额"
description = "按需查看剩余配额与用量。"
kind     = "activity"
resident = "on_demand"           # always | on_demand | off

[low]                            # 配额不足
label = "配额不足预警"
description = "剩余配额降至阈值时提示。"
kind  = "alert"
level = "banner"                 # peek | banner | prominent

[critical]
kind  = "alert"
level = "prominent"

[refill]
kind  = "alert"
level = "peek"
==/Channels==
]]
```

- Header 必须是文件中第一个块注释；宿主只做文本解析，不执行代码。
- `@id`、`@name`、`@version`、`@api` 必填。发布 ID 和三段版本格式见[包契约](design/plugin-publishing.md#header-与清单)。
- `@tags`（空格分隔的标签）、`@license`（SPDX 许可表达式）、`@source`（HTTPS 仓库链接）、`@min_host`（最低宿主版本，三段非负整数）均可省略。商店按 `@api` 和 `@min_host` 判断兼容性。
- 可选 `@icon` 接受 `ui.symbol` 的语义名、单个 UTF-8 码位或插件内的相对图像路径。Channel 的 `label` 与 `description` 均可省略，缺省名称显示 Channel ID。
- `==Settings==` 使用 TOML，每个键各有一张声明表，必填 `type`、`default`、`label`，可附 `description`、`group`。解析失败时，发现结果保留路径与原因。宿主校验声明与默认值，再将覆盖后的纯值放入 `island.settings`。例如 `island.settings.low` 是数字。
- `==Channels==` 内是 TOML，声明插件会发出的各类 Activity 与 Alert 及其默认策略。同一插件内 Channel 名唯一（不分种类）。未声明 Channel 的插件隐含两个 Channel：`default`（Activity，`resident = "always"`）与 `alert`（Alert，`level = "banner"`）。引用未声明的 Channel 时按同种类的隐含 Channel 处理并记 `warn` 日志。`host` 为宿主保留。
- 用户在 `config.toml` 中覆盖：

```toml
[plugins.quota]
enabled  = true
priority = 40              # 宿主键：覆盖插件自报的 Priority

[plugins.quota.channels.level]
resident = "off"           # 配额完全不显示……

[plugins.quota.channels.low]
enabled = true             # ……但配额不足照常提醒

[plugins.quota.channels.critical]
break_fullscreen = true    # 仅 prominent 有效：全屏时也打断

[plugins.quota.settings]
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
| 加载 | 宿主将插件自带的 DLL 按相对路径拷贝到该插件本代影子目录。插件线程随后在独立 LuaJIT VM 中执行顶层代码，此时 `island.settings` 已就绪 |
| 设置变更 | 若注册了 `island.on("settings", fn)` 则回调；否则整插件热重载。Channel 策略变更无需插件参与，宿主直接生效 |
| 热重载 / 卸载 | 同批旧代先全部收到卸载通知，各自在插件线程执行 `island.on("unload", fn)`，共享 1 s 退出期限。旧代退出即交接，超时放弃旧线程。热重载时，仍活跃的 Activity 从首次失去发布者起有 1 s 宽限期，只有同 `id` 重新发布才能接管，连续重载不续期。已调用 `act:finish()` 的 Activity 立即结束。停用或删除插件时，其 Activity 与 Alert 全部结束 |
| 受管更新 | 所有受管插件自动检查、逐项手动更新。在线更新与本地导入均以[安装记录原子替换](design/updates-and-store.md#插件安装与更新)为唯一生效点。替换前出错会报告原因，旧版继续运行。替换成功立即热重载，保留停用和 Safe Mode 状态 |
| 启动失败 | 入口脚本编译失败，或顶层执行（含 `require`）抛出未处理的错误时，宿主停用本代，不再分发事件，仍执行已注册的 `unload` 回调。新版初始化失败仍保留新版。可在插件详情查看诊断并点击「重载」；开发时也可保存入口脚本触发热重载。仅修改 Settings 不会重启已停用的代次 |
| 运行中回调失败 | 普通 Lua 错误只中止本次回调。宿主记录错误，首次通过 `host` Channel 发出诊断 Alert。预览和凭据输入的错误处理见下文 |
| 原生异常 | LuaJIT 捕获的 C++ 异常传到宿主时，即使在预览或凭据输入中，也停用本代，只报告固定摘要。每代首次致命错误（含启动失败）有一次独立的诊断 Alert |
| CPU 看门狗 | 插件线程连续执行 2 秒仍未回到消息泵时，宿主在 `host` Channel 发出一次 banner Alert。宿主等待通道、配置写入时暂停计时。原生库可在本插件线程上用 `busy_begin` 暂停计时，最外层 `busy_end` 后重新计时 |
| Safe Mode | 各插件独立初始化。下次启动根据原生崩溃记录或可归因的初始化标记，在本次会话隔离对应插件，通过 `host` Channel 告知插件 ID。在插件详情重试时，先复验入口、启用状态与 Settings（含刚接受的待写修改），准备成功才解除隔离。启动和显式重试均在健康运行 5 秒后清除初始化标记 |

### 第二层偏好契约

`island.preferences { mount = function(ctx) ... end, preview = callback }` 在插件顶层登记回调。`preview` 可省略，也可单独用 `island.preview(callback)` 注册。选中插件时，宿主才在原插件线程调用 `mount`。它返回 `{ state?, view, actions?, close? }`。宿主调用 `view(state, session)` 获取 `p.page`。切换插件、关窗、重载或停用会撤销会话，调用可选 `close(session)` 并释放快照与动作路由。

`ctx.settings` 和 `ctx.config.get(key)` 提供当前生效的纯值。`ctx.config.set(key, value)`、`ctx.config.reset(key)` 向宿主提交当前插件的 Settings 写回意图，返回经过校验的生效值，失败抛出 Lua 错误。`ctx.settings` 在同一会话内保持表身份，生效值变更时宿主更新该表并重建视图。复杂表单的临时输入可保存在 `ctx.session` 中，点击保存后再提交。

普通 Settings 编辑每 120 ms 至多向监听 `settings` 的插件投递一次快照，在最后一次修改后静默 400 ms 写盘。写盘前会重读文件并按当前 Header 复验，只写差分、保留注释，恢复默认会删除覆盖键。待写期间卸载插件或修改 Header 使提交失效时，其他插件的有效提交仍可落盘。外部编辑造成 TOML 语法错误时，宿主保留原文件并报告错误行号。

**保存实体草稿**：在 `p.subview` 中用会话局部变量保留输入。取消按钮的 `on_click` 应复用 `on_close` 的动作名或同一个内联函数；与返回一样，即使输入无效也能丢弃草稿。测试连接期间不要调用写入接口。点击保存时调用一次 `ctx.config.commit { settings = { ... }, secrets = { [slot] = bytes } }`。`settings` 是非空的已声明键补丁，实体只保存槽名。可选的 `secrets` 中，字符串替换本插件的凭据，`false` 清除，省略的槽保持原样。不要把凭据放进页面、日志或错误文本。

`p.subview` 首次显示时记录生效值。连续重建时，`on_close` 使用同一动作名或同一个 Lua 函数对象表示同一份草稿，改标题可保留稳定命名字段的编辑和焦点。切换编辑对象时更换动作名或函数；关闭后再打开是新草稿。内联动作仍只在当前页有效。热更新不重置草稿基线；若要保存的同一键已改变，提交报错，取消后重新编辑即可。子视图内（含嵌套行、分节）不能放立即写入的 `p.setting` / `p.settings_section`，请使用 `p.text`、`p.secret` 等输入构件。新建实体时分配未使用的槽，编辑和删除时读取该实体原有的槽。

`custom` 的表递归继承 Header 默认值，数组整项替换。实体数组用唯一的非空字符串 `id` 匹配原有日期、整数和浮点类型，普通数组按位置匹配。返回 Lua 的空容器通过元表保留类型；手写新值时可用 `setmetatable({}, {__island_array=true})` 表示 `[]`，用 `false` 表示 `{}`。`island.forms` 已处理实体、标签和多选的空数组。

显式提交在后台校验整批 Settings、写入凭据并原子替换 `config.toml`，完成后更新 `ctx.settings`，无返回值。清除凭据前应在同次提交中移除所有引用；若仍有引用，宿主拒绝整笔提交。校验、写槽或文件发布失败会抛出 Lua 错误，已改凭据逆序回滚，可保留草稿重试。CredMan 与文件系统没有共同的崩溃事务；回滚本身失败时会单独报告。

**删除与撤销**：用绑定当前实体的内联 `on_delete`，让旧页面上的操作随重建失效。用 `ctx.new_id()` 为新实体和新槽分配不同的标识。传入移除实体后的 `settings` 和 `remove = { title = "工作账号", slots = { "account.1" } }`，无凭据时传 `slots = {}`，不能同时传 `secrets`。宿主立即更新列表数据，显示 5 秒撤销条；撤销仅恢复本次改动的键，同键已更新时拒绝覆盖。即使关窗，宿主仍在到期时清理未被重新写入、未被磁盘或内存 Settings 引用的槽。配置不可读时等恢复后再试；正常退出后，下次启动继续清理。

`session:set(patch)` 浅合并状态并立即重建和投递不可变页面。视图函数报错或返回非法节点时，偏好窗口显示错误，并保留上一次成功的页面、状态和动作；旧页的 `commit` 不能覆盖尚未成功显示的外部改动。动作可引用 `actions` 中的键，或直接传 `function(payload, session)`。页面重建成功后，命名动作按新页解析，旧内联动作失效并提示重新确认。`p.secret` 的替换和清除各自只转交同名、同类的凭据动作。输入动作（包括无载荷的清除）失效或回调报错时，宿主撤销该会话已排队的后续动作，防止用旧值保存。

`ctx.session:is_open()` 在宿主撤销会话时立即返回 `false`，即使 Lua `close` 还在排队。异步回执在保存凭据、写设置或启动下一个任务前应检查会话与请求身份。以下动作读取当前设置，用 `session:set` 更新页面。执行耗时操作时，可先用同一方法显示忙碌状态。

```lua
local p = island.prefs
island.preferences {
  mount = function(ctx)
    return {
      state = {},
      actions = {
        show = function(_, session)
          local low = ctx.config.get("low")
          session:set { result = "预警阈值：" .. low .. "%" }
        end,
      },
      view = function(s)
        local rows = { p.action { label = "查看阈值", on_click = "show" } }
        if s.result then rows[#rows + 1] = p.callout { title = s.result } end
        return p.page { tabs = {{ id = "quota", title = "配额", children = rows }} }
      end,
    }
  end,
}
```

示例读取上文 Header 声明的 `low`。所有 `p` 构造器接受一张具名参数表，返回值只能用于构造页面。完整字段与类型见 [LuaLS 类型声明](../sdk/lua/island.d.lua)。

业务节点和动作可以传 `id`、`visible` 和 `disabled`。非空字符串 `id` 在同级可见项中唯一；普通输入用稳定的容器与字段 ID、命名 `on_change`，即使换序或改文案也能保持编辑。换对象时更换身份。`visible=false` 跳过整棵子树，`disabled=true` 使后代输入和动作失效。子树（含 `trailing`）最多 16 层，不允许循环。

| 构件 | 参数与返回内容 |
|---|---|
| `page`, `subview` | `page { tabs, subview? }` 含 1–3 个 `{id,title,children,actions?}` 子页。`subview {title,on_close,children,footer_actions?}` 承载草稿 |
| `stack`, `grid`, `columns`, `card`, `filter_bar`, `divider` | 前五项接收 `children,gap?`，间距选 `xs/sm/md/lg`，默认 `md`。堆叠的 `axis` 为 `vertical` 或 `horizontal`；筛选栏默认横排。网格和分栏的 `columns` 默认 2，窄列自动回落。卡片可带 `title`。`p.divider {}` 分隔内容 |
| `section`, `row`, `empty` | 分节接收 `title,description?,children,actions?,collapsible?`。行接收 `title,description?,icon?,badge?,modified?,on_reset?,trailing?`。空态接收 `icon,title,description,primary_action?,quick_picks?` |
| `detail`, `tree`, `key_value`, `table` | 详情分节与树枝使用 `title,children`，均可折叠，详情可带 `description`。键值行用 `label,value,icon?`。表格用 `columns={"列名",...},rows={{"值",...},...}`，各行须与列数一致 |
| `summary_strip`, `meter`, `badge`, `callout` | 指标带接收 2–4 个 `items={ {label,value,sub?,tone?,icon?}, ... }`。计量条使用 `value,max?,text?,sub?,tone?,markers?`。徽章使用 `text,tone?,icon?`，反馈条使用 `title,tone?,message?,action?` |
| `metric`, `progress`, `status`, `loading`, `error` | 单项指标直接传一项 `summary_strip` 的字段；进度和状态分别同 `meter`、`badge`。加载和错误同反馈条，加载可省标题，错误采用危险色。`action` 可放重试或取消按钮 |
| `image`, `avatar`, `qrcode` | 图片和头像传二进制 `bytes`（每张最多 8 MiB）；二维码传 `value`（非空 UTF-8，最多 512 字节）。一份页面快照的所有子页及草稿合计最多 16,777,216 像素：相同 `bytes` 的图片和头像按原图面积计一次，相同 `value` 的二维码按生成面积计一次。均须提供非空 `alt`（最多 1024 字节，不含控制字符），仅描述用途 |
| `sparkline`, `line_chart`, `bar_chart` | `label,values,labels?,unit?,tone?`；顺序传有限数字，横轴文字与取样数相同。支持负值，柱形图从零开始 |
| `island_preview` | `{view=IslandViews,accent?}`，直接送入插件生成的真实 Compact / Minimal / Expanded |
| `collection`, `list`, `entity_item`, `template_picker` | 集合与列表使用 `items,empty?,reorderable?,on_reorder?`。实体行需要 `id,title`，可附图标、副标、徽章、计量条、开关、编辑、删除及快捷动作。模板选择器使用 `items={ {id,title,description?,icon?}, ... },on_select` |
| `setting`, `settings_section` | 嵌入静态托管项 `p.setting { key = "low" }` 或 `p.settings_section { keys = {"low","critical"}, title = "配额" }`，省略键列表时展示全部托管项 |
| `action`, `secret`, `range_pair` | 动作使用 `label,icon?,style?,loading?,disabled?,on_click`。凭据输入使用 `label,has_value,masked_hint?,placeholder?,on_change,on_clear`。关联阈值使用 `low,high,min?,max?,step?,unit?,on_change,on_reset?` |
| `link`, `action_group`, `menu`, `confirm`, `dialog` | 链接用 `label,url`，只接受不含凭据的 HTTPS 地址。动作组传 `actions`，菜单另加 `label`。确认框与对话框传 `label,title,message`，前者传 `on_click`，后者传 `actions`；取消由宿主提供 |
| `toggle`, `slider`, `number`, `select`, `text`, `tags`, `color` | 共享 `value,label?,on_change`。数值项可设上下限、步长和单位，选择项传 `options`，文本可附 `validation_error`，标签传数组，颜色可附 `presets` |
| `textarea`, `time_picker`, `file_picker` | `value,label?,placeholder?,on_change`。多行文本按 Enter 换行，失焦提交。时间为 24 小时制 `HH:MM` 或空串。选择单个文件返回路径，取消不回调 |
| `search_select`, `multiselect` | `options={{value=字符串或整数,label=文字},...},label?,value,on_change,searchable?`。默认本地搜索。值唯一；单选未选时可省 `value`。多选传数组，筛选批量操作保留未匹配项，按选项顺序回传 |

`icon` 与 `ui.symbol` 共用符号名或单个字形。`tone` 取 `neutral`、`accent`、`positive`、`warning`、`destructive`。`action.style` 取 `primary`、`secondary`、`subtle`、`destructive`。

文件选择器使用稳定的容器和字段 `id`、命名 `on_change`，可在其他输入失焦触发页面重建后接收结果。选择期间若字段曾隐藏、禁用、切换草稿或路径被外部改动，即使窗口只收到恢复原状的最后一页，旧选择也不会写入。上一次选择的路径得到确认不算外部改动。

运行期 `p.slider` 与 `p.range_pair` 的 `min`、`max` 可省略。`range_pair` 的 `low` 和 `high` 必填且满足 `low <= high`。

### 偏好表单 SDK

`require "island.forms"` 按需加载[纯 Lua 组合库](../sdk/lua/island/forms.lua)。`f.page` 返回 `mount`，每次挂载独立保存草稿、查询和任务，仍由 `island.prefs` 渲染。简单的托管项可直接放在同一页。例：在 Header 的 `==Settings==` 中声明 `services = {type="custom", label="服务", default=[]}`：

```lua
local f = require "island.forms"
island.on("settings", function() end) -- 接收撤销和外部更新，保留当前代
local services = f.entities {
  key = "services", title = "额度服务", searchable = true, reorderable = true, toggleable = true,
  item = function(v) return {title = v.name, subtitle = "低于 " .. v.low .. "% 时提醒"} end,
  editor = f.form { title = "编辑服务", fields = {
    f.text("name", "服务名称", {required = true}),
    f.secret("token", "访问凭据", {required = true}),
    f.slider("low", "提醒阈值", {min = 0, max = 100, default = 20, unit = "%"}),
  }},
}
island.preferences { mount = f.page { tabs = {
  {id = "services", title = "服务", children = {services}},
}} }
```

- `f.page {tabs, close?}` 的 `children` 可混排节点、`function(ctx) return node end`、表单与组合组件。`f.compose(p.grid, {columns=2,children={...}})` 可将组件放进接受 `children` 的容器。视图只读取状态；在动作和异步回执里调用 `ctx.session:set {}` 刷新。
- `f.bind {id,fields,values=function(ctx) return values end,on_change=function(key,value,ctx) ... end}` 绑定即时状态，先用当前选项、范围、必填和字段校验检查输入，再调用 `on_change`。`f.form {key,title,fields,validate?,test?}` 单独使用时编辑一个 `custom` 表，放进 `f.entities` 时省略 `key`。`f.wizard` 改用 `steps={{title,fields},...}`，每步校验，最终一次保存。草稿重建失败时保留上一次成功显示的值和请求。
- 字段用 `f.text / textarea / number / slider / range_pair / toggle / select / search_select / multiselect / tags / color / time_picker / file_picker / secret`，签名均为 `(key,label,options?)`。键由字母、数字、`_` 和 `-` 组成。支持原控件参数、`default`（`range_pair` 用 `{low=10,high=90}`）、`required`、`validate(value,values)`，以及 `visible_when`、`disabled_when`（如 `{custom=true}` 或 `function(values) return ... end`）。条件表各项须同时满足。隐藏、禁用字段不参加字段校验。校验通过返回 `nil`，失败返回提示，表单级校验也可返回按字段键索引的错误表。
- `f.entities` 管理 `custom` 数组，自动生成不可变 `id`、处理编辑、取消、删除撤销和失败重试。`item` 返回实体行的参数表。`toggleable` 管理 `enabled`，配合 `batch=true` 可批量启停筛选结果；筛选时不重排。实体键、字段键和组件 ID 在各自作用域须唯一。
- `secret` 只用于草稿，设置中仅保存槽名，显式清除后写 `false` 以覆盖可能继承的默认槽。`test(values,secret,done)` 用 `secret("token")` 在测试期间读取凭据；可直接返回布尔值，异步测试则返回取消函数并在完成时调用 `done(ok)`。测试不提交，编辑或关闭使旧测试失效。不要在消息泵中阻塞等待网络。
- 草稿选择字段可用 `source(values,done)` 代替 `options`。同步返回选项数组，或启动异步工作后返回取消函数，在插件线程调用 `done(options)`，失败传 `nil`。`depends_on={"account"}` 只能引用前置字段；从已保存值回填时逐级确认选项有效才请求下级。上级变更或失效会撤销旧请求、清空下游选择，过期回执无效。失败可重试。
- 带数据源的可选单选在草稿中用 `nil` 表示未选，保存时写入 `false`，避免 `custom` 表递归合并时恢复 Header 中的默认 ID。读取设置时用 `if settings.device then ... end` 判断。多选与标签清空后保存为空数组。
- `f.authorization {id,title,start,on_success}`：`start(show,finish)` 返回取消函数。用 `show {qr=内容,url=链接,message=提示}` 更新挑战，各字段均可省略；成功用 `finish(result)` 交给 `on_success(result,ctx)`，失败或到期传 `false`。协议、到期检测和凭据存储由插件完成。取消、换草稿或关闭后回执失效。
- `f.rules {key,title,fields={{value="title",label="标题"}},sample=function() return {title="示例"} end}` 编辑优先级有序的包含与排除规则。条件可全部或任一满足，按字面量比较包含、不包含、等于或前缀，忽略 ASCII 大小写。`f.evaluate(items,record)` 返回首条已启用且命中的 `"include"` 或 `"exclude"` 及规则 ID；未命中返回 `nil`。
- `f.tree {id,items,render}` 用 `items(ctx)` 返回 `{id,title,children?,disabled?}` 数组，`render(item,ctx)` 为叶子返回节点数组。树内 ID 唯一。`f.devices {id,items,on_change}` 的叶子改用 `values` 与 `capabilities`（字段数组），例如 `{id="lamp",title="台灯",values={power=true},capabilities={f.toggle("power","电源")}}`。离线用 `disabled=true`；`on_change(id,key,value,ctx)` 由插件按设备 ID 路由，收到新读数后刷新页面。

### 真实业务预览与本机凭据

`preview(request)` 接受 `{kind="activity", channel=id}` 或 `{kind="alert", channel=id, level="peek"|"banner"|"prominent"}`。用当前状态或示例数据调用业务 View 构建函数，返回 `{view=IslandViews, accent?=IslandColor}`，内容要求与发布一致。某个 Channel 未实现可返回 `nil`。请求从入队起限时 300 ms，宿主分别报告未运行、未实现、超时和调用失败。预览只返回快照。

宿主请求预览时，普通回调错误或无效的 View 只让本次请求失败。窗口收到固定摘要，日志与诊断保留插件和预览类型（Activity / Alert），不含异常文本或堆栈，不触发桌面 Alert。后续请求仍可重试。若因原生异常停代，未完成的请求按未运行处理。

渠道卡滚入视口、切换打扰等级或插件应用新 Settings 时，宿主可在未调用 `mount` 的情况下请求预览。回调应只构建视图，不依赖偏好会话或产生业务副作用。切换 Activity 呈现复用同一次返回；只有用户手动「试发」才会重新请求 Alert 并交给桌面 Arbiter。

`ctx.secrets` 与全局 `island.secrets` 访问同一个 Windows 本机凭据库。运行中的插件可在后台访问；开始卸载后所有旧代调用均抛错，包含 `unload` 回调及超时后恢复的代码。

目标名为 `<来源>:<plugin_id>:<slot>`。受管包按签名公钥指纹隔离，同一公钥跨下载源沿用凭据；换签更新时，`island.secrets` 不再返回旧签名的凭据。开发源码按入口文件绝对路径隔离。非敏感 Settings 和 Channel 策略仍按 `@id` 保存。凭据隔离只防误用，不构成沙箱。

| 签名 | 行为 |
|---|---|
| `get(slot) -> string \| nil` | 读取原始字节，槽不存在时返回 `nil` |
| `set(slot, value)` | 写入或替换，本机 Windows CredMan 接收至多 2560 字节 |
| `has(slot) -> boolean` | 判断槽是否存在 |
| `delete(slot) -> boolean` | 删除并报告是否存在 |
| `list() -> string[]` | 按名称排序返回本插件槽位 |

调用失败会抛出 Lua 错误。宿主报告凭据库错误、`p.secret` 的 `on_change`、`on_clear` 及其同步触发的 `view` 错误时只使用固定摘要。配置文件只存槽引用。例如，先用 `local slot = island.settings.api_key` 读取槽名，再用 `island.secrets.get(slot ~= "" and slot or "api_key")` 读取凭据。凭据值只交给实际使用它的调用，避免将其拼入日志、异常、预览或页面快照。

## Activity 与 Alert

用 Activity 承载持续状态，用 Alert 提示一次变化。以下示例使用上文 Header 声明的 Channel：

```lua
local ui = island.ui
local function level(pct)
  local value = ui.text(pct .. "%", { key = "pct", style = "metric", transition = "numeric" })
  local icon = ui.symbol("Download", { key = "icon" })
  return {
    compact = { leading = icon, trailing = value },
    minimal = icon,
    expanded = { size = "s", leading = icon, center = ui.text("配额"), trailing = value },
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
  local text = ui.text("配额不足 " .. pct .. "%")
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

`view` 在插件线程执行，结果作为不可变快照交给 UI。`expanded.size` 取 `"s"`（无 `bottom`）、`"m"`（默认）、`"l"`，Activity 还可选 `"xl"`（480 × 260 DIP，`bottom` 高 140 DIP）。

Alert 不可指定 `"xl"`。强提醒按 XL 展开，即使声明 `"s"`，`bottom` 中的开关与滑块也能交互；改为 `banner` 恢复 S 档后，迟到的调整请求会被丢弃。作者在各 Slot 内自由排版，未提供的 Slot 留空。

- **Activity** 各呈现可选。**Alert 发布、更新后的快照和预览**必须同时有 Compact 与 Expanded 内容：Compact 至少提供一侧，Expanded 至少提供一个可用 Slot。空容器、占位空白、空字符串和无绘制指令的画布不算内容。`peek` 用 Compact，`banner` / `prominent` 用 Expanded。缺项报错，更新失败保留原快照。
- **迁移**：同一 Activity 的锚点与展开体之间，只按相同的显式 `key` 和带 Key 容器内的相对子路径迁移。需要同时显示两份时不要共用 Key。重复 Key 只有树序第一项获得稳定身份，详见 [ADR-0008](adr/0008-display-model-channels-attached-expansion.md#附着展开与液态迁移)。
- **多页操作**：在同一档位内上下翻页用 `ui.pager`。要切换整个展开体或改变 `size`，用 `state` 切换 `view`，宿主负责形变。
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
| `ui.pager{ key=, ...pages }` | 同一 Activity 的 Expanded 内最多一个，须直接放在 Slot 根部。按顺序提供 1–8 个有内容的 View，自动在展开体右侧显示页码指示器。S 无 `bottom`，Alert 不支持分页 |
| `ui.page_indicator(page, count, opts?)` | 独立的只读竖排页码指示器，适合插件自行管理页面的场景。两个参数均为整数，`1 ≤ page ≤ count ≤ 8`。单页不占空间 |
| `ui.list{ key=, ...items }` | `expanded.bottom` 的紧凑短列表，M 一行，L / XL 一至两行。每行可只读或整行点击 |
| `ui.spacer(min?, opts?)` | 弹性空白，`min` 是参与分配的起始长度 |
| `ui.text(content, { style=, color=, lines=, truncate=, transition= })` | 字符串或片段数组。`style` 对应视觉规格的字号阶梯：`label` `metric` `title` `subtitle` `kpi` `caption`（`metric` `kpi` `caption` 自带等宽数字）；`transition`：`numeric`（数字滚动）`blur`（模糊替换）`fade`（淡入缩放）。不指定过渡时，保持稳定 `key` 且原文不变的单行纯文本可随重排平滑改变字号 |
| `ui.image(src, { size=, corner=, fit=, placeholder=, fallback= })` | 图像，默认沿用原来的拉伸和加载失败报错行为；可居中裁剪、等比完整显示或指定占位色和备用源 |
| `ui.avatar_group(items, { size=, limit= })` | 从左到右叠放的圆形头像，按成员 Key 重排和迁移；只读取显示范围内的成员 |
| `ui.symbol(name, { size=, color=, badge= })` | 传内置语义名（见 [IslandSymbolName](../sdk/lua/island.d.lua#L11)）或单个 `Segoe Fluent Icons` 字形；未知名称报错。`size` 为正数字号。可选 `badge` 指定底色，按实际呈现使用封面尺寸、圆角与默认字号 |
| `ui.progress(v, { color=, buffer=, segments=, indeterminate=, track= })` | 只读线性进度，`v` 限制在 `[0,1]`，前景缺省用强调色，轨道 `track` 缺省为 `#FFFFFF1A` |
| `ui.ring(v, opts?)` | 只读进度环，默认从正上方顺时针走一圈 |
| `ui.gauge(v, opts?)` | 只读仪表，默认从左下经正上方到右下，满值保留底部开口 |
| `ui.spinner({ key=, size=, color= })` | 不确定进度。可选 `size` 为正数直径，默认 `22 DIP`；可选 `color` 默认用强调色。通用选项同其他 View |
| `ui.waveform(samples, opts?)` | 居中波形。`progress` 为已播放比例，默认 `1`，未播放部分变暗 |
| `ui.equalizer(levels, opts?)` | 底部对齐的圆头频谱柱，每个频带对应一个读数 |
| `ui.sparkline(values, opts?)` | 从左到右绘制趋势线，右侧圆点是最新读数 |
| `ui.slider(v, on_commit, opts?)` | 可拖动滑块，数值限制在 `[0,1]`，可选 `color`，缺省用强调色。仅在 Expanded 内独立交互，在 Compact、Minimal 或按钮内显示为只读进度 |
| `ui.toggle(value, on_change, opts?)` | 状态开关，`value` 必须是布尔值。可选 `color` 指定开启色，缺省用强调色。仅在 Expanded 内独立交互，在 Compact、Minimal 或按钮内只读 |
| `ui.stepper(value, on_change, opts)` | 受控步进器。必填 `key`、`min`、`max`、`step`，可选 `color` 为读数着色。Expanded 左减右加，Compact、Minimal 或按钮内只显示读数 |
| `ui.segmented(value, on_change, opts)` | 受控的分段单选。`opts` 包含组 `key`、可选 `color`（缺省用强调色）及连续排列的 2–4 个等宽选项。仅在 Expanded 内独立交互，在 Compact、Minimal 或按钮内显示当前标签 |
| `ui.canvas(w, h, draw, opts?)` | 插件线程调用 `draw(g)`，记录本地 DIP [画布指令](#画布指令)：线段、矩形、路径、圆弧、贝塞尔曲线、渐变和裁剪 |
| `ui.button(child, on_click, opts?)` | 可选 `accent` 用于浅底；支持 `disabled`、`loading`、`selected`、`accessible_name`、`on_long_press` 和 `repeat_ms`。仅在禁用或加载时可传 `nil` 代替 `on_click` |

通用选项为 `key`、`padding`、`frame = { w=, h=, min_w=, max_w=, min_h=, max_h= }`、`layout_priority`、`shrink`、`opacity`（`ui.list` 固定排版，只接受 `key` 和列表项）。长度以 DIP 计。`frame.w = "fill"` 在水平栈中与其他弹性项平分扣除固定内容和间距后的剩余宽度。`frame.w = "fit"` 按内容实测宽度收拢容器，弹性子项只在其内部伸展。例如在 `ui.zstack` 中，底层轨道可以匹配上层图文宽度。View、快照和预览的颜色接受 `#RRGGBB` / `#RRGGBBAA`，原色保留；按钮浅底与强提醒描边透明度叠乘指定的 alpha。Settings 的 `color` 只接受六位 RGB。

`padding = 4` 设置四边。`padding = {8, 4}` 和 `padding = {x=8, y=4}` 都将左右设为 8、上下设为 4。表中可用 `left`、`right`、`top`、`bottom` 单独覆盖对应边。

**栈布局**：所有 View 还可指定下列选项。例如在 Compact 的 `leading` 中，名称让出空间，保留图标和读数：

```lua
local ui = island.ui
local leading = ui.hstack { spacing = 6,
  ui.symbol("Download", { shrink = false }),
  ui.text("华东地区离线地图更新", { frame = { min_w = 24, max_w = 112 } }),
  ui.text("86%", { style = "metric", layout_priority = 1 }),
}
```

- `layout_priority` 是有限数，默认 `0`。`hstack` 按宽、`vstack` 按高比较直接子项，空间不足时值小的先压缩，同级按下限以上的长度等比压缩。只在本栈比较，不改变树序、`zstack` 的叠放顺序或 Activity 的 Priority。
- `shrink = false` 将理想尺寸作为主轴下限，默认 `true`。`frame.w = "fill"` 的起始宽度是 `0`，要为它预留宽度请用 `min_w`。
- `frame` 另可指定 `min_w`、`max_w`、`min_h`、`max_h`，均为含 `padding` 的非负有限 DIP，同轴下限不能大于上限。先将内容尺寸或指定的 `w`、`h` 限制在此范围内，再把余量均分给弹性项；达到上限就把余量让给其他弹性项。
- 父级空间不足以容纳各下限时，先收紧间距，再等比压缩下限，始终以 Slot 为界。内容宽或高为零的子树没有命中区，显式限为零时同 Key 的迟到动作也失效。

图标与 `@icon`、偏好页共用同一组语义名。例如 `ui.symbol(saved and "HeartFill" or "Heart", { color = "#FF453A" })` 表示收藏状态，`ui.symbol("Sync", { size = 16 })` 表示同步。图标本身只显示状态，需要操作时放入按钮。

**开关请求**：单击或键盘聚焦后按 `Enter` / `Space`，调用 `on_change(not value)`。参数是请求的新状态；开关只显示插件发布的值。接受时用 `act:set` 回传，拒绝时可保留原值。切换开关不会结束 Alert，可用 `a:update` 更新其 `view`。与按钮一样按最新快照解析回调；换代、换动作、目标变为只读或已达到请求状态时丢弃迟到的请求。切换对象时更换 `key`。

```lua
local act
act = island.activity {
  id = "reminder", state = { enabled = false },
  view = function(s)
    return {
      compact = { leading = ui.text("专注提醒"), trailing = ui.text(s.enabled and "开" or "关") },
      expanded = { size = "s", center = ui.text("专注提醒", { style = "title" }),
        trailing = ui.toggle(s.enabled, function(enabled)
          act:set { enabled = enabled }
        end, { key = "reminder" }) },
    }
  end,
}
```

**短列表**：将 `ui.list` 放在 `expanded.bottom` 或其中的 `ui.pager` 整页，按插件声明的档位校验。列表项从 `1` 连续排列；空列表、超额、嵌套或放错 Slot 会报错。较长列表可每页传一个短列表；没有数据时改用说明文字。

列表和每项都必须指定 `key`，项 Key 在同一列表内唯一，跨页、重排时跟随对象和操作。普通 View 的 Key 不能以内部前缀 `\0list\0` 开头（`\0` 表示 NUL）。每项必填 `title`，可选 `subtitle`、`icon`（同 `ui.symbol`）、`trailing`（右侧读数或状态）和 `on_click`。字符串须为非空单行。标题和状态用 `blur`，含 `0–9` 的读数用 `numeric`，过长时单行截断，窄屏优先保留标题。省略回调即只读；可点击行沿用 `ui.button` 的反馈和键盘导航（`Tab` 移焦，`Enter` / `Space` 激活）。点击按列表和项的 Key 找最新回调，移除或改为只读后旧点击失效。

```lua
local focus
focus = island.activity {
  id = "focus", state = { minutes = 15 },
  view = function(s)
    return {
      compact = { leading = ui.text("专注记录") },
      expanded = { size = "l", center = ui.text("今日专注", { style = "title" }),
        bottom = ui.list { key = "tasks",
          { key = "read:add", title = "阅读", subtitle = "点按增加 5 分钟", icon = "Clock",
            trailing = s.minutes .. " 分钟",
            on_click = function() focus:set { minutes = focus.state.minutes + 5 } end },
          { key = "music", title = "练琴", icon = "Music", trailing = "已完成" },
        },
      },
    }
  end,
}
```

**不确定进度**：等待时声明一次 `ui.spinner`，宿主按合成器帧时间驱动圆弧，无需插件定时器。降低动态效果和偏好预览显示静态弧。拿到读数后可换成 `ui.ring`，结束时从 View 移除。跨呈现使用相同 `key` 可让圆弧随单元迁移：

```lua
local function status(fraction, size)
  if fraction == nil then
    return ui.spinner { key = "download", size = size }
  end
  return ui.ring(fraction, { key = "download", frame = { w = size, h = size } })
end

local function view(s)
  return {
    compact = { leading = status(s.fraction, 22), trailing = ui.text("下载中") },
    minimal = status(s.fraction, 22),
    expanded = { size = "s", leading = status(s.fraction, 48), center = ui.text("下载中") },
  }
end
```

**采样图**：三者均为只读 View，接收从 1 开始、无空洞的 2–128 项数组。读数和 `progress` 必须是 `[0,1]` 内的有限数。图形默认使用强调色，支持 `color` 和通用选项。插件根据数据源发布快照，宿主在同 Key、同类型和同点数之间平滑过渡，数据停止变化后停帧。不同量程先由插件归一化。

```lua
local bars = ui.equalizer({0.25, 0.78, 1, 0.49, 0.64}, { key = "bands" })
local wave = ui.waveform({0.1, 0.6, 0.8, 0.2, 0.5, 1, 0.3, 0.1}, { key = "wave", progress = 0.35 })
local load = ui.sparkline({0.16, 0.25, 0.22, 0.55, 0.42}, { key = "cpu", frame = {w = "fill"} })
```

**进度环与仪表**：`v` 是有限数，限制在 `[0,1]`。`ring` 的量程为 `360°`，`gauge` 为 `270°`。保留同一 `key` 更新读数，宿主会从当前进度平滑续接。

| 共用选项 | 规则 |
|---|---|
| `color` / `width` | 默认用强调色。环宽为正数 DIP，缺省为直径的 `1/11`（限制在 `2–4 DIP`），指定值最多取实际半径。默认 `22 × 22 DIP`，用 `frame` 改尺寸，非正方形取短边并居中 |
| `start_angle` | 从正上方顺时针量取的度数，允许负数和多圈。缺省 `ring` 取 `0`，`gauge` 顺时针取 `225`、逆时针取 `135` |
| `direction` | `"clockwise"`（默认）或 `"counterclockwise"`；指定起点后仅改变读数增长方向 |
| `cap` | `"flat"`（默认平头）或 `"round"`（圆头）。圆头仅限连续轨道，半径为环宽的一半。零值不画前景，进度环满值闭合；仪表两端向内收，保留 `90°` 开口 |
| `segments` | `1–60` 的整数，默认 `1` 为连续轨道。分段后保留段内连续进度 |
| `center` | 居中叠放的 View，不撑大环。Compact / Minimal 宜用小符号，Expanded 可放带 `numeric` 的短读数；按内径选内容 |

```lua
local remaining = ui.ring(0.75, {
  key = "remaining", width = 2.5, start_angle = 90, direction = "counterclockwise",
  segments = 8, center = ui.symbol("Timer", { size = 12 }),
})
local load = ui.gauge(0.64, {
  key = "load", frame = { w = 56, h = 56 }, width = 5, cap = "round", color = "#30D158",
  center = ui.text("64%", { style = "metric", transition = "numeric" }),
})
```

同心多环用 `ui.zstack` 居中叠放。每圈保留独立的 `key`，宿主分别续接读数。跨呈现迁移时可省略 `width`，让环宽跟随实时直径。

```lua
local function ring(key, value, size, color)
  return ui.ring(value, { key = key, frame = { w = size, h = size }, color = color, cap = "round" })
end
local rings = ui.zstack {
  ring("move", 0.75, 96, "#FF375F"),
  ring("exercise", 0.60, 80, "#AEF633"),
  ring("stand", 5 / 12, 64, "#32D9FA"),
}
```

**图像与头像**：`src` 和 `fallback` 接受插件内相对路径、`{ bytes = s }` 或 `{ hicon = ptr }`。插件线程在构造 View 时通过 WIC 解码拷贝，返回后即可释放 `HICON`。源不变时可复用已构造的 View，避免每次更新都读取文件。

- `ui.image` 的 `size` 为正数边长或 `{w=, h=}`，省略时使用当前呈现的封面尺寸。`corner` 指定圆角半径。`fit` 取 `"stretch"`（默认，拉伸填满）、`"cover"`（等比铺满，居中裁剪）或 `"contain"`（等比居中，完整显示）。留白透出底色。
- 数据未就绪时传 `ui.image(nil, { placeholder = "#FFFFFF1A" })`，就绪后用同一 Key 发布图像。宿主不轮询。文件读取、解码或图标拷贝失败，或预缩放后任一边超过 `16384` 像素时，仅尝试一次 `fallback`；仍失败或未提供备用源时，若有 `placeholder` 就在原位置填入指定颜色，否则抛出 Lua 错误。PNG 块截断或缺少完整 `IEND` 视为加载失败；块内数据损坏仍以 WIC 的解码结果为准。参数类型错误直接报错。
- `ui.avatar_group` 接受连续数组，每项为 `{ key?, src?, placeholder?, fallback? }`。源缺失或加载失败默认用 `#FFFFFF1A`。`size` 为直径（`1–64`，默认 `22`），`limit` 为显示数量上限（整数 `1–8`，默认 `4`）。超出部分不读取、不解码。推荐给每个成员使用唯一且不随排序改变的 `key`；只指定组 Key 时未命名成员按位置匹配。人数多时可另用 `ui.text` 表示总数。

```lua
local people = {
  { key = "lin", src = "lin.jpg" },
  { key = "mo", src = "mo.png", fallback = "guest.png" },
  { key = "yu", placeholder = "#395377" },
}
local cover = ui.image("lake.jpg", {
  key = "cover", size = 52, fit = "cover", fallback = "default.jpg", placeholder = "#FFFFFF1A",
})
island.activity { view = function()
  return {
    compact = { leading = ui.avatar_group(people, { key = "team" }), trailing = ui.text("一起听") },
    minimal = ui.avatar_group(people, { key = "team", limit = 1 }),
    expanded = { size = "s", leading = cover, center = ui.avatar_group(people, { key = "team", size = 40 }) },
  }
end }
```

**只读进度条**：`buffer` 是已缓冲到的位置（限制在 `[v,1]`），用较浅的前景色显示。`segments` 是等长段数（整数 `1–64`，默认 `1`），段内连续填充。`indeterminate = true` 时仍传入有限数字 `v`，但不显示完成度和缓冲；用文字说明当前阶段。宿主仅在可见时驱动短条往返，降低动态效果和偏好预览中短条静止居中。

```lua
local function download(ready)
  if not ready then
    return ui.progress(0, { key = "download", indeterminate = true })
  end
  return ui.progress(0.42, {
    key = "download", buffer = 0.73, segments = 5, color = "#64D2FF", track = "#163344",
  })
end
```

**文字片段与省略**：`ui.text` 的第一个参数可传连续数组（1–64 项）。每项是字符串或 `{ text = 字符串, color = 颜色, highlight = 布尔值 }`，后两项可选。片段按原样拼接，空格由作者提供。`color` 只覆盖本片段，缺省继承整段颜色；`highlight = true` 在可见文字后铺同色浅底。整段共用一个字号、Key 和 Transition；有局部样式时 `numeric` 回退为整段 `blur`。将完整的 emoji、组合字符放在同一片段。

```lua
local ui = island.ui
local status = ui.text({ "还剩 ", { text = "3 分钟", color = "#FF9F0A", highlight = true } })
local file = ui.text({
  "设计稿 / 冬季作品集 / 最终交付 / 海报", { text = ".pdf", color = "#30D158" },
}, { key = "file", style = "title", frame = { w = 168 }, truncate = "middle" })
```

单行超宽时，`truncate` 指定省略位置：`"tail"`（默认）保留开头，`"head"` 保留末尾，`"middle"` 尽量保留两端。省略号使用整段颜色，不带高亮；宽度不足以显示省略号时留空。`lines` 是最大行数（整数 1–255，默认 1），受 Slot 和 `frame.h` 限制；Compact 和 Minimal 始终单行。多行或含显式换行符时使用尾部省略。

**按钮状态和手势**：

- `disabled`、`loading`、`selected` 均为布尔值，缺省 `false`。禁用保留空间并使用禁用色；加载按原内容测量，居中显示加载标记。两者均暂停整棵子树的回调，键盘移焦时跳过。`selected` 由插件声明，宿主不自动翻转。
- `accessible_name` 为非空白且不含 NUL 的字符串，键盘聚焦时向 Windows 辅助功能报告。缺省取首个非空文本。图标按钮请显式提供动作名称，如「播放下一首」。
- 默认鼠标松手、键盘 `Enter` / `Space` 按下时调用 `on_click()`。设置 `on_long_press` 或 `repeat_ms` 后，左键或激活键短按改为松手点击；按住 `500 ms` 调用一次 `on_long_press()`，没有此回调则调用 `on_click()`，松手不再点击。`repeat_ms` 为 `50–60000` 的整数毫秒，指定后按此间隔重复刚才的动作。Alert 仍在首次动作时结束。
- 宿主计时，插件不需要定时器。移出按钮、起拖、`Esc`、失焦、失去捕获、翻页、隐藏、换代或目标失效都取消手势。慢插件的待处理连发只保留最新一次，松手后丢弃。回调仅在同一代次、同一呈现的最新 View 中按 Key 或树路径查找；不同对象或操作请换 Key，回调内通过 `act.state` 核对状态。

```lua
local ui, act = island.ui
local function add() act:set { n = math.min(60, act.state.n + 1) } end
act = island.activity {
  state = { n = 0, pinned = false },
  view = function(s)
    return {
      compact = { leading = ui.text("计数"), trailing = ui.text(tostring(s.n)) },
      expanded = { center = ui.text("计数 " .. s.n), bottom = ui.hstack { spacing = 10,
        ui.button(ui.symbol("Add"), add, {
          key = "add", accessible_name = "增加一次", disabled = s.n >= 60, repeat_ms = 120,
        }),
        ui.button(ui.text("置顶 · 长按清零"), function()
          act:set { pinned = not act.state.pinned }
        end, {
          key = "pin", selected = s.pinned,
          on_long_press = function() act:set { n = 0 } end,
        }),
      } },
    }
  end,
}
```

**滑块提交**：常态与只读进度条相同，仅拖动时显示定位点。按下定位，拖动预览由宿主绘制，松手调用一次 `on_commit(value)`。键盘导航时用 `Tab` 移焦，`←` / `↓` 减少、`→` / `↑` 增加，每步 `0.01`，值改变即提交。`Esc`、失去捕获、换代或目标消失取消拖动。与按钮一样按最新快照解析回调，换对象时要换 `key`。拖动中同一目标可继续发布读数，松手后用下一份快照确认结果；拒绝时回传原值。

```lua
local act
act = island.activity {
  id = "volume", state = { level = 0.6 },
  view = function(s)
    return {
      compact = { leading = ui.text("音量") },
      expanded = { size = "m", center = ui.text("音量"),
        bottom = ui.slider(s.level, function(value)
          act:set { level = value }
        end, { key = "volume" }) },
    }
  end,
}
```

**上下分页**：滚轮、触控板纵向滚动或在展开体上向上拖动进入下一页，反向回上一页。键盘导航用 `PageUp` / `PageDown`，未聚焦滑块时也可用 `↑` / `↓`。从滑块上按下始终调整进度；从普通按钮起拖只翻页。`Esc` 或失去捕获取消拖动。到达首尾后不循环。

```lua
local ui = island.ui
island.activity {
  id = "transfer",
  view = function()
    return {
      compact = { leading = ui.text("传输") },
      expanded = {
        center = ui.text("离线地图", { style = "title" }),
        bottom = ui.pager {
          key = "details",
          ui.progress(0.64, { key = "progress" }),
          ui.text("已下载 64 MB / 100 MB", { key = "summary" }),
        },
      },
    }
  end,
}
-- 自行切换整页时，可将 ui.page_indicator(2, 3) 放在 trailing。
```

宿主预排所有页，只让当前页的动作参与交互。翻页不调用 Lua，也不改变 Presentation。给每页根 View 独立的 `key`，重排后跟随当前 Key；缺省按位置，删除当前页后选原位置或末页。更换分页器 Key、重载插件或收起后重新展开从第一页开始。跨 Compact 与 Expanded 迁移的元素放在固定 Slot，分页内容不参与迁移。

**步进器**：四个数都须有限，`min < max`，`0 < step ≤ max - min`。`value` 须为范围内从 `min` 起的整步刻度或 `max`。最后不足一步时到达 `max`，减一次回到上一整格。读数保留上下限和步长所需的小数位，变化时使用 `numeric`。相邻刻度（包括不足一步的上限）无法区分或统一小数位后的整数超出 `i128` 范围时，构造即报错。

Expanded 中，扣除显式尺寸限制、内边距和父栈间距后，步进器还需要两处各 `10 DIP` 的列间距。可用宽度不超过 `20 DIP` 时只保留读数，两侧均不接收迟到的点击。

推荐放在 Activity 的 `expanded.bottom`。用 `Tab` / `Shift+Tab` 移焦，短按鼠标左键或 `Enter` / `Space` 在松开时调用一次 `on_change(新值)`。按住 `500 ms` 开始步进，此后每 `100 ms` 一步；松开、移出或抵达边界即停止。到边界时对应一侧变暗，不可点击或聚焦。回调通过 `act:set` 确认新值，不更新则保留原值。`key` 要非空且在同一呈现中唯一；同一对象用稳定 Key，连续调节按最新快照步进，切换对象时换 Key。Alert 中激活按钮会结束 Alert。

```lua
local ui, act = island.ui
act = island.activity {
  id = "speed", state = { rate = 1 },
  view = function(s)
    local rate = ui.stepper(s.rate, function(value)
      act:set { rate = value }
    end, { key = "speed", min = 0.5, max = 2, step = 0.1, color = "#30D158" })
    return {
      compact = { leading = ui.text("播放倍速"), trailing = rate },
      expanded = { size = "m", center = ui.text("播放倍速"), bottom = rate },
    }
  end,
}
```

**分段选择**：组 `key` 在同一呈现内唯一，选项 `key` 在组内唯一。两者和 `label` 都是非空字符串；`value` 必须是某个选项的 `key`。`disabled = true` 保留该项宽度，允许显示为当前值，但不能选择。重排时保留 Key，切换操作对象时更换组 Key。

单击或用 `Tab` / `Shift+Tab`、`←` / `→` 移焦后按 `Enter` / `Space`，仅在选择其他可用项时调用 `on_change(key)`。按同代最新快照核对组和选项，已选、禁用或已移除的选项不触发回调。通过 `act:set` 或 `a:update` 回传新值后，共用强调底才移向新选项；不回传即保留原值。切换选项不会结束 Alert。

```lua
local act
act = island.activity {
  id = "filter", state = { filter = "all" },
  view = function(s)
    return {
      compact = { leading = ui.text("任务") },
      expanded = { size = "m", center = ui.text("任务筛选"),
        bottom = ui.segmented(s.filter, function(key)
          act:set { filter = key }
        end, {
          key = "task-filter", color = "#64D2FF",
          { key = "all", label = "全部" },
          { key = "todo", label = "待办" },
          { key = "done", label = "已完成", disabled = true },
        }) },
    }
  end,
}
```

### 画布指令

`ui.canvas(w, h, draw, opts?)` 的宽高均为非负数。原点在画布左上角，向右、向下为正，所有坐标和尺寸为有限 DIP。`draw(g)` 同步执行一次，返回后 `g` 失效。宽或高为零时仍录制指令，但不绘制。宿主将整幅画缩放到 View 的实际尺寸，裁掉画布外的部分；过渡期间不回调 Lua。

| 指令 | 行为 |
|---|---|
| `g:line(x1, y1, x2, y2, opts?)` | 线段描边 |
| `g:rect(x, y, w, h, opts?)` | 填充矩形，`corner` 为非负圆角半径，默认 `0` |
| `g:path(points, opts?)` / `g:fill(points, opts?)` | 折线描边（`closed=true` 时闭合）/ 闭合填充。点列按顺序给出，每个点可用 `{x=8, y=4}` 或 `{8, 4}` |
| `g:arc(cx, cy, radius, start, sweep, opts?)` | 圆弧描边。正右方为 `0°`，顺时针为正。`start` 为起始角，`sweep` 为扫角，范围 `[-360, 360]`，`0` 不画，`±360` 为整圆 |
| `g:bezier(points, opts?)` | 二次或三次贝塞尔曲线描边：按顺序给出起点、一个或两个控制点、终点 |
| `g:linear_gradient(x1, y1, x2, y2, stops)` | 从起点到终点的线性渐变，端点不能重合 |
| `g:radial_gradient(cx, cy, radius, stops)` | 从圆心到圆周的径向渐变 |
| `g:clip(x, y, w, h, draw)` | 仅在矩形内显示 `draw(g)` 的指令，原点不变。最多嵌套 8 层，取交集。回调报错时丢弃本层指令并向外抛错 |

描边的 `width` 默认为 `1`。`line`、`path` 允许零线宽，`fill` 也接受 `width=0`，不影响填充。圆弧和贝塞尔曲线的线宽、圆弧半径和径向渐变半径必须为正；矩形与裁剪的宽高允许为零。描边和填充的 `color` 默认为白色，可指定颜色字符串或复用渐变。渐变构造器只返回画刷；`stops` 是 2–16 个 `{偏移量, 颜色字符串}`，偏移量在 `[0, 1]` 内严格递增。色标间按预乘透明度在 sRGB 中插值，两端以外保持最近色标的颜色。

```lua
local chart = island.ui.canvas(120, 22, function(g)
  local tint = g:linear_gradient(24, 0, 120, 0, {{0, "#0A84FF"}, {1, "#30D158"}})
  g:arc(11, 11, 9, -90, 270, {width=2, color="#0A84FF"})
  g:clip(24, 0, 96, 22, function(g)
    g:bezier({{20, 18}, {50, -16}, {84, 38}, {124, 3}}, {width=2, color=tint})
  end)
end)
```

## 可选呈现模块

`local p = require "island.presentation"` 在当前 VM 首次使用时加载。可只取 `p.color`、`p.gap`、`p.size`，也可组合 `p.badge`、`p.titles`、`p.dial`、`p.actions`、`p.timeline` 和以下只读行。

| 构造器 | 内容与适用 Slot |
|---|---|
| `p.status { key, icon, label, color? }` | 符号和短文案，`color` 用于符号。适合 Compact 任一侧、Expanded 的 `center` 或 `trailing`。 |
| `p.metric { key, value, unit, style?, color? }` | 有限数值和单位，`color` 用于数值。可传 `"9.0"` 等数字字符串保留小数位。默认 `style = "metric"`，适合 Compact 或 Expanded 的 `trailing`；大号 `"kpi"` 建议放在 Expanded 的 `center`。 |
| `p.progress_row { key, value, color? }` | 弹性只读进度条和整数百分比，`color` 用于进度条。`value` 须在 `[0,1]`，四舍五入，只有 `1` 显示 `100%`。适合 Compact 的 `trailing` 或 Expanded 的 `bottom`（M/L）。 |

每行返回普通 `IslandView`，不带按钮或拖动操作。`key`、`icon`、`label`、`unit` 必须是非空白字符串。同一行刷新或跨呈现迁移时复用 `key`，不同行用不同 Key，避开模板占用的 `icon`、`title`、`sub`。数值和百分比用 `numeric`，状态文案和单位用 `blur`。数字字符串不含空白和控制字符，长读数请缩短精度或放入 `center`。进度行固定预留 `36 DIP` 右对齐百分比，进位时轨道不变宽。Minimal 只保留符号、封面或进度环。

`p.activity` 和 `p.alert` 返回普通 `IslandViews` 表，任何 Slot 都能替换。用上文 Header 的 `level` Channel 发布剩余流量：

```lua
local p, ui = require "island.presentation", island.ui
island.activity {
  channel = "level", state = { left = 12, total = 20 },
  view = function(s)
    local left = p.metric { key = "left", value = s.left, unit = "GB" }
    local views = p.activity {
      size = "m", icon = "Download", color = p.color.accent,
      title = "剩余流量", compact_title = true, status = left, trailing = left,
      bottom = p.progress_row { key = "quota", value = s.left / s.total },
    }
    views.expanded.center = ui.vstack { align = "start", spacing = p.gap.title,
      views.expanded.center,
      p.status { key = "period", icon = "Calendar", label = "本月有效", color = p.color.secondary },
    }
    return views
  end,
}
```

模板中 `status` 放在 Compact 右侧，`trailing`、`bottom` 属于 Expanded。`p.actions` 接收一至三项，每项需要非空 `key` 和 `label`、`icon` 中至少一项。两者同时提供时图标在前，整列是一个按钮。可选 `size`（图标字号）、`accent`、`selected`、`loading` 和 `accessible_name`（默认 `label` 或图标名）。可用动作须传 `on_click`，`loading = true` 时可省略，`disabled = true` 时必须省略。签名与完整令牌见[模块源码](../sdk/lua/island/presentation.lua)，样式与交互见[插件呈现](design/plugin-presentation.md)。

```lua
-- 在 view(s) 中返回给 Expanded 的 bottom，act 为当前 Activity。
local p = require "island.presentation"
local actions = p.actions {
  { key = "pin", icon = "Pin", label = "置顶", selected = s.pinned,
    on_click = function() act:set { pinned = not act.state.pinned } end },
  { key = "sync", icon = "Sync", label = "同步", loading = s.busy,
    on_click = function()
      act:set { busy = true }
      island.after(1000, function() act:set { busy = false } end)
    end },
  { key = "share", icon = "Share", accessible_name = "分享清单", disabled = true },
}
```

### 时间轴

`p.timeline { key, position, duration, color?, on_seek?, controls? }` 返回 Expanded 的 `bottom` View。单独使用选 M；`controls` 可传入 `p.actions` 返回的动作行，此时选 L。

- `position` 和 `duration` 都是有限的**秒数**，可含小数。`duration` 必须大于零，时长未知时省略时间轴。当前位置限制在 `[0, duration]`，只有时标向下取整，分别显示为 `m:ss` 或满一小时后的 `h:mm:ss`。
- 省略 `on_seek` 时显示只读 `ui.progress`；提供回调时使用 `ui.slider`。`color` 缺省用强调色。松手或键盘调节时，`on_seek(seconds)` 收到最新快照对应的目标秒数（含首尾，保留小数），插件用下一份快照确认或回传原值。时间轴不自行计时。
- `key` 是轨道的非空字符串 Key，读数更新时保持不变，切换目标时更换，避免迟到的提交作用到新对象。两端时标占用 `key .. ":pos"` 与 `key .. ":dur"`，同一呈现内不要重复使用这些 Key。

```lua
local p = require "island.presentation"
local act
local function seek(seconds) act:set { position = seconds } end
act = island.activity {
  state = { clip = "clip-7", position = 96.5, duration = 243, locked = false },
  view = function(s)
    return p.activity {
      size = "l", title = "片段预览", compact_title = true, icon = "Video", color = p.color.accent,
      bottom = p.timeline {
        key = s.clip .. ":seek", position = s.position, duration = s.duration,
        on_seek = not s.locked and seek or nil,
        controls = p.actions {
          { key = s.clip .. (s.locked and ":unlock" or ":lock"),
            label = s.locked and "允许定位" or "设为只读",
            on_click = function() act:set { locked = not s.locked } end },
        },
      },
    }
  end,
}
```

### 操作反馈

`p.feedback { kind, title, subtitle?, action? }` 生成普通 `IslandViews`。`kind` 为 `info`（提示）、`success`（成功）、`warning`（注意）或 `error`（失败）。Compact 显示符号和短标题，Expanded-S 可补充一句说明；有后续操作时用 Expanded-M，`action` 接收单个 `p.actions` 动作。模板本身不发布 Alert，也不计时。`peek` 只显示 Compact，必要操作还需保留在 Activity 或来源应用中。

标题、说明和文字动作须为非空白单行文本。动作 Key 不得与模板的 `icon`、`title`、`sub` 重复。开始和完成时按同一 ID 发布，前一条提醒已过期也能显示结果：

```lua
local p = require "island.presentation"
local function exporting()
  island.alert { id = "export", view = p.feedback { kind = "info", title = "正在导出" } }
end
local function exported()
  island.alert { id = "export", view = p.feedback {
    kind = "success", title = "已导出", subtitle = "文件已保存到下载目录",
  } }
end
```

### 只读倒计时与状态标签

以下构造器都返回单个 `IslandView`。`key` 必须是非空字符串。同一对象的读数或阶段变化时保留 Key，跨呈现复用它即可迁移。

- `p.countdown { key, remaining, style?, color? }` 显示插件发布的有限剩余秒数。向上取整后，不足一小时用 `m:ss`，从一小时起用 `h:mm:ss`，不按天回绕。最后不足一秒显示 `0:01`，到期和负数显示 `0:00`。等宽数字用 `numeric` 过渡；默认 `metric`，Expanded 大号读数用 `kpi`，次标注可用 `caption`。模板不读时钟、不启动定时器；插件决定何时更新或结束 Activity。
- `p.chip { key, text, icon?, color? }` 显示单行状态文案，不接受空串、纯空白、ASCII 控制字符或 Unicode 换行符。图文默认用 `p.color.secondary`。宽度随内容变化，超出 Slot 时文字尾部省略。切换文案用 `blur`，不接收点击。

```lua
local p = require "island.presentation"
local act = island.activity {
  state = { remaining = 3600 },
  view = function(s)
    local function left(style)
      return p.countdown { key = "left", remaining = s.remaining, style = style }
    end
    local done = s.remaining <= 0
    local phase = p.chip { key = "phase", text = done and "已结束" or "专注中",
      icon = done and "Check" or nil, color = done and p.color.positive or p.color.warning }
    return {
      compact = { leading = phase, trailing = left() },
      expanded = { size = "s", leading = p.badge("Timer", p.color.warning, "timer"),
        center = left("kpi"), trailing = phase },
    }
  end,
}
-- 示例：来源事件的载荷是剩余秒数，结束时发 "0"。
island.on("remaining", function(value)
  local seconds = tonumber(value)
  if seconds and math.abs(seconds) < math.huge then act:set { remaining = seconds } end
end)
```

## 内核 API

宿主是微内核（[ADR-0015](adr/0015-self-contained-plugins.md)）。`island` 全局表只包含内核 API，随 Header 的 `@api` 版本化：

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

在全局表之外，宿主按需提供两个公开 Lua 模块：[`require "island.presentation"`](#可选呈现模块) 组合 View 和呈现令牌，[`require "island.forms"`](#偏好表单-sdk) 组合表单、向导、实体、授权、规则和设备树。

## 调用 C / C++

原生模块应在模块内处理 C++ 异常。Windows x64 上，LuaJIT 将越过保护调用边界的 C++ 异常转成裸运行时错误 `"C++ exception"`。宿主只识别解开回调包装后与该值完全相同的错误；Lua 报错带有位置或堆栈时，即使正文相同也不会据此停代。LuaJIT 不提供额外的来源标记，宿主无法区分完全相同的裸错误，也无法识别插件自行捕获并吞掉或改写的异常。

### 1. LuaJIT FFI —— 无需编译，首选

```lua
local ffi = require "ffi"
ffi.cdef [[
  uint32_t GetCurrentThreadId(void);
]]
island.log.info("插件线程", ffi.C.GetCurrentThreadId())
```

自己的 C/C++ DLL：导出 `extern "C"` 函数，`ffi.load(island.native("meter.dll"))`。插件线程自带 Win32 消息泵（`MsgWaitForMultipleObjectsEx` + `QS_ALLINPUT`），因此通过 FFI 注册的 `SetWinEventHook(WINEVENT_OUTOFCONTEXT)` 回调和隐藏 `HWND` 的 `WndProc` 均能正常收到消息分发。

**LuaJIT FFI 回调三条铁律**：
1. 只能在创建该回调的同一插件线程上被调用（例如上述 Win32 消息泵分发的回调）；跨线程绝不可调。
2. 同步触发 FFI 回调的 C 函数，其直接 Lua 调用方必须关闭 JIT（`jit.off(caller_fn)`），否则会触发 LuaJIT `bad callback` panic。
3. 回调体内不得向外抛出未捕获的 Lua 错误（外层必须包 `pcall`），否则跨越 C 栈帧会直接终止进程。

### 2. Lua C 模块

`require "foo"` 自动从本代影子目录加载 `foo.dll`（导出 `luaopen_foo`）。模块基于 Lua 5.1 / LuaJIT 2.1 头文件编译，使用动态 UCRT（`/MD`），链接 **`sdk/lib/lua51.lib`**。构建 `island-script` 时会同步这份导入库，运行时绑定宿主同一份 `lua51.dll`。

目录插件保留 DLL 的相对路径。例如，`require "audio.meter"` 加载 `audio/meter.dll` 并调用 `luaopen_audio_meter`。若它导入 `codec.dll`，把两者放在同一个 `audio/` 目录即可。`ffi.load(island.native("audio/meter.dll"))` 也加载这一份副本。插件目录和 DLL 文件名都可以使用 Unicode。

### 3. 原生线程回调宿主：`island.h`

原生代码**不能**在自己的线程里调用 Lua 或 FFI 回调（会破坏 VM）。宿主提供线程安全的异步事件投递。

包含 `island.h`，通过 `native_api()` 取得指向 `IslandApi` 的 lightuserdata，通过 `native_handle()` 取得可由 Lua number 精确表示的带代次 `uint64_t` 句柄。插件卸载后旧句柄失效。访问 ABI 2 字段前须确认 `api->abi_version >= 2 && api->size >= sizeof(IslandApi)`。后续版本只追加字段。

任意线程都可调用 `api->post(plugin, event, payload, len)`。宿主在返回前拷贝数据，返回 0 表示已入队，负数表示投递失败。队列有界，满时可能淘汰已入队的自定义事件。需要可靠获取的结果应由模块保留，供插件线程取回。`payload == NULL && len == 0` 向 `island.on(event, fn)` 传 `nil`，非空指针传指定长度的字节串（包括长度为 0 的空串）。

`api->log` 的 UTF-8 消息按 `ISLAND_LOG_DEBUG/INFO/WARN/ERROR`（0、1、2、3）分级。`busy_begin` 与 `busy_end` 必须在插件线程配对，可嵌套。

```lua
ffi.cdef [[ void meter_start(const void* api, uint64_t plugin); void meter_stop(void); ]]
local meter = ffi.load(island.native("meter.dll"))
meter.meter_start(island.native_api(), island.native_handle())
island.on("meter", function(payload) act:set { level = tonumber(payload) } end)
island.on("unload", function() meter.meter_stop() end)   -- 必须在卸载前停掉自建线程
```

## 给插件作者的注意事项

- 语义是 **Lua 5.1 + LuaJIT**：没有 `//`、没有内置 `utf8` 库，64 位整数用 `ffi.new("int64_t", …)`。
- `view` 应当是 state 的纯函数并且便宜；需要的数据先放进 state。
- 来源事件密集时先在插件侧合并，仅在可见内容变化时更新；动画由宿主驱动。
- 原生模块必须在 DLL 卸载前停止并等待自建线程退出。可在 `unload` 中显式停止，或由 Lua C 模块通过[绑定线程的 userdata](adr/0015-self-contained-plugins.md#原生模块契约)清理。
