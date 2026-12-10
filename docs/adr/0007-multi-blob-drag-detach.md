# 多 Blob：拖动 Activity 脱离与融合

撤销“同屏最多 1 个主 Blob + 1 个 Minimal Blob”的上限。**Dock** 仍是顶部居中的主 Blob 与 Minimal Blob，排队与滚轮轮换规则不变。用户可以把 Dock 中可见的 live Activity（`always`，或临时显示中的 `on_demand`）拖出，成为 **Detached Blob**，数量不设产品上限。拖动时，两个形状之间先拉出液桥，桥断开即脱离；拖回 Dock 并在液桥接上时松手即融合。Detached Blob 的 **Placement** 按 Activity 持久化，下次出现时从 Dock 液态分离并飞回原位。插件 API 不变：位置归用户所有，插件无法读取或设置 Placement。

Expanded-S/M/L 的固定宽度与三档高度保持不变；`Expanded-XL` 由 [ADR-0008](0008-display-model-channels-attached-expansion.md) 新增。

## 渲染与输入

- **渲染窗口覆盖目标显示器整个显示器区域**（而非工作区），保持 `WS_EX_NOREDIRECTIONBITMAP | WS_EX_LAYERED | WS_EX_TRANSPARENT` 整窗穿透。这样，贴近任务栏的 Blob 阴影不会被硬裁。Blob 的停放与钳制仍以工作区为界。此条修订 [ADR-0006](0006-split-render-and-input-windows.md) 中“渲染窗口固定为最大 Expanded + 48 DIP 出血区”的尺寸，双窗口分离的结论不变。
- **每个簇（cluster）对应一个 DirectComposition visual 和一条交换链**。簇是 `k > 0` 关系下的连通分量：
  - Dock 内的 Blob 恒属同一簇。
  - 展开体与其锚点同簇。
  - 与 Dock 相连的拖动或飞行 Blob 并入 Dock 簇。
  
  交换链尺寸为簇包围盒加出血区，按 64 物理像素分桶向上取整。平移只改 visual 偏移；只有跨桶时才调用 `ResizeBuffers`，缩小在静止后执行。簇合并时由较大的交换链承载，拆分时从池中取出交换链。静止的簇不提交，空闲仍为零帧。
- **着色器**：每簇最多 8 个 Blob。片元内只对 `k > 0` 的 Blob 对折叠 `smooth-min`。`k = 0` 的 Blob 各自计算覆盖率、描边和阴影，按 Z 序叠放（展开体及其锚点在上，其次是正在拖动的 Blob），避免重叠时被 `min` 并成一块。
- **输入**：仍使用一个输入窗口，尺寸扩大到工作区。区域为全部 Blob 区域的并集：静止时取精确 SDF 扫描行，运动中取内接或包围矩形，沿用 ADR-0006 的策略。拖动期间输入窗持有 `SetCapture`，不随帧更新区域，松手后再同步。`WM_CAPTURECHANGED` 视为在当前位置松手。
- **持久化**：Placement 写入 `%LOCALAPPDATA%\Island\state\placement.toml`，由持久化线程读写，UI 线程只投递消息。每次松手或融合时立即写入一次，不设防抖定时器。

## Considered Options

- **整屏单交换链**：4K 下三缓冲约占 95 MB 显存，每次 Present 都覆盖整屏，违背内存与帧预算。
- **每个 Detached Blob 一个顶层窗口**：液桥要求两个 SDF 在同一表面内做 `smooth-min`，跨窗口无法绘制；HWND 数量和 Z 序同步也会增加。
- **只允许在 Dock 内排序、不允许脱离**：达不到“每个 Activity 都能单独成为一个 Blob”的目标。

## Consequences

- Arbiter 的输入增加 Detached 集合；Detached Activity 不参与 Dock 的主 Blob 和 Minimal Blob 竞争。
- Alert 永远出现在 Dock，不可拖动。全局同一时刻最多一个展开体：展开任一 Blob 会收起其他 Blob；Alert 与用户展开态的先后由 [ADR-0008](0008-display-model-channels-attached-expansion.md) 的展开层仲裁决定。
- `WH_MOUSE_LL` 仍只在存在 Expanded 时安装。拖动依靠 capture，不需要全局钩子。
- Phase 1 增加一项 spike：在显示器尺寸的渲染窗口上测量簇交换链的创建、分桶 `ResizeBuffers` 与 visual 偏移提交开销。另测 16 个 Detached Blob 同时运动时 UI 线程 p99 是否仍低于 2 ms。数据回填本 ADR。
