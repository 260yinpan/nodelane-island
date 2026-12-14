# 画布指令

用 `island.ui.canvas(w, h, draw, opts?)` 记录一幅图，默认静止。`draw(g)` 在插件线程同步调用一次，返回后 `g` 失效。过渡和滚动期间不回调 Lua。

```lua
local chart = island.ui.canvas(120, 22, function(g)
  local stops = {{0, "#0A84FF"}, {1, "#30D158"}}
  local tint = g:linear_gradient(24, 0, 120, 0, stops)
  g:arc(11, 11, 9, -90, 270, { width = 2, color = "#0A84FF" })
  g:clip(24, 0, 96, 22, function(g)
    g:bezier({{20, 18}, {50, -16}, {84, 38}, {124, 3}}, { width = 2, color = tint })
  end)
end)
```

原点在左上，向右、向下为正，坐标和尺寸为有限 DIP。宽高非负，为零时仍录制但不绘制。宿主按 View 实际大小缩放整幅图并裁掉越界部分。

## 循环滚动

声明 `@min_host 0.2.0` 后，可用 `scroll` 让宿主循环平移整幅图。将下面的画布放在 `expanded.bottom`，收起后它就会停帧。

```lua
local band = island.ui.canvas(48, 18, function(g)
  g:rect(0, 8, 12, 2)
end, { scroll = { axis = "x", period_ms = 1800 } })
```

- `axis = "x"` 每周期向右移动一个画布宽度，`"y"` 向下移动一个画布高度。`period_ms` 是 500–60000 的整数，单位毫秒。两项都必填。
- 画布边界内首尾相接，每份图形单独裁剪。跨边的线条需在对边补齐。用 `ui.zstack` 将滚动画布放在静止的读数下方。
- 只在可见时推进，隐藏或切到其他页时暂停。预览和初始降低动态效果时显示原图，运行中切换为降低动态效果时停在当前画面。

## 几何与裁剪

| 指令 | 行为 |
| --- | --- |
| `g:line(x1, y1, x2, y2, opts?)` | 线段描边 |
| `g:rect(x, y, w, h, opts?)` | 填充矩形，圆角 `corner` 非负，默认 0 |
| `g:path(points, opts?)` | 折线描边，`closed = true` 时闭合 |
| `g:fill(points, opts?)` | 闭合填充，忽略线宽 |
| `g:arc(cx, cy, radius, start, sweep, opts?)` | 正右方为 0°，顺时针为正。扫角范围 −360° 到 360°，0 不画，±360° 为整圆 |
| `g:bezier(points, opts?)` | 依次给出起点、一个或两个控制点、终点 |
| `g:clip(x, y, w, h, draw)` | 仅裁剪回调内的指令，不改原点。最多嵌套 8 层，取交集。回调失败丢弃本层指令并向外抛错 |

点可写 `{ x = 8, y = 4 }` 或 `{ 8, 4 }`。`width` 默认 1。线段和折线允许零线宽，圆弧和贝塞尔曲线要求正线宽。半径必须为正，矩形和裁剪宽高允许为零。

## 渐变

`color` 默认白色，可传颜色字符串或复用画刷。下面两个调用只创建画刷：

- `g:linear_gradient(x1, y1, x2, y2, stops)`：两端点不能重合。
- `g:radial_gradient(cx, cy, radius, stops)`：从圆心到圆周。

`stops` 为 2–16 个 `{ 偏移量, 颜色字符串 }`。偏移量在 `[0, 1]` 内严格递增。色标间按预乘透明度在 sRGB 中插值，两端以外保持最近的颜色。

[桌面 View](index.md) · [进度与采样图](progress.md)
