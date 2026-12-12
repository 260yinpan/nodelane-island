# Island 插件与偏好：两层契约、凭据分离与真实预览

用户需要在插件停用时管理打扰策略和配置，也需要在运行时编辑账号等业务实体。前者不能依赖 Lua 执行，后者不能靠宿主从键名或 TOML 值推断。因此采用两层显式契约。

## 核心决策

- **静态 Header**。宿主离线读取插件身份、Channel 和 Settings，独占渠道策略与运行诊断。插件只收到已声明且通过校验的生效值。无声明不生成表单。
- **按需会话**。选中运行中的插件时，在原 VM 上挂载 `island.preferences`。插件用 `island.prefs` 描述业务子页和动作；宿主负责偏好窗口的控件与交互。切离、关窗、重载或停用即撤销会话。
- **真实预览**。`island.preview` 可独立于偏好会话调用。插件在 Island 的 Slot 内[自由编排 View](../design/plugin-presentation.md)，预览使用同一套构建逻辑与宿主渲染。缺少内容时显示原因。只有用户手动试发才向桌面提交 Alert。

## 取舍与后果

- [外部编辑器与热重载](0005-plugins-are-files-no-builtin-tooling.md)负责源码。非敏感覆盖写入 `config.toml`，保留注释和无关项；凭据存入 Windows CredMan，运行状态单独存放。
- 普通设置即时生效，实体草稿显式提交。文件与凭据库没有共同的崩溃事务，发布失败须回滚已改凭据。删除允许撤销，期满只清理版本未变且没有引用的槽。
- [独立 GPUI 窗口](0013-gpui-preferences-window.md)承接文本输入与焦点，桌面 Island 不抢焦点。契约签名见[插件 API](../PLUGIN_API.md#生命周期)，交互与时序见[偏好规范](../design/preferences-and-plugins.md)。
