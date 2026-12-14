# 发布 Activity 和 Alert

持续状态用 Activity，一次变化用 Alert。以下示例使用[配额插件的 Header](header.md)，用这段代码替换它的 Lua 正文。

## Activity

```lua
local ui = island.ui
local function view(s)
  local value = ui.text(s.pct .. "%", { key = "pct", transition = "numeric" })
  local icon = ui.symbol("Download", { key = "icon" })
  return {
    compact = { leading = icon, trailing = value },
    minimal = icon,
    expanded = { size = "s", leading = icon, center = ui.text("配额"), trailing = value },
  }
end
local act = island.activity {
  id = "main", channel = "level", priority = 50,
  state = { pct = 80 }, view = view,
}
act:set { pct = 79 }
```

- `id` 在插件内唯一，默认 `main`。`channel` 默认 `default`。`priority` 默认为 50，限制到 0–100，用户可覆盖。空间不足时，低优先级的 Activity 先收窄为 Minimal。
- Activity 和 Alert 均可用 `accent` 指定强调色，如 `"#0A84FF"`。
- 读 `act.state` 获取当前状态。`act:set(patch)` 浅合并后重新求值 `view`；`act:finish()` 结束 Activity。
- 只在可见内容变化时更新。`view` 在插件线程根据状态构建[不可变快照](views/index.md)，不做阻塞操作。
- `island.on("presentation", function(id, p) ... end)` 在呈现改变时收到 `compact`、`minimal`、`expanded` 或 `nil`（不可见）。热重载接管时新代会收到当前呈现。

## Alert

```lua
local function warning(pct)
  local text = island.ui.text("配额不足 " .. pct .. "%")
  return { compact = { leading = text }, expanded = { size = "s", center = text } }
end
local a = island.alert { id = "low", channel = "low", view = warning(20) }
a:update { view = warning(10) }
```

`view` 可传表或返回表的函数。发布、更新和预览都必须同时提供有内容的 Compact 和 Expanded，用户可以更改打扰等级。空字符串、空容器、空白占位和无绘制指令的画布不算内容。

`id` 默认自动生成。同 ID 原地更新。`a:update` 只改提供的字段，其中 `view` 整份替换。更新失败保留原快照；按钮与 `on_end` 以最新有效快照为准。`a:dismiss()` 主动撤回。

### 打扰等级

`channel` 默认 `alert`，单次调用不能改等级。`duration` 指定 banner 或 prominent 的停留秒数，`ttl` 指定 banner 的排队期限（秒）。

| 等级 | 显示与计时 |
| --- | --- |
| `peek` | Compact，固定 1.5 秒。已有展开体时抑制。同渠道的新提示替换旧提示，其他渠道排队 |
| `banner` | Expanded，默认停留 3 秒，悬停暂停，移出后至少保留 450 ms。`ttl` 默认 10 秒，从首次入队起算 |
| `prominent` | 强制 Expanded-XL，最长 30 秒。抢占用户展开和 banner，后者带剩余时长回队。用户可开启 `break_fullscreen` |

同渠道、同等级更新仅重置正在显示的 `peek` 的停留时间。

`on_end(reason)` 接收 `timeout`（停留到期）、`user`（用户处理）、`preempted`（同渠道其他 peek 替换）、`suppressed`（渠道关闭、隐藏或无法显示 peek）或 `expired`（排队过期）。主动撤回和卸载不回传。

## 预览

在入口顶层用 `island.preview(fn)` 注册，或把 `fn` 交给 `island.preferences` 的 `preview` 字段。下面复用前两个示例的构建函数：

```lua
island.preview(function(request)
  if request.kind == "activity" and request.channel == "level" then
    return { view = view(act.state) }
  elseif request.kind == "alert" and request.channel == "low" then
    return { view = warning(island.settings.low) }
  end
end)
```

- 请求含 `kind`、`channel`，Alert 另含 `level`。返回 `{view = ..., accent = ...}`，`accent` 可省略；未实现返回 `nil`。
- 从入队起限时 **300 ms**。预览可能早于偏好页挂载。只用当前状态或示例数据，不发请求、不执行动作。
- 切换 Activity 呈现复用快照。切换打扰等级会保存并应用渠道策略、更新预览，不会自动试发。点「试发」才重新请求 Alert 并提交仲裁。
- 未运行、未实现、超时和调用失败分别报告。普通错误只影响本次预览，不触发桌面 Alert，不记录异常原文或堆栈。原生异常停代后按未运行处理。

[API 目录](index.md) · [桌面 View](views/index.md)
