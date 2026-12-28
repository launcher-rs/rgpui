# M12 / M14 / M16 专项实测脚本（宿主 PowerShell 7 一键运行）。
# 用法：
#   .\tools\run-macos-wsm-manual-checks.ps1              # 跑 M14 + M16 + M12
#   .\tools\run-macos-wsm-manual-checks.ps1 -Only M14    # 只跑单项（M14/M16/M12）
param(
    [ValidateSet('all', 'M14', 'M16', 'M12')][string]$Only = 'all',
    [int]$SshPort = 52222,
    [string]$SshKey = 'C:\macos\WSM\runtime\config\guest\id_ed25519',
    [string]$OutputDir = 'C:\code\rgpui-macos-test\tools\wsm-test-results'
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$InputScript = Join-Path $PSScriptRoot 'wsm-input.ps1'
$LogPath = Join-Path $OutputDir 'manual-checks.log'
New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null

# 通过 SSH 在 guest 执行命令。
function Invoke-Guest([string]$Command, [switch]$AllowFailure) {
    $args = @('-i', $SshKey, '-p', "$SshPort", '-o', 'StrictHostKeyChecking=no', '-o', 'BatchMode=yes', 'wsm@127.0.0.1', $Command)
    $out = & ssh @args 2>&1
    $rc = $LASTEXITCODE
    $text = ($out | ForEach-Object { "$_" }) -join "`n"
    if ($rc -ne 0 -and -not $AllowFailure) { throw "guest 命令失败 (exit=$rc): $Command`n$text" }
    return [pscustomobject]@{ ExitCode = $rc; Output = $text }
}

# 轮询条件，超时返回 $false。
function Wait-ForCondition([scriptblock]$Condition, [int]$TimeoutMs, [int]$IntervalMs = 300) {
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    while ([DateTime]::UtcNow -lt $deadline) {
        if (& $Condition) { return $true }
        Start-Sleep -Milliseconds $IntervalMs
    }
    return $false
}

# 打印一条结果并把 guest 日志追加到本地汇总文件。
function Add-Result([string]$Status, [string]$Name, [string]$Detail) {
    $color = switch ($Status) { 'PASS' { 'Green' } 'FAIL' { 'Red' } default { 'Yellow' } }
    Write-Host ("[{0}] {1} - {2}" -f $Status, $Name, $Detail) -ForegroundColor $color
    [System.IO.File]::AppendAllText($LogPath, ("[{0}] {1} - {2}`n" -f $Status, $Name, $Detail), [System.Text.UTF8Encoding]::new($false))
}

[System.IO.File]::WriteAllText($LogPath, "=== $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') ===`n", [System.Text.UTF8Encoding]::new($false))

# M14：用 .app bundle 包装探针，避免命令行进程 UNUserNotificationCenter SIGSEGV。
function Run-M14 {
    Write-Host '`n=== M14 原生通知（.app bundle）===' -ForegroundColor Cyan
    $guestCmd = @'
mkdir -p ~/rgpui-probe.app/Contents/MacOS
cat > ~/rgpui-probe.app/Contents/Info.plist << 'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.rgpui.macos-probe</string>
<key>CFBundleExecutable</key><string>macos_probe</string>
<key>CFBundleName</key><string>rgpui-probe</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
EOF
cp $HOME/rgpui/target/debug/macos_probe ~/rgpui-probe.app/Contents/MacOS/macos_probe
open ~/rgpui-probe.app
rm -f /tmp/rgpui-macos-probe.txt
RGPUI_PROBE_NOTIFICATION=1 ~/rgpui-probe.app/Contents/MacOS/macos_probe >/tmp/rgpui-m14-stdout.txt 2>&1
echo PROBE_EXIT=$?
grep '^PROBE m14' /tmp/rgpui-macos-probe.txt
'@
    $res = Invoke-Guest $guestCmd
    [System.IO.File]::AppendAllText($LogPath, $res.Output, [System.Text.UTF8Encoding]::new($false))
    if ($res.Output -match 'm14_show_notification=Ok') {
        Add-Result 'PASS' 'M14_notification' 'Ok(())（通知横幅应出现在右上角）'
    } elseif ($res.Output -match 'm14_show_notification=(.*)') {
        Add-Result 'FAIL' 'M14_notification' ($Matches[1].Trim() + '（需在「系统设置 → 通知」允许 rgpui-probe）')
    } else {
        Add-Result 'FAIL' 'M14_notification' "未拿到 m14 日志`n$($res.Output)"
    }
}

# M16：屏幕捕获源枚举 + 1.5s 帧流统计。
function Run-M16 {
    Write-Host '`n=== M16 屏幕捕获源与帧流 ===' -ForegroundColor Cyan
    $res = Invoke-Guest 'rm -f /tmp/rgpui-macos-probe.txt; $HOME/rgpui/target/debug/macos_probe >/tmp/rgpui-m16-stdout.txt 2>&1; echo PROBE_EXIT=$?; grep -E "^PROBE (m5_permission_ScreenCapture|m16_)" /tmp/rgpui-macos-probe.txt'
    [System.IO.File]::AppendAllText($LogPath, $res.Output, [System.Text.UTF8Encoding]::new($false))
    if ($res.Output -match 'm16_screen_capture_sources=ok' -and $res.Output -match 'm16_stream_result=started frames=([1-9]\d*)') {
        Add-Result 'PASS' 'M16_screen_capture' "源枚举成功，帧流 $($Matches[1]) 帧"
        $res.Output -split "`n" | Where-Object { $_ -match '^PROBE ' } | ForEach-Object { Write-Host $_ }
    } else {
        $detail = (($res.Output -split "`n" | Where-Object { $_ -match '^PROBE (m5_permission_ScreenCapture|m16_)' }) -join ' | ')
        Add-Result 'FAIL' 'M16_screen_capture' $detail
    }
}

# M12：QMP 直接点绿按钮进入/退出全屏，核对 button_layout_changed 回调。
function Run-M12 {
    Write-Host '`n=== M12 全屏 button_layout_changed 回调 ===' -ForegroundColor Cyan
    $null = Invoke-Guest 'pkill -TERM -f macos_probe 2>/dev/null || true; rm -f /tmp/rgpui-macos-probe.txt' -AllowFailure
    $guestCmd = 'RGPUI_PROBE_INTERACTIVE=1 $HOME/rgpui/target/debug/macos_probe > /tmp/rgpui-interactive-stdout.txt 2>&1; echo INTERACTIVE_RC=$?'
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = 'ssh'
    $psi.Arguments = "-i `"$SshKey`" -p $SshPort -o StrictHostKeyChecking=no -o BatchMode=yes wsm@127.0.0.1 `"$guestCmd`""
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $proc = [System.Diagnostics.Process]::Start($psi)
    try {
        $ready = Wait-ForCondition {
            (Invoke-Guest 'cat /tmp/rgpui-macos-probe.txt' -AllowFailure).Output.Contains('interactive_mode=ready')
        } 20000
        if (-not $ready) { throw '交互探针未就绪' }
        $state = (Invoke-Guest "grep '^PROBE manual_state=' /tmp/rgpui-macos-probe.txt | tail -1" -AllowFailure).Output
        $m = [regex]::Match($state, 'origin: Point \{ x: (\d+)px, y: (\d+)px \}')
        if (-not $m.Success) { throw "无法解析初始窗口坐标: $state" }
        $x = [int]$m.Groups[1].Value; $y = [int]$m.Groups[2].Value

        # 拖动标题栏激活窗口并读取实测原点（QMP 有 1px 取整误差）。
        & $InputScript -Action drag -X ($x + 210) -Y ($y + 14) -X2 ($x + 90) -Y2 ($y - 46) | Out-Null
        $moved = Wait-ForCondition {
            $s = (Invoke-Guest "grep '^PROBE manual_state=' /tmp/rgpui-macos-probe.txt | tail -1" -AllowFailure).Output
            $mm = [regex]::Match($s, 'origin: Point \{ x: (\d+)px, y: (\d+)px \}')
            $mm.Success -and [Math]::Abs([int]$mm.Groups[1].Value - ($x - 120)) -le 4
        } 6000
        $state = (Invoke-Guest "grep '^PROBE manual_state=' /tmp/rgpui-macos-probe.txt | tail -1" -AllowFailure).Output
        $m = [regex]::Match($state, 'origin: Point \{ x: (\d+)px, y: (\d+)px \}')
        if ($m.Success) { $x = [int]$m.Groups[1].Value; $y = [int]$m.Groups[2].Value }

        # 直接点绿按钮进入原生全屏，探针 1.5s 后自动 toggleFullScreen: 还原。
        & $InputScript -Action click -X ($x + 61) -Y ($y + 15) | Out-Null
        $done = Wait-ForCondition {
            $s = (Invoke-Guest 'cat /tmp/rgpui-macos-probe.txt' -AllowFailure).Output
            ([regex]::Matches($s, 'm12_button_layout_changed count=')).Count -ge 2 -and $s.Contains('manual_fullscreen_auto_exit=sent')
        } 10000
        $log = (Invoke-Guest 'cat /tmp/rgpui-macos-probe.txt' -AllowFailure).Output
        [System.IO.File]::AppendAllText($LogPath, $log, [System.Text.UTF8Encoding]::new($false))
        $lines = $log -split "`n" | Where-Object { $_ -match 'm12_button_layout_changed|manual_fullscreen_auto_exit|m12_button_layout_observer' }
        $lines | ForEach-Object { Write-Host $_ }
        Add-Result $(if ($done) { 'PASS' } else { 'FAIL' }) 'M12_fullscreen_callback' ("回调次数={0} auto_exit={1}" -f ([regex]::Matches($log, 'm12_button_layout_changed count=')).Count, $log.Contains('manual_fullscreen_auto_exit=sent'))

        # 尝试点红按钮正常退出；全屏合成限制导致输入失效时清理进程。
        & $InputScript -Action click -X ($x + 20) -Y ($y + 15) | Out-Null
        $closed = Wait-ForCondition { $proc.HasExited } 3000
        if (-not $closed) {
            $null = Invoke-Guest 'pkill -TERM -f macos_probe 2>/dev/null || true' -AllowFailure
            $proc.WaitForExit(3000) | Out-Null
        }
        Add-Result $(if ($closed) { 'PASS' } else { 'WARN' }) 'M12_probe_exit' $(if ($closed) { '红按钮正常退出' } else { '全屏后输入失效，已 pkill 清理' })
    } finally {
        if (-not $proc.HasExited) { $proc.Kill() }
    }
}

switch ($Only) {
    'all' { Run-M14; Run-M16; Run-M12 }
    'M14' { Run-M14 }
    'M16' { Run-M16 }
    'M12' { Run-M12 }
}
Write-Host "`n完整日志: $LogPath" -ForegroundColor Cyan
