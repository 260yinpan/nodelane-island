# 插件 API（草案 v1）

> 状态：**设计草案**。Phase 2 落地后，函数签名的唯一真相源是 `sdk/lua/island.d.lua`，本文档只保留概念、约定与示例。术语见 [GLOSSARY.md](../GLOSSARY.md)。

## 设计原则

- **一个文件就是一个插件**。复制进插件目录即生效，保存即热重载。
- **插件只描述“是什么”，宿主负责“怎么动”**。没有动画 API。
- **无条件信任**。`ffi`、`io`、`os`、`debug`、`require` C 模块全部可用，宿主不设限。
- **阻塞是允许的**。每个插件有自己的线程，`island.http.get` 之类的调用直接同步返回。

## 目录与发现

```
%APPDATA%\Island\plugins\
  .luarc.json              宿主生成，指向 .island/island.d.lua → VS Code + Lua 扩展零配置补全
  .island\
    island.d.lua           宿主释放并在每次版本更新时覆盖的类型定义
  pomodoro.lua             单文件插件
  cpu-meter\               目录插件
    init.lua
    meter.dll              原生模块（FFI 或 Lua C 模块）
    icon.png
```

- 发现规则：忽略以 `.` 开头的文件与目录；扫描插件目录下的 `*.lua` 文件及含 `init.lua` 的子目录，**必须带有 `==IslandPlugin==` Header 才会被作为插件加载**（无 Header 的文件记 `warn` 日志并跳过）。`config.toml` 的 `plugin_dirs` 可追加开发目录。
- 插件内 `require` 的 Lua 搜索路径（`package.path`）指向插件自身目录；原生 DLL 搜索路径（`package.cpath`）自动指向该代插件的**影子拷贝目录**（见下文），因此无论是 `require` 还是 `island.native()` 都不会锁住原插件目录中的 `.dll`。

## Header

```lua
--[[
==IslandPlugin==
@id          pomodoro            -- 小写字母、数字、连字符；全局唯一
@name        番茄钟
@description 25 分钟专注计时
@version     0.1.0
@author      you
@api         1                   -- 目标插件 API 主版本；高于宿主支持版本则拒绝加载
==/IslandPlugin==

==Settings==
minutes = 25
accent  = "#FF9F0A"
==/Settings==
]]
```

- Header 必须是文件中第一个块注释；宿主只做文本解析，不执行代码。
- `==Settings==` 内是 TOML，声明默认值；用户在 `config.toml` 中覆盖：

```toml
[plugins.pomodoro]
enabled  = true
priority = 80        # 宿主键：覆盖插件自报的 Priority

[plugins.pomodoro.settings]
minutes  = 50        # 插件键：与宿主键隔离，永不冲突
```

## 生命周期

| 时机 | 行为 |
|---|---|
| 加载 | 拷贝插件目录全部 `*.dll` 至当代表影子目录，随后在带 Win32 消息泵的插件线程上执行顶层代码。`island.settings` 已就绪 |
| 设置变更 | 若注册了 `island.on("settings", fn)` 则回调；否则整插件热重载 |
| 热重载 / 卸载 | 回调 `island.on("unload", fn)`（限时 1 s）：热重载时旧 Activity 保留 1 s 宽限期供新一代以同 `id` 无缝接管（超时未重发才结束）；停用/删除插件时其 Activity 立即结束。若旧线程 1 s 内未退出，宿主放弃旧线程并直接启动新一代 |
| 出错 | 普通 Lua 错误被捕获并记录，插件继续运行；原生代码抛出的 `"C++ exception"` 视为致命错误并停用该代插件 |

## Activity

```lua
local act = island.activity {
  id       = "main",      -- 插件内唯一，默认 "main"
  kind     = "live",      -- "live" | "alert"
  priority = 50,          -- 0–100
  state    = { left = 1500, total = 1500 },
  view     = function(s) ... end,   -- 纯函数：state → 各 Presentation 的 View
}

local cur = act.state     -- 只读读取当前最新 state 表
act:set { left = 1499 }   -- 浅合并到 state，宿主随后调用 view 重新求值
act:finish()              -- 结束；宿主播放退出过渡

island.alert {            -- kind = "alert" 的简写，自动进入 Expanded，duration 秒（默认 3，悬停暂停）后直接结束
  duration = 3,
  view = function() return { expanded = { size = "s", center = ui.text("耳机已连接") } } end,
}
```

`view` 返回的表：

```lua
{
  compact  = { leading = View, trailing = View },
  minimal  = View,
  expanded = { size = "m", leading = View, trailing = View, center = View, bottom = View },
}
```

任何字段都可以省略；缺失的 Slot 留空。`expanded.size` 取 `"s"`（无 bottom）、`"m"`、`"l"` 三档，默认 `"m"`；宽度固定，插件不能自定尺寸（数值见视觉规格）。`view` 在插件线程上执行，结果转换为宿主的 View 数据后按 Activity 合并送往 UI 线程。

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
| `ui.image(src, { size=, corner= })` | `src`：插件内相对路径、`{ bytes = s }`、`{ hicon = ptr }`、`island.media` 封面句柄；均在插件线程即时通过 WIC 解码拷贝（`HICON` 调用后插件可立即释放） |
| `ui.symbol(name, { size=, color= })` | `Segoe Fluent Icons` 图标：传宿主内置语义名（完整枚举见 `island.d.lua`）或单字符 UTF-8 码位 |
| `ui.progress(v, { color= })` / `ui.ring(v, { color= })` | 线性 / 环形进度，`v ∈ [0,1]` |
| `ui.canvas(w, h, function(g) ... end)` | 自定义绘制：`g:line` `g:rect` `g:path` `g:fill`；用于波形、频谱 |
| `ui.button(child, on_click)` | 可点击区域；宿主按节点 `key`（或树路径）仅保留**最新一棵 View** 的回调表，点击到达插件线程时回调最新 `on_click`（回调内请读 `act.state` 而非捕获旧 `s`） |

所有构造器都接受通用选项：`key`（稳定身份，用于过渡匹配）、`padding`、`frame = { w=, h= }`、`opacity`。尺寸单位为 DIP；颜色为 `#RRGGBB` / `#RRGGBBAA`。对黑底对比度不足 4.5:1 的强调色会被宿主自动提亮。

## 宿主模块

| 模块 | 用途 |
|---|---|
| `island.after(ms, fn)` / `island.every(ms, fn)` | 定时器，返回可 `:cancel()` 的句柄 |
| `island.wait(handle, fn)` | 在插件线程消息泵上注册可等待 Win32 内核句柄（如 `RegNotifyChangeKeyValue` 事件），触发时回调 `fn`，返回可 `:cancel()` 句柄 |
| `island.on(event, fn)` | 订阅：`settings`、`unload`、原生模块投递的自定义事件 |
| `island.log.debug/info/warn/error(...)` | 写入宿主日志（带插件 id）；`print` 等同 `info` |
| `island.http.get/post(url, opts)` | 同步 HTTP（自带默认 10 s 超时；等待期间自动暂停 CPU 看门狗） |
| `island.process.spawn(cmd, opts)` | 无控制台窗口启动进程（`os.execute` 会闪黑框；等待期间暂停看门狗） |
| `island.utf8` | UTF-8 工具（LuaJIT 无内置 `utf8`） |
| `island.media` | 正在播放：标题、艺术家、封面、进度、播放控制、变更事件 |
| `island.power` | 电量、充电状态、变更事件 |
| `island.devices` | 蓝牙/音频设备连接与断开事件 |
| `island.native(path)` | 返回该 DLL 在当代表影子目录中的绝对路径供 `ffi.load` 使用（同目录附属 DLL 一并位于影子目录，允许边运行边重编译） |
| `island.native_api()` / `island.native_handle()` | 传给原生模块的 `IslandApi*` 与插件句柄，见下文 |

## 调用 C / C++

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

自己的 C/C++ DLL：导出 `extern "C"` 函数，`ffi.load(island.native("meter.dll"))`。插件线程自带 Win32 消息泵（`MsgWaitForMultipleObjectsEx` + `QS_ALLINPUT`），因此通过 FFI 注册 `SetWinEventHook(WINEVENT_OUTOFCONTEXT)`、隐藏消息窗口 `WndProc` 等均能正常收到消息分发。

**LuaJIT FFI 回调三条铁律**：
1. 只能在创建该回调的同一插件线程上被调用（例如上述 Win32 消息泵分发的回调）；跨线程绝不可调。
2. 同步触发 FFI 回调的 C 函数，其直接 Lua 调用方必须关闭 JIT（`jit.off(caller_fn)`），否则会触发 LuaJIT `bad callback` panic。
3. 回调体内不得向外抛出未捕获的 Lua 错误（外层必须包 `pcall`），否则跨越 C 栈帧会直接终止进程。

### 2. Lua C 模块

`require "foo"` 自动从当代表影子目录加载 `foo.dll`（导出 `luaopen_foo`）。模块必须基于 Lua 5.1 / LuaJIT 2.1 头文件编译、使用动态 UCRT（`/MD`）并链接宿主 SDK 提供的 **`lua51.lib`**（运行时绑定宿主同一份 `lua51.dll`），严禁静态内嵌另一份 Lua。

### 3. 原生线程回调宿主：`island.h`

原生代码**不能**在自己的线程里调用 Lua 或 FFI 回调（会破坏 VM）。需要异步通知时，用宿主提供的线程安全投递：

```c
// sdk/include/island.h（草案）
#define ISLAND_ABI_VERSION 1
typedef uint64_t IslandPlugin;               // 带代次的句柄，插件卸载后失效但不悬垂
typedef struct IslandApi {
  uint32_t abi_version;
  uint32_t size;                              // sizeof(IslandApi)；只追加字段
  int  (*post)(IslandPlugin, const char* event, const char* payload, size_t len); // 任意线程；0 = 成功
  void (*log)(IslandPlugin, int level, const char* msg_utf8);
} IslandApi;
```

```lua
ffi.cdef [[ void meter_start(const void* api, uint64_t plugin); void meter_stop(void); ]]
local meter = ffi.load(island.native("meter.dll"))
meter.meter_start(island.native_api(), island.native_handle())
island.on("meter", function(payload) act:set { level = tonumber(payload) } end)
island.on("unload", function() meter.meter_stop() end)   -- 必须在卸载前停掉自建线程
```

## 完整示例：番茄钟

```lua
--[[
==IslandPlugin==
@id      pomodoro
@name    番茄钟
@version 0.1.0
@api     1
==/IslandPlugin==
==Settings==
minutes = 25
accent  = "#FF9F0A"
==/Settings==
]]
local ui, cfg = island.ui, island.settings
local total = cfg.minutes * 60

local function mmss(s) return string.format("%02d:%02d", math.floor(s / 60), s % 60) end

local act = island.activity {
  priority = 60,
  state = { left = total, paused = false },
  view = function(s)
    return {
      compact = {
        leading  = ui.symbol("Timer", { color = cfg.accent }),
        trailing = ui.text(mmss(s.left), { style = "metric", transition = "numeric" }),
      },
      minimal  = ui.ring(1 - s.left / total, { color = cfg.accent }),
      expanded = {
        size     = "m",
        leading  = ui.symbol("Timer", { size = 28, color = cfg.accent }),
        center   = ui.text(mmss(s.left), { style = "kpi", transition = "numeric" }),
        bottom   = ui.hstack { spacing = 8,
          ui.progress(1 - s.left / total, { color = cfg.accent }),
          ui.button(ui.symbol(s.paused and "Play" or "Pause"), function()
            act:set { paused = not act.state.paused }
          end),
        },
      },
    }
  end,
}

local tick
tick = island.every(1000, function()
  local s = act.state
  if s.paused then return end
  if s.left <= 1 then
    tick:cancel(); act:finish()
    island.alert { duration = 4, view = function()
      return { expanded = { size = "s", center = ui.text("专注完成", { style = "title" }) } }
    end }
  else
    act:set { left = s.left - 1 }
  end
end)
```

## 给插件作者的注意事项

- 语义是 **Lua 5.1 + LuaJIT**：没有 `//`、没有 `utf8` 库（用 `island.utf8`），64 位整数用 `ffi.new("int64_t", …)`。
- `view` 应当是 state 的纯函数并且便宜；需要的数据先放进 state。
- 高频数据（> 30 Hz）用 `ui.canvas`，宿主会按帧合并，只绘制最新快照。
- 原生模块自建的线程必须在 `unload` 中停止，否则热重载卸载 DLL 时进程崩溃。
