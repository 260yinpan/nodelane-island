# 发行 ZIP 的第三方声明

在仓库根执行 `powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -File scripts/notices.ps1 -OutputFile .\dist\THIRD-PARTY-NOTICES.txt`，将文件放进 ZIP 根。离线前备齐 `rust-toolchain.toml` 指定的工具链，执行 `git submodule update --init -- third_party/luajit` 和 `cargo fetch --locked --target x86_64-pc-windows-msvc`。生成时不编译、不下载。

`cargo tree` 只取 `island` 和六个官方库的 Windows x64 `normal` 边（含过程宏及其依赖，按包名和版本去重）；`metadata` 只提供路径和元数据。清单没填作者时列项目，版权以原文为准。`OR`（含旧式 `/`）优先取 MIT，否则取 BSD、Boost 或 CC0；`AND` 及独立声明都保留。`option-ext` 的 MPL-2.0 原文、源码、构建清单与获取地址一并交付。

## 锁定版补件

以下仓库按包内 `.cargo_vcs_info.json` 的 `git.sha1` 核对。MIT 正文与 `adler2` 的 `LICENSE-MIT` 逐词相同时只存一份，署名单列。

- `mlua-sys`、`rust-i18n-{macro,support}`、`gpui-kit-assets` 分别复用同提交的 `mlua`、`rust-i18n`、`gpui-component` 许可。图标以 `default-icons.txt` 为准，另附完整 `LICENSE-LUCIDE`（含 Feather）。五个官方插件以符号指定图标；GPUI 测试字体和示例图片不随包。
- [AccessKit](https://github.com/AccessKit/accesskit) 三包：根 `LICENSE-MIT`、`LICENSE.chromium` 和源码署名。[lyon](https://github.com/nical/lyon) 两包、[profiling](https://github.com/aclysma/profiling) 两包取根 `LICENSE-MIT`；[svg_fmt](https://github.com/nical/rust_debug)、[Taffy](https://github.com/DioxusLabs/taffy) 取根 `LICENSE`；[zune-inflate](https://github.com/etemesi254/zune-image/blob/69502ce83fdfecdd0beefd677e2abb3781b29d98/LICENSE.md) 取根声明、源码头和标准 MIT。
- [mac](https://github.com/reem/rust-mac) 与 [seahash](https://gitlab.redox-os.org/redox-os/seahash/-/tree/94b632aeac099031c373599313d5b5f0acbbaec0) 未提供独立许可文件；按发布清单明示的 MIT 附标准全文和清单作者，不补造版权人或年份。
- GPUI 的 DirectWrite 和着色器移植另取 [Windows Terminal](https://github.com/microsoft/terminal/blob/1283c0f5b99a2961673249fa77c6b986efb5086c/LICENSE)、[Slug](https://github.com/EricLengyel/Slug/blob/be3c13eb7d63f9e8aa5c583e42d92c374cb91d98/LICENSE-MIT)。数据另核对 [Unicode](https://www.unicode.org/license.txt)、[IANA tz 2026f](https://github.com/eggert/tz/blob/2026f/LICENSE)。Rust 标准库依据工具链 `share/doc/rust/COPYRIGHT-library.html` 与 `licenses/`。

脚本校验已审计输入的 SHA-256，缺件或变化会在写入前失败。先排除缓存不全和子模块版本错误；升级时复核变更包的许可、源码内声明、资源与源码交付要求，再更新脚本中的输入指纹。发行文件或内嵌资源变化也须复核，依赖图无法发现手工复制的文件。

## VC++ 运行库

再分发责任在发行方。按所用版本和版本类型核实 [Microsoft Software License Terms](https://visualstudio.microsoft.com/license-terms/) 的 **Distributable Code** 及对应 REDIST.TXT（[VS 2026](https://learn.microsoft.com/visualstudio/releases/2026/redistribution) / [VS 2022](https://learn.microsoft.com/visualstudio/releases/2022/redistribution) 的 **Visual C++ Runtime Files**）。只取获准的正式版 `VC\Redist\MSVC\<版本>\x64\Microsoft.VC*.CRT\` 中所需原始 DLL；排除 Preview、`debug_nonredist` 和系统目录副本。保留来源、版本、哈希和授权依据，落实相应分发条款。声明文件本身不授予再分发权。
