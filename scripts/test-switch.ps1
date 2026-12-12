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
$root = Join-Path ([IO.Path]::GetFullPath([IO.Path]::GetTempPath())) "Island switch $([guid]::NewGuid())"
$parent = Join-Path $root 'Local Data'
$target = Join-Path $parent 'IslandApp'
$switch = Join-Path $PSScriptRoot 'switch-package.ps1'
$old = (Get-FileHash -LiteralPath $Previous).Hash
$new = (Get-FileHash -LiteralPath $Archive).Hash
$trust = if ($Unsigned) { @{Unsigned = $true} } else { @{CertificateThumbprint = $CertificateThumbprint} }

function Assert-Rejected($Reason, $Destination = $target, $Package = $Archive, $Sha256 = $new, $Mode = $trust) {
    # 必须命中指定门禁，不能把文件占用、参数错误等异常当作拒收成功。
    try { & $switch @Mode -Destination $Destination -Archive $Package -Sha256 $Sha256 }
    catch {
        if ($_.Exception.Message -cne $Reason) { throw }
        return
    }
    throw "Expected rejection: $Reason"
}

function Assert-Active($Package) {
    # 同版本的不同构建也要按实际清单区分，不能只检查目录改名成功。
    $zip = [IO.Compression.ZipFile]::OpenRead((Get-Item -LiteralPath $Package).FullName)
    try {
        $entry = $zip.GetEntry('manifest.json').Open()
        try { $expected = (Get-FileHash -InputStream $entry).Hash } finally { $entry.Dispose() }
    } finally { $zip.Dispose() }
    if ((Get-FileHash -LiteralPath "$target\manifest.json").Hash -ne $expected) { throw "Wrong active package: $Package" }
}

$roaming, $local = $env:APPDATA, $env:LOCALAPPDATA
$null = [IO.Directory]::CreateDirectory($root)
try {
    # 仅在本进程模拟两处 AppData，所有路径负测都指向临时目录。
    $env:APPDATA = Join-Path $root 'Roaming Data'
    $env:LOCALAPPDATA = $parent
    $null = [IO.Directory]::CreateDirectory("$env:APPDATA\Island\plugins")
    $null = [IO.Directory]::CreateDirectory("$parent\Island\state")
    $dataFiles = "$env:APPDATA\Island\config.toml", "$env:APPDATA\Island\plugins\user.lua", "$parent\Island\state\placement.toml"
    foreach ($file in $dataFiles) { [IO.File]::WriteAllText($file, 'preserve') }
    foreach ($base in $env:APPDATA, $env:LOCALAPPDATA) {
        foreach ($path in $base, "$base\island", "$base\Island\New") {
            Assert-Rejected 'Keep the program and user data directories separate.' -Destination $path
        }
        foreach ($path in "$base\Island.", "$base\Island ", "$base.\Island", "$base \Island", "$base\Island.\New", "$base\Island \New") {
            Assert-Rejected 'Ambiguous directory path.' -Destination $path
        }
    }
    $short = (New-Object -ComObject Scripting.FileSystemObject).GetFolder($parent).ShortName
    if ($short -and $short -ne (Split-Path $parent -Leaf)) {
        Assert-Rejected 'Ambiguous directory path.' -Destination "$root\$short\Island\New"
    } else { Write-Warning 'No 8.3 alias on this volume; short-name test skipped.' }
    $link = Join-Path $root 'alias'
    $null = New-Item -ItemType Junction -Path $link -Target $parent
    try {
        Assert-Rejected 'Directory path contains a reparse point.' -Destination $link
        Assert-Rejected 'Directory path contains a reparse point.' -Destination "$link\Island\New"
        $env:LOCALAPPDATA = $link
        Assert-Rejected 'Directory path contains a reparse point.' -Destination "$parent\Island\New"
    } finally {
        $env:LOCALAPPDATA = $parent
        [IO.Directory]::Delete($link)
    }
    # 临时映射一个空闲盘符到模拟数据目录，未创建的子目录也必须拒绝。
    $drive = 90..68 | ForEach-Object { [char]$_ + ':' } |
        Where-Object { "$_\" -notin [IO.Directory]::GetLogicalDrives() } | Select-Object -First 1
    if ($drive) {
        $subst = "$env:SystemRoot\System32\subst.exe"
        & $subst $drive $parent
        if ($LASTEXITCODE) { throw 'Cannot create temporary drive alias.' }
        try {
            Assert-Rejected 'Expected a local volume root.' -Destination "$drive\Island\New"
        } finally {
            & $subst $drive /D
            if ($LASTEXITCODE) { throw 'Cannot remove temporary drive alias.' }
        }
    } else { Write-Warning 'No free drive letter; SUBST test skipped.' }

    & $switch @trust -Destination $target -Archive $Previous -Sha256 $old
    Assert-Active $Previous
    $before = (Get-FileHash -LiteralPath "$target\island.exe").Hash
    [IO.File]::WriteAllText("$target\old-only.txt", 'preserve')
    [IO.File]::WriteAllText("$target\config.toml", 'preserve')
    Assert-Rejected 'Destination contains Island user data.'
    [IO.File]::Delete("$target\config.toml")
    $null = [IO.Directory]::CreateDirectory("$target\state")
    Assert-Rejected 'Destination contains Island user data.'
    [IO.Directory]::Delete("$target\state")
    Assert-Rejected 'ZIP SHA-256 mismatch.' -Sha256 ('0' * 64)
    # 独占失败必须在移动旧目录之前返回，不能把仍在使用的程序移到备份位置。
    $busy = [IO.File]::OpenRead("$target\island.exe")
    try {
        & $switch @trust -Destination $target -Archive $Archive -Sha256 $new
        throw 'Replaced a busy installation.'
    } catch {
        if (($_.Exception.GetBaseException().HResult -band 0xffff) -ne 32) { throw }
    } finally { $busy.Dispose() }
    if ($Unsigned) {
        # 分别模拟已签清单和清单失真的已签映像；后者复用随包的 Microsoft 签名 CRT。
        $manifest = [IO.File]::ReadAllText("$target\manifest.json")
        [IO.File]::WriteAllText("$target\manifest.json", $manifest.Replace('UNSIGNED', ('A' * 40)))
        Assert-Rejected 'Unsigned packages cannot replace a signed installation.'
        [IO.File]::WriteAllText("$target\manifest.json", $manifest)
        [IO.File]::Move("$target\island.exe", "$root\original.exe")
        [IO.File]::Copy("$target\vcruntime140.dll", "$target\island.exe")
        Assert-Rejected 'Unsigned packages cannot replace a signed installation.'
        [IO.File]::Delete("$target\island.exe")
        [IO.File]::Move("$root\original.exe", "$target\island.exe")

        # 用真实目录区分缺目录、错名、多条目、独立摘要错误、未签名和建目录后篡改。
        $corrupt = Join-Path $root 'corrupt.zip'
        [IO.File]::Copy((Get-Item -LiteralPath $Archive).FullName, $corrupt)
        $signed = @{Package = $corrupt; Mode = @{CertificateThumbprint = '0' * 40}}
        Assert-Rejected 'Missing ZIP catalog.' @signed
        [IO.File]::Copy($corrupt, "$root\renamed.zip")
        New-FileCatalog -Path "$root\renamed.zip" -CatalogFilePath "$corrupt.cat" -CatalogVersion 2.0 | Out-Null
        Assert-Rejected 'Expected a single SHA-256 catalog entry named for the ZIP.' @signed
        New-FileCatalog -Path $corrupt,"$target\old-only.txt" -CatalogFilePath "$corrupt.cat" -CatalogVersion 2.0 | Out-Null
        Assert-Rejected 'Expected a single SHA-256 catalog entry named for the ZIP.' @signed
        New-FileCatalog -Path $corrupt -CatalogFilePath "$corrupt.cat" -CatalogVersion 2.0 | Out-Null
        Assert-Rejected 'ZIP SHA-256 mismatch.' @signed -Sha256 ('0' * 64)
        Assert-Rejected 'Invalid ZIP catalog signature: NotSigned' @signed
        $zip = [IO.Compression.ZipFile]::Open($corrupt, 'Update')
        try {
            $entry = $zip.GetEntry('plugins/timer.lua').Open()
            try { $entry.WriteByte(0) } finally { $entry.Dispose() }
        } finally { $zip.Dispose() }
        $changed = (Get-FileHash -LiteralPath $corrupt).Hash
        Assert-Rejected 'ZIP does not match its catalog.' @signed -Sha256 $changed
        Assert-Rejected 'Package file mismatch: plugins/timer.lua' -Package $corrupt -Sha256 $changed
        $zip = [IO.Compression.ZipFile]::Open($corrupt, 'Update')
        try { $zip.GetEntry('plugins/timer.lua').Delete() } finally { $zip.Dispose() }
        Assert-Rejected 'Package file count mismatch.' -Package $corrupt -Sha256 (Get-FileHash -LiteralPath $corrupt).Hash
    } else {
        Assert-Rejected 'Unsigned packages cannot replace a signed installation.' -Mode @{Unsigned = $true}
        Assert-Rejected 'ZIP catalog publisher mismatch.' -Mode @{CertificateThumbprint = '0' * 40}
    }
    if (![IO.File]::Exists("$target\old-only.txt") -or
        (Get-ChildItem -LiteralPath $parent -Directory -Force -Filter '.Island-stage-*')) { throw 'Failed switch left a partial installation.' }
    & $switch @trust -Destination $target -Archive $Archive -Sha256 $new
    Assert-Active $Archive
    $saved = @(Get-ChildItem -LiteralPath $parent -Directory -Filter 'IslandApp.previous-*')
    if ($saved.Count -ne 1 -or ![IO.File]::Exists("$($saved[0].FullName)\old-only.txt") -or
        [IO.File]::Exists("$target\old-only.txt")) { throw 'Upgrade mixed two installations.' }
    & $switch @trust -Destination $target -Archive $Previous -Sha256 $old
    Assert-Active $Previous
    if ((Get-FileHash -LiteralPath "$target\island.exe").Hash -ne $before) { throw 'Rollback mismatch.' }
    foreach ($file in $dataFiles) {
        if ([IO.File]::ReadAllText($file) -cne 'preserve') { throw "Changed user data: $file" }
    }
} finally {
    $env:APPDATA, $env:LOCALAPPDATA = $roaming, $local
    [IO.Directory]::Delete($root, $true)
}
