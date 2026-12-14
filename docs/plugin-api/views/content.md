# 文字、图标和图像

## 文字

`ui.text(content, opts?)` 接受字符串或 1–64 个连续片段。片段是字符串或 `{ text, color?, highlight? }`，按原样拼接，空格需自己写。

```lua
local ui = island.ui
local status = ui.text({ "还剩 ", { text = "3 分钟", color = "#FF9F0A", highlight = true } })
local file = ui.text("设计稿 / 冬季作品集 / 海报.pdf", {
  key = "file", style = "title", frame = { w = 168 }, truncate = "middle",
})
```

- `style`：`label`、`title`、`subtitle`、`metric`、`kpi`、`caption`。后三种使用等宽数字。
- `transition`：`numeric` 数字滚动，`blur` 模糊替换，`fade` 淡入缩放，`none` 直接替换同一节点的文字。省略时换字默认用 `blur`；稳定 Key、原文不变的单行纯文本能随重排平滑调整字号。
- `color`：片段默认继承整段颜色，`highlight` 在可见文字后铺同色浅底。整段共用一个字号、Key 和 Transition。局部样式使 `numeric` 回退为整段 `blur`。不要拆分 emoji 或组合字符。
- `lines`：最大行数 1–255，默认 1，受 Slot 和 `frame.h` 限制。Compact 和 Minimal 始终单行。
- `truncate`：单行省略位置 `tail`（默认）、`head` 或 `middle`。多行或含换行符时只在尾部省略。省略号沿用整段颜色、不高亮，放不下则留空。

每秒变化的读数可用 `ui.text(rate .. " MB/s", { key = "rate", style = "metric", transition = "none" })`。保留 Key；换 Key 是移除和新增。`none` 只控制文字更新，不关闭展开、迁移、翻页或图表动效。

## 图标

`ui.symbol("Sync", { size = 16, color = "#0A84FF" })` 接受 `IslandSymbolName` 语义名或单个 Segoe Fluent Icons 字形，未知名称报错。与 `@icon`、偏好页共用符号名。

`size` 为正数字号；`badge` 指定底色，封面尺寸、圆角和默认字号随呈现变化。可点击图标放进[按钮](controls.md)，提供读屏名称。

## 图像

```lua
local cover = island.ui.image("lake.jpg", {
  key = "cover", size = 52, fit = "cover",
  fallback = "default.jpg", placeholder = "#FFFFFF1A",
})
```

`ui.image(src, opts?)` 的 `src` 与 `fallback` 接受插件内相对路径、`{ bytes = s }` 或 `{ hicon = ptr }`。构造时在插件线程用 WIC 解码拷贝，返回后即可释放 `HICON`。源未变时可复用 View。

`size` 为正数边长或 `{ w, h }`，默认取封面尺寸；`corner` 指定圆角半径。`fit` 取 `stretch`（默认拉伸）、`cover`（居中裁剪）或 `contain`（居中完整显示）。

源未就绪时传 `nil` 和 `placeholder`，就绪后用相同 Key 更新。宿主不轮询。

读取、解码、图标拷贝失败或预缩放后任一边超过 16384 像素时，尝试一次 `fallback`。仍失败则用 `placeholder`，未提供时抛错。PNG 块截断或缺少完整 `IEND` 视为失败，块内损坏以 WIC 结果为准。参数类型错误直接报错。

## 头像组

`ui.avatar_group(items, opts?)` 从左到右叠放圆形头像。成员为 `{ key?, src?, placeholder?, fallback? }`，源缺失或加载失败时默认填 `#FFFFFF1A`。

`size` 是直径（1–64 DIP，默认 22），`limit` 为显示上限（1–8，默认 4），只读取可见成员。给每位成员独立且稳定的 Key；只有组 Key 时，未命名成员按位置匹配。

[桌面 View](index.md) · [呈现模板](presentation.md)
