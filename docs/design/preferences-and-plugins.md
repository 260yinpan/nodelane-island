# Island 插件与偏好：产品、交互与视觉设计规范

> **目标平台与读者**：面向 **Windows 11（Build 22000+）**；供 Rust 宿主实现者、官方插件与第三方插件作者及 QA 验收共同遵循。术语严格对齐 [GLOSSARY.md](../../GLOSSARY.md)，Island 纯黑视觉与动效基准沿用 [visual-and-motion.md](visual-and-motion.md)，架构与微内核边界对齐 [ARCHITECTURE.md](../ARCHITECTURE.md) 及 [ADR-0001](../adr/0001-windows-only-native-rendering.md)–[ADR-0011](../adr/0011-plugin-preferences-two-tier-contract.md)。
> **单位与坐标约定**：尺寸单位为 **DIP**（支持 `100%–250%` Per-Monitor DPI V2）；颜色采用 sRGB `#RRGGBBAA` 与 `hsla()` 双标；时长单位为 `ms` 或 `s`。

---

## 1. 产品定位、入口矩阵与窗口生命周期

### 1.1 定位与职责边界

**`Island 插件与偏好`** 是 Island 的按需伴生 Win11 桌面窗口。它与桌面顶部的 **Island** 胶囊形成严格互补的双层关系：

- **Island（前台极简仪表）**：常驻纯黑液态胶囊，不抢焦点、不做岛内文本输入、静止后 0 帧 0 唤醒，只承担实时状态呈现、轻交互与瞬时打断。
- **Island 插件与偏好（幕后治理与调校窗口）**：按需呼出、关窗即毁的常规可激活 Win11 窗口，承担四项核心职责：
  1. **插件全生命周期与健康诊断**：启停、单插件/全部重载、源码与目录直达、未加载文件诊断、看门狗/放弃线程透明披露、Safe Mode 崩溃归因与自愈恢复。
  2. **跨插件 Channel 与打扰策略治理**：以按渠道控制的直观心智，统一管理所有插件的 **Activity** 常驻程度（`always` / `on_demand` / `off`）、**Alert** 打扰等级（`peek` / `banner` / `prominent`）与全屏穿透白名单（`break_fullscreen`）。
  3. **空间秩序与 Priority 编排**：可视化排布 **Dock** 单元顺位、直观管理 **Priority**、查看并一键归位已脱离的 **Detached Blob**。
  4. **两层微内核偏好页与真实实景预览**：通过静态显式声明 + 运行期声明式动态页，优雅承载从极简开关到“多 AI 平台订阅额度监控”等复杂业务插件的交互、异步连通验证、安全凭据管理与真实胶囊预览，并与 `config.toml` 无损双向同步。

### 1.2 入口矩阵与上下文直达

所有入口均追求携带上下文直达目标页面，减少二次翻找：

| 入口 | 触发方式 | 落地行为 |
| :--- | :--- | :--- |
| **系统托盘** | 左键单击/双击托盘图标；右键呼出精简托盘菜单 | 主动作 `打开插件与偏好`（默认粗体项）；右键菜单克制收敛为 `打开插件与偏好`、`重载全部插件`、`暂停显示 / 恢复显示`、`打开插件目录`、`编辑 config.toml`、`退出 Island`，不塞二级插件子菜单 |
| **Island 自绘右键紧凑菜单** | 任意单元静止右键（位移 `< 4 DIP`，遵循 [visual-and-motion.md](visual-and-motion.md) §3：最多 `5` 项、禁嵌套） | ① `配置「<插件名>」…`（打开窗口直达该插件详情页并高亮所属 Channel）；② 当前在 **Detached Blob** 时为 `归位到 Dock`，在 **Dock** 中为 `always` Activity 时显示 `设为按需显示`、为 `on_demand` Activity 时显示 `设为常驻`、为 `peek` Alert 时显示 `关闭此提醒渠道`；③ `重载此插件`；④ `打开插件与偏好`；⑤ `暂时隐藏 Island`。在 **Idle** 上右键为 `打开插件与偏好`、`重载全部插件`、`隐藏空闲胶囊`、`暂时隐藏 Island` |
| **宿主诊断 Alert（`host` Channel）** | Safe Mode 隔离、2 秒 CPU 看门狗告警、原生 `"C++ exception"` 熔断或启动失败时，Dock 弹出的 `host` banner | 在展开体内置动作按钮 **`查看与处理`**，点击直接打开 `Island 插件与偏好` 并定位到肇事插件的诊断横幅 |
| **键盘焦点导航** | `Win + Alt + I`（或用户改绑键）激活 `2 DIP` 白色焦点环后，按 `Ctrl + ,` 或应用键 | 打开窗口并直达当前聚焦单元所属插件页，同时将键盘焦点平滑移交至偏好窗口 |
| **单实例二次启动** | 用户从开始菜单或快捷方式再次启动 `island.exe` | 已有实例不静默忽略，直接唤起并前置 `Island 插件与偏好`；若 Island 当前处于手动 **Hidden**，窗口顶栏下方显示一行轻提示 `Island 当前已手动隐藏 · [恢复显示]` |

在 Dock 左键单击三点，**层叠通知**从胶囊内长出，以液桥连住 Dock。滚轮逐张翻阅，候选达到 `6` 项时可拖动底部细进度条快速预览；单击最前一张才切换 Compact，展开体随之融回。入口、前景与进度条均不标数量或序号。它占用全局唯一的展开体，不发布 Alert，也不打开偏好窗口。静止右键仍打开紧凑菜单（[visual-and-motion.md](visual-and-motion.md) §3、§3.1）。

### 1.3 窗口生命周期、线程隔离与观察视野

1. **呼出即建，关窗即毁（零常驻开销）**：
   - 未打开时，不创建隐藏 `HWND`、不持有 D2D/渲染表面、不激活任何插件偏好会话；
   - 关闭窗口时彻底销毁窗口句柄、图形资源与全部会话态，进程内存与句柄数回落至基线，严格维持 Island 空闲 `0` 帧 / CPU `< 0.1%`（[AGENTS.md](../../AGENTS.md) 全局不变量 #3）。
2. **与 Island 帧循环彻底隔离**：
   - 本窗口为常规可激活 Win32 顶级窗口，承接全部键盘输入与文本编辑，守住“不做 Island 内文本输入”的边界；
   - 本窗口采用**事件驱动重绘**（无常驻高刷循环）；配置读写、目录扫描、凭据库访问与日志尾部读取均在非 Island UI 线程执行，绝不阻塞顶部胶囊的 `60–240 Hz` 合成器提交（全局不变量 #1）。
3. **默认顶部观察视野（`≥ 96 DIP`）**：
   - 首次弹出（或上次记忆的窗口矩形越出当前工作区时）默认在当前目标显示器工作区水平居中，窗口顶边距工作区顶边 **`≥ 96 DIP`**（若工作区高 `< 740 DIP` 则压缩窗口高度并优先保证顶边留出 `≥ 64 DIP`）；
   - 该留白恰好让出屏幕顶部 **Dock**（底边 `42 DIP`）与浅层预览视野，使用户在调整常驻策略、强调色或触发试发时，抬眼即可观察屏幕顶部真实胶囊的弹簧反馈。

---

## 2. 信息架构与核心交互逻辑

### 2.1 整体窗口结构与 4 个一级导航

窗口采用 Win11 原生双栏结构：左侧 `212 DIP` 导航轨（窗口宽 `< 760 DIP` 时自动收窄为 `48 DIP` 图标轨）+ 右侧主内容视图。一级导航克制锁定为 **4 项**，严禁深层菜单嵌套：

```text
+-----------------------------------------------------------------------------+
|  ● Island 插件与偏好                                            [—] [□] [×] |
+--------------------+--------------------------------------------------------+
|  [■] 总览与停靠    |  (仅异常时出现：配置语法错误 / Safe Mode / 放弃线程条) |
|  [≡] 打扰与渠道    |                                                        |
|  [◈] 插件      (5) |  主内容视图（正文最大宽 680 DIP，或插件页主从双列）     |
|  [⚙] 岛与环境      |                                                        |
|                    |  ┌──────────────────────────────────────────────────┐  |
|                    |  │    [ 真纯黑 Island 实时镜面 / 实景预览锚点 ]     │  |
|                    |  └──────────────────────────────────────────────────┘  |
|  ────────────────  |                                                        |
|  ● 5 运行中        |  结构化交互分节与设置条目（行高 48–56 DIP，即时生效）  |
|  ↻ 重载全部        |                                                        |
+--------------------+--------------------------------------------------------+
```

左侧底端常驻两行极简状态与动作：实时运行汇总（如 `5 运行中`；存在故障时切为琥珀/红色如 `4 运行中 · 1 隔离` 并点击直达故障项）与 **`重载全部`** 按钮。

### 2.2 `总览与停靠`：空间秩序、Priority 排布与 Detached Blob 归位

1. **条件健康速览条（正常态完全不出现）**：
   - 仅当存在 Safe Mode 隔离、看门狗/已放弃旧代线程、`config.toml` 语法错误或未加载文件时，在顶部显示紧凑告警条并一键跳转对应处理位置。
2. **Dock 实时镜面条与可视化 Priority 排布**：
   - 页面上部呈现一块**真纯黑 `#000000` 镜面胶囊展示块**，按当前生效 **Priority** 从左到右映射所有**拥有**至少 `1` 个 **Activity Channel** 的插件（含省略 `==Channels==` 时依 [ADR-0008](../adr/0008-display-model-channels-attached-expansion.md) 隐含拥有 `default` 渠道的插件；仅声明 Alert Channel 的纯 Alert 插件如 [devices.lua](../../plugins/devices.lua) 不参与 Dock 单元顺位，不混入此列）；
   - 规则直白标注：**越靠左，在 Dock 中优先保完整 `Compact` 呈现；超宽时最右侧低 Priority 单元最先收窄为同舱 `Minimal`**；
   - **尚未发布 Activity 时的默认 Priority 获取**：因运行时自报 Priority（`island.activity { priority = ... }`）仅在发布时观测到，宿主在 `%LOCALAPPDATA%\Island\state\` 轻量缓存各插件最近一次自报 Priority；从未运行观测过的标记为 `待运行读取（参考 50）`；
   - **拖拽重排的最小差分写回算法**：
     - 用户将插件 `B` 拖至相邻的 `A`（生效值 `p_a`）与 `C`（生效值 `p_c`，`p_a ≥ p_c`）之间时，宿主优先取整数中点 `floor((p_a + p_c) / 2)`，**只将 `[plugins.B] priority = N` 写入 `config.toml`**，绝不触碰未移动插件的配置；
     - 拖至首位且 `p_first < 100` 时取 `min(100, p_first + 10)`；拖至末位且 `p_last > 0` 时取 `max(0, p_last - 10)`；
     - 仅当相邻两值无整数空隙（`p_a - p_c ≤ 1`），或拖至首位且 `p_first == 100`、拖至末位且 `p_last == 0` 时，才对受挤压的最小连续区间按步进重算并写回；
     - 下方提供同步可拖拽列表，显示每个插件的生效值来源（`默认 80` / `自定义 85`）与单项 `↺` 复原，右上提供 `恢复全部默认顺位`。
3. **已脱离的 Detached Blob 列表**：
   - 展示当前 `placement.toml` 中所有活跃及已记忆的 Detached Blob 集合（标明内部有序 Activity 成员、所属插件及归一化工作区停放位置微缩点）；
   - 支持单个 **`归位到 Dock`**（立即清除该脱离 Placement，桌面对应胶囊以 `spring.morph.merge` 飞回 Dock 无缝合体）、顶部 **`全部归位到 Dock`**，以及清理已卸载插件遗留的失效 Placement。
4. **全屏穿透白名单速览**：
   - 简洁列出当前开启了 `break_fullscreen` 的 `prominent` Channel（默认 `0` 项，提供一键直达 `打扰与渠道` 的白名单筛选视图）。

### 2.3 `打扰与渠道`：跨插件 Channel 治理与真实试发

1. **顶部形态规则图例（可折叠，纯规则示意）**：
   - 用简洁静态线框图例标注三类打扰等级的物理边界与时序定义，消除对英文枚举词的猜测：
     - **`轻扫 (peek)`**：作为临时首单元滑入 Dock `1.5 s` 后闭合，不展开，已有展开体时丢弃；
     - **`横幅 (banner)`**：Dock 下方液桥附着 S/M/L 展开体，`3 s`（悬停暂停），排队 `ttl 10 s`；
     - **`强提醒 (prominent)`**：Dock 下方高亮描边 XL 展开体，抢占当前展开，最长 `30 s` 等处理，**唯一允许开启全屏穿透**。
2. **顶部分段筛选**：`全部` · `常驻与按需 (Activity)` · `即时提醒 (Alert)` · `全屏穿透白名单 (N)`。
3. **跨插件 Channel 列表**（按插件轻归类，每条单行紧凑交互）：
   - **Activity Channel 行**：显示 `label`（副标 `channel` ID 与 `description`）+ 实时状态点（`Dock 中` / `已脱离` / `待命`）+ 三态分段器 `[ 常驻 | 按需 | 关闭 ]` + 修改复原 `↺`；
     - `按需` 不主动占位。单击空闲胶囊或在 Dock 滚动可临时显示；还有其他按需候选时，临时单元尾部以三点提示。Dock 已折叠时只在右端显示一组三点，即使尚未唤出也可单击翻阅折叠项与按需项。Detached Blob 右端的三点仅提示可用滚轮轮换。
     - 临时选择不改分段器或 §2.2 的 Priority 排布；需要常驻时用分段器或正文右键菜单的 `设为常驻`。同一 Channel 有多个 Activity 时，状态点优先显示 `已脱离`，其次为 `Dock 中`，均无则为 `待命`。
   - **Alert Channel 行**：显示 `label` + 启用开关 + 三态打扰等级分段器 `[ 轻扫 | 横幅 | 强提醒 ]` + **`全屏穿透` 盾牌开关**（仅当当前等级为 `prominent` 时可交互；处于 `peek` / `banner` 时自动置灰并提示 `仅强提醒（prominent）支持全屏穿透`，严格遵循 [ADR-0008](../adr/0008-display-model-channels-attached-expansion.md)）+ **`试发`** 按钮 + 修改复原 `↺`。
4. **真实业务视图试发规则**：
   - 点击 Alert Channel 的 **`试发`** 按钮，**严格调用插件自身的真实 `preview` 契约**（详见 §3.5），使用该 Channel 当前生效的打扰等级在屏幕顶部真实 Island 上呈现插件真实构建的 Alert 视图；
   - **严禁宿主拼造占位替代**：当插件未运行（已停用 / Safe Mode / 致命停用）或未实现该 Channel 的 `preview` 时，`试发` 按钮置灰不可点，悬停提示明确原因（`启用插件后可试发真实效果` / `此插件未提供试发预览`）。

### 2.4 `插件`：主从双列、单排融合导航与 6 种健康诊断态

左侧为 `256 DIP` 插件清单（宽窗主从双列；窄窗 `< 760 DIP` 自动切为列表→详情两步导航），顶置轻量搜索框与 `打开插件目录` 快捷按钮，每行显示状态指示灯、`@icon`、`@name`、一句话运行态副标（如 `Dock 中` / `1 个已脱离` / `仅 Alert` / `Safe Mode 隔离`）与总启用开关。

#### 插件详情页：单排融合导航（绝无双层嵌套）

详情页顶栏固定呈现插件身份（图标、`@name`、`@version`、`@author`、`@description`、源码形态徽章 `单文件` / `目录插件`）与顶栏动作（`重载`、`打开源码`、`打开目录`、`总开关`）。其下若存在异常，先显示条件诊断横幅，随后由宿主统一拼合为**唯一一排水平分段切换栏**：

- **注册了第二层动态页的插件**：`[ <插件业务子页 1> | <插件业务子页 2> (最多3个) | 渠道与打扰 (N) | 运行与诊断 ]`
- **仅声明第一层静态 Schema 的插件**：`[ 配置与渠道 | 运行与诊断 ]`（单页纵向呈现渠道分节与设置分节，零多余点击）

> **微内核控制权底线**：`渠道与打扰` 与 `运行与诊断` 由宿主永久独占挂载，任何插件均无法隐藏、重排或屏蔽用户对渠道策略与故障日志的访问。

#### 6 种插件运行与健康诊断态

| 状态 | 指示灯 | 触发依据 | 诊断展示与核心动作 |
| :--- | :--- | :--- | :--- |
| **运行中** | 绿实点 `#30D158` | VM 存活且近期无异常 | 显示运行代次、参数生效方式（`监听 settings · 即时更新` / `改参数将热重载`）、活跃 Activity 停放态（若已脱离提供 `归位到 Dock`） |
| **已停用** | 灰空心圆 | `config.toml` 中 `enabled = false` | VM 未启动；宿主继续展示离线可编辑的 `渠道与打扰` 与第一层显式 `==Settings==` |
| **运行中（有告警）** | 琥珀实点 `#FF9F0A` | 近期发生普通 Lua 回调错误、触发 2 秒 CPU 看门狗，或上次热重载存在**已放弃旧代线程** | 展开最近错误摘要与过滤日志；存在放弃旧代时明确标注 `1 个旧代卡死线程已放弃，将在退出 Island 时释放` |
| **Safe Mode 隔离** | 红盾 `#FF453A` | 上次原生崩溃无分配归因或 5 秒初始化健康窗中断导致的**本次会话临时停用**（未改写 `config.toml`） | 红框横幅说明归因路径（如 `shadow/<id>/...`）或初始化中断原因、说明其余插件正常，提供 **`打开源码`**、**`解除隔离并重试`**（清除本次 suspect 标记并进入 5 秒健康窗）与 **`永久停用`**（写 `enabled = false` 至 `config.toml`） |
| **致命异常停用** | 红实点 `#FF453A` | 运行期原生代码抛出 `"C++ exception"` 被宿主熔断 | 展示首次致命错误摘要、过滤日志、`打开源码` 与 `重新加载` |
| **未加载（发现异常）** | 警示三角（列表底部折叠区） | 缺 `==IslandPlugin==` Header、Header/TOML 语法错、`@api` 不兼容，或 `@id` 与靠前目录冲突 | 列出精确文件路径、解析错误行号/原因，提供 `打开源码` 与 `重新扫描` |

### 2.5 `岛与环境`：克制的宿主本体偏好

按用户心智分为 4 个简洁分节，不喧宾夺主：

1. **显示与多显示器**：
   - **多显示器策略**（分段切换）：`仅主显示器`（默认）/ `跟随鼠标光标` / `跟随前台窗口`；副注说明切换目标显示器时 Detached Blob 自动按新工作区重排且不越界；
   - **空闲态显示（`idle_visible`）**（分段切换）：`显示极小待命胶囊`（默认）/ `无活动时完全隐藏`，右侧附 `96 × 24 DIP` 比例微缩纯黑胶囊示意。后者只隐藏空闲 Dock，区别于全屏或手动 **Hidden**。空闲 Dock 隐藏时可用下方聚焦快捷键临时唤出按需首项；若同时关闭快捷键且没有可见 Dock，可在此恢复空闲胶囊或将某个 Activity Channel 设为 `常驻`。
2. **动态效果、全屏与无障碍**：
   - **降低动态效果**（**三态分段切换**）：
     - **`跟随系统`（默认）**：实时监听 `SPI_GETCLIENTAREAANIMATION` 与 `WM_SETTINGCHANGE`；
     - **`始终降低动态`**：无论系统是否开启动画，Island 胶囊（及窗口内嵌的 Island 实景预览）强制启用 [visual-and-motion.md](visual-and-motion.md) §5.1 的快响应临界阻尼预设（`0.12 s / 1.00`、`k_meta = 0`、无缩放与模糊），偏好窗口自身交互转场按 §4.5 切为 `0 ms` 瞬切与静态文案；
     - **`始终完整动效`**：即使系统关闭全局动画，仍允许 Island 保持完整弹簧与液态融合动效；
     - 下方单行灰字标注当前 Windows 系统状态（如 `当前系统动画效果：已开启`）与 Windows 辅助功能跳转链接。
   - **全屏应用自动隐藏**：开关（默认开，注明事件驱动零轮询），附链接 `全屏穿透白名单（当前 N 项）→`；
   - **Windows 高对比度**：只读显示当前跟随状态（监听 `SPI_GETHIGHCONTRAST` 热切换）。
3. **系统集成与全局快捷键**：
   - **开机自动启动**：开关（管理当前用户登录自启项）；
   - **键盘聚焦快捷键**：
     - 启用开关（默认开）+ **快捷键录制器**（默认显示 `Win + Alt + I`）+ 单项 `↺` 复原默认；
     - 已关闭空闲胶囊、没有展开体且 Dock 无其他可聚焦项时，按当前生效快捷键优先临时唤出并聚焦按需首项 Compact。另有 Detached Blob 时仍按此顺序，可用 `Tab` 继续移焦至 Detached Blob。快捷键不轮换，**Hidden** 时不唤出。退出导航后的归还时序见 [visual-and-motion.md](visual-and-motion.md) §3.1；
     - **改绑硬性校验规则**：
       1. 必须包含至少 `1` 个主修饰键（`Win` / `Ctrl` / `Alt`）加 `1` 个主键（字母、数字、方向键、`Space` 或 `F1`–`F24`），**禁止无修饰单键或仅 `Shift` + 字符键**（防干扰常规输入）；
       2. 禁止系统保留热键（`Ctrl+Alt+Del`、`Win+L`、`Alt+Tab`、`Alt+F4`、`Win+D`、`Ctrl+Shift+Esc`、`PrintScreen` 等；`F12` 即使带修饰键也不可用）；
       3. 启用或改绑时由宿主调用 `RegisterHotKey` 确认。若发生冲突，**原地红字提示**：有生效绑定时保留并写明旧组合（如 `Ctrl+Alt+Space 已被其他程序占用，保留原快捷键 Win+Alt+I`）；首次注册即冲突且无旧绑定时提示 `暂无可用快捷键`，不可将冲突组合标作可用的按需入口；
       4. 录制态按 `Esc` 取消本次录制，按 `Backspace` 仅清空等待输入或通过开关禁用。
4. **插件目录与配置入口**：
   - **插件扫描目录列表**：首位固定默认目录 `%APPDATA%\Island\plugins\`（带 `打开目录` 与 LuaLS 类型定义同步状态）；下方管理 `config.toml` 的 `plugin_dirs` 额外开发目录（`添加目录…`、上下调整顺位、移除；清晰提示 `同 @id 按自上而下顺位先发现者生效`）；
   - **快捷文件入口**：`编辑 config.toml`、`打开 logs 日志目录`、`打开 state 目录`；页尾安静呈现宿主版本、内核 API 版本（`1`）、原生 ABI 版本（`2`）与当前 `lua51.dll` LuaJIT 版本。

### 2.6 即时生效与 `config.toml` 双向协同

- **两级节奏**：标量开关、分段器、拖拽排序、颜色与滑块触发时，向监听 `island.on("settings")` 的插件以 **`120 ms` 节流**实时推送快照（顶部 Island 即刻过渡），磁盘写盘统一 **`400 ms` 防抖合并**；未监听 `settings` 的插件改为**失焦 / 松手后触发**并温和提示 `调整参数将自动热重载此插件`。
- **保注释差分写回**：写回 `config.toml` 采用保格式原位更新，**保留所有手写注释、空行与未改动段落**，且只写入与 Header 默认值不同的覆盖键；点击单项 `↺` 复原时精确删除该覆盖键并自动清理空表。
- **外部热改双向协同与写保护**：
  - 外部编辑器保存 `config.toml` 后，`WatchSet` 触发重扫并无闪烁刷新窗口各字段；若用户正聚焦于同一文本/数值输入框且有未提交输入，**不覆盖用户输入**，改为在输入框旁呈现非侵入提示 `外部已更新为 <值> · [采用]`；
  - **已接受、尚未落盘的普通偏好编辑以界面值为准**：写盘前重读文件，相同键采用界面值，保留其余手写键和注释。解除写保护后沿用此规则；若合并结果不满足当前约束，保留冲突并提示，不强行写入。显式草稿提交和撤销仍须校验原值；
  - 若外部保存导致 `config.toml` 出现 TOML 语法错误，宿主依既有策略沿用上次有效配置，窗口顶栏立即显示常驻红色写保护横幅：`config.toml 存在语法错误（第 N 行），当前沿用上次有效配置 · [在编辑器中修复]`，并在修复前**锁定界面写盘**，防止破坏用户手写文件。

---

## 3. 两层微内核偏好契约

### 3.1 设计哲学：彻底废除隐式自动推断

宿主**绝不根据 TOML 键名（如 `*_seconds`、`accent`）或值前缀（如 `#RRGGBB`）猜测交互元素**。所有可视化偏好项必须通过以下两层显式契约声明：

- **第一层（静态声明基座）**：写在插件源码顶部 Header 块内，离线可读、零 Lua 执行，覆盖插件身份、宿主独占的 `==Channels==` 以及显式强类型的 `==Settings==`。
- **第二层（运行期按需声明式页）**：插件在运行态通过 `island.preferences` 按需提供高阶声明式页面树，承载多实体集合、条件显隐、异步联网验证、安全凭据管理与内嵌实景预览，同时可直接嵌入第一层托管设置项。

### 3.2 第一层：Header 静态显式声明

#### 1. `==IslandPlugin==` 与 `==Channels==` 新增字段

- `==IslandPlugin==` 新增可选字段 `@icon`：接受 `Segoe Fluent Icons` 内置语义名（如 `Battery`、`Timer`、`Bolt`）、单字符 UTF-8 码位（同 `ui.symbol`）或插件内相对图像路径（如 `assets/icon.png`）。
- `==Channels==` 每个渠道子表新增可选字段：
  - `label`（字符串）：人类可读渠道名称（缺省时回退显示渠道 ID）；
  - `description`（字符串）：一句话说明该渠道何时触发。

#### 2. `==Settings==` 显式声明表格式（不拆 `==Schema==` 块）

`==Settings==` 直接以**每键一张显式声明表**书写，将默认值、类型、标签与约束合一，彻底消除双块维护漂移。宿主在加载插件时自动解包每个键的 `default` 并与 `config.toml` 中 `[plugins.<id>.settings]` 的纯值覆盖合并——**Lua 侧 `island.settings.<key>` 仍直接读取扁平纯值**，`config.toml` 亦保持极简纯键值对写法（例如 `[plugins.battery.settings]` 下仍只写 `low = 15`）。

**9 种显式类型规范表**：

| `type` | `default` 类型 | 可选/必填约束字段 | 宿主渲染交互器 |
| :--- | :--- | :--- | :--- |
| `toggle` | `bool` | `label`, `description?`, `group?` | Win11 开关行 |
| `number` | `int \| float` | `label`, `min?`, `max?`, `step?`, `unit?`, `lte?`, `gte?`, `description?`, `group?` | 精确数字步进器（带单位显示与双键约束校验） |
| `slider` | `int \| float` | `label`, **`min`**, **`max`**, `step?`, `unit?`, `lte?`, `gte?`, `description?`, `group?` | 刻度滑块 + 精确数字显示；相邻两项互指 `lte`/`gte` 时自动联动防交叉（或合成双游标区间轨） |
| `select` | `string \| int` | `label`, **`options`**（`[{ value, label }]`）, `style?`（`"segmented"` / `"dropdown"`）, `description?`, `group?` | 分段切换器（`≤ 4` 项默认）或下拉选择器 |
| `color` | `string`（`#RRGGBB`） | `label`, `presets?`, `description?`, `group?` | Island 黑底强调色取色器（内置高对比预设 + 实时 4.5:1 对比度护栏预览与提亮色提示） |
| `text` | `string` | `label`, `placeholder?`, `max_length?`, `pattern?`, `description?`, `group?` | 单行防抖文本输入框（含内联格式校验报错） |
| `tags` | `array` | `label`, **`item_type`**（`"int" \| "float" \| "string"`）, `unit?`, `unique?`, `min?`, `max?`, `max_items?`, `description?`, `group?` | 可增删、可拖拽调序的标签胶囊列表编辑器 |
| `secret_ref` | `string`（凭据槽名，可空；为空串时写入时以该设置键名 `<key>` 作为槽名） | `label`, `placeholder?`, `description?`, `group?` | 加密凭据输入框（值经本机凭据库存取，永不写明文入 `config.toml`） |
| `custom` | 任意 TOML 值（如 `[]` / `{}`） | `label`, `description?`, `group?` | 声明复杂结构化数据（如账号对象数组）的默认值与合法性归属；由第二层 `island.preferences` 承载交互，仅离线/第一层态时显示只读摘要与 `编辑 config.toml` 入口，绝不瞎猜表单 |

**概念示意（官方 [battery.lua](../../plugins/battery.lua) 与复杂插件共用同一套语法）**：

```toml
# ==Settings==（声明块内）
[low]
type    = "slider"
default = 20
min     = 5
max     = 60
step    = 1
unit    = "%"
gte     = "critical"
label   = "低电量预警阈值"

[critical]
type    = "slider"
default = 10
min     = 3
max     = 40
step    = 1
unit    = "%"
lte     = "low"
label   = "电量告急阈值"
```

### 3.3 第二层：运行期按需声明式偏好页（`island.preferences`）

#### 会话生命周期
1. **休眠期（零开销）**：插件在顶层调用 `island.preferences { mount = fn(ctx), preview? = fn(request) }` 仅登记回调引用；只要偏好窗口未打开或未选中该插件，`mount` 永不执行。
2. **激活期**：用户打开窗口并选中该插件 → 宿主发 `PluginEvent::PrefsOpen(session_id)` → 插件线程执行 `mount(ctx)` 返回会话对象，调用 `session:set { ... }` 触发 `view(state)` 重建不可变页面快照并经有界合并通道送往偏好窗口。
3. **交互期**：用户点击动作按钮、修改草稿字段、排序集合 → 宿主发 `PluginEvent::PrefsAction(session_id, key, payload)` 至插件线程；插件可在自身线程执行同步 `island.http` / `island.process` / FFI（按 [PLUGIN_API.md](../PLUGIN_API.md) 规范使用 `busy_begin/end`），先通过 `session:set` 将按钮置 `loading = true`，完成后刷新状态与横幅结果。
4. **销毁期**：用户切换至其他插件、关闭窗口、或插件重载/停用 → 宿主发 `PluginEvent::PrefsClose(session_id)` → 清理会话临时态并释放页面快照。

#### 宿主策展的 4 类高阶 Fluent 构件词表（`island.prefs`，简称 `p`）

| 类别 | 构件 | 核心能力与约束 |
| :--- | :--- | :--- |
| **结构与层级** | `p.page` | 页面根节点：声明 `1–3` 个业务子页（与宿主 `渠道与打扰` / `运行与诊断` 拼合为单排导航）、可选子页顶部快捷动作与当前活跃 `subview` |
| | `p.section` | 标准 Win11 圆角设置分节（`title`、`description?`、`actions?`、`collapsible?`、`children`） |
| | `p.row` | 标准设置行（`title`、`description?`、`icon?`、`badge?`、`modified?`、`on_reset?`、`trailing`），自动排版修改指示点与 `↺` |
| | `p.subview` | **页内滑入式二级编辑子视图**（`title`、`on_close`、`children`、`footer_actions?`），承接新建/编辑实体的局部原子草稿，绝非外部系统窗口 |
| | `p.empty` | 引导空态（`icon`、`title`、`description`、`primary_action?`、`quick_picks?`） |
| **状态与可视化** | `p.summary_strip` | `2–4` 列等分关键指标带（`label`、`value`、`sub?`、`tone?`、`icon?`），数值强制 `tnum` 等宽 |
| | `p.meter` | 额度/进度计量条（`value`、`max?`、`text?`、`sub?`、`tone?`、`markers?` 阈值刻度线） |
| | `p.badge` | 语义状态徽章（`text`、`tone`: `neutral \| accent \| positive \| warning \| destructive`、`icon?`） |
| | `p.callout` | 内联反馈横幅（`tone`、`title`、`message?`、`action?`），用于测试连接结果、本机探测提示、错误反馈 |
| | `p.island_preview` | **真纯黑 `#000000` Island 实景预览块**：直接接收插件用 `island.ui` 构建的真实 `IslandViews` 及可选 `accent`（可切换查看 `Compact` / `Minimal` / `Expanded`），使用与桌面顶部同源的 SDF 与 D2D 渲染规范绘制 |
| **集合与实体** | `p.collection` | 结构化实体列表（`items`、`empty?`、`reorderable?`、`on_reorder?`），支持拖拽排序抓手与平滑重排 |
| | `p.entity_item` | 高信息密度实体行：`icon?`、`title`、`subtitle?`、`badges?`、`meter?`、`status_tone?`、`enabled?`、`on_toggle?`、`on_edit?`、`on_delete?`、`quick_actions?` |
| | `p.template_picker` | 新建实体预设模板选择器（如按 AI 平台预设初始化图标、默认端点与探测方式） |
| **交互与输入** | `p.setting` / `p.settings_section` | **直接嵌入第一层 `==Settings==` 托管项**，自动享受即时生效、防抖保注释写回、外部热同步与单项 `↺` 复原 |
| | `p.action` | 动作按钮（`label`、`icon?`、`style`: `primary \| secondary \| subtle \| destructive`、**`loading?`**、`disabled?`、`on_click`） |
| | `p.secret` | 加密凭据输入框（`label`、`has_value`、`masked_hint?`、`placeholder?`、`on_change`、`on_clear`），与 `island.secrets` 原生配套 |
| | `p.range_pair` | 单轨道双游标关联阈值调节器（如预警与告急双线，强制 `low ≤ high`，支持 `unit`、`↺`） |
| | 基础输入原语 | `p.toggle`、`p.slider`、`p.number`、`p.select`、`p.text`（含 `validation_error`）、`p.tags`、`p.color`，支持动态条件显隐 |

### 3.4 三层持久化边界与两级提交模型

#### 三层存储职责

| 存储载体 | 存放内容 | 特性与边界 |
| :--- | :--- | :--- |
| **`%APPDATA%\Island\config.toml`** | 宿主全局偏好、插件 `enabled`/`priority`、Channel 策略覆盖、`[plugins.<id>.settings]` 全部**非敏感标量与结构化实体**（含 `custom` 类型的账号数组，仅引用凭据槽 ID） | 人类可读、可手改热重载、可安全分享/入 Git；`400 ms` 防抖保注释差分写回 |
| **宿主原生加密凭据库**（`island.secrets` + `p.secret`） | API Key、OAuth Token、自定义中转密钥等敏感凭据 | 底层直调 Windows 原生 CredMan（`CredWriteW` / `CredReadW` / `CredDeleteW`）或当前用户 DPAPI，按 `Island:<plugin_id>:<slot>` 命名空间隔离；插件在偏好会话与后台运行期（如 `island.http` 请求）均可经 `island.secrets` 同步读写；**绝不明文写入 `config.toml` 或任何日志文件** |
| **`%LOCALAPPDATA%\Island\state\`** | `placement.toml`、Safe Mode 标记、最近观测到的默认 Priority、插件易变运行缓存（如上次额度拉取快照与时间戳） | 频繁变更，属于运行状态而非用户配置，不触发 `config.toml` 热重载 |

#### 两级提交边界（协调“即时生效”与复杂实体）

1. **标量偏好与既有实体属性 → 即时生效**：开关切换、展示策略变更、滑块微调、账号启停、集合拖拽排序均立即更新内存与 Island，后台防抖无损写盘，各项保留 `↺` 单项复原。
2. **新建实体或敏感凭据/端点结构性编辑 → `p.subview` 原子草稿**：在 `p.subview` 内填写名称、鉴权模式、API Key、自定义端点并反复点击 `测试连接` 时，仅操作会话内存草稿，**绝不把半成品写入 `config.toml` 或凭据库**；点击 **`保存并生效`** 后一次性原子提交非敏感字段（至 `config.toml`）与密钥（至 Windows 凭据库）。
3. **删除带凭据实体 → 即时移除 + `5 s` 撤销条**：点击删除后列表与 Island 立即生效，底部出现 `5 s` 轻量撤销横幅（`已移除「<名称>」 · [撤销]`），倒计时结束才真正删除对应凭据槽，防止误删密钥。

### 3.5 真实业务视图预览与试发契约（`preview`）

**核心原则：只由运行中插件提供真实视图，严禁宿主拼造通用占位替代。** 所有面向具体插件的视图预览与顶部 Island 试发，均须由运行中的插件使用自身真实 `island.ui` 构建逻辑还原真实业务效果：

1. **契约形态**：
   - 插件在顶层可选注册 `island.preview(fn(request))`（或在 `island.preferences { mount = ..., preview = fn(request) }` 中一体声明），对两类请求统一返回 `{ view = IslandViews, accent? = "#RRGGBB" }`：
     - 当请求 **Activity 预览**（`request = { kind = "activity", channel = "<id>" }`）时，插件利用当前态或内置模拟假数据，返回真实的 `IslandViews`（`compact` / `minimal` / `expanded`）及可选 `accent`；
     - 当请求 **Alert 试发/预览**（`request = { kind = "alert", channel = "<id>", level = "<生效打扰等级>" }`）时，插件基于模拟业务场景返回真实的 `IslandViews`（含 `compact` 与 `expanded`）及可选 `accent`（`prominent` 档用于内切描边），供宿主按用户当前覆盖后的 `peek` / `banner` / `prominent` 等级在顶部真实 Island 呈现。
2. **严格前置条件与不可用规则**：
   - **必须插件处于运行中且已注册 `preview` 契约**，窗口内的实时预览与 `打扰与渠道` 中的 **`试发`** 按钮才可交互；
   - **已停用 / Safe Mode 隔离 / 致命异常停用**：绝不拼接占位模板；`试发` 按钮与预览区置灰，清晰提示 `启用插件后可查看真实预览与试发` 或 `解除 Safe Mode 隔离后可用`；
   - **运行中但未实现 `preview`**：`试发` 按钮置灰，悬停与空区明确说明 `此插件未提供预览视图`；
   - **调用报错或超时（`> 300 ms`）**：绝不回退合成占位 Alert，原地给出温和内联错误提示并附 `查看日志` 入口。
3. **官方插件全覆盖要求**：Phase 4 交付时，[battery.lua](../../plugins/battery.lua)、[devices.lua](../../plugins/devices.lua)、[media.lua](../../plugins/media.lua)、[privacy.lua](../../plugins/privacy.lua)、[timer.lua](../../plugins/timer.lua) 全部 5 个官方插件均须实现真实 `preview` 契约，作为生态示范标杆。

### 3.6 离线、停用与异常降级矩阵

| 插件状态 | 宿主托管区（身份 / 诊断 / 渠道与打扰 / Priority） | 主配置区呈现 | 预览与试发 |
| :--- | :--- | :--- | :--- |
| **运行中 · Layer 2** | 完整可用 | 激活 `island.preferences` 动态页（可嵌入 Layer 1 托管项） | 调插件真实 `preview`（未实现则置灰说明） |
| **运行中 · 仅 Layer 1** | 完整可用 | 按 `==Settings==` 显式类型渲染（零推断，自动带 `↺`） | 调插件真实 `preview`（未实现则置灰说明） |
| **运行中 · 均未声明** | 完整可用 | 绝不猜表单；展示安静说明 + `编辑 config.toml` / `打开源码` | 置灰：`此插件未提供预览视图` |
| **已停用 / Safe Mode / 致命停用** | 完整可用（故障态顶部呈现红框诊断横幅与自愈动作） | **不启动 VM**；已声明的 Layer 1 显式项仍可离线编辑；`custom` 项或动态页位置显示说明 `启用插件后可管理高级配置 · [启用]` | 置灰：`启用插件后可查看真实预览与试发`（绝不拼造占位） |
| **Layer 2 运行期报错或看门狗告警** | 完整可用 | 保留上一有效快照或回退至 Layer 1 基础项，顶部嵌内联告警条（摘要 + `查看日志` + `重载`），不卡偏好窗口与 Island | 失败时原地红字提示，绝不合成占位 |

### 3.7 标杆案例：多 AI 平台订阅额度监控插件（`ai-quota`）

以下说明两层契约如何在真实复杂场景下协同，打造出有层次、非表单化的原生体验：

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│  [⚡] AI 额度监控  v0.4.0       ● 运行中 · Dock     [↻ 重载] [源码] [● 启用] │
│  [ 账号与额度 ]  [ 外观与同步 ]  |  [ 渠道与打扰 3 ]  [ 运行与诊断 ]         │
├──────────────────────────────────────────────────────────────────────────────┤
│  ┌──────────────┬──────────────┬───────────────┬──────────────┐              │
│  │ 活跃平台     │ 本月估算消耗 │ 最紧迫平台    │ 上次同步     │ (summary_strip)
│  │ 4 / 5        │ $42.80       │ Claude 86%    │ 18 秒前      │              │
│  └──────────────┴──────────────┴───────────────┴──────────────┘              │
│                                                                              │
│  已连接平台              [🔍 探测本机凭证]  [↻ 全部同步]  [+ 添加平台]       │
│  ┌────────────────────────────────────────────────────────────────────────┐  │
│  │ :: [C] Claude        [Pro] [本机 OAuth]                     [↻][✎][●] │  │
│  │        ███████████████████░░░  86% · 1h 42m 后重置          (entity_item) │
│  ├────────────────────────────────────────────────────────────────────────┤  │
│  │ :: [O] OpenAI API    [Tier 2] [API Key]                     [↻][✎][●] │  │
│  │        ████░░░░░░░░░░░░░░░░░░  $18.40 / $100.00                        │  │
│  ├────────────────────────────────────────────────────────────────────────┤  │
│  │ :: [D] DeepSeek 中转 [⚠ 连接超时]                         [重试][✎][●]│  │
│  │        端点超时 (10s)，上次有效余额 ¥38.50                              │  │
│  └────────────────────────────────────────────────────────────────────────┘  │
└──────────────────────────────────────────────────────────────────────────────┘
```

- **第一层承担骨架**：Header 声明 `accounts`（`type = "custom", default = []`）以及 `display_mode`（`select`）、`sync_minutes`（`slider`）、`accent`（`color`），外加 `quota`（Activity）、`warn`（banner Alert）、`exhausted`（prominent Alert）三个带中文名与说明的 Channel。
- **第二层承担业务体验**：
  - `账号与额度` 子页组合 `p.summary_strip`、`p.action`（一键探测本机 CLI 登录态、全部同步）与 `p.collection` + `p.entity_item`（含实时 `p.meter` 额度条、单行重试、拖拽排位即刻生效）；
  - 点击 `+ 添加平台` 或 `✎ 编辑` 滑入 `p.subview` 原子草稿子视图：通过 `p.select` 条件切换 `API Key`（渲染 `p.secret` 加密写入 Windows 凭据库 + 可选端点）与 `本机 CLI / OAuth`；点击 `测试连接`（原生 `loading` 旋转态）在插件线程跑 `island.http` 验证并将套餐与余额回显于顶部 `p.callout`；配 `p.range_pair` 调整单平台预警/告急双线；点击 `保存并生效` 一次性原子写入；
  - `外观与同步` 子页顶部置 `p.island_preview`（复用插件真实 `island.ui` 渲染纯黑胶囊实景预览，可切 `Compact` / `Expanded`），下方直接用 `p.settings_section` 嵌入第一层托管项，变更即时同步预览块与屏幕顶部真实 Island；
  - `渠道与打扰` 由宿主独占，点 `warn` / `exhausted` 的 `试发` 通过插件 `preview` 契约在屏幕顶部呈现真实额度预警/耗尽 Alert。

---

## 4. 视觉语言、基础 Token 与动效规范

### 4.1 审美原则：Win11 原生云母容器 × 真纯黑 Island 视觉锚点

- **外部容器原生克制**：窗口采用 Windows 11 原生 **Mica** 云母背景并跟随系统**深色 / 浅色外观**，避免长时间阅读文本与日志时通体纯黑造成的刺眼对比疲劳；窗口交互强调色跟随 Windows 系统强调色。
- **Island 预览锚点真纯黑一致**：窗口内凡是承载 Island 形态的预览展示块（`总览与停靠` 的 Dock 镜面条、`p.island_preview` 实景预览、`color` 取色器的黑底实样、`空闲态` 微缩示意），**无论窗口处于浅色还是深色外观，一律渲染为纯黑 `#000000FF` 胶囊 + `1px` 物理内切微亮描边 + 双层环境阴影**，严格沿用 [visual-and-motion.md](visual-and-motion.md) §1.5 与 §4.1 规范，确保“所见即顶部真实 Island”。

### 4.2 窗口尺寸、栅格、间距与圆角 Token（DIP）

| Token / 维度 | 数值 (DIP) | 规则说明 |
| :--- | :--- | :--- |
| `window.default` | `880 × 620` | 首次弹出默认尺寸（记住用户上次调整后的宽高，关窗销毁） |
| `window.min` | `680 × 480` | 最小安全尺寸，防止列表与分段器挤压换行 |
| `window.top_clearance` | `≥ 96`（矮屏兜底 `≥ 64`） | 首次弹出顶边留白，让出桌面顶部 Dock 观察视野 |
| `chrome.topbar.height` | `40` | 无边框融合窗口顶栏，左置图标与 `Island 插件与偏好`，右置标准三键 |
| `nav.width` / `nav.compact` | `212` / `48` | 窗口宽 `< 760 DIP` 自动折叠为图标轨 |
| `master.list.width` | `256` | `插件` 页宽窗主从双列时的左侧插件清单宽 |
| `content.max_width` | `680` | 设置正文最大阅读宽（超出时水平居中，防超宽拉伸） |
| `grid.unit` | `4` | 全局间距基准栅格 |
| `space.page_padding` | `24`（窄窗 `16`） | 主内容四周内边距 |
| `space.section_gap` | `20` | 相邻 `p.section` 分节间距 |
| `space.row_padding` | `16 × 12` | 设置行水平 × 垂直内边距 |
| `row.min_height` | `48`（含副标 `56`） | 常规设置行高；`p.entity_item` 含计量条时为 `68–76` |
| `radius.section` | `8` | `p.section` / `p.summary_strip` / `p.callout` 容器圆角 |
| `radius.control` | `6` | 按钮、分段切换器、输入框、下拉框圆角 |
| `radius.badge` | `4`（胶囊标签为 `H / 2`） | 语义徽章与 `tags` 胶囊圆角 |
| `radius.island_anchor` | 同 [visual-and-motion.md](visual-and-motion.md) §1.2 | 窗口内真纯黑预览胶囊严格使用 `R = H / 2`（Compact）与 `L_n` (`n = 3.6`, Expanded) |

### 4.3 字号阶梯（DirectWrite）

主字体 `Segoe UI Variable`，中文回退 `Microsoft YaHei UI`，图标 `Segoe Fluent Icons`，代码/日志/路径 `Cascadia Mono`（回退 `Consolas`）。数字、金额、百分比、版本号、Priority 统一开启 OpenType `tnum` 等宽数位。

| 角色 Token | 字号 (DIP) | `opsz` | `wght` | 行高 (DIP) | 用途 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `pref.type.page_title` | `20.0` | `20.0` | `600` | `28` | 一级页面主标题、插件详情大标题 |
| `pref.type.section` | `14.0` | `14.0` | `600` | `20` | `p.section` 分节标题、`p.subview` 顶栏标题 |
| `pref.type.body` | `13.5` | `13.5` | `400` | `20` | 设置行主名称、按钮文案、常规正文 |
| `pref.type.body_strong` | `13.5` | `13.5` | `600` | `20` | 实体名称、摘要条数值（`tnum`）、选中导航项 |
| `pref.type.caption` | `12.0` | `12.0` | `400` | `16` | 辅助说明、渠道描述、状态副标、单位换算 |
| `pref.type.badge` | `11.0` | `11.0` | `500` | `14` | 语义徽章、`tnum` 计数角标 |
| `pref.type.mono` | `12.0` | — | `400` | `18` | 崩溃归因路径、过滤日志、只读 TOML 摘要 |

### 4.4 色彩 Token（Win11 深浅双外观 + 高对比度）

| Token | 深色外观 `#RRGGBBAA` / `hsla()` | 浅色外观 `#RRGGBBAA` / `hsla()` | 用途 |
| :--- | :--- | :--- | :--- |
| `pref.bg.fallback` | `#202020FF` / `hsla(0, 0%, 13%, 1.00)` | `#F3F3F3FF` / `hsla(0, 0%, 95%, 1.00)` | 窗口底色（开启 Mica 时作为底层回退） |
| `pref.surface.section` | `#FFFFFF0D` / `hsla(0, 0%, 100%, 0.05)` | `#FFFFFFB3` / `hsla(0, 0%, 100%, 0.70)` | `p.section` / `p.summary_strip` 分节填底 |
| `pref.surface.elevated` | `#2C2C2EFF` / `hsla(240, 2%, 18%, 1.00)` | `#FFFFFFFF` / `hsla(0, 0%, 100%, 1.00)` | 滑入子视图、下拉浮层、输入底色 |
| `pref.surface.hover` | `#FFFFFF14` / `hsla(0, 0%, 100%, 0.08)` | `#0000000A` / `hsla(0, 0%, 0%, 0.04)` | 列表项/按钮悬停填底 |
| `pref.surface.pressed` | `#FFFFFF0A` / `hsla(0, 0%, 100%, 0.04)` | `#0000000F` / `hsla(0, 0%, 0%, 0.06)` | 按下态填底 |
| `pref.stroke.hairline` | `#FFFFFF14` / `hsla(0, 0%, 100%, 0.08)` | `#00000012` / `hsla(0, 0%, 0%, 0.07)` | `1px` 分节外描边与行间发丝分隔线 |
| `pref.text.primary` | `#FFFFFFFF` / `hsla(0, 0%, 100%, 1.00)` | `#000000E6` / `hsla(0, 0%, 0%, 0.90)` | 主标题与正文（对比度 `≥ 13:1`） |
| `pref.text.secondary` | `#FFFFFFB8` / `hsla(0, 0%, 100%, 0.72)` | `#0000009E` / `hsla(0, 0%, 0%, 0.62)` | 辅助说明与副标题（满足 WCAG AA） |
| `pref.text.disabled` | `#FFFFFF5C` / `hsla(0, 0%, 100%, 0.36)` | `#0000005C` / `hsla(0, 0%, 0%, 0.36)` | 置灰按钮、不可用预览说明 |
| `pref.semantic.positive` | `#30D158FF` / `hsla(135, 65%, 50%, 1.00)` | `#15803DFF` / `hsla(142, 72%, 29%, 1.00)` | 运行正常、测试连接成功、健康额度 |
| `pref.semantic.warning` | `#FF9F0AFF` / `hsla(37, 100%, 52%, 1.00)` | `#B45309FF` / `hsla(32, 91%, 37%, 1.00)` | 看门狗、已放弃线程、额度预警 |
| `pref.semantic.destructive` | `#FF453AFF` / `hsla(3, 100%, 61%, 1.00)` | `#C81E1EFF` / `hsla(0, 74%, 45%, 1.00)` | Safe Mode 隔离、语法错误、连接失败、删除动作 |
| `pref.island.stage_bg` | `#121214FF` / `hsla(240, 5%, 7%, 1.00)` | `#E5E7EBFF` / `hsla(220, 13%, 91%, 1.00)` | 托衬真纯黑 `#000000FF` Island 预览胶囊的舞台背板（使浅色阴影与深色 `1px` 内描边均清晰可辨） |

- **Windows 高对比度模式**：监听 `SPI_GETHIGHCONTRAST` 实时映射系统语义色（底色 `Window`、文字 `WindowText`、置灰 `GrayText`、高亮选中 `Highlight`/`HighlightText`、交互边框 `1 DIP` 实心 `ButtonText`、聚焦环 `2 DIP` 实心 `Highlight`），关闭 Mica 与阴影。

### 4.5 动效数值表

本窗口定位为高效治理工具，动效保持克制干脆，不与桌面顶部的液态弹跳抢戏：

| 交互转场 | 完整动效参数 | 降低动态效果参数 | 说明 |
| :--- | :--- | :--- | :--- |
| 一级导航 / 单排分段切换 | 透明度 `140 ms` 临界阻尼（`0.14 s / 1.00`） | `0 ms` 瞬切 | 零位移或仅 `6 DIP` 轻滑，绝无回弹 |
| `p.subview` 子视图切入/返回 | 水平位移动画 `180 ms`（`0.18 s / 1.00`）+ 透明交叉 | `0 ms` 瞬切 | 明确表达二级草稿编辑层次 |
| 集合拖拽重排让位 | 列表项重排 `160 ms`（`0.16 s / 1.00`） | `0 ms` 瞬切 | 跟手拖动零延迟 |
| 开关 / 分段指示滑块 / `p.meter` | `120 ms`（`0.12 s / 1.00`） | `0 ms` 瞬切 | 干脆落位，停稳即停帧 |
| 底部 `5 s` 删除撤销条 | 入场 `160 ms` / 退场 `120 ms`（`1.00`） | `0 ms` 瞬切 | 仅在倒计时显式存在期间保活定时器，消失后归零 |
| `p.action` 异步 `loading` 态 | 局部旋转指示器，仅按钮重绘，不触发整窗重绘 | 静态文案切换为 `处理中…`（零动画帧） | 严格遵循三态降低动态效果策略 |

---

## 5. 克制原则与微内核红线

### 5.1 全局不变量核对（[AGENTS.md](../../AGENTS.md)）

1. **UI 线程只消费快照**：偏好页树在插件线程构建并经有界合并通道送入；网络测试、目录扫描、TOML 写回、凭据库读写均严禁触碰 Island 渲染线程。
2. **单插件 = 单 VM = 单线程**：偏好会话与 `preview` 均复用该插件既有线程与 `PluginEvent` 有界通道；卡死触发 2 秒看门狗而不卡偏好窗口，重载超时 1 秒放弃旧代并在诊断态诚实披露。
3. **宿主拥有全部动画，空闲 0 帧 0 唤醒**：关窗即毁、零隐藏常驻、按需 `mount`/`close` 会话；所有预览与试发经宿主既有闭式解析弹簧管线驱动。
4. **无条件信任 + 微内核边界**：内核零具体业务分支（不内置任何针对电量、媒体、计时器或 AI 额度的专用代码）；`island.secrets` 仅提供存储卫生隔离，不引入沙箱或审批拦截。
5. **契约同步**：落地本规范中新增的 Header Schema、`island.preferences`、`island.prefs`、`island.preview` 与 `island.secrets` 时，须同提交同步 [sdk/lua/island.d.lua](../../sdk/lua/island.d.lua)、[PLUGIN_API.md](../PLUGIN_API.md)、全部 5 个官方插件与 `sdk/examples/` 示例。

### 5.2 插件能力红线（“不做”清单）

1. **不做隐式键值猜测表单**：未声明显式类型或第二层页面的插件，绝不根据键名或字符串前缀拼凑猜测型输入界面。
2. **不做通用占位预览/试发替代**：插件未运行或未实现真实 `preview` 契约时，只置灰说明原因，绝不由宿主伪造占位效果。
3. **不开放像素坐标、自由 CSS/HTML、WebView 或自定义字体/动画**：插件只能组合宿主策展的 4 类高阶 Fluent 构件，杜绝审美割裂与内存膨胀。
4. **不允许插件篡改宿主治理权**：插件不得隐藏 `渠道与打扰` 或 `运行与诊断` 页，不得私自开启 `break_fullscreen`、改写 Priority 或读写 Placement。
5. **不内置代码编辑器、编译器或插件市场**（[ADR-0005](../adr/0005-plugins-are-files-no-builtin-tooling.md)），亦不允许插件在偏好窗口未打开时私自拉起独立桌面窗口。
6. **不把敏感密钥明文写入 `config.toml`**：凡涉及密钥/Token 的偏好项，必须走 `secret_ref` / `p.secret` 与 `island.secrets` 凭据库通道。
