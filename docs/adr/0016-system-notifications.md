# Windows 通知由宿主按来源分发

多插件分别监听会重复访问系统、重复展示，且通用插件无法知道专属适配是否运行。由 `island-script` 在用户选择来源且存在匹配订阅时启动一条后台线程。插件通过[通知契约](../plugin-api/notifications.md)接收变化，专属适配优先。沿用插件 ID 和来源指纹标识接收方；不按特定应用、作者或公钥分支。

无包身份的普通 EXE 在 Windows 11 Build 28000 上即使 `GetAccessStatus` 为 `Allowed`，注册公开的 `NotificationChanged` 仍返回 `0x80070490`。实验后端按需解析私有 WNF 变化信号，仅用于唤醒。授权后用 `GetHistoryWithId` 逐来源读取，不枚举整个通知中心，不轮询。微软仅保证[应用自身的历史](https://learn.microsoft.com/uwp/api/windows.ui.notifications.toastnotificationhistory.gethistory)，不能承诺任意来源或任意系统版本可用。缺失接口或读取失败时报告状态，不扩大读取范围。

首次快照只保留指纹。后台保留当前有效内容，代次邮箱只合并一个 `PluginEvent::Notifications`，插件线程按上次收到的指纹取差异。撤销来源、交接、配置不可读或系统拒绝访问时清除对应内容，最后一个匹配订阅退出时注销监听。来源实现可替换，不改变 Lua 字段。只同步最终可见状态，不承诺逐条投递、拦截或代替用户操作系统通知。
