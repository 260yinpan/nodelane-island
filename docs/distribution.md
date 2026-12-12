# Island 分发

## 构建 Windows 11 x64 ZIP

在 Windows 11 x64（Build 22000+）上使用 64 位 Windows PowerShell 5.1、Git、仓库固定的 Rust MSVC 工具链、Visual Studio x64 C++ 工具（含 Redist）和 Windows SDK（含 `rc.exe`、`signtool.exe`）。从仓库根目录执行：

```powershell
git submodule update --init -- third_party/luajit
$env:CARGO_BUILD_JOBS = '2'

# 正式包：指定 CurrentUser\My 中带私钥的代码签名证书指纹和 RFC 3161 时间戳服务。
powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -File .\scripts\package.ps1 -CertificateThumbprint $thumbprint -TimestampUrl $timestampUrl

# 仅供本地验收，不能发布。
powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -File .\scripts\package.ps1 -Unsigned
```

`-ExecutionPolicy` 仅作用于本次 PowerShell 进程。正式包为 `dist/Island-<版本>-windows-x64.zip`，`island.exe` 直接位于 ZIP 根目录。旁置同名 `.zip.sha256` 和 `.zip.cat`。缺少证书、签名、时间戳或验签失败均中止。验收包文件名带 `-UNSIGNED`，清单中 `signer` 为 `UNSIGNED`，没有 `.cat`。仅使用本次成功输出的整套文件。

### 构建输入

- `cargo build --release --locked` 仅选择宿主和六个官方库，拒绝 `dev-tools`。按本次 Cargo 报告取 `island.exe`、`island-script` 实际链接的 `lua51.dll` 和六个 `cdylib`，后者装为 `lib/island/{utf8,http,process,media,power,devices}.dll`。宿主 PE 的 `FileVersion`、`ProductVersion` 来自 workspace，数值版为 `主.次.补丁.0`。
- 保留 `plugins/{battery,devices,media,privacy,timer}.lua`。`scripts/notices.ps1 -OutputFile <路径>` 离线生成 `THIRD-PARTY-NOTICES.txt`，缺失或为空即失败。
- `dumpbin` 检查 x64 和导入表，按需从所选 VS 的 `VC\Redist\MSVC\<默认版本>\x64\Microsoft.VC*.CRT` 随附运行库，保留并验证 Microsoft 签名。发布者须具备对应 VS 版本的再分发许可。UCRT 由 Windows 11 提供。

### 签名与完整性

先对暂存的宿主、LuaJIT 和六个官方库做 SHA-256 Authenticode 签名，逐一验证信任链、指定指纹和时间戳。再生成清单并从 ZIP 回读核对。最后以 SHA-256 创建并签署整个 ZIP 的 Windows 安全目录文件 `.zip.cat`，使插件、许可和清单也受签名保护。

- ZIP 根目录的 `manifest.json` 是 UTF-8 对象：`version` 为 workspace 版本字符串，`target` 为 `x86_64-pc-windows-msvc`，`signer` 为大写证书指纹或 `UNSIGNED`，`sha256` 是从相对路径（如 `lib/island/media.dll`）到 64 位大写十六进制 SHA-256 的映射，覆盖签名后的全部文件，清单自身除外。
- `.zip.sha256` 只有一行：整个 ZIP 的 64 位大写十六进制 SHA-256、两个空格、ZIP 文件名、LF。

正式包解压前，在 PowerShell 中用独立可信渠道取得的发布证书指纹 `$thumbprint` 验证（`$zip` 为原名 ZIP 的完整路径）：

```powershell
$ErrorActionPreference = 'Stop'
$sig = Get-AuthenticodeSignature -LiteralPath "$zip.cat"
if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Thumbprint -ne $thumbprint) { throw '发布签名不符' }
if ((Test-FileCatalog -Path $zip -CatalogFilePath "$zip.cat") -ne 'Valid') { throw 'ZIP 与签名目录不符' }
```

使用 `Get-FileHash -LiteralPath $zip -Algorithm SHA256` 对照可信发布渠道提供的整个 ZIP 摘要。解压到空目录后，按清单核对文件集合与逐文件哈希。随包下载的摘要和清单不能单独证明来源；任一检查失败即放弃候选包，保留旧版。

### 可复现范围

在相同 PowerShell / .NET 压缩实现下，给定相同的最终文件字节、版本和签名信息，ZIP 可逐字节复现。路径按 `StringComparer.Ordinal` 排序，使用 `/`、固定时间 `2000-01-01 00:00:00` 和固定属性。连续执行两次 `-Unsigned`，比较两次 ZIP 的 SHA-256。此保证只适用于**装配**；重新编译的 MSVC / LuaJIT 产物、构建路径、工具链与 Redist 版本、检出换行符、重新签名及时间戳都可能改变输入。原地更换工具链后需清理对应 `target/<profile>/build/island-luajit` 缓存。
