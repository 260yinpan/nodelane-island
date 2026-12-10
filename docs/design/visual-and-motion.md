# Windows PC 灵动岛（Island）：视觉与动效设计规范

> **目标平台与读者**：面向 **Windows 11（Build 22000+）**（依赖 `Segoe UI Variable`、`Segoe Fluent Icons` 与合成器时钟）；面向 Rust + Win32 + DirectComposition + D3D11/Direct2D/DirectWrite 实现者，术语对齐 [GLOSSARY.md](../../GLOSSARY.md)，所有数值可直接编码。
> **单位与坐标约定**：尺寸单位为 **DIP**（`1 DIP = 100% DPI 下 1 物理像素`，`px = dip × dpi / 96.0`，支持 `100%–250%` Per-Monitor DPI V2）；颜色采用 sRGB `#RRGGBBAA` 与 `hsla()` 双标（按 `B8G8R8A8_UNORM` / `DXGI_ALPHA_MODE_PREMULTIPLIED` 预乘合成）；时长单位为 `ms` 或 `s`。
> **来源声明**：文中提及的 Apple iPhone Dynamic Island 比例仅来自公开观察与社区测量，均标明**（参考值/估测）**，非 Apple 官方规范；本规范全部数值均已针对 PC 视距与鼠标操作校准。

---

## 1. 设计 Token 表

### 1.1 状态尺寸与几何参数

以目标显示器顶边为 `y = 0`（若任务栏停靠顶部，则以工作区顶边为 `y = 0`），水平居中锚定。全状态统一 `top_margin = 8 DIP`（对照 iPhone `11 pt` 顶距，*参考值/估测*；PC 无屏幕圆角黑边，`8 DIP` 形成清晰悬浮感，且 `Compact` 底边位于 `42 DIP`，贴合 Win32/UWP `32–40 DIP` 标题栏带）。

| 状态 / Presentation | 宽度 (DIP) | 高度 (DIP) | 外圆角 `R` (DIP) | 曲率指数 `n` | 顶边距 (DIP) | 说明与适配规则 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `Hidden` | `0` | `0` | `12` | `2.0` | `-16` | 全屏/手动隐藏停泊位，`opacity = 0`，`scale = 0.88` |
| `Idle` | `96` | `24` | `12` | `2.0` | `8` | 无 Activity 时的纯黑待命胶囊（非 iPhone `126×37 pt` 硬件尺寸，*参考值/估测*） |
| `Compact` | `168–320` | `34` | `17` | `2.0` | `8` | 单个主 Blob 内容自适应宽，默认锚定 `216`，超限截断 |
| `Compact+Minimal` | 主 Blob `168–280` + Minimal Blob `34` | `34` | `17` | `2.0` | `8` | 静止净间距 `gap = 10 DIP`；整体外框 `(W_primary + 44)` 水平居中 |
| `Expanded-S` | `380` | `84` | `36` | `3.6` | `8` | 轻量展开：单行主信息 + 快捷动作（如来电/Alert） |
| `Expanded-M` | `380` | `144` | `38` | `3.6` | `8` | 标准展开：媒体播控/计时器/下载（含 `bottom` Slot） |
| `Expanded-L` | `380` | `204` | `38` | `3.6` | `8` | 富信息展开：歌词+播控/多条目概览（最大允许高度） |

- **窄屏兜底**：`Expanded` 实际宽度 `W = min(380, monitor_width_dip - 32)`；`Compact` 最大宽 `min(320, monitor_width_dip - 64)`。
- **双 Activity 居中几何**：`Compact+Minimal` 态下主 Blob 中心横移 `-22 DIP`，Minimal Blob 中心位于 `+(W_primary/2 + 5) DIP`（相对屏幕水平中心 `0`），使 `(主 Blob + 10 + 34)` 视觉对称。

### 1.2 圆角与同心圆规则（SDF 连续曲率）

- **外轮廓 SDF 曲率**：
  - 胶囊与圆态（`Idle` / `Compact` / `Minimal`，满足 `R = H / 2`）：采用精确圆形端盖（`n = 2.0`，欧氏 `L2` 范数），确保 Minimal Blob 为正圆且 metaball `smin` 无畸变。
  - 展开态（`Expanded-S/M/L`，`R < H / 2`）：角象限采用连续曲率超椭圆 `L_n` 范数（`n = 3.6`，近似平滑度 `0.60`），状态切换时 `n` 随主形变弹簧在 `2.0 ↔ 3.6` 间插值：
    `q = abs(p) - (half_size - r);  d_raw = pow(pow(max(q.x, 0), n) + pow(max(q.y, 0), n), 1/n) + min(max(q.x, q.y), 0) - r`
- **内切同心圆规则**：`R_inner = max(6, R_outer - inset)`。

| 内部 View 元素 | 适用 Presentation | 尺寸 (DIP) | 距外边缘 `inset` (DIP) | 圆角 `R` (DIP) |
| :--- | :--- | :--- | :--- | :--- |
| 圆形头像 / 环形进度 (`ring`) | `Compact` / `Minimal` | `22 × 22` | `6`（四边等距） | `11`（严格同心 `17-6`） |
| 圆角封面 / 应用图标 | `Compact` | `20 × 20` | `Y=7, X=10` | `6` |
| 主封面 / 视觉锚点 | `Expanded-S` / `M,L` | `52 × 52` / `56 × 56` | `16` / `18` | `14` / `16` |
| 底部主胶囊按钮 | `Expanded-M/L` | 宽弹性 × `38` | `18` | `19`（与 `38-18=20` 同心） |
| 圆形动作按钮 | `Expanded-S/M/L` | `36 × 36` | `18` | `18` |
| 进度条轨道 (`progress`) | `Compact` / `Expanded` | 宽弹性 × `4` / `6` | — | `2` / `3` |

### 1.3 内边距与 Expanded 四个 Slot 划分

| Presentation / Slot | 内边距 / 尺寸约束 (DIP) | 间距与排布规则 |
| :--- | :--- | :--- |
| `Compact` | `padding_x = 12`（圆形贴边元素光学补偿 `6`），`padding_y = 5` | 内容高 `24`；图标与文字间距 `6`；`leading` 与 `trailing` 各自上限 `132`，中间最小留白 `20` |
| `Minimal` | 四周 `padding = 6` | 内容预算 `22 × 22`；单符号 `16 × 16` 居中，环形进度 `22 × 22` |
| `Expanded-S` | `padding_x = 18`，`padding_y = 16` | 可用区 `344 × 52`；仅含顶行（无 `bottom` Slot） |
| `Expanded-M` | `padding_x = 20`，`padding_y = 18` | 可用区 `340 × 108`；顶行 `56` + `row_gap = 12` + `bottom = 40` |
| `Expanded-L` | `padding_x = 20`，`padding_y = 18` | 可用区 `340 × 168`；顶行 `56` + `row_gap = 14` + `bottom = 98` |
| Slot `leading` | 宽 `52`（S）/ `56`（M,L），高同顶行 | 顶行左侧固定锚点：封面、图标或状态徽标，左对齐 |
| Slot `center` | 宽 `1fr`（最小 `120`），高同顶行 | 与 `leading`/`trailing` 间距均为 `12`；`vstack` 垂直居中，主副标题行距 `2`，超宽尾部 `…` 截断 |
| Slot `trailing` | 宽 `36–88`，高同顶行 | 顶行右侧：音频频谱、状态徽章或至多 2 个 `36×36` 圆形按钮（间距 `8`） |
| Slot `bottom` | 宽 `340`，高 `40`（M）/ `98`（L） | 横跨底部全宽：进度条+时间戳（高 `18`）、播控栏（高 `38`）或双按钮组（间距 `10`） |

### 1.4 字号阶梯（Segoe UI Variable / DirectWrite）

主字体 `Segoe UI Variable`，中文回退 `Microsoft YaHei UI`（同字重映射），图标字体 `Segoe Fluent Icons`。数字型角色强制开启 OpenType `tnum`（`DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES`）消除倒计时水平抖动；DirectWrite 渲染模式统一 `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE`（禁用 ClearType，避免透明预乘层彩边）。

| 角色 Token | 字号 (DIP) | `opsz` 轴 | `wght` 字重 | 行高 (DIP) | 字距 (em) | 特性与用途（对应 `ui.text` `style`） |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `type.compact.label` | `12.5` | `12.5` | `550` | `16` | `+0.01` | `label`：Compact 简短标签（单行截断） |
| `type.compact.metric` | `13.0` | `13.0` | `600` | `16` | `0.00` | `metric`：`tnum`，Compact 倒计时/百分比/速率 |
| `type.expanded.title` | `15.0` | `15.0` | `600` | `20` | `-0.01` | `title`：Expanded 主标题（歌名/事件名） |
| `type.expanded.subtitle` | `13.0` | `13.0` | `400` | `18` | `0.00` | `subtitle`：Expanded 副标题（歌手/来源） |
| `type.expanded.kpi` | `24.0` | `24.0` | `600` | `28` | `-0.02` | `kpi`：`tnum`，Display 光学轴，大号计时/指标 |
| `type.caption` | `11.0` | `11.0` | `500` | `14` | `+0.02` | `caption`：`tnum`，Small 光学轴，时间戳/次标注 |

### 1.5 颜色 Token

以下对 `#000000FF` 的对比度均按 `B8G8R8A8_UNORM` sRGB gamma 预乘混合后的实际像素值计算：

| Token | `#RRGGBBAA` | `hsla()` | 对 `#000000` 对比度 | 用途 |
| :--- | :--- | :--- | :--- | :--- |
| `island.bg` | `#000000FF` | `hsla(0, 0%, 0%, 1.00)` | — | Island 纯黑填充（恒定不透明） |
| `surface.subtle` | `#FFFFFF1A` | `hsla(0, 0%, 100%, 0.10)` | — | 内部次级按钮底色、进度条未完成轨道 |
| `surface.hover` | `#FFFFFF29` | `hsla(0, 0%, 100%, 0.16)` | — | 内部可点击 View 悬停态底色 |
| `surface.pressed` | `#FFFFFF38` | `hsla(0, 0%, 100%, 0.22)` | — | 内部可点击 View 按下态底色 |
| `divider` | `#FFFFFF1A` | `hsla(0, 0%, 100%, 0.10)` | — | Expanded 内部 `1px` 分割线 |
| `text.primary` | `#FFFFFFFF` | `hsla(0, 0%, 100%, 1.00)` | `21.0:1` | 主标题、核心数值、活跃图标 |
| `text.secondary` | `#EBEBF5B8` | `hsla(240, 29%, 94%, 0.72)` | `9.0:1` | 副标题、次级图标（sRGB gamma 预乘实测） |
| `text.tertiary` | `#EBEBF58A` | `hsla(240, 29%, 94%, 0.54)` | `≥ 4.8:1` | 时间戳、辅助标注（满足 WCAG AA） |
| `text.disabled` | `#EBEBF547` | `hsla(240, 29%, 94%, 0.28)` | `2.1:1` | 禁用态文字 |
| `icon.disabled` | `#FFFFFF40` | `hsla(0, 0%, 100%, 0.25)` | `2.0:1` | 禁用态图标与不可操作按钮符号 |
| `accent.default` | `#0A84FFFF` | `hsla(211, 100%, 52%, 1.00)` | `5.7:1` | 插件未声明强调色时的宿主默认强调色 |
| `semantic.positive` | `#30D158FF` | `hsla(135, 65%, 50%, 1.00)` | `10.1:1` | 接听/完成/充电成功等正向语义 |
| `semantic.warning` | `#FF9F0AFF` | `hsla(37, 100%, 52%, 1.00)` | `10.4:1` | 提醒/低电量/待确认状态 |
| `semantic.destructive` | `#FF453AFF` | `hsla(3, 100%, 61%, 1.00)` | `5.8:1` | 挂断/停止/录制中警示 |

- **插件强调色护栏（`accent.plugin`）**：插件提供 `#RRGGBB` 强调色；宿主校验其对 `#000000FF` 的相对亮度对比度，若 `< 4.5:1`，保持色相 `H` 不变，在 HSL 空间提升明度 `L` 直至同时满足对比度 `≥ 4.5:1` 且 `L ≥ 58%`。配套按钮浅底自动派生为同色 `alpha = 0.20`（悬停 `0.28`、按下 `0.36`）。

---

## 2. 状态机与动效转场

### 2.1 弹簧物理模型（SwiftUI 语义，质量 `m = 1`）

使用与 SwiftUI 一致的 `response`（响应周期 `T_r`，单位 `s`）和 `dampingFraction`（阻尼比 `ζ`）定义全部动画，换算至阻尼谐振子方程 `x'' + c·x' + k·(x - x_target) = 0`：

- 自然角频率：`ω_0 = 2π / T_r`；刚度：`stiffness = k = (2π / T_r)²`；阻尼：`damping = c = 2 · ζ · ω_0 = 4π · ζ / T_r`
- **多刷新率一致性（60 / 120 / 144 / 240Hz）**：严禁显式欧拉积分；必须使用二阶 ODE **闭式解析解**按真实 `Δt`（钳制 `Δt ≤ 0.05 s`）推进，保证不同刷新率下轨迹与落位时刻一致。
- **静止休眠阈值**（全活跃弹簧满足后即停止渲染，空闲零帧）：
  - 几何量（坐标/宽高/圆角）：`|x - x_target| < 0.05 DIP` 且 `|v| < 0.5 DIP/s`；
  - 归一化量（缩放/透明度/模糊/曲率）：`|x - x_target| < 0.001` 且 `|v| < 0.01 s⁻¹`。
- **打断与速度续接**：任意可打断转场被新目标覆盖时，在**同一弹簧实例**上更新 `(x_target, k, c)`，原样保留当前 `(x, v)` 连续求解；速度上限钳制为 `|v| ≤ 4000 DIP/s`（几何）与 `|v| ≤ 15 s⁻¹`（归一化）。

### 2.2 具名弹簧预设

| 预设名 | `response` (s) | `dampingFraction` | `stiffness` (`k`) | `damping` (`c`) | 理论超调 | 用途 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `spring.morph.elastic` | `0.46` | `0.74` | `186.57` | `20.22` | `3.2%` | 首次出现、单→双液态分离 |
| `spring.morph.expand` | `0.42` | `0.78` | `223.80` | `23.34` | `2.0%` | Compact→Expanded 展开 |
| `spring.morph.retarget` | `0.38` | `0.82` | `273.40` | `27.12` | `1.1%` | Expanded 档位切换/Activity 互换 |
| `spring.morph.merge` | `0.36` | `0.86` | `304.62` | `30.02` | `0.5%` | 双→单融合、Compact→Idle |
| `spring.morph.collapse` | `0.34` | `0.88` | `341.51` | `32.52` | `0.3%` | Expanded→Compact 干脆收起 |
| `spring.digit` | `0.30` | `0.90` | `438.65` | `37.70` | `0.15%` | 数字逐位滚动落位 |
| `spring.content` | `0.28` | `1.00` | `503.55` | `44.88` | `0.0%` | 透明度/模糊/淡入缩放（临界阻尼） |
| `spring.micro` | `0.22` | `0.85` | `815.67` | `48.55` | `0.6%` | 悬停放大、微反馈 |

### 2.3 Metaball 液态分离 / 融合规则（`单 Activity ↔ 双 Activity`）

主 Blob SDF 为 `d1`，Minimal Blob SDF 为 `d2`（二者高度严格相等 `34 DIP`，消除纵向台阶）。采用二次多项式 `smooth-min`（单位 DIP）：

- `h = max(k_meta - abs(d1 - d2), 0) / max(k_meta, 1e-4)`；`d_union = min(d1, d2) - 0.25 * h * h * k_meta`
- **距离阈值与动态 `k_meta`**：设两 Blob 实时边缘净距 `g = (x_minimal - 17) - (x_primary + W_primary/2)`（从 `-34.0 DIP` Minimal Blob 与主 Blob 右半圆端盖完全重合、零凸出，经 `0.0 DIP` 外切，至 `+10.0 DIP` 静止分离）。
  - 耦合峰值 `k_max = 14.0 DIP`（`g ≤ 6.0 DIP`）；衰减区间 `g ∈ (6.0, 9.5) DIP` 按 `smoothstep(9.5, 6.0, g) * 14.0` 降至 `0.0 DIP`；静止态（`g ≥ 9.5 DIP`）`k_meta = 0.0 DIP`，保证双 Blob 轮廓纯净无粘连凸起。
  - **分离/融合物理阈值**：中点 `d1 = d2 = g/2`，在 `g/2 = k_meta/4` 即 **`g = 6.5 DIP`** 处液桥瞬时拉断（分离）或吸附连通（融合）。`k_meta` 直接由 `g` 每帧求值，不设独立弹簧，确保零相位滞后。

### 2.4 状态转场总表

v1 Arbiter 规则：**仅 `Alert` 会自动展开 `Expanded`**（live `Activity` 永不自动瞬弹），停留 `duration`（默认 `3000 ms`，悬停期间暂停倒计时）到期后 `Alert` 直接结束（`finish`）并退回原先 Presentation。

| 起止状态 | 触发条件 | 弹簧参数 (`response` / `damping`) | 允许回弹 | 可否打断 | 关键协同细节 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `Hidden → Idle/Compact/Compact+Minimal` | 退出全屏 / 启动完成 | `0.40 s / 0.86` | 微回弹 `0.5%` | 是 | 恢复当前活跃 Presentation，`y: -16→8`，`scale: 0.88→1.00`，`opacity: 0→1` |
| `Any → Hidden` | 确认全屏 / 手动隐藏 | `0.28 s / 1.00` | 否 | 是 | `y: 8→-16`，`scale: 1.00→0.88`，`opacity: 1→0` |
| `Idle → Compact` | 首个 live Activity 激活 | `0.46 s / 0.74` | 是 `3.2%` | 是 | 容器 `t=0` 撑开；内容延迟 `60 ms` 按 `fade` 入场 |
| `Compact → Idle` | 唯一 Activity 结束移除 | `0.36 s / 0.86` | 微回弹 `0.5%` | 是 | 内容 `t=0` 先退场（`0.18 s / 1.00`）；容器延迟 `20 ms` 收缩 |
| `Compact → Compact+Minimal` | 第二 live Activity 进入 | `0.46 s / 0.74` | 是 `3.2%` | 是 | Minimal Blob 自 `g=-34` 弹出至 `10 DIP`，主 Blob 左移 `22 DIP`，`g=6.5` 断桥 |
| `Compact+Minimal → Compact` | 次 Activity 结束或主切次 | `0.36 s / 0.86` | 微回弹 `0.5%` | 是 | Minimal Blob 移回 `g=-34`，`g=6.5` 吸附融合；主 Blob 回中 |
| `Compact → Expanded (S/M/L)` | 单击主 Blob / `Alert` 触发 | `0.42 s / 0.78` | 是 `2.0%` | 是 | 宽/高/圆角/曲率 `n: 2.0→3.6` 同步形变，内容延迟 `50 ms` 渐入 |
| `Expanded → Compact / Idle` | 点击外部 / 移出到期 / Esc / Activity 或 Alert 结束 | `0.34 s / 0.88` | 极微 `0.3%` | 是 | 展开内容 `t=0` 淡出（`0.16 s / 1.00`）；目标态内容延迟 `60 ms` 浮现 |
| `Compact+Minimal → Expanded` | 单击主 Blob / Minimal Blob / `Alert` 触发 | 展开 `0.42 s / 0.78`；另一 Blob `0.28 s / 0.90` | 是 `2.0%` | 是 | 非展开方先并入主 Blob 消失，目标方展开；全程不断流 |
| `Expanded → Compact+Minimal` | 双 Activity 下收起或 Alert 结束 | 主 Blob `0.34 s / 0.88`；Minimal Blob `0.44 s / 0.78` | Minimal `2.0%` | 是 | Minimal Blob 延迟 `40 ms` 自右端液态分离 |
| `Expanded-X ↔ Expanded-Y` | 切换档位 / Activity 互换 | `0.38 s / 0.82` | 轻回弹 `1.1%` | 是 | 高度与内容并行切换，旧内容按 `blur` 过渡退出 |
| `Idle → Expanded` | 无前置 Activity 时 `Alert` 触发 | `0.44 s / 0.76` | 是 `2.5%` | 是 | 停留 `duration`（默认 `3000 ms`，悬停暂停）到期后 `Alert` 结束并回 `Idle` |

### 2.5 Activity 出现/消失与内容 Transition（宿主统一驱动）

内容绘制至离屏预乘纹理后，在主 D3D11 SDF 像素着色器中直接乘以实时 SDF 覆盖率一次性合成裁剪（而非 D2D 几何裁剪），任意打断速度下内容绝不溢出纯黑边界。标识符与 `PLUGIN_API.md` 严格一致：

| Transition / 编排 | 适用场景 | 具体参数与编排 | 弹簧 (`response` / `damping`) | 回弹 / 打断 |
| :--- | :--- | :--- | :--- | :--- |
| Activity 入场编排 | 新 Activity 内容显现 | 相对容器形变延迟 `60 ms`：`scale 0.88→1.00`，`opacity 0→1`，`blur 6→0 DIP` | `0.28 s / 1.00` | 禁回弹 / 可打断 |
| Activity 退场编排 | Activity 结束/被顶替 | `t = 0 ms` 立即执行：`scale 1.00→0.90`，`opacity 1→0`，`blur 0→4 DIP` | `0.18 s / 1.00` | 禁回弹 / 可打断 |
| `numeric`（数字滚动） | 倒计时/音量/百分比 | 仅变动数位滚动（依赖 `tnum`）：递增旧数 `y: 0→-12 DIP`、新数 `y: +12→0 DIP`（递减反向），上下 `4 DIP` 渐隐遮罩 + `0↔2 DIP` 轻模糊 | `0.30 s / 0.90` | 极微 `0.15%` / 可打断（直接重定向，不排队） |
| `blur`（模糊替换） | 歌名/状态文案/视图切换 | 旧层 `opacity 1→0`、`blur 0→6 DIP`、`scale 1.00→0.94`（`0.20 s / 1.00`）；新层延迟 `40 ms` 反向入场（`0.28 s / 1.00`） | `0.20 / 0.28 s` / `1.00` | 禁回弹 / 可打断（交叉淡化，不闪黑） |
| `fade`（淡入缩放） | 图标/徽标增删、形态切换 | 以元素中心为锚：进入 `scale 0.86→1.00` + `opacity 0→1`；离开 `1.00→0.86` + `1→0`（`0.18 s / 1.00`） | `0.28 / 0.18 s` / `1.00` | 禁回弹 / 可打断 |

---

## 3. PC 交互规范

| 交互通道 | 触发规则与延迟 | 视觉与行为反馈 | 弹簧 / 时序 |
| :--- | :--- | :--- | :--- |
| **悬停 (`Hover`)** | Win32 窗口级点击穿透按活跃 Blob 外形包围盒（或双窗口输入层）实现，**应用内**再按实时 SDF（`d ≤ 0`）精确判定悬停/按下/点击；**进入防抖 `80 ms`** | `Idle` 放大 `1.04×`；`Compact` 放大 `1.025×`；Minimal Blob 独立放大 `1.08×`；内描边顶/底透明度提亮至 `0.24 / 0.12`。`Expanded` 整体不缩放，仅内部 `ui.button` 切换 `surface.hover`。**默认不悬停自动展开**（手动开启时延迟 `450 ms`） | `0.22 s / 0.85`（可打断） |
| **按下态 (`Pressed`)** | 应用内命中后 `WM_LBUTTONDOWN` 瞬时响应（`0 ms`） | 整体点击：`Idle`/`Compact` 压缩至 `0.96×`，Minimal Blob 压缩至 `0.92×`；内部 `ui.button` 压缩至 `0.94×` 并切 `surface.pressed`。拖出命中区松手则复位且不触发动作 | 整体 `0.16 s / 0.90`；按钮 `0.14 s / 0.92` |
| **单击展开 (`Click`)** | 应用内命中区 `WM_LBUTTONUP` | `Compact` 单击→`Expanded`；Minimal Blob 单击→展开次 Activity 并切为主焦点；`Idle` 无 Activity 时仅横向微脉冲 `scaleX 1.05→1.00`（`0.26 s / 0.65`），不展开空白大框；`Expanded` 点空白区不收起 | 见 2.4 状态转场表 |
| **点击外部 / 移出收起** | Island 外任意点击 **`0 ms`** 立即收起；鼠标进入 `Expanded` 后离开外扩 **`12 DIP`** 容错框，延迟 **`450 ms`** 收起 | `450 ms` 内移回取消收起；右键菜单打开时锁定不收起；自动展开（v1 仅限 `Alert`）停留 `duration`（默认 `3000 ms`，悬停期间暂停倒计时）到期后 `Alert` 直接结束（`finish`）并回到原先 Presentation | `0.34 s / 0.88`（可打断） |
| **右键菜单** *（Phase 4 延后项）* | Island 任意区 `WM_RBUTTONUP`，锚定光标下 `6 DIP` | 宿主统一紧凑菜单：底色 `#141416F2`、`1px` 描边 `#FFFFFF1F`、圆角 `12 DIP`、内边距 `4 DIP`、项高 `30 DIP`、宽 `168–220 DIP`、字号 `13 DIP`；最多 `5` 项（固定展开 / 关闭 Activity / 暂停插件 / 打开配置文件（`config.toml`） / 隐藏 30 分钟），禁止嵌套子菜单 | `scale 0.94→1.00` + `opacity 0→1`，`0.20 s / 1.00` |
| **滚轮 (`Wheel`)** | 每格 `±120 delta`，**`140 ms` 节流**防触控板连跳 | 悬停 `Compact` / `Compact+Minimal` 滚轮轮换排队中的 `Activity`（`blur` 过渡 + `±6 DIP` 横向轻弹，`0.28 s / 0.85`）；`Expanded` 内吞噬滚轮事件不穿透底层窗口 | `0.28 s / 0.85` |
| **键盘焦点（不抢焦点）** | 窗口常设 `WS_EX_NOACTIVATE \| WS_EX_TOOLWINDOW \| WS_EX_TOPMOST`，响应 `MA_NOACTIVATE` | 所有鼠标点击/播控操作**绝不夺走**前台应用焦点。**（Phase 4 延后项）**全局快捷键 `Win + Alt + I` 临时激活键盘导航：绘制 `2 DIP` 白色焦点环（`#FFFFFFFF`，外偏移 `2 DIP`），支持 `Tab`/`Enter`/`Space`/`←`/`→`，按 `Esc` 立即收起并 `0 ms` 归还先前 `HWND` 焦点 | 焦点环切入 `0.16 s / 1.00` |

---

## 4. 阴影、边缘与抗锯齿

### 4.1 浅色与深色桌面通用可辨识方案

采用 **“物理 1px 内切微亮描边 + 双层解析环境阴影”** 统一方案，无需截屏采样桌面亮度，零闪烁、零性能损耗：
- **不使用外发光（Outer Glow）**：纯黑实体配白色外发光会破坏硬件级厚重感。
- **内切微亮描边（深色/纯黑背景保底）**：绘制于 SDF 内部 `[-1.0 px, 0.0 px]`（恒定 **1 物理像素**，`width_dip = 96.0 / dpi`，200% DPI 下为 `0.5 DIP` 精致发丝线），模拟顶光反光：
  - 常规态垂直渐变：顶边 `#FFFFFF2E`（`18%`）→ 底边 `#FFFFFF14`（`8%`）；悬停态：顶边 `#FFFFFF3D`（`24%`）→ 底边 `#FFFFFF1F`（`12%`）。
- **双层环境阴影（浅色/纯白背景保底）**：在主 SDF 像素着色器中按距离场解析衰减评估，与 metaball 液态轮廓天然一体，无需独立模糊 pass；各状态间随主形变弹簧插值：

| Presentation / 状态 | Key Shadow 偏移 `(x,y)` (DIP) | Key 模糊半径 / `σ` (DIP) | Key 颜色 (`#RRGGBBAA`) | Contact Shadow 偏移 / 模糊 (DIP) | Contact 颜色 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `Idle` | `(0, 2)` | `8` / `4.0` | `#00000038` (`22%`) | `(0, 1)` / `2` (`σ=1.0`) | `#00000029` (`16%`) |
| `Compact` / `Minimal` | `(0, 4)` | `14` / `7.0` | `#00000047` (`28%`) | `(0, 1)` / `3` (`σ=1.5`) | `#00000033` (`20%`) |
| `Expanded-S/M/L` | `(0, 12)` | `32` / `16.0` | `#00000066` (`40%`) | `(0, 2)` / `6` (`σ=3.0`) | `#00000040` (`25%`) |

- **DirectComposition 透明出血区**：窗口/SwapChain 逻辑画布相对最大可见轮廓向左右及底边各外扩 `48 DIP`（防阴影硬裁切），顶边外扩 `8 DIP`（至屏幕顶边 `y = 0` 自然截止）。

### 4.2 抗锯齿与高 DPI（100%–250%）要求

1. **解析 SDF 抗锯齿**：在像素着色器中以屏幕空间梯度将标量场 `d_raw`（`L2`、`L_n` 或 metaball `smin`）归一化为物理像素有符号距离：`d_aa_px = d_raw / max(length(vec2(ddx(d_raw), ddy(d_raw))), 1e-4)`，覆盖率 `alpha = smoothstep(0.5, -0.5, d_aa_px)`（恒定 `1 物理像素` 过渡带，自适应 `100%–250%` DPI）。禁止硬阈值裁切或 8x MSAA 替代。
2. **预乘 Alpha 管线**：DirectComposition 与 D3D11 严格使用 `DXGI_ALPHA_MODE_PREMULTIPLIED`；内描边、纯黑背景与离屏内容纹理在单次着色器内预乘合成，杜绝半透明黑边或白边噪点。
3. **静止吸附与动画亚像素**：全部弹簧静止后，将 Island 中心 X 与顶边 Y 吸附至整数物理像素，使 `1px` 内描边锐利；运动中保持浮点亚像素坐标，确保 `60–240Hz` 丝滑无阶梯感。
4. **图像与文字采样**：插件线程用 WIC 解码并按目标物理像素预缩放，Direct2D 绘制使用 `D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC`；DirectWrite 文字统一灰度抗锯齿（`D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE`）。

---

## 5. 低打扰与可访问性

### 5.1 降低动态效果（Windows“动画效果”关闭）

监听 `SPI_GETCLIENTAREAANIMATION` 与 `WM_SETTINGCHANGE`（热切换生效），**复用同一套弹簧管线**（不引入独立非弹簧动画路径）：
- **形变替代**：所有形变切换为快响应临界阻尼弹簧（`response = 0.12 s, dampingFraction = 1.00`，零回弹），强制 `k_meta = 0`（无液态粘连），禁用全部缩放（`scale = 1.00`）与模糊（`blur = 0 DIP`）。
- **微交互替代**：悬停与按下禁用缩放（`scale = 1.00`），仅保留描边/底色明度临界阻尼过渡（`response = 0.08 s, dampingFraction = 1.00`）。
- **内容过渡替代**：`numeric`、`blur`、`fade` 全部降级为临界阻尼纯透明度过渡（`response = 0.10 s, dampingFraction = 1.00`，`blur = 0 DIP`、零位移、零缩放）。

### 5.2 全屏隐藏策略与视觉表现

- **单岛与事件驱动检测**：宿主为**单实例单 Island**（同一时刻仅位于一个目标显示器上），仅当当前目标显示器进入全屏时隐藏 Island（其他显示器全屏不影响当前显示器上的 Island）。检测由 `SetWinEventHook` + `ABN_FULLSCREENAPP` 事件触发后再查询 `SHQueryUserNotificationState`（`QUNS_BUSY` / `QUNS_RUNNING_D3D_FULL_SCREEN` / `QUNS_PRESENTATION_MODE`）与前台窗口覆盖范围，**严禁轮询**。
- **出入场视觉**：确认全屏延迟 `150 ms`（过滤切换瞬闪）后执行 `Any → Hidden`（`0.28 s / 1.00`，上收至 `y = -16 DIP`、`scale 0.88`、`opacity 0`）；弹簧静止后停帧并调用 `ShowWindow(SW_HIDE)` 彻底隐藏窗口，零帧开销、零误触。退出全屏确认 `150 ms` 后恢复显示并按 `0.40 s / 0.86` 滑落归位。
- **全屏静默规则**：游戏/视频/演示模式默认 **100% 静默**；全屏静默期间到达的 `Alert` **直接静默丢弃**，不在退出全屏后补弹。

### 5.3 高对比度模式（Windows High Contrast，Phase 4 延后项）

监听 `SPI_GETHIGHCONTRAST` 实时切换，遵循系统语义色表：
- **背景与边框**：Island 底色映射系统 `Window` 色；阴影完全关闭（`alpha = 0`）；外描边由 `1px` 半透明线升级为 **`2 DIP` 实心 `WindowText`**（`alpha = 1.00`，对比度 `≥ 7:1`）。
- **文字与 View**：主/副文字统一使用 `WindowText`；禁用态映射 `GrayText`；焦点环与高亮强调色映射 `Highlight` / `HighlightText`；内部按钮显式绘制 `1 DIP` 实心 `ButtonText` 边框，悬停反色填充 `Highlight`。

---

## 6. 克制原则（“不做”清单）与关键决策

### 6.1 明确的“不做”清单

1. **不做毛玻璃 / Acrylic / Mica 半透明 Island**：半透明破坏纯黑物理实体感，且在杂乱网页顶栏下严重劣化对比度。
2. **不做默认悬停自动展开**：屏幕顶边居中邻近浏览器标签与标题栏，悬停即展开会造成高频误触。
3. **不做贴顶假刘海（`y = 0`）**：PC 无物理摄像头开孔，强行贴边生硬且割裂于 Windows 11 悬浮圆角语言。
4. **不做外发光、RGB 霓虹流光边或高频呼吸灯**：严禁炫技式光污染干扰主工作区。
5. **不开放插件自定义动画曲线、自由宽高或嵌套子菜单**：插件仅声明 View、强调色与 `S/M/L` 档位，防止生态失控。
6. **不做 Compact 多行文字、跑马灯滚动或 Expanded 文本输入框**：Island 是瞬态状态与快捷控制，不承担聊天/搜索/长阅读。
7. **不做超过 2 个并发 Blob**：视觉上限恒定 `1 主 Blob + 1 Minimal Blob`，更多 Activity 静默排队并用滚轮切换。

### 6.2 关键决策：首选方案与取舍理由

| 关键决策点 | 首选方案 | 放弃方案 | 取舍理由（简述） |
| :--- | :--- | :--- | :--- |
| 顶边锚定形态 | 悬浮胶囊（`top_margin = 8 DIP`） | 贴顶裁切（`y = 0`） | PC 无硬件开孔需遮挡，悬浮形态更轻盈且契合 Win11 桌面层级 |
| `Compact+Minimal` 水平锚点 | 整体外框居中对称分裂（主 Blob 左移 `22 DIP`） | 主 Blob 锁死居中、Minimal 偏右 | iPhone 偏右是硬件所迫；PC 宽屏下对称分裂让液态张力更均衡 |
| 浅/深桌面辨识 | 纯黑 + `1px` 物理内切微亮边 + 双层解析阴影 | 截屏采样桌面亮度动态变色 | 零额外采样开销与闪烁风险，浅靠阴影、深靠发丝描边，全背景稳定 |
| 展开触发方式 | `80 ms` 防抖悬停微放大 + 左键单击展开 | 悬停自动展开 | 桌面鼠标高频途经顶部标题栏，低打扰优先级高于少点一次鼠标 |
| Expanded 尺寸策略 | 固定宽 `380 DIP` + 离散 `S/M/L` 3 档高度 | 插件自由申报宽高 | 牺牲少量排版自由，换取跨 Activity 切换的稳定重心与产品一致性 |
| 轮廓曲率策略 | 胶囊/圆态 `n = 2.0` ↔ 展开态 `n = 3.6` 插值 | 全程统一圆形圆角或统一超椭圆 | 兼顾 metaball 正圆无畸变融合与大尺寸展开态连续曲率柔和过渡 |
