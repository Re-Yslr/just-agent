#requires -Version 7.0
<#
把本机已安装的 Node 24 与 @earendil-works/pi-coding-agent 1.12.0 复制到 .runtime/pi，
并把版本与校验写入 third_party/pi-runtime.lock.json（纯文本，可提交）。

用法：
  pwsh -NoProfile -File scripts/stage-pi-runtime.ps1            # staging + 写 lock
  pwsh -NoProfile -File scripts/stage-pi-runtime.ps1 -VerifyOnly # 只校验，不写文件

退出码：0 成功；1 staging/校验失败（中文错误）；2 参数错误。
#>
[CmdletBinding()]
param(
    [string]$RuntimeRoot = '',
    [string]$LockPath = '',
    [string]$NodeExe = '',
    [string]$PiPackageDir = '',
    [switch]$VerifyOnly
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$OutputEncoding = [System.Text.UTF8Encoding]::new($false)

$RepoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($RuntimeRoot)) {
    $RuntimeRoot = Join-Path $RepoRoot '.runtime\pi'
} elseif (-not [System.IO.Path]::IsPathRooted($RuntimeRoot)) {
    $RuntimeRoot = Join-Path $RepoRoot $RuntimeRoot
}
if ([string]::IsNullOrWhiteSpace($LockPath)) {
    $LockPath = Join-Path $RepoRoot 'third_party\pi-runtime.lock.json'
} elseif (-not [System.IO.Path]::IsPathRooted($LockPath)) {
    $LockPath = Join-Path $RepoRoot $LockPath
}

$ExpectedPiName = '@earendil-works/pi-coding-agent'
$ExpectedPiVersion = '1.12.0'
$ExpectedNodeMajor = 24
$RelativeNodeExe = 'node/node.exe'
$RelativePackageDir = 'node_modules/@earendil-works/pi-coding-agent'
$RelativeEntry = 'node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js'

function Write-Fail([string]$Message) {
    [Console]::Error.WriteLine("错误：$Message")
    exit 1
}

function Get-Sha256Hex([string]$Path) {
    $stream = [System.IO.File]::OpenRead($Path)
    try {
        $hash = [System.Security.Cryptography.SHA256]::HashData($stream)
        return [System.Convert]::ToHexString($hash).ToLowerInvariant()
    } finally {
        $stream.Dispose()
    }
}

function Get-TreeManifest([string]$RootPath) {
    $rootFull = [System.IO.Path]::GetFullPath($RootPath)
    $files = [System.IO.Directory]::GetFiles($rootFull, '*', [System.IO.SearchOption]::AllDirectories)
    $entries = foreach ($file in $files) {
        $rel = $file.Substring($rootFull.Length).TrimStart([char]'\', [char]'/').Replace('\', '/')
        $len = [System.IO.FileInfo]::new($file).Length
        $hash = Get-Sha256Hex $file
        [pscustomobject]@{ Rel = $rel; Len = $len; Hash = $hash; Line = ("$rel|$len|$hash") }
    }
    $sorted = $entries | Sort-Object -Property Rel
    $lines = [System.Collections.Generic.List[string]]::new()
    [long]$total = 0
    foreach ($entry in $sorted) {
        $lines.Add($entry.Line)
        $total += $entry.Len
    }
    $joined = ($lines -join [Environment]::NewLine) + [Environment]::NewLine
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($joined)
    $treeHash = [System.Convert]::ToHexString([System.Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant()
    return [pscustomobject]@{ Sha256 = $treeHash; FileCount = $sorted.Count; TotalBytes = $total }
}

function Resolve-NodeExe {
    param([string]$Given)
    if (-not [string]::IsNullOrWhiteSpace($Given)) {
        if (-not (Test-Path -LiteralPath $Given -PathType Leaf)) { throw "找不到 -NodeExe 指定的 node：$Given" }
        return (Resolve-Path -LiteralPath $Given).Path
    }
    $cmd = Get-Command node.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $cmd) {
        $cmd = Get-Command node -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    }
    if ($null -eq $cmd) { throw '在 PATH 上找不到 node.exe；请用 -NodeExe 指定 Node 24 的 node.exe。' }
    return $cmd.Source
}

function Resolve-PiPackageDir {
    param([string]$Given)
    if (-not [string]::IsNullOrWhiteSpace($Given)) {
        if (-not (Test-Path -LiteralPath (Join-Path $Given 'package.json') -PathType Leaf)) {
            throw "找不到 -PiPackageDir 指定的 pi 包（缺 package.json）：$Given"
        }
        return (Resolve-Path -LiteralPath $Given).Path
    }
    $candidates = @()
    if (-not [string]::IsNullOrWhiteSpace($env:APPDATA)) {
        $candidates += (Join-Path $env:APPDATA 'npm\node_modules\@earendil-works\pi-coding-agent')
    }
    $piCmd = Get-Command pi.cmd -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $piCmd) { $piCmd = Get-Command pi -ErrorAction SilentlyContinue | Select-Object -First 1 }
    if ($null -ne $piCmd) {
        $candidates += (Join-Path (Split-Path -Parent $piCmd.Source) 'node_modules\@earendil-works\pi-coding-agent')
    }
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath (Join-Path $candidate 'package.json') -PathType Leaf) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }
    throw '找不到 @earendil-works/pi-coding-agent 1.12.0 的安装目录；请用 -PiPackageDir 指定。'
}

function Read-PiPackage([string]$Dir) {
    $pkgPath = Join-Path $Dir 'package.json'
    if (-not (Test-Path -LiteralPath $pkgPath -PathType Leaf)) { throw "pi 包目录缺少 package.json：$Dir" }
    return Get-Content -LiteralPath $pkgPath -Raw | ConvertFrom-Json
}

function Assert-SourceVersions([string]$Node, [string]$PiDir) {
    $nodeVersionText = (& $Node --version | Out-String).Trim()
    if ($nodeVersionText -notmatch '^v?([0-9]+)\.') { throw "无法识别 node --version 输出：$nodeVersionText" }
    $nodeMajor = [int]$matches[1]
    if ($nodeMajor -ne $ExpectedNodeMajor) { throw "需要 Node $ExpectedNodeMajor，但 $Node 是 $nodeVersionText" }
    $pkg = Read-PiPackage $PiDir
    if ($pkg.name -ne $ExpectedPiName) { throw "pi 包名不对：$($pkg.name)，需要 $ExpectedPiName" }
    if ($pkg.version -ne $ExpectedPiVersion) { throw "pi 版本不对：$($pkg.version)，需要 $ExpectedPiVersion" }
    if (-not (Test-Path -LiteralPath (Join-Path $PiDir 'dist\bundle\cli.js') -PathType Leaf)) {
        throw "pi 包缺少 dist\bundle\cli.js：$PiDir"
    }
    return [pscustomobject]@{ NodeVersion = $nodeVersionText.TrimStart('v'); PiVersion = $pkg.version; NodeMajor = $nodeMajor }
}

function Assert-PathUnder([string]$Path, [string]$AllowedRoot) {
    # 防止验证时被 lock 里的相对路径带到别处：只允许解析后仍在 RuntimeRoot 内。
    $a = [System.IO.Path]::GetFullPath($AllowedRoot).TrimEnd('\') + '\'
    $b = [System.IO.Path]::GetFullPath($Path)
    if (-not $b.StartsWith($a, [System.StringComparison]::OrdinalIgnoreCase)) { throw "lock 中的路径越界：$Path" }
}

try {
    if ($VerifyOnly) {
        if (-not (Test-Path -LiteralPath $LockPath -PathType Leaf)) { throw "缺少锁文件 $LockPath；请先运行 scripts/stage-pi-runtime.ps1。" }
        $lock = Get-Content -LiteralPath $LockPath -Raw | ConvertFrom-Json
        if ($null -eq $lock.schemaVersion -or [int]$lock.schemaVersion -ne 1) { throw 'pi-runtime.lock.json 的 schemaVersion 不是 1。' }
        if (-not (Test-Path -LiteralPath $RuntimeRoot -PathType Container)) { throw "还没有 staging 目录 $RuntimeRoot；请先运行 scripts/stage-pi-runtime.ps1。" }

        $nodePath = Join-Path $RuntimeRoot $RelativeNodeExe
        $entryPath = Join-Path $RuntimeRoot $RelativeEntry
        $pkgDir = Join-Path $RuntimeRoot $RelativePackageDir
        $pkgJsonPath = Join-Path $pkgDir 'package.json'
        foreach ($p in @($nodePath, $entryPath, $pkgJsonPath)) {
            Assert-PathUnder $p $RuntimeRoot
            if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { throw "staging 缺少文件：$p" }
        }

        $nodeVersionText = (& $nodePath --version | Out-String).Trim()
        if ($nodeVersionText.TrimStart('v') -ne $lock.node.version) { throw "node 版本不匹配：实际 $nodeVersionText，lock 为 $($lock.node.version)" }
        if ((Get-Sha256Hex $nodePath) -ne $lock.node.sha256) { throw 'node/node.exe 的 SHA-256 与 lock 不一致。' }
        if ((Get-Item -LiteralPath $nodePath).Length -ne [long]$lock.node.sizeBytes) { throw 'node/node.exe 大小与 lock 不一致。' }

        $pkg = Read-PiPackage $pkgDir
        if ($pkg.name -ne $lock.pi.name -or $pkg.version -ne $lock.pi.version) { throw "pi 包版本与 lock 不一致：$($pkg.name)@$($pkg.version)" }
        if ((Get-Sha256Hex $pkgJsonPath) -ne $lock.pi.packageJsonSha256) { throw 'pi package.json 的 SHA-256 与 lock 不一致。' }
        $piVersionText = (& $nodePath $entryPath --version | Out-String).Trim()
        if ($piVersionText -ne $lock.pi.version) { throw "pi --version 输出 $piVersionText 与 lock $($lock.pi.version) 不一致" }

        $pkgManifest = Get-TreeManifest $pkgDir
        if ($pkgManifest.Sha256 -ne $lock.pi.treeSha256) { throw 'pi 包目录 treeSha256 与 lock 不一致。' }
        if ($pkgManifest.FileCount -ne [int]$lock.pi.fileCount) { throw 'pi 包文件数与 lock 不一致。' }
        if ($pkgManifest.TotalBytes -ne [long]$lock.pi.totalBytes) { throw 'pi 包字节数与 lock 不一致。' }
        $runtimeManifest = Get-TreeManifest $RuntimeRoot
        if ($runtimeManifest.Sha256 -ne $lock.runtimeTree.sha256) { throw 'runtimeTree.sha256 与 lock 不一致。' }
        if ($runtimeManifest.FileCount -ne [int]$lock.runtimeTree.fileCount) { throw 'runtime 文件数与 lock 不一致。' }
        if ($runtimeManifest.TotalBytes -ne [long]$lock.runtimeTree.totalBytes) { throw 'runtime 字节数与 lock 不一致。' }

        Write-Host "JA-03 pi 运行时校验通过：Node $($lock.node.version)，pi $($lock.pi.version)，$($runtimeManifest.FileCount) 个文件。"
        exit 0
    }

    $nodeSource = Resolve-NodeExe $NodeExe
    $piSource = Resolve-PiPackageDir $PiPackageDir
    $versions = Assert-SourceVersions $nodeSource $piSource

    if (Test-Path -LiteralPath $RuntimeRoot) { Remove-Item -LiteralPath $RuntimeRoot -Recurse -Force }
    New-Item -ItemType Directory -Path (Join-Path $RuntimeRoot 'node') -Force | Out-Null
    Copy-Item -LiteralPath $nodeSource -Destination (Join-Path $RuntimeRoot 'node\node.exe') -Force

    $destPkg = Join-Path $RuntimeRoot 'node_modules\@earendil-works\pi-coding-agent'
    New-Item -ItemType Directory -Path $destPkg -Force | Out-Null
    Copy-Item -Path (Join-Path $piSource '*') -Destination $destPkg -Recurse -Force

    $nodeDest = Join-Path $RuntimeRoot 'node\node.exe'
    $pkgDestJson = Join-Path $destPkg 'package.json'
    $pkgManifest = Get-TreeManifest $destPkg
    $runtimeManifest = Get-TreeManifest $RuntimeRoot

    $lock = [ordered]@{
        schemaVersion = 1
        runtimeRoot = '.runtime/pi'
        node = [ordered]@{
            version = $versions.NodeVersion
            executable = $RelativeNodeExe
            sha256 = (Get-Sha256Hex $nodeDest)
            sizeBytes = (Get-Item -LiteralPath $nodeDest).Length
        }
        pi = [ordered]@{
            name = $ExpectedPiName
            version = $versions.PiVersion
            entry = $RelativeEntry
            packageJsonSha256 = (Get-Sha256Hex $pkgDestJson)
            treeSha256 = $pkgManifest.Sha256
            fileCount = $pkgManifest.FileCount
            totalBytes = $pkgManifest.TotalBytes
        }
        runtimeTree = [ordered]@{
            sha256 = $runtimeManifest.Sha256
            fileCount = $runtimeManifest.FileCount
            totalBytes = $runtimeManifest.TotalBytes
        }
    }
    $json = $lock | ConvertTo-Json -Depth 8
    $lockDir = Split-Path -Parent $LockPath
    if (-not (Test-Path -LiteralPath $lockDir)) { New-Item -ItemType Directory -Path $lockDir -Force | Out-Null }
    [System.IO.File]::WriteAllText($LockPath, $json + [Environment]::NewLine, [System.Text.UTF8Encoding]::new($false))

    Write-Host "已 staging pi 运行时到 $RuntimeRoot（Node $($versions.NodeVersion)，pi $($versions.PiVersion)）。"
    Write-Host "已写入锁文件 $LockPath。"
    exit 0
} catch {
    Write-Fail $_.Exception.Message
}
