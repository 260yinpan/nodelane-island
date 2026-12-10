# Island

运行在 Windows 桌面顶部居中的灵动岛：一块会变形的黑色胶囊，承载由**插件**提供的实时信息。本文件只定义术语，不含实现细节。

## 岛与呈现

**Island（岛）**:
运行在单个目标显示器顶部居中、可变形的黑色形状整体，同一时刻最多由两个 **Blob**（主 Blob 与 Minimal Blob）组成。
_Avoid_: 刘海、Notch、窗口、浮窗、岛体

**Blob**:
**Island** 中一个独立的连通形状（至多 1 个主 Blob + 1 个 Minimal Blob）；两个 Blob 靠近时液态融合，远离时分离。
_Avoid_: 气泡、子岛、主岛、小圆

**Presentation（呈现）**:
一个**Activity**在 **Island** 上的显示形态，取值为 compact、minimal、expanded 之一。
_Avoid_: 模式、布局、尺寸

**Compact**:
单个 **Activity** 占据主 **Blob** 时的常驻呈现，内容分为 leading 与 trailing 两个**Slot**。

**Minimal**:
同时存在多个 **Activity** 时，次要 Activity 缩进独立小圆 **Blob** 的呈现。

**Expanded**:
用户主动展开（或 **Alert** 触发）时的大尺寸呈现，内容分为 leading、trailing、center、bottom 四个**Slot**。

**Idle（空闲态）**:
没有任何 **Activity** 时 **Island** 的形态（极小胶囊或完全隐藏，由用户配置）。

**Hidden（隐藏态）**:
全屏应用或用户手动隐藏时 **Island** 完全不可见且不可交互的状态，与无 **Activity** 的 **Idle** 不同。

**Slot**:
一种 **Presentation** 中固定的内容区域，插件只能把 **View** 放进 Slot，不能决定 Slot 的位置与尺寸。
_Avoid_: 区域、槽位、面板

## 活动

**Activity（活动）**:
插件发布到 **Island** 上的一条持续存在的信息单元（如正在播放、计时器），拥有状态和每种 **Presentation** 的 **View**。
_Avoid_: 卡片、通知、Widget、Live Activity

**Alert**:
一种短暂的 **Activity**：出现时自动进入 **Expanded**，若干秒后自行结束（如耳机已连接）。
_Avoid_: Toast、弹窗、通知

**Priority（优先级）**:
**Arbiter** 决定哪个 **Activity** 获得主 **Blob** 时使用的数值，插件给默认值，用户可覆盖。

**Arbiter（仲裁器）**:
根据 **Priority** 与时间先后，决定每个 **Activity** 当前的 **Presentation** 的唯一决策者。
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
插件源码顶部的元数据注释块（id、名称、版本、默认**Settings**），无需执行插件即可读取。

**Settings（设置）**:
插件在 **Header** 中声明默认值、用户在配置文件中覆盖的键值对。

**Native Module（原生模块）**:
插件随附的预编译 DLL，经 LuaJIT FFI 或 Lua C 模块机制加载。
_Avoid_: 原生插件、C 插件

**Safe Mode（安全模式）**:
宿主在检测到某个 **Plugin** 导致上次异常退出后，自动停用该插件的状态。
