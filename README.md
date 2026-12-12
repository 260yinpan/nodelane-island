# Island · 构建与自检

在 Windows 11 x64（Build 22000+）上安装 Rustup、Visual Studio x64 C++ 工具与 Windows SDK。首次检出后在仓库根目录运行：

```powershell
git submodule update --init -- third_party/luajit
```

完整 ZIP 的签发、安装、升级、回退和移除见[分发说明](docs/distribution.md)。

## 正式宿主

```powershell
cargo build --release --locked -p island
```

`island.exe` 仅支持无参数启动或 `--stats`（帧统计覆盖层）。运行时需要同目录的 `lua51.dll`；六个官方库由发行包提供，路径为 `lib/island/{utf8,http,process,media,power,devices}.dll`。正式宿主不会搜索 Cargo 产物或复制官方库。

## 本地开发与 CI

```powershell
cargo build --workspace --locked
cargo run --locked -p island -- --stats
cargo run --locked -p island -- --demo
cargo test --workspace --locked
```

默认 Debug（启用 `debug_assertions`）保留开发工具。正常启动时，开发宿主会把同一构建配置下已编译的官方库放入 `lib/island/`，只更新带 `.cargo-*` 标记的副本。只构建 `-p island` 不会编译六个官方库。

默认测试在 Windows 桌面会话中直接启动 `island.exe`：`desktop` 检查真实绘制、Placement 恢复与静止零帧，`plugins` 用隔离的 AppData 检查官方库加载、Presentation 回调、热重载和卸载。两项都无需另加 feature。

## Release 自检与测量

在 `--` 前加 `--features dev-tools`。开发版与正式版默认写入同一个 `target/release/island.exe`，制作发行包前应重新运行正式构建命令。

```powershell
cargo run --release --locked -p island --features dev-tools -- --demo
cargo run --release --locked -p island --features dev-tools -- --self-test --idle-seconds 600
cargo run --release --locked -p island --features dev-tools -- --stats --dump-frames target/frames
cargo run --release --locked -p island --features dev-tools -- --cluster-spike
cargo run --release --locked -p island --features dev-tools -- --hit-test-spike
cargo test --release --locked -p island --features dev-tools --test desktop --test plugins
```

`--hit-test-spike` 需要可交互桌面，测量时保持鼠标静止。无 feature 的 Release 测试改为验证宿主拒绝开发参数；要在 Release 跑真实桌面和插件夹具，使用上面的测试命令。
