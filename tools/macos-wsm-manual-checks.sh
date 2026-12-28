#!/bin/bash
# M12 / M14 / M16 专项实测（macOS guest 内直接运行，无需 PowerShell）。
# 用法：
#   bash ~/rgpui-test/tools/macos-wsm-manual-checks.sh          # 依次跑 M14 + M16 + M12
#   bash ~/rgpui-test/tools/macos-wsm-manual-checks.sh m14      # 只跑单项
set -u
PROBE="$HOME/rgpui/target/debug/macos_probe"
LOG=/tmp/rgpui-macos-probe.txt
OUT=~/wsm-manual-checks.log
: > "$OUT"

say() { printf '%s\n' "$*" | tee -a "$OUT"; }
pass() { say "[PASS] $1 - $2"; }
fail() { say "[FAIL] $1 - $2"; }

run_m14() {
  say "=== M14 原生通知（.app bundle）==="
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
  cp "$PROBE" ~/rgpui-probe.app/Contents/MacOS/macos_probe
  codesign -s - --force ~/rgpui-probe.app 2>/dev/null || true
  open ~/rgpui-probe.app
  rm -f "$LOG"
  RGPUI_PROBE_NOTIFICATION=1 ~/rgpui-probe.app/Contents/MacOS/macos_probe >/tmp/rgpui-m14-stdout.txt 2>&1
  local rc=$?
  grep '^PROBE m14' "$LOG" | tee -a "$OUT"
  if grep -q 'm14_show_notification=Ok' "$LOG"; then
    pass M14_notification 'Ok(())'
  else
    fail M14_notification '需在「系统设置 → 通知」允许 rgpui-probe'
  fi
  if [ "$rc" -ne 0 ]; then
    say "[WARN] M14_probe_exit - rc=$rc（通知已入队，但 guest 未授权时 UNUserNotificationCenter 回调会崩溃）"
  fi
}

run_m16() {
  say "=== M16 屏幕捕获源与帧流 ==="
  rm -f "$LOG"
  "$PROBE" >/tmp/rgpui-m16-stdout.txt 2>&1
  grep -E '^PROBE (m5_permission_ScreenCapture|m16_)' "$LOG" | tee -a "$OUT"
  if grep -q 'm16_screen_capture_sources=ok ' "$LOG" && grep -Eq 'm16_stream_result=started frames=[1-9][0-9]*' "$LOG"; then
    pass M16_screen_capture '源枚举 + 帧流正常'
  else
    fail M16_screen_capture '需先在「屏幕与系统音频录制」勾选 终端 与 sshd-keygen-wrapper'
  fi
}

run_m12() {
  say "=== M12 全屏 button_layout_changed 回调 ==="
  pkill -TERM -f macos_probe 2>/dev/null || true
  rm -f "$LOG"
  RGPUI_PROBE_INTERACTIVE=1 "$PROBE" >/tmp/rgpui-i-stdout.txt 2>&1 &
  local pid=$!
  for _ in $(seq 1 60); do
    grep -q 'interactive_mode=ready' "$LOG" 2>/dev/null && break
    sleep 0.3
  done
  say '现在在 WsmManager 窗口里【直接点绿按钮】进入全屏（1.5 秒后自动还原），脚本自动等待回调...'
  for _ in $(seq 1 60); do
    local n
    n=$(grep -c 'm12_button_layout_changed count=' "$LOG" 2>/dev/null || true)
    if [ "${n:-0}" -ge 2 ]; then break; fi
    sleep 0.5
  done
  grep -E '^PROBE (m12_button_layout_changed|manual_fullscreen_auto_exit|interactive_mode=)' "$LOG" | tee -a "$OUT"
  n=$(grep -c 'm12_button_layout_changed count=' "$LOG" 2>/dev/null || true)
  if [ "${n:-0}" -ge 2 ]; then
    pass M12_fullscreen_callback "回调 $n 次"
  else
    fail M12_fullscreen_callback "仅 ${n:-0} 次（没点绿按钮或持锁死锁）"
  fi
  kill -TERM "$pid" 2>/dev/null || true
}

case "${1:-all}" in
  all)  run_m14; run_m16; run_m12 ;;
  m14)  run_m14 ;;
  m16)  run_m16 ;;
  m12)  run_m12 ;;
  *)    echo "用法: bash $0 [all|m14|m16|m12]"; exit 1 ;;
esac
say "完整日志: $OUT"
