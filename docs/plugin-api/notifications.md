# Windows 系统通知

`@api 1` · `@min_host 0.4.1`。`island.notifications.watch(filter, fn)` 订阅 Windows 通知中心的变化，返回可 `:cancel()` 的句柄。插件自行解析、聚合和发布 [Activity 或 Alert](publication.md)，用户通过 Channel 调整展示方式。

## 启用来源

Windows 后端为[实验性实现](../adr/0016-system-notifications.md)，默认关闭。插件运行并订阅具体来源后，用户在「插件 → 已安装」打开插件设置，开启「接收 … 的系统通知」。对应应用需要使用 Windows 通知中心。

通用订阅在 `%APPDATA%\Island\config.toml` 中指定接收的应用标识（AUMID）。用插件的 `island.notifications.key` 完整值替换下面的示例键。开发时可临时调用 `island.log.warn(island.notifications.key)`，在插件诊断中复制。可用 PowerShell `Get-StartApps` 查看已注册应用的 `AppID`。

```toml
[notification_sources]
"mail@Island-key-示例摘要" = ["Example.Mail"]
"general@Island-file-示例摘要" = ["Example.Mail", "Example.Chat"]
```

配置保存后生效。删除来源即停止分发；删除整个表即关闭。无效项会被忽略，「关于 → 诊断与文件」显示首个错误的行号，不阻断其他来源或插件。键绑定插件 ID 和签名公钥指纹，开发插件绑定入口路径。卸载保留配置，同 ID、同签名重装后沿用；换签或移动开发入口需重新选择。此设置只控制宿主分发，插件本身仍是[受信任的进程内代码](../adr/0003-trusted-in-process-plugins.md)。

- `watch({source="Example.Mail"}, fn)`：精确匹配一个 AUMID，区分大小写，不接受通配符。适配多个应用可多次订阅。
- `watch({fallback=true}, fn)`：仅接收用户为该插件指定、且没有专属适配的来源。上例中两个插件都运行时，`general` 只接收 `Example.Chat`。
- 每个来源只交给一个订阅。专属优先；同级按配置键字典序，再按插件内注册顺序。取消、停用、卸载或换代时重新分配。交接不重放已有通知。

## 回调

回调在插件线程执行。首次报告来源状态；以后仅在状态或可见内容变化时调用。每个批次有四个字段：

| 字段 | 内容 |
| --- | --- |
| `sources` | 当前匹配的 `{[AUMID] = 状态}`，没有配置时为空表。`starting` 建立基线，`ready` 已就绪，`standby` 由其他订阅处理，`denied` Windows 未授权，`unavailable` 监听或读取失败 |
| `added` | 新增项数组。每项含 `id`、`source`、`group`、`tag`、`texts`。`group` 和 `tag` 缺失时为空串，`texts` 为按原顺序排列的字符串数组，可能为空 |
| `updated` | 原位替换后的完整项数组。同来源、同组、同非空标签的 `id` 稳定。无标签通知按内容与重数区分，内容变化表现为撤回、再新增 |
| `removed` | 已离开本订阅的 `id` 数组。包括系统移除、来源交接或失去访问权。用它清理插件持有的状态 |

`id` 是不透明字符串。按上次交给插件的状态计算差异；忙碌期间多次替换合并到末值，新增后立即撤回可能完全不可见。首次成功读取以及出错后恢复时只建立基线。系统唤醒或有效路由变化时复核访问权，发现 Windows 拒绝访问就清空所有来源的待发内容。单个应用读取失败只影响该来源；监听初始化失败时，更改有效来源或重新启用接收插件可重试。取消订阅不再回调，插件自行清理已有发布；已进入的回调会执行完毕。普通回调错误只报告摘要，不重试该批次。

## 示例：用一个 Activity 汇总新消息

将 `Example.Mail` 替换为实际 AUMID。例子只展示数量，不展示消息正文。

```lua
--[[
==IslandPlugin==
@id mail
@name 邮件提醒
@version 0.1.0
@api 1
@min_host 0.4.1
==/IslandPlugin==
]]
local live, activity = {}, nil
island.notifications.watch({source="Example.Mail"}, function(batch)
  for _, id in ipairs(batch.removed) do live[id] = nil end
  for _, item in ipairs(batch.added) do live[item.id] = true end
  -- 替换沿用同一 id，不增加计数。
  local count = 0
  for _ in pairs(live) do count = count + 1 end
  if activity and activity.state.count == count then return end
  if count == 0 then
    if activity then activity:finish(); activity = nil end
  elseif activity then
    activity:set {count = count}
  else
    activity = island.activity {
      state = {count = count},
      view = function(s)
        return {compact = {leading = island.ui.text("新邮件 " .. s.count)}}
      end,
    }
  end
end)
```

宿主不拦截系统横幅、不修改通知中心，不转交原始 XML、启动参数或动作。Windows 未必向普通桌面进程公开指定应用的历史，`ready` 仅表示读取成功。插件避免记录正文或把敏感信息留在[待阅](publication.md#打扰等级)。扩展时保留现有字段含义，插件忽略不认识的字段。

[API 目录](index.md) · [加载与事件](runtime.md)
