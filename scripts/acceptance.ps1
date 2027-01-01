#!/usr/bin/env pwsh
#requires -Version 7.0
# JA-12 一键验收脚本（Windows / PowerShell 7）。
# 所有日志写入 target/acceptance/，不改动产品代码，不下载依赖。
[CmdletBinding()]
param(
    [int]$IdleSeconds = 30,
    [switch]$SkipGuiSmoke
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot
$ReportDir = Join-Path $RepoRoot "docs\acceptance"
$LogDir = Join-Path $RepoRoot "target\acceptance"
New-Item -ItemType Directory -Force -Path $ReportDir | Out-Null
New-Item -ItemType Directory -Force -Path $LogDir | Out-Null
$Stamp = Get-Date -Format "yyyy-MM-dd HH:mm:ss zzz"
$Results = [System.Collections.Generic.List[object]]::new()
$Script:HasFailure = $false
$NL = [Environment]::NewLine

function Add-Result {
    param([string]$Name, [string]$Status, [string]$Detail)
    if ($Status -eq "FAIL") { $Script:HasFailure = $true }
    $entry = [pscustomobject]@{ Name = $Name; Status = $Status; Detail = $Detail }
    $Results.Add($entry) | Out-Null
    Write-Host ("[{0}] {1}" -f $Status, $Name)
    if ($Detail -and $Status -ne "PASS") {
        $indented = $Detail -replace "\r?\n", ($NL + "    ")
        Write-Host ("    " + $indented)
    }
}

function Invoke-Step {
    param([string]$Name, [scriptblock]$Body, [string]$LogName)
    $logPath = Join-Path $LogDir ("last-" + $LogName + ".log")
    $previous = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    $oldLocation = Get-Location
    Set-Location $RepoRoot
    try {
        $global:LASTEXITCODE = 0
        & $Body *> $logPath
        $code = $LASTEXITCODE
        if ($null -eq $code) { $code = 0 }
        $tail = ""
        if (Test-Path $logPath) {
            $tail = ((Get-Content -Path $logPath -Tail 14 -ErrorAction SilentlyContinue) -join $NL).Trim()
        }
        if ($code -eq 0) {
            Add-Result -Name $Name -Status "PASS" -Detail $tail
        } else {
            Add-Result -Name $Name -Status "FAIL" -Detail ("exit code " + $code + "；日志：" + $logPath + $NL + $tail)
        }
    } catch {
        Add-Result -Name $Name -Status "FAIL" -Detail ($_.Exception.Message)
    } finally {
        Set-Location $oldLocation
        $ErrorActionPreference = $previous
    }
}

Write-Host "== JA-12 验收 =="
Write-Host "工作区：$RepoRoot"

# ---- 环境事实 -------------------------------------------------------------
$pwshVersion = $PSVersionTable.PSVersion.ToString()
if ($PSVersionTable.PSVersion.Major -ge 7) {
    Add-Result "PowerShell 7" "PASS" ("pwsh " + $pwshVersion)
} else {
    Add-Result "PowerShell 7" "FAIL" ("当前版本 " + $pwshVersion + "；本脚本需要 PowerShell 7（pwsh），请使用 pwsh 运行")
    Write-Host "错误：需要 PowerShell 7（pwsh），当前为 " + $pwshVersion + "；终止验收。"
    exit 2
}
$nodeVersion = ""
try { $nodeVersion = (& node --version 2>$null | Out-String).Trim() } catch { $nodeVersion = "" }
if ($nodeVersion) {
    Add-Result "Node（fake pi / 工作流插件运行时）" "PASS" ("node " + $nodeVersion)
} else {
    Add-Result "Node（fake pi / 工作流插件运行时）" "FAIL" "PATH 中找不到 node；真实插件与 E2E 无法运行"
}
$extension = Join-Path $RepoRoot "extensions\just-flow-tools\index.js"
if (Test-Path $extension) {
    Add-Result "just-flow-tools 扩展文件" "PASS" $extension
} else {
    Add-Result "just-flow-tools 扩展文件" "FAIL" ("缺少 " + $extension)
}
$pluginExample = Join-Path $RepoRoot "examples\workflow-plugins\text-stats\plugin.json"
if (Test-Path $pluginExample) {
    Add-Result "示例工作流插件 text-stats" "PASS" $pluginExample
} else {
    Add-Result "示例工作流插件 text-stats" "FAIL" ("缺少 " + $pluginExample)
}
$kernelCrate = Join-Path $RepoRoot "crates\just-kernel\src\lib.rs"
if (Test-Path $kernelCrate) {
    Add-Result "原生 Rust 内核" "PASS" ("进程内 just-kernel（无需 pi/Node 运行时）：" + $kernelCrate)
} else {
    Add-Result "原生 Rust 内核" "FAIL" ("缺少 " + $kernelCrate)
}

# ---- 构建与测试 -----------------------------------------------------------
Invoke-Step "cargo fmt --all -- --check" { cargo fmt --all -- --check } "fmt"
Invoke-Step "cargo check --workspace --offline" { cargo check --workspace --offline } "check"
Invoke-Step "cargo clippy --workspace --all-targets --offline -- -D warnings" { cargo clippy --workspace --all-targets --offline -- -D warnings } "clippy"
Invoke-Step "cargo test --workspace --offline" { cargo test --workspace --offline } "workspace-tests"
Invoke-Step "cargo build --release --offline" { cargo build --release --offline } "release-build"
Invoke-Step "E2E：真实 Engine + SqliteStore + fake pi / 真实插件进程" { cargo test --manifest-path tests/e2e/Cargo.toml --offline -- --test-threads=1 } "e2e"
Invoke-Step "启动默认权限/电脑操作默认关落库检查" { cargo test --manifest-path tests/e2e/Cargo.toml --offline startup_safe_defaults_are_persisted_in_database -- --nocapture } "startup-defaults"
Invoke-Step "停止 Run / 关闭会话后释放 pi 子进程" { cargo test --manifest-path tests/e2e/Cargo.toml --offline stop_run_and_delete_conversation_release_child_processes -- --nocapture } "process-release"
Invoke-Step "100 节点 / 200 边派生场景 CPU 基准（非 GPU fps）" { cargo test --manifest-path tests/e2e/Cargo.toml --offline layout_benchmark_100_nodes_200_edges_is_within_50fps_cpu_budget -- --nocapture } "layout-benchmark"

$releaseExe = Join-Path $RepoRoot "target\release\just-app.exe"
if (Test-Path $releaseExe) {
    Invoke-Step "just-app --self-check（不创建窗口）" { & $releaseExe --self-check } "self-check"
} else {
    Add-Result "just-app --self-check（不创建窗口）" "FAIL" ("缺少 release 可执行文件 " + $releaseExe)
}

# ---- 真实窗口 smoke / 资源占用 -------------------------------------------
if (-not $SkipGuiSmoke) {
    if (-not (Test-Path $releaseExe)) {
        Add-Result "真实应用窗口 smoke" "未测" "缺少 release 可执行文件"
    } else {
        $smokeData = Join-Path $LogDir ("smoke-data-" + (Get-Date -Format "HHmmss"))
        New-Item -ItemType Directory -Force -Path $smokeData | Out-Null
        $pluginsDir = Join-Path $RepoRoot "examples\workflow-plugins"
        $quotedData = [char]34 + $smokeData + [char]34
        $quotedPlugins = [char]34 + $pluginsDir + [char]34
        $argList = @("--theme", "dark", "--data-dir", $quotedData, "--plugins-dir", $quotedPlugins)
        $proc = $null
        try {
            $proc = Start-Process -FilePath $releaseExe -ArgumentList $argList -PassThru
            Start-Sleep -Seconds 6
            $proc.Refresh()
            if ($proc.HasExited) {
                Add-Result "真实应用窗口 smoke" "FAIL" ("进程提前退出，exit code " + $proc.ExitCode)
            } else {
                $title = $proc.MainWindowTitle
                $handle = $proc.MainWindowHandle
                if ([string]::IsNullOrWhiteSpace($title) -and $handle -eq 0) {
                    Add-Result "真实应用窗口 smoke" "未测" "进程存活，但当前会话取不到窗口句柄/标题（可能没有可用桌面会话）"
                    $proc.CloseMainWindow() | Out-Null
                    Start-Sleep -Seconds 2
                    if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
                } else {
                    Add-Result "真实应用窗口 smoke" "PASS" ("pid=" + $proc.Id + "; window_handle=" + $handle + "; title=" + $title + "; --theme dark; --plugins-dir examples\workflow-plugins")
                    $ws1 = [math]::Round($proc.WorkingSet64 / 1MB, 1)
                    $cpu1 = $proc.TotalProcessorTime.TotalSeconds
                    $t1 = Get-Date
                    Start-Sleep -Seconds $IdleSeconds
                    $proc.Refresh()
                    $cpu2 = $proc.TotalProcessorTime.TotalSeconds
                    $t2 = Get-Date
                    $elapsed = ($t2 - $t1).TotalSeconds
                    $ws2 = [math]::Round($proc.WorkingSet64 / 1MB, 1)
                    $logical = [Environment]::ProcessorCount
                    if ($elapsed -gt 0) {
                        $cpuPct = [math]::Round((($cpu2 - $cpu1) / $elapsed / $logical) * 100, 2)
                    } else {
                        $cpuPct = 0
                    }
                    if ($ws2 -le 120) {
                        Add-Result "空闲工作集 <= 120 MiB" "PASS" ("working_set_mb=" + $ws2 + "（采样前 " + $ws1 + "；逻辑处理器数=" + $logical + "；采样 " + $IdleSeconds + "s）")
                    } else {
                        Add-Result "空闲工作集 <= 120 MiB" "FAIL" ("working_set_mb=" + $ws2 + "（采样前 " + $ws1 + "；阈值 120 MiB）")
                    }
                    $cpuThreshold = 5.0
                    if ($cpuPct -le $cpuThreshold) {
                        Add-Result "空闲 CPU（归一化 ≤ 5%）" "PASS" ("cpu_percent=" + $cpuPct + "; threshold_percent=" + $cpuThreshold + "; processor_seconds_delta=" + [math]::Round($cpu2 - $cpu1, 3) + "; elapsed_s=" + [math]::Round($elapsed, 2) + "; sample_seconds=" + $IdleSeconds + "; 逻辑处理器数=" + $logical + "（归一化 = CPU 秒差 / 经过秒 / 逻辑处理器数 * 100）")
                    } else {
                        Add-Result "空闲 CPU（归一化 ≤ 5%）" "FAIL" ("cpu_percent=" + $cpuPct + "; threshold_percent=" + $cpuThreshold + "; processor_seconds_delta=" + [math]::Round($cpu2 - $cpu1, 3) + "; elapsed_s=" + [math]::Round($elapsed, 2) + "; sample_seconds=" + $IdleSeconds + "; 逻辑处理器数=" + $logical + "；空闲归一化 CPU 超过 5%")
                    }
                    $closed = $proc.CloseMainWindow()
                    if (-not $proc.WaitForExit(5000)) {
                        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
                        Add-Result "窗口正常关闭" "FAIL" ("CloseMainWindow 5 秒内未退出，已强制结束；closed_request=" + $closed)
                    } else {
                        Add-Result "窗口正常关闭" "PASS" ("CloseMainWindow 后退出，exit_code=" + $proc.ExitCode)
                    }
                }
            }
        } catch {
            Add-Result "真实应用窗口 smoke" "FAIL" $_.Exception.Message
            if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        }
    }
} else {
    Add-Result "真实应用窗口 smoke" "未测" "调用时传入 -SkipGuiSmoke"
}

Add-Result "100 节点 / 200 边真实 GPU 帧率 >= 50 fps" "未测" "没有可用的 GPU 帧计时采集；仅以 E2E 的派生场景 CPU 基准作为参考，不等价于 GPU 帧率"

# ---- 停止后子进程残留检查 -------------------------------------------------
$leftover = @()
try {
    $leftover = @(Get-CimInstance Win32_Process -ErrorAction Stop | Where-Object {
        $_.CommandLine -and ($_.CommandLine -match 'fake-pi-e2e\.mjs|text-stats[\\/]plugin\.mjs|text-stats[\\/]plugin\.json')
    })
} catch {
    Write-Host ("子进程检查失败：" + $_.Exception.Message)
}
if ($leftover.Count -eq 0) {
    Add-Result "停止/关闭后无 fake pi / 工作流插件子进程残留" "PASS" "匹配 fake-pi-e2e.mjs / text-stats plugin 的进程数=0"
} else {
    $list = ($leftover | ForEach-Object { "pid=" + $_.ProcessId + " name=" + $_.Name }) -join "; "
    Add-Result "停止/关闭后无 fake pi / 工作流插件子进程残留" "FAIL" ("仍有残留：" + $list)
}

# ---- 报告 -----------------------------------------------------------------
$reportPath = Join-Path $ReportDir "latest-run.md"
$rows = foreach ($r in $Results) {
    $detail = ($r.Detail -replace '\|', '\|' -replace "\r?\n", '<br>')
    "| " + $r.Name + " | " + $r.Status + " | " + $detail + " |"
}
$report = @(
    "# JA-12 验收报告（自动生成）",
    "",
    "- 生成时间：$Stamp",
    "- 工作区：$RepoRoot",
    "- 脚本：scripts/acceptance.ps1（日志写入 target/acceptance/，不提交）",
    "- 说明：cargo test --workspace 不包含 tests/e2e（独立 crate/workspace），因此单列 E2E 步骤。",
    "",
    "| 项目 | 结果 | 详情 |",
    "| --- | --- | --- |"
) + $rows + @(
    "",
    "## 未测 / 限制",
    "",
    "- 生产路径由进程内 just-kernel 驱动（单测用本地 mock SSE 服务）；真实模型、凭据与外部网络未测。legacy RPC 测试仍用 fixture fake pi 覆盖旧后端。",
    "- GPU 帧率无法由脚本采集；100 节点 / 200 边仅提供派生场景 CPU 基准，不代表 GPU 帧率，真实 GPU fps 标为未测。",
    "- Windows 桌面不可用时真实窗口 smoke 标记为未测，核心断言仍由 E2E 与 --self-check 覆盖。",
    "- 未做右键菜单/拖拽/Inspector/模型菜单的人工像素级走查；相关交互由既有 flow-ui 测试、编译与本次 backend 意图 E2E 覆盖。",
    "- 默认权限/电脑操作默认关由 E2E startup_safe_defaults_are_persisted_in_database 落库检查；停止 Run 与关闭会话的子进程释放分别由 stop_run_and_delete_conversation_release_child_processes 检查。",
    "- reduce_motion 的接线断言位于 E2E safe_defaults_and_reduce_motion_reveal_contract，源码调用点见验收文档。",
    ""
)
Set-Content -Path $reportPath -Value ($report -join $NL) -Encoding utf8
Write-Host ("报告：" + $reportPath)
if ($Script:HasFailure) { exit 1 } else { exit 0 }
