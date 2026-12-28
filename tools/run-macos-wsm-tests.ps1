# WSM macOS 真机一键回归（宿主 Windows 侧运行，PowerShell 7+）。
# 自动完成：检查/启动 VM -> 关闭空闲自动关机 -> 同步探针源码 -> 编译 ->
# 自动探针 M1-M22 断言 -> QMP 硬件键鼠驱动单窗口交互探针 M4/M6/M12 -> 截图与报告。
#
# 用法：
#   .\tools\run-macos-wsm-tests.ps1                         # 自动 + 交互全套
#   .\tools\run-macos-wsm-tests.ps1 -Mode auto              # 仅自动探针
#   .\tools\run-macos-wsm-tests.ps1 -Mode interactive       # 仅 QMP 交互探针
#   .\tools\run-macos-wsm-tests.ps1 -Mode check             # 仅解析上次结果
#   .\tools\run-macos-wsm-tests.ps1 -SyncProbe -Screenshot  # 同步最新探针源码并截图
param(
    [ValidateSet('all', 'auto', 'interactive', 'check')][string]$Mode = 'all',
    [string]$WsmRoot = 'C:\macos\WSM',
    [int]$SshPort = 52222,
    [string]$SshKey = 'C:\macos\WSM\runtime\config\guest\id_ed25519',
    [string]$GuestSource = '~/rgpui-test',
    [string]$OutputDir = 'C:\code\rgpui-macos-test\tools\wsm-test-results',
    [switch]$SyncProbe,
    [switch]$SkipBuild,
    [switch]$Screenshot,
    [int]$StartTimeoutSec = 90
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$env:WSM_ROOT = $WsmRoot

$WsmExe = Join-Path $WsmRoot 'bin\wsm.exe'
$InputScript = Join-Path $PSScriptRoot 'wsm-input.ps1'
$ApiBase = 'http://127.0.0.1:17421/api'
$AutoLog = Join-Path $OutputDir 'auto-probe.txt'
$InteractiveLog = Join-Path $OutputDir 'interactive-probe.txt'
$ReportPath = Join-Path $OutputDir 'report.md'
$Results = [System.Collections.Generic.List[object]]::new()

# 记录一条断言结果并即时打印到控制台。
function Add-Result([string]$Status, [string]$Name, [string]$Detail) {
    $Results.Add([pscustomobject]@{ Status = $Status; Name = $Name; Detail = $Detail })
    $color = switch ($Status) {
        'PASS' { 'Green' }
        'FAIL' { 'Red' }
        'WARN' { 'Yellow' }
        'SKIP' { 'DarkGray' }
        default { 'Gray' }
    }
    Write-Host ("[{0}] {1} - {2}" -f $Status, $Name, $Detail) -ForegroundColor $color
}

# 断言文本包含指定子串（区分大小写）。
function Assert-Contains([string]$Text, [string]$Name, [string]$Needle) {
    if ($Text.Contains($Needle)) {
        Add-Result 'PASS' $Name $Needle
    } else {
        Add-Result 'FAIL' $Name ("未找到: {0}" -f $Needle)
    }
}

# 断言文本满足正则。
function Assert-Match([string]$Text, [string]$Name, [string]$Pattern) {
    if ($Text -match $Pattern) {
        Add-Result 'PASS' $Name $Matches[0]
    } else {
        Add-Result 'FAIL' $Name ("未匹配: {0}" -f $Pattern)
    }
}

# 轮询等待条件成立，超时返回 $false。
function Wait-ForCondition([scriptblock]$Condition, [int]$TimeoutMs, [int]$IntervalMs = 350) {
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (& $Condition) { return $true }
        Start-Sleep -Milliseconds $IntervalMs
    }
    return $false
}

# 通过 SSH 在 guest 执行命令；返回标准输出，非零退出码直接抛异常。
function Invoke-Guest([string]$Command, [switch]$AllowFailure) {
    $args = @('-i', $SshKey, '-p', "$SshPort", '-o', 'StrictHostKeyChecking=no', '-o', 'BatchMode=yes', 'wsm@127.0.0.1', $Command)
    $out = & ssh @args 2>&1
    $rc = $LASTEXITCODE
    $text = ($out | ForEach-Object { "$_" }) -join "`n"
    if ($rc -ne 0 -and -not $AllowFailure) {
        throw "guest 命令失败 (exit=$rc): $Command`n$text"
    }
    return [pscustomobject]@{ ExitCode = $rc; Output = $text }
}

# 把宿主 UTF-8 文件同步到 guest（统一 LF，避免 CRLF 差异）。
function Sync-File([string]$LocalPath, [string]$RemotePath) {
    $text = (Get-Content -Raw -Encoding utf8 $LocalPath) -replace "`r`n", "`n"
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($text)
    $args = @('-i', $SshKey, '-p', "$SshPort", '-o', 'StrictHostKeyChecking=no', '-o', 'BatchMode=yes', 'wsm@127.0.0.1', "cat > $RemotePath")
    $bytes | & ssh @args
    if ($LASTEXITCODE -ne 0) { throw "同步失败: $LocalPath -> $RemotePath" }
    Write-Host "已同步 $RemotePath"
}

# 确保 WSM VM 处于 ready，并关闭空闲自动关机。
function Ensure-VmReady {
    try {
        $status = Invoke-RestMethod -Uri "$ApiBase/vm/status" -TimeoutSec 5
    } catch {
        throw "无法连接 WSM API ($ApiBase/vm/status)，请先启动 wsmd.exe：$_"
    }
    if ($status.state -ne 'ready') {
        Write-Host "VM 当前状态 $($status.state)，正在启动..." -ForegroundColor Yellow
        $null = Invoke-RestMethod -Uri "$ApiBase/vm/start" -Method Post -TimeoutSec 20
        $ok = Wait-ForCondition {
            try { (Invoke-RestMethod -Uri "$ApiBase/vm/status" -TimeoutSec 5).state -eq 'ready' } catch { $false }
        } ($StartTimeoutSec * 1000) 2000
        if (-not $ok) { throw "VM 在 $StartTimeoutSec 秒内未进入 ready" }
        $status = Invoke-RestMethod -Uri "$ApiBase/vm/status" -TimeoutSec 5
    }
    Add-Result 'PASS' 'vm_ready' ("state={0} qmp={1} guest={2}" -f $status.state, $status.qmp_reachable, $status.guest_connected)

    # WSM 0.2.9 的 idle-shutdown 只接受裸文本 off，JSON 会被拒绝。
    $null = Invoke-WebRequest -Uri "$ApiBase/settings/idle-shutdown" -Method Post -Body 'off' -ContentType 'text/plain' -TimeoutSec 10
    Add-Result 'PASS' 'idle_shutdown' 'off'
}

# 从 guest 拉取探针日志并保存到结果目录。
function Fetch-GuestLog([string]$RemotePath, [string]$LocalPath) {
    $res = Invoke-Guest "cat $RemotePath" -AllowFailure
    [System.IO.File]::WriteAllText($LocalPath, $res.Output, [System.Text.UTF8Encoding]::new($false))
    return $res.Output
}

# 校验自动探针日志与退出码。
function Test-AutoProbe([string]$Text, [int]$ExitCode) {
    Add-Result $(if ($ExitCode -eq 0) { 'PASS' } else { 'FAIL' }) 'auto_exit_code' "$ExitCode"
    if ($Text -match 'panic|null reference produced|SIGSEGV|abort') {
        Add-Result 'FAIL' 'auto_no_crash' '日志中出现 panic / SIGSEGV'
    } else {
        Add-Result 'PASS' 'auto_no_crash' '无崩溃关键字'
    }

    Assert-Contains $Text 'M1_text_system' 'm1_text_system=font-kit-enabled'
    Assert-Contains $Text 'M2_set_tray' 'm2_set_tray=called'
    Assert-Contains $Text 'M3_signature' 'm3_reopen_signature=return=c arg3=Some(B) args=4'
    Assert-Contains $Text 'M3_reopen_callback' 'm3_reopen_callback=fired'
    Assert-Contains $Text 'M3_reopen_return' 'm3_reopen_return=0'
    Assert-Match $Text 'M4_focused_api' 'm4_focused_(before|after)='
    Assert-Match $Text 'M5_permissions' 'm5_permission_Accessibility='
    Assert-Match $Text 'M5_permissions' 'm5_permission_ScreenCapture='
    Assert-Match $Text 'M5_permissions' 'm5_permission_InputMonitoring='
    Assert-Contains $Text 'M7_nested_should_close' 'm7_nested_should_close=0'
    Assert-Contains $Text 'M7_nested_calls' 'm7_nested_calls=1'
    Assert-Contains $Text 'M7_window_still_open' 'm7_window_still_open=true'
    Assert-Contains $Text 'M8_passthrough_initial' 'm8_ignores_mouse_events_initial=true'
    Assert-Contains $Text 'M8_passthrough_runtime' 'm8_ignores_mouse_events_after_false=false'
    # set_position 异步生效，1.2 秒后的 m9_bounds_after_delay 才是最终坐标；
    # 修复前这里会落到 y=660（1080-420），即 y 翻转。
    Assert-Match $Text 'M9_y_not_flipped' 'm9_bounds_after_delay=Windowed\(Bounds \{ origin: Point \{ x: 770px, y: 420px \}'
    Assert-Contains $Text 'M10_attention' 'm10_request_attention=called'
    Assert-Contains $Text 'M11_is_maximized' 'm11_is_maximized_after_zoom=true'
    Assert-Contains $Text 'M11_bounds' 'm11_bounds_after_zoom=Maximized('
    Assert-Contains $Text 'M12_button_layout' 'm12_button_layout=Some(WindowButtonLayout { left: [Some(Close), Some(Minimize), Some(Maximize)]'
    Assert-Contains $Text 'M13_active_after' 'm13_active_window_after=true'
    Assert-Contains $Text 'M15_auto_launch' 'm15_auto_launch=false'
    Assert-Contains $Text 'M17_input_removed' 'm17_input_window_removed=called'
    Assert-Contains $Text 'M18_gpu_specs' 'm18_gpu_specs=Some('
    Assert-Contains $Text 'M19_select_next_tab' 'm19_select_next_tab=sent'
    Assert-Contains $Text 'M20_tray_icon_bounds' 'm20_tray_icon_bounds=Some('
    Assert-Contains $Text 'M20_after_bounds' 'm20_after_tray_icon_bounds'
    Assert-Match $Text 'M21_displays' 'm21_display_count=[1-9]'
    Assert-Contains $Text 'M22_network_status' 'm22_network_status=Connected'
    Assert-Contains $Text 'auto_quit' 'after_quit'

    if ($Text -match 'm14_show_notification=skipped_env_not_set') {
        Add-Result 'SKIP' 'M14_notification' '未设 RGPUI_PROBE_NOTIFICATION=1；需 .app bundle 包装探针并允许通知（见 §13.1）'
    } elseif ($Text -match 'm14_show_notification=Ok') {
        Add-Result 'PASS' 'M14_notification' 'Ok(())'
    } elseif ($Text -match 'm14_show_notification=(.*)') {
        Add-Result 'WARN' 'M14_notification' $Matches[1]
    }
    if ($Text -match 'm16_screen_capture_sources=(.*)') {
        $sources = $Matches[1]
        $stream = if ($Text -match 'm16_stream_result=(.*)') { $Matches[1] } else { 'missing' }
        if ($sources -match '^ok ' -and $stream -match '^started frames=[1-9]') {
            Add-Result 'PASS' 'M16_screen_capture' "$sources | $stream"
        } elseif ($sources -match 'compiled without') {
            Add-Result 'WARN' 'M16_screen_capture' "$sources（guest 缺 scap 离线缓存）"
        } else {
            Add-Result 'WARN' 'M16_screen_capture' "$sources | $stream"
        }
    }
    if ($Text -match 'm5_permission_Accessibility=Denied') {
        Add-Result 'WARN' 'M5_TCC_note' '辅助功能未授权：需在 guest 系统设置勾选 终端 与 sshd-keygen-wrapper'
    } elseif ($Text -match 'm5_permission_Accessibility=Granted') {
        Add-Result 'PASS' 'M5_Accessibility' 'Granted'
    }
}

# 从 manual_state 行解析窗口左上角坐标（rgpui 左上原点、px）。
function Get-WindowOrigin([string]$Text) {
    $m = [regex]::Match($Text, 'bounds=Windowed\(Bounds \{ origin: Point \{ x: (\d+)px, y: (\d+)px \}')
    if (-not $m.Success) { return $null }
    return [pscustomobject]@{ X = [int]$m.Groups[1].Value; Y = [int]$m.Groups[2].Value }
}

# 从 guest 读取交互探针最新的 manual_state 行。
function Get-GuestManualState {
    $res = Invoke-Guest "grep '^PROBE manual_state=' /tmp/rgpui-macos-probe.txt | tail -1" -AllowFailure
    return $res.Output.Trim()
}

# 校验交互探针日志与退出码（QMP 实测 M4 / M6 / M12）。
function Test-InteractiveProbe([string]$Text, [int]$ExitCode) {
    Add-Result $(if ($ExitCode -eq 0) { 'PASS' } else { 'FAIL' }) 'interactive_exit_code' "$ExitCode"
    Assert-Contains $Text 'M4_window_title' 'window_title: "rgpui 手动验收"'
    Assert-Contains $Text 'interactive_ready' 'interactive_mode=ready'
    Assert-Contains $Text 'interactive_clean_close' 'interactive_mode=all_windows_closed'
    if ($Text -match 'm12_button_layout_changed count=(\d+)') {
        Add-Result 'PASS' 'M12_button_layout_changed' "回调触发 $($Matches[1]) 次"
    } else {
        Add-Result 'WARN' 'M12_button_layout_changed' '未见全屏切换回调（需按 §13.2 点绿按钮实测）'
    }
    if ($Text -match 'panic|null reference produced|SIGSEGV|abort') {
        Add-Result 'FAIL' 'interactive_no_crash' '日志中出现 panic / SIGSEGV'
    } else {
        Add-Result 'PASS' 'interactive_no_crash' '无崩溃关键字'
    }
}

# 运行自动探针（不带 RGPUI_PROBE_INTERACTIVE）。
function Run-Auto {
    Write-Host "`n=== 自动探针 M1-M22 ===" -ForegroundColor Cyan
    $cmd = "unset RGPUI_PROBE_INTERACTIVE; `$HOME/rgpui/target/debug/macos_probe > /tmp/rgpui-auto-stdout.txt 2>&1; echo EXIT=`$?; cat /tmp/rgpui-macos-probe.txt"
    $res = Invoke-Guest $cmd
    $text = Fetch-GuestLog '/tmp/rgpui-macos-probe.txt' $AutoLog
    $codeLine = [regex]::Match($res.Output, 'EXIT=(\d+)')
    $exitCode = if ($codeLine.Success) { [int]$codeLine.Groups[1].Value } else { $res.ExitCode }
    Test-AutoProbe $text $exitCode
}

# 启动 guest 交互探针进程（不 detach，随 SSH 会话结束）。
function Start-InteractiveProcess {
    $guestCmd = 'RGPUI_PROBE_INTERACTIVE=1 $HOME/rgpui/target/debug/macos_probe > /tmp/rgpui-interactive-stdout.txt 2>&1; echo INTERACTIVE_RC=$?'
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = 'ssh'
    $psi.Arguments = "-i `"$SshKey`" -p $SshPort -o StrictHostKeyChecking=no -o BatchMode=yes wsm@127.0.0.1 `"$guestCmd`""
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    return [System.Diagnostics.Process]::Start($psi)
}

# 用 QMP 硬件键鼠驱动单窗口交互探针，覆盖 M4 / M6 / M12 后点红按钮正常退出。
function Run-Interactive {
    Write-Host "`n=== QMP 交互探针 M4 / M6 / M12 ===" -ForegroundColor Cyan
    # 清理可能残留的旧探针与旧日志，避免多窗口混淆和读到上一轮状态。
    $null = Invoke-Guest 'pkill -TERM -f macos_probe 2>/dev/null || true; rm -f /tmp/rgpui-macos-probe.txt' -AllowFailure
    $proc = Start-InteractiveProcess
    try {
        $ready = Wait-ForCondition {
            $s = (Invoke-Guest 'cat /tmp/rgpui-macos-probe.txt' -AllowFailure).Output
            $s.Contains('interactive_mode=ready') -and $s.Contains('manual_state=')
        } 20000
        if (-not $ready) { throw '交互探针 20 秒内未就绪' }
        $state = Get-GuestManualState
        $origin = Get-WindowOrigin $state
        if ($null -eq $origin) { throw "无法解析初始窗口坐标: $state" }
        Add-Result 'PASS' 'interactive_ready' "初始窗口 origin=($($origin.X),$($origin.Y))"

        # M6：标题栏拖动 (-120, -60)。首次按下会同时激活窗口并让 AX 聚焦信息生效。
        $titleX = $origin.X + 210
        $titleY = $origin.Y + 14
        $dragX = $titleX - 120
        $dragY = $titleY - 60
        & $InputScript -Action drag -X $titleX -Y $titleY -X2 $dragX -Y2 $dragY | Out-Null
        $targetX = $origin.X - 120
        $targetY = $origin.Y - 60
        $m6 = Wait-ForCondition {
            $o = Get-WindowOrigin (Get-GuestManualState)
            $null -ne $o -and [Math]::Abs($o.X - $targetX) -le 4 -and [Math]::Abs($o.Y - $targetY) -le 4
        } 6000
        $actual = Get-WindowOrigin (Get-GuestManualState)
        Add-Result $(if ($m6) { 'PASS' } else { 'FAIL' }) 'M6_titlebar_drag' ("期望 ({0},{1}) 实际 ({2},{3})" -f $targetX, $targetY, $actual.X, $actual.Y)
        # 后续按钮坐标以实测原点为准（QMP 绝对坐标换算有 1px 取整误差）。
        $expectX = if ($null -ne $actual) { $actual.X } else { $targetX }
        $expectY = if ($null -ne $actual) { $actual.Y } else { $targetY }

        # M4：拖动激活后读 focused.window_title，需辅助功能授权。
        $m4 = Wait-ForCondition {
            (Get-GuestManualState) -match 'window_title: "rgpui 手动验收"'
        } 6000
        Add-Result $(if ($m4) { 'PASS' } else { 'FAIL' }) 'M4_focused_title' '点击/拖动后 focused.window_title'

        # M12：Option + 点绿按钮最大化（保留标题栏），再还原。
        $greenX = $expectX + 61
        $greenY = $expectY + 15
        & $InputScript -Action altclick -X $greenX -Y $greenY | Out-Null
        $max = Wait-ForCondition {
            $s = Get-GuestManualState
            $s -match 'bounds=Maximized' -and $s -match 'maximized=true'
        } 6000
        Add-Result $(if ($max) { 'PASS' } else { 'FAIL' }) 'M12_maximize' 'Alt+绿按钮 -> Maximized 且 maximized=true'

        & $InputScript -Action altclick -X 61 -Y 46 | Out-Null
        $restore = Wait-ForCondition {
            $s = Get-GuestManualState
            $s -match ("bounds=Windowed\(Bounds \{ origin: Point \{ x: " + $expectX + "px, y: " + $expectY + "px \}") -and $s -match 'maximized=false'
        } 6000
        Add-Result $(if ($restore) { 'PASS' } else { 'FAIL' }) 'M12_restore' 'Alt+绿按钮 -> 还原到原 Windowed 坐标'

        # 点红按钮关闭窗口，探针自动退出（避免 pkill / 强杀）。
        & $InputScript -Action click -X ($expectX + 20) -Y ($expectY + 15) | Out-Null
        $closed = Wait-ForCondition {
            (Invoke-Guest 'cat /tmp/rgpui-macos-probe.txt' -AllowFailure).Output.Contains('interactive_mode=all_windows_closed')
        } 8000
        $proc.WaitForExit(8000) | Out-Null
        Add-Result $(if ($closed -and $proc.HasExited -and $proc.ExitCode -eq 0) { 'PASS' } else { 'FAIL' }) 'interactive_close' ("closed={0} exit={1}" -f $closed, $(if ($proc.HasExited) { $proc.ExitCode } else { 'timeout' }))
    } finally {
        if (-not $proc.HasExited) {
            $proc.Kill()
            $null = Invoke-Guest 'pkill -TERM -f macos_probe 2>/dev/null || true' -AllowFailure
        }
    }
    $text = Fetch-GuestLog '/tmp/rgpui-macos-probe.txt' $InteractiveLog
    Test-InteractiveProbe $text $(if ($proc.HasExited) { $proc.ExitCode } else { -1 })
}

# 通过 WSM QMP 抓取 guest 屏幕（960x540 BMP，可直接查看或用 ffmpeg 转 PNG）。
function Save-Screenshot {
    if (-not (Test-Path $WsmExe)) {
        Add-Result 'WARN' 'screenshot' "未找到 $WsmExe"
        return
    }
    $bmp = Join-Path $OutputDir 'screen.bmp'
    $null = & $WsmExe qmp-dump $bmp 2>&1
    if (Test-Path $bmp) {
        Add-Result 'PASS' 'screenshot' $bmp
    } else {
        Add-Result 'WARN' 'screenshot' 'qmp-dump 未生成 BMP'
    }
}

# 写出 Markdown 报告并输出汇总。
function Write-Report {
    $pass = @($Results | Where-Object Status -eq 'PASS').Count
    $fail = @($Results | Where-Object Status -eq 'FAIL').Count
    $warn = @($Results | Where-Object Status -eq 'WARN').Count
    $skip = @($Results | Where-Object Status -eq 'SKIP').Count
    $lines = [System.Collections.Generic.List[string]]::new()
    $lines.Add('# WSM macOS 真机自动回归报告')
    $lines.Add('')
    $lines.Add("- 时间: $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss')")
    $lines.Add("- 模式: $Mode")
    $lines.Add("- 结果: PASS $pass / FAIL $fail / WARN $warn / SKIP $skip")
    $lines.Add("- 日志: $AutoLog , $InteractiveLog")
    $lines.Add('')
    $lines.Add('| 状态 | 检查项 | 说明 |')
    $lines.Add('|---|---|---|')
    foreach ($r in $Results) {
        $d = $r.Detail -replace '\|', '\|'
        $lines.Add("| $($r.Status) | $($r.Name) | $d |")
    }
    [System.IO.File]::WriteAllLines($ReportPath, $lines, [System.Text.UTF8Encoding]::new($false))
    Write-Host "`n=== 汇总: PASS $pass / FAIL $fail / WARN $warn / SKIP $skip ===" -ForegroundColor Cyan
    Write-Host "报告: $ReportPath"
    if ($fail -gt 0) { exit 1 }
}

New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null

if ($Mode -eq 'check') {
    if (Test-Path $AutoLog) { Test-AutoProbe (Get-Content -Raw -Encoding utf8 $AutoLog) 0 }
    if (Test-Path $InteractiveLog) { Test-InteractiveProbe (Get-Content -Raw -Encoding utf8 $InteractiveLog) 0 }
    Write-Report
    return
}

Ensure-VmReady

if ($SyncProbe) {
    Sync-File (Join-Path $PSScriptRoot 'macos-probe\Cargo.toml') "$GuestSource/tools/macos-probe/Cargo.toml"
    Sync-File (Join-Path $PSScriptRoot 'macos-probe\src\main.rs') "$GuestSource/tools/macos-probe/src/main.rs"
}
if (-not $SkipBuild) {
    Write-Host "`n=== 编译 guest 探针 ===" -ForegroundColor Cyan
    $null = Invoke-Guest "cd $GuestSource/tools/macos-probe && CARGO_TARGET_DIR=`$HOME/rgpui/target cargo build --offline 2>&1 | tail -3"
    Add-Result 'PASS' 'probe_build' 'cargo build --offline'
}

if ($Mode -in @('all', 'auto')) { Run-Auto }
if ($Mode -in @('all', 'interactive')) { Run-Interactive }
if ($Screenshot) { Save-Screenshot }
Write-Report
