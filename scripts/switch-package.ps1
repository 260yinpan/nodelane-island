#Requires -Version 5.1
[CmdletBinding(DefaultParameterSetName = 'Signed')]
param(
    [Parameter(Mandatory)][string]$Archive,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$Sha256,
    [Parameter(Mandatory)][string]$Destination,
    [Parameter(ParameterSetName = 'Signed')][ValidatePattern('^[0-9a-fA-F]{40}$')][string]$CertificateThumbprint,
    [Parameter(ParameterSetName = 'Unsigned')][switch]$Unsigned
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem

# 只切换专用程序目录。保留同一绝对路径，Run 项和 AppData 均不需要迁移。
$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination).TrimEnd('\')
$parent = [IO.Path]::GetDirectoryName($target)
if (!$parent -or ![IO.Directory]::Exists($parent)) { throw 'Destination must have an existing parent directory.' }
foreach ($base in @($env:APPDATA, $env:LOCALAPPDATA)) {
    $data = [IO.Path]::GetFullPath((Join-Path $base 'Island'))
    if ($target -eq $data -or $target.StartsWith("$data\", 'OrdinalIgnoreCase') -or
        $data.StartsWith("$target\", 'OrdinalIgnoreCase')) { throw 'Keep the program and user data directories separate.' }
}
$replace = Test-Path -LiteralPath $target
if ($replace) {
    $old = Get-Item -LiteralPath $target -Force
    if (!$old.PSIsContainer -or ($old.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        ![IO.File]::Exists("$target\island.exe") -or ![IO.File]::Exists("$target\lua51.dll") -or
        ![IO.File]::Exists("$target\manifest.json") -or
        [IO.File]::Exists("$target\config.toml")) { throw 'Destination is not a dedicated Island installation.' }
}

$token = [guid]::NewGuid().ToString('N')
$stage = Join-Path $parent ".Island-stage-$token"
$backup = "$target.previous-$token"
# 对同一只读句柄验摘要并解压，防止校验后又按路径打开另一份 ZIP。
$stream = [IO.File]::OpenRead((Get-Item -LiteralPath $Archive).FullName)
try {
    if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $Sha256) { throw 'ZIP SHA-256 mismatch.' }
    $signer = 'UNSIGNED'
    if (!$Unsigned) {
        if (!$CertificateThumbprint) { throw 'Specify the trusted publisher certificate thumbprint.' }
        # 校验整个 ZIP 的内容和目录签名，覆盖未单独签名的 Lua、许可与清单。
        $catalog = Test-FileCatalog -Path $stream.Name -CatalogFilePath "$($stream.Name).cat" -Detailed
        if ($catalog.Status -ne 'Valid' -or $catalog.Signature.Status -ne 'Valid' -or
            $catalog.Signature.SignerCertificate.Thumbprint -ne $CertificateThumbprint) {
            throw 'ZIP or catalog signature mismatch.'
        }
        $signer = $CertificateThumbprint
    }
    $stream.Position = 0
    $zip = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Read)
    try {
        [IO.Compression.ZipFileExtensions]::ExtractToDirectory($zip, $stage)
    } finally {
        $zip.Dispose()
    }
    $manifest = [IO.File]::ReadAllText("$stage\manifest.json") | ConvertFrom-Json
    if ($manifest.target -ne 'x86_64-pc-windows-msvc' -or $manifest.signer -ne $signer -or
        !$manifest.version -or $manifest.version -cne [Diagnostics.FileVersionInfo]::GetVersionInfo("$stage\island.exe").ProductVersion) {
        throw 'Package version, architecture or publisher mismatch.'
    }
    $required = @('island.exe', 'lua51.dll', 'vcruntime140.dll', 'THIRD-PARTY-NOTICES.txt')
    $required += 'utf8','http','process','media','power','devices' | ForEach-Object { "lib/island/$_.dll" }
    $required += 'battery','devices','media','privacy','timer' | ForEach-Object { "plugins/$_.lua" }
    $listed = @($manifest.sha256.PSObject.Properties.Name)
    foreach ($name in $required) {
        if ($name -cnotin $listed) { throw "Missing package file: $name" }
    }
    # 只从实际目录枚举路径；清单中的路径不可用来访问暂存目录以外的文件。
    $payload = @(Get-ChildItem -LiteralPath $stage -Recurse -File -Force | Where-Object FullName -ne "$stage\manifest.json")
    if ($listed.Count -ne $payload.Count) { throw 'Package file count mismatch.' }
    foreach ($file in $payload) {
        $name = $file.FullName.Substring($stage.Length + 1).Replace('\','/')
        if ($name -cnotin $listed -or !$file.Length -or
            (Get-FileHash -LiteralPath $file.FullName).Hash -ne $manifest.sha256.$name) {
            throw "Package file mismatch: $name"
        }
        $crt = $name -match '^(vcruntime|msvcp|concrt|vccorlib|vcomp)\d+\w*\.dll$'
        if (!$crt -and $name -cnotin $required) { throw "Unexpected package file: $name" }
        if ($file.Extension -in '.exe','.dll') {
            # 安装机不要求开发工具。沿 DOS 头的 e_lfanew 核对 PE 签名与 AMD64 机器类型。
            $reader = [IO.BinaryReader]::new($file.OpenRead())
            try {
                if ($reader.ReadUInt16() -ne 0x5A4D) { throw "Invalid DOS header: $name" }
                $reader.BaseStream.Position = 0x3c
                $reader.BaseStream.Position = $reader.ReadUInt32()
                if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
                    throw "Expected an x64 PE: $name"
                }
            } finally { $reader.Dispose() }
            if ($Unsigned) { continue }
            # 根目录的动态 CRT 保留 Microsoft 签名，宿主和所有自有库使用发布者签名。
            $sig = Get-AuthenticodeSignature -LiteralPath $file.FullName
            if ($sig.Status -ne 'Valid' -or ($crt -and $sig.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation,') -or
                (!$crt -and $sig.SignerCertificate.Thumbprint -ne $signer)) { throw "Invalid Authenticode signature: $name" }
        }
    }
    if ($replace) {
        # 已运行的映像不允许独占打开；绝不替用户结束进程或混合两版 DLL。
        [IO.File]::Open("$target\island.exe", 'Open', 'ReadWrite', 'None').Dispose()
        [IO.Directory]::Move($target, $backup)
    }
    try {
        [IO.Directory]::Move($stage, $target)
    } catch {
        if ($replace) { [IO.Directory]::Move($backup, $target) }
        throw
    }
    if ($replace) { Write-Output "Previous package: $backup" }
    Write-Output "Active package: $target"
} finally {
    $stream.Dispose()
    if ([IO.Directory]::Exists($stage)) { [IO.Directory]::Delete($stage, $true) }
}
