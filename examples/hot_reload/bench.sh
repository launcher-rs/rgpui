#!/usr/bin/env bash
# rgpui 热更新收益基准测试
#
# 四组对照，全部是「touch 一个源文件触发重编译」，文件内容不变，可反复运行：
#   1. 传统-中：改 form_gallery.rs（853 行 GUI 视图代码）→ 重编译链接整个应用
#   2. 传统-大：改 core_gallery.rs（4904 行 GUI 视图代码）→ 重编译链接整个应用
#   3. 热更-编译：改 hot_reload_view/src/lib.rs → 只重编译纯数据小库（GUI 后台线程的实际路径）
#   4. 热更-端到端：同上 + 动态加载 + ABI/schema 校验（--verify，无界面）
#
# 用法： bash examples/hot_reload/bench.sh [次数]   （默认 6 次）
set -u

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

N="${1:-6}"
GUI_MID="examples/showcase/src/bin/form_gallery.rs"
GUI_BIG="examples/showcase/src/bin/core_gallery.rs"
HOT_VIEW="examples/hot_reload_view/src/lib.rs"

stats() {
  local label="$1"
  shift
  local arr=("$@")
  local n=${#arr[@]}
  local sorted
  sorted=$(printf '%s\n' "${arr[@]}" | sort -n)
  local min max median sum=0 t
  min=$(printf '%s\n' "$sorted" | head -1)
  max=$(printf '%s\n' "$sorted" | tail -1)
  median=$(printf '%s\n' "$sorted" | sed -n "$(( (n + 1) / 2 ))p")
  for t in "${arr[@]}"; do sum=$((sum + t)); done
  local avg=$((sum / n))
  printf '%-14s min=%6dms  median=%6dms  max=%6dms  avg=%6dms\n' \
    "$label" "$min" "$median" "$max" "$avg"
}

run_group() {
  local label="$1" file="$2"
  shift 2
  echo
  echo "=== $label ==="
  local arr=()
  local i s e d
  for i in $(seq 1 "$N"); do
    touch "$file"
    s=$(date +%s%3N)
    "$@" >/dev/null 2>&1
    e=$(date +%s%3N)
    d=$((e - s))
    arr+=("$d")
    printf '  run%-2d %6dms\n' "$i" "$d"
  done
  stats "$label" "${arr[@]}" >> /tmp/hot_bench_stats.txt
}

echo "rgpui 热更新收益基准（每组 ${N} 次）"
echo "  传统-中：${GUI_MID}（853 行）"
echo "  传统-大：${GUI_BIG}（4904 行）"
echo "  热更组：${HOT_VIEW}（纯数据，无 rgpui 依赖）"
echo

echo "预热..."
cargo build -p showcase --bin form_gallery --quiet >/dev/null 2>&1
cargo build -p showcase --bin core_gallery --quiet >/dev/null 2>&1
cargo build -p hot_reload --features hot-reload --quiet >/dev/null 2>&1
cargo build -p hot_reload_view --quiet >/dev/null 2>&1

: > /tmp/hot_bench_stats.txt

run_group "传统-中(853行)" "$GUI_MID" \
  cargo build -p showcase --bin form_gallery --quiet
run_group "传统-大(4904行)" "$GUI_BIG" \
  cargo build -p showcase --bin core_gallery --quiet
run_group "热更-编译" "$HOT_VIEW" \
  cargo build -p hot_reload_view --quiet
run_group "热更-端到端" "$HOT_VIEW" \
  cargo run -p hot_reload --features hot-reload -- --verify

echo
echo "=== 汇总 ==="
cat /tmp/hot_bench_stats.txt
