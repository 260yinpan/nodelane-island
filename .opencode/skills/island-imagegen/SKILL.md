---
name: island-imagegen
description: 用 GPT Image 2.6 为 Island 生成、修改和评审产品图。适用于插件与偏好窗口、Fluent / WinUI 3 组件和交互状态的设计出图。
---

1. 先看 `GLOSSARY.md`，从 `crates/island-core/src/prefs/{window,store,page}.rs`、`prefs.rs` 和插件 Header 核对字段、约束和动作。示例只用公开或虚构数据，凭据只显示是否已设置。重设计不参考现有偏好窗口、截图或样式令牌。
2. 用 `models` 查找 `type: image` 的 `island-openai/gpt-image-2.6-sunburst`，通过 `generate_image` 出图。项目使用本机 `OPENAI_API_KEY` 或 OpenCode 的 `Island · OpenAI Images` 连接。缺少模型或鉴权时说明原因，请用户在本机配置，未经同意不换模型。密钥不得进入提示词、文件或日志。
3. 每图一个明确状态。提示词写明 `ui-mockup`、窗口比例、逐字文案、选中项、控件值和禁用条件。第一张从零生成，其余只参考同轮新稿或用户认可的图片，保持窗口框架、字级和控件一致。
4. 按 Windows 11 Fluent / WinUI 3 的交互语义设计。确认一律用阻断背景的 `ContentDialog`，标明对象、后果、具体动作和取消。短时结果用独立的应用内通知，持续问题用 `InfoBar`，进度用 `ProgressRing` 或 `ProgressBar`。只有宿主提供有效撤销动作时才显示撤销。不要混用插件的 Alert。
5. 检查成图的文字、字段、状态和焦点。把候选图和最终提示词按版本放入 `docs/design/` 下的评审目录，展示给用户并逐项确认。未确认前保持草案，不据图修改正式规范、GPUI 组件或业务实现。
