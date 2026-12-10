# Island

运行在 Windows 桌面顶部居中的灵动岛：一块会变形的黑色胶囊，承载由**插件**提供的实时信息。本文件只定义术语，不含实现细节。

## 岛与呈现

**Island（岛）**:
单个目标显示器上全部 **Blob** 构成的可变形黑色整体：停靠在顶部居中的 **Dock**，加上任意数量的 **Detached Blob**。
_Avoid_: 刘海、Notch、窗口、浮窗、岛体

**Blob**:
**Island** 中一个独立的连通形状；两个 Blob 靠近时以液桥液态融合，远离时液桥断开、二者分离。
_Avoid_: 气泡、子岛、主岛、小圆

**液桥**:
两个 **Blob** 之间由 `smooth-min` 耦合形成的连接部分；拖动时可拉伸、可断开，**锚点**与**展开体**之间为常驻液桥。
_Avoid_: 颈部、连接线、桥接

**簇**:
在同一绘制表面内合成的一组 **Blob**。**Dock** 内的 Blob 恒属同一簇，展开体与锚点同簇。与 Dock 保持液桥连接的拖动或飞行 Blob 也归入 Dock 的簇。
_Avoid_: 分组、图层

**Dock（停靠区）**:
目标显示器顶部居中的固定锚点，承载主 Blob 与可选的 Minimal Blob；未脱离的 **Activity** 在这里由 **Arbiter** 排队。
_Avoid_: 主岛、刘海、底座

**Detached Blob（脱离 Blob）**:
用户把一个 **Activity** 拖离 **Dock** 后形成的独立 **Blob**，停放在工作区内的任意位置，只承载该 Activity；拖回 Dock 并在液桥相连时松手即重新融合。
_Avoid_: 浮窗、悬浮球、小部件、子岛

**Placement（停放位置）**:
用户为某个 **Detached Blob** 选定并由宿主持久化的位置，按 Activity 记录；插件不可读取或设置。
_Avoid_: 坐标、布局、窗口位置

**Presentation（呈现）**:
一个**Activity**在 **Island** 上的显示形态，取值为 compact、minimal、expanded 之一。
_Avoid_: 模式、布局、尺寸

**Compact**:
单个 **Activity** 占据主 **Blob** 或 **Detached Blob** 时的常驻呈现（peek 级 **Alert** 可临时借用），内容分为 leading 与 trailing 两个**Slot**。

**Minimal**:
**Dock** 中同时存在多个 **Activity** 时，次要 Activity 缩进独立的 34 DIP 圆形 **Blob** 的呈现。

**Expanded**:
用户单击一个 **Blob**（或 banner / prominent 级 **Alert** 到达）时的大尺寸呈现，由附着在**锚点**下方的**展开体**承载，内容分为 leading、trailing、center、bottom 四个**Slot**；档位为 S / M / L，XL 仅用于 prominent Alert。

**锚点（Anchor）**:
展开时留在原位、与**展开体**以常驻**液桥**相连的 **Blob**（被单击的 Blob，或 Alert 所附着的 Dock）；只保留未被迁移走的元素，全部迁走且其为 Dock 内唯一的 Blob 或 Detached Blob 时并入展开体。
_Avoid_: 标题栏、头部、把手

**展开体（Expanded Blob）**:
承载 **Expanded** 的 **Blob**，从**锚点**内部生成并附着在其下方（下方放不下时在上方）；全局同一时刻最多一个。
_Avoid_: 面板、弹窗、卡片、抽屉

**迁移（Migration）**:
同一 **Activity** 中同一元素在**锚点**与**展开体**之间流动的 **Transition**，保证同一元素在屏幕上只出现一次。
_Avoid_: 复制、飞入、Hero

**Idle（空闲态）**:
**Dock** 中没有任何 **Activity**（含全部 Activity 均已脱离）时 Dock 的形态（极小胶囊或完全隐藏，由用户配置）。

**Hidden（隐藏态）**:
全屏应用或用户手动隐藏时 **Island** 完全不可见且不可交互的状态，与无 **Activity** 的 **Idle** 不同（唯一例外：用户开启 `break_fullscreen` 的 prominent **Alert** 及其 Dock **锚点**）。

**Slot**:
一种 **Presentation** 中固定的内容区域，插件只能把 **View** 放进 Slot，不能决定 Slot 的位置与尺寸。
_Avoid_: 区域、槽位、面板

## 活动

**Activity（活动）**:
插件发布到 **Island** 上的一条持续存在的信息单元（如正在播放、计时器），归属一个 **Channel**，拥有状态和每种 **Presentation** 的 **View**。
_Avoid_: 卡片、通知、Widget、Live Activity

**Alert**:
插件发布的一次性提示（如电量不足、耳机已连接），按所属 **Channel** 的**打扰等级**显示，到期、被处理或被压制后结束，不留历史。
_Avoid_: Toast、弹窗、通知

**Channel（渠道）**:
插件在 **Header** 中静态声明的一类 **Activity** 或 **Alert**；用户按 Channel 配置常驻程度（always / on_demand / off）与打扰等级。
_Avoid_: 分类、主题、权限

**打扰等级（Interruption Level）**:
**Alert Channel** 的属性，取 peek（临时借用 Compact）、banner（附着展开 S/M/L）、prominent（附着展开 XL、等待处理）之一；插件声明默认值，用户可覆盖。
_Avoid_: 优先级、重要性

**Priority（优先级）**:
**Arbiter** 决定哪个 **Activity** 获得主 **Blob** 时使用的数值，插件给默认值，用户可覆盖。

**Arbiter（仲裁器）**:
根据 **Channel** 用户策略、**Priority**、打扰等级、时间先后与脱离状态，决定每个 **Activity** 与 **Alert** 当前所在 **Blob** 与 **Presentation** 的唯一决策者。
_Avoid_: 调度器、管理器

## 视图

**View**:
插件声明的、不可变的内容描述树（文本、图像、进度、栈等），由宿主负责布局与动画。
_Avoid_: 组件、控件、Widget、DOM

**Key**:
**View** 节点的稳定身份；前后两棵 View 中 Key 相同的节点被视为同一事物并做过渡动画。

**Transition（过渡）**:
宿主在两棵 **View** 之间、或两种 **Presentation** 之间自动执行的动画；内容过渡标准种类仅限 `numeric`（数字滚动）、`blur`（模糊替换）、`fade`（淡入缩放），插件只能选择种类，不能逐帧驱动。

## 插件

**Plugin（插件）**:
放在插件目录中的一个 `.lua` 文件或一个含 `init.lua` 的文件夹，被无条件信任，可发布任意数量的 **Activity**。
_Avoid_: Mod、扩展、脚本、Widget

**Header（头部）**:
插件源码顶部的元数据注释块（id、名称、版本、默认**Settings**、**Channel** 声明），无需执行插件即可读取。

**Settings（设置）**:
插件在 **Header** 中声明默认值、用户在配置文件中覆盖的键值对。

**Native Module（原生模块）**:
插件随附的预编译 DLL，经 LuaJIT FFI 或 Lua C 模块机制加载。
_Avoid_: 原生插件、C 插件

**内核（Kernel）**:
宿主中只提供与具体业务无关机制的部分（外形与动画、布局、**Arbiter**、插件运行时、输入路由），对插件暴露内核 API。
_Avoid_: 核心服务、引擎

**官方库（Official Library）**:
随宿主分发、只用公开契约（Lua C API 与 `island.h`）实现业务能力的 Lua C 模块，分为标准库（如 `island.http`）与官方原生库（如 `island.media`）。
_Avoid_: 服务、内置模块、SDK

**Safe Mode（安全模式）**:
宿主在检测到某个 **Plugin** 导致上次异常退出后，自动停用该插件的状态。
