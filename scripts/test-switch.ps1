#Requires -Version 5.1
# 在临时目录用真实 ZIP 演练安装、升级和回退；可传入两个不同的版本。
[CmdletBinding(DefaultParameterSetName = 'Signed')]
param(
    [Parameter(Mandatory)][string]$Archive,
    [string]$Previous = $Archive,
    [Parameter(ParameterSetName = 'Signed')][string]$CertificateThumbprint,
    [Parameter(ParameterSetName = 'Unsigned')][switch]$Unsigned
)
$ErrorActionPreference = 'Stop'
$root = Join-Path ([IO.Path]::GetTempPath()) "Island switch $([guid]::NewGuid())"
$target = Join-Path $root 'Island'
$switch = Join-Path $PSScriptRoot 'switch-package.ps1'
$old = (Get-FileHash -LiteralPath $Previous).Hash
$new = (Get-FileHash -LiteralPath $Archive).Hash
$argsForTest = @{Destination = $target}
if ($Unsigned) { $argsForTest.Unsigned = $true } else { $argsForTest.CertificateThumbprint = $CertificateThumbprint }
$null = [IO.Directory]::CreateDirectory($root)
try {
    & $switch @argsForTest -Archive $Previous -Sha256 $old
    $before = (Get-FileHash -LiteralPath "$target\island.exe").Hash
    [IO.File]::WriteAllText("$target\old-only.txt", 'preserve')
    $rejected = $false
    try { & $switch @argsForTest -Archive $Archive -Sha256 ('0' * 64) }
    catch { if ($_.Exception.Message -ne 'ZIP SHA-256 mismatch.') { throw }; $rejected = $true }
    if (!$rejected -or ![IO.File]::Exists("$target\old-only.txt")) { throw 'Bad hash displaced the current package.' }
    # 独占失败必须在移动旧目录之前返回，不能把仍在使用的程序移到备份位置。
    $busy = [IO.File]::OpenRead("$target\island.exe")
    try {
        & $switch @argsForTest -Archive $Archive -Sha256 $new
        throw 'Replaced a busy installation.'
    } catch {
        if (($_.Exception.GetBaseException().HResult -band 0xffff) -ne 32) { throw }
    } finally { $busy.Dispose() }
    if ($Unsigned) {
        # 即便按损坏包重新计算外部摘要，清单和签名门禁也必须拒收。
        $corrupt = Join-Path $root 'corrupt.zip'
        [IO.File]::Copy((Get-Item -LiteralPath $Archive).FullName, $corrupt)
        $zip = [IO.Compression.ZipFile]::Open($corrupt, 'Update')
        try {
            $entry = $zip.GetEntry('plugins/timer.lua').Open()
            try { $entry.WriteByte(0) } finally { $entry.Dispose() }
        } finally { $zip.Dispose() }
        try {
            & $switch @argsForTest -Archive $corrupt -Sha256 (Get-FileHash -LiteralPath $corrupt).Hash
            throw 'Accepted modified plugin.'
        } catch { if ($_.Exception.Message -ne 'Package file mismatch: plugins/timer.lua') { throw } }
        $zip = [IO.Compression.ZipFile]::Open($corrupt, 'Update')
        try { $zip.GetEntry('plugins/timer.lua').Delete() } finally { $zip.Dispose() }
        try {
            & $switch @argsForTest -Archive $corrupt -Sha256 (Get-FileHash -LiteralPath $corrupt).Hash
            throw 'Accepted missing plugin.'
        } catch { if ($_.Exception.Message -ne 'Package file count mismatch.') { throw } }
        try {
            & $switch -Archive $Archive -Destination $target -Sha256 $new -CertificateThumbprint ('0' * 40)
            throw 'Accepted unsigned package.'
        } catch { if ($_.Exception.Message -eq 'Accepted unsigned package.') { throw } }
    }
    if (![IO.File]::Exists("$target\old-only.txt") -or
        (Get-ChildItem -LiteralPath $root -Directory -Force -Filter '.Island-stage-*')) { throw 'Failed switch left a partial installation.' }
    & $switch @argsForTest -Archive $Archive -Sha256 $new
    $saved = @(Get-ChildItem -LiteralPath $root -Directory -Filter 'Island.previous-*')
    if ($saved.Count -ne 1 -or ![IO.File]::Exists("$($saved[0].FullName)\old-only.txt") -or
        [IO.File]::Exists("$target\old-only.txt")) { throw 'Upgrade mixed two installations.' }
    & $switch @argsForTest -Archive $Previous -Sha256 $old
    if ((Get-FileHash -LiteralPath "$target\island.exe").Hash -ne $before) { throw 'Rollback mismatch.' }
} finally {
    [IO.Directory]::Delete($root, $true)
}
