# WSM guest 硬件级键鼠输入工具（通过 QMP input-send-event 绕过 macOS TCC 限制）。
# 用法示例：
#   .\wsm-input.ps1 -Action drag -X 980 -Y 341 -X2 700 -Y2 300
#   .\wsm-input.ps1 -Action altclick -X 831 -Y 434
#   .\wsm-input.ps1 -Action key -Qcode w -Mods meta_l
#   .\wsm-input.ps1 -Action type -Text 'Passw0rd'
#   .\wsm-input.ps1 -Action events -EventsJson '[{"type":"key",...}]'
param(
    [ValidateSet('events', 'move', 'click', 'altclick', 'drag', 'key', 'type')][string]$Action = 'events',
    [string]$EventsJson = '',
    [string]$Text = '',
    [double]$X = 0,
    [double]$Y = 0,
    [double]$X2 = 0,
    [double]$Y2 = 0,
    [string]$Qcode = '',
    [string[]]$Mods = @(),
    [int]$Steps = 8,
    [int]$StepDelayMs = 40,
    [string]$QmpSocket = 'C:\macos\WSM\runtime\reims-ctl\vms\wsm-default\qmp.sock',
    [double]$DisplayWidth = 1920,
    [double]$DisplayHeight = 1080
)

$ErrorActionPreference = 'Stop'
$ep = [System.Net.Sockets.UnixDomainSocketEndPoint]::new($QmpSocket)
$sock = [System.Net.Sockets.Socket]::new(
    [System.Net.Sockets.AddressFamily]::Unix,
    [System.Net.Sockets.SocketType]::Stream,
    [System.Net.Sockets.ProtocolType]::Unspecified
)
$sock.Connect($ep)
$stream = [System.Net.Sockets.NetworkStream]::new($sock)
$reader = [System.IO.StreamReader]::new($stream)
$writer = [System.IO.StreamWriter]::new($stream)
$writer.AutoFlush = $true
$null = $reader.ReadLine()
$writer.WriteLine('{"execute":"qmp_capabilities"}')
$null = $reader.ReadLine()

# 发送一组 QMP 输入事件，遇到 QEMU 错误立即抛出。
function Send-Events([string]$ev) {
    $writer.WriteLine('{"execute":"input-send-event","arguments":{"events":' + $ev + '}}')
    $resp = $reader.ReadLine()
    if ($resp -match '"error"') { throw "QMP error: $resp" }
}

# 屏幕像素 x 换算成 usb-tablet 绝对坐标（QEMU 范围 0..32767）。
function Convert-X([double]$v) { [int][Math]::Round($v * 32767 / $DisplayWidth) }

# 屏幕像素 y 换算成 usb-tablet 绝对坐标。
function Convert-Y([double]$v) { [int][Math]::Round($v * 32767 / $DisplayHeight) }

# 构造绝对指针移动事件。
function New-AbsEvents([double]$x, [double]$y) {
    return '[{"type":"abs","data":{"axis":"x","value":' + (Convert-X $x) +
        '}},{"type":"abs","data":{"axis":"y","value":' + (Convert-Y $y) + '}}]'
}

# 构造左键按下/抬起事件。
function New-ButtonEvents([bool]$down) {
    $d = if ($down) { 'true' } else { 'false' }
    return '[{"type":"btn","data":{"down":' + $d + ',"button":"left"}}]'
}

# 构造 qcode 按键按下/抬起事件。
function New-KeyEvents([string]$code, [bool]$down) {
    $d = if ($down) { 'true' } else { 'false' }
    return '[{"type":"key","data":{"down":' + $d +
        ',"key":{"type":"qcode","data":"' + $code + '"}}}]'
}

# 把 ASCII 字符映射成 QEMU qcode；大写通过 shift_l 修饰键输入。
function Convert-CharToQcode([char]$ch) {
    if ($ch -ge 'a' -and $ch -le 'z') { return [pscustomobject]@{ Code = "$ch"; Shift = $false } }
    if ($ch -ge 'A' -and $ch -le 'Z') { return [pscustomobject]@{ Code = "$([char]::ToLowerInvariant($ch))"; Shift = $true } }
    if ($ch -ge '0' -and $ch -le '9') { return [pscustomobject]@{ Code = "$ch"; Shift = $false } }
    $symbols = @{
        ' ' = 'spc'; '-' = 'minus'; '=' = 'equal'; '.' = 'dot'; ',' = 'comma';
        '/' = 'slash'; ':' = 'colon'; ';' = 'semicolon'
    }
    if ($symbols.ContainsKey("$ch")) { return [pscustomobject]@{ Code = $symbols["$ch"]; Shift = $false } }
    throw "不支持输入字符: $ch"
}

switch ($Action) {
    'events' { Send-Events $EventsJson }
    'move'   { Send-Events (New-AbsEvents $X $Y) }
    'click'  {
        Send-Events (New-AbsEvents $X $Y)
        Start-Sleep -Milliseconds 60
        Send-Events (New-ButtonEvents $true)
        Start-Sleep -Milliseconds 60
        Send-Events (New-ButtonEvents $false)
    }
    # 按住修饰键（默认 Option）再点击，用于 macOS 绿按钮「最大化 / 还原」。
    'altclick' {
        $modList = if ($Mods.Count -gt 0) { $Mods } else { @('alt') }
        foreach ($m in $modList) { Send-Events (New-KeyEvents $m $true) }
        Start-Sleep -Milliseconds 60
        Send-Events (New-AbsEvents $X $Y)
        Start-Sleep -Milliseconds 60
        Send-Events (New-ButtonEvents $true)
        Start-Sleep -Milliseconds 60
        Send-Events (New-ButtonEvents $false)
        Start-Sleep -Milliseconds 60
        foreach ($m in $modList) { Send-Events (New-KeyEvents $m $false) }
    }
    'drag'   {
        Send-Events (New-AbsEvents $X $Y)
        Start-Sleep -Milliseconds 80
        Send-Events (New-ButtonEvents $true)
        Start-Sleep -Milliseconds 80
        for ($i = 1; $i -le $Steps; $i++) {
            $nx = $X + ($X2 - $X) * $i / $Steps
            $ny = $Y + ($Y2 - $Y) * $i / $Steps
            Send-Events (New-AbsEvents $nx $ny)
            Start-Sleep -Milliseconds $StepDelayMs
        }
        Send-Events (New-ButtonEvents $false)
    }
    'key'    {
        foreach ($m in $Mods) { Send-Events (New-KeyEvents $m $true) }
        Start-Sleep -Milliseconds 40
        Send-Events (New-KeyEvents $Qcode $true)
        Start-Sleep -Milliseconds 60
        Send-Events (New-KeyEvents $Qcode $false)
        Start-Sleep -Milliseconds 40
        foreach ($m in $Mods) { Send-Events (New-KeyEvents $m $false) }
    }
    'type'   {
        foreach ($ch in $Text.ToCharArray()) {
            $map = Convert-CharToQcode $ch
            if ($map.Shift) { Send-Events (New-KeyEvents 'shift' $true); Start-Sleep -Milliseconds 25 }
            Send-Events (New-KeyEvents $map.Code $true)
            Start-Sleep -Milliseconds 35
            Send-Events (New-KeyEvents $map.Code $false)
            if ($map.Shift) { Start-Sleep -Milliseconds 25; Send-Events (New-KeyEvents 'shift' $false) }
            Start-Sleep -Milliseconds 25
        }
    }
}
Write-Output 'OK'
$writer.Close(); $reader.Close(); $sock.Close()
