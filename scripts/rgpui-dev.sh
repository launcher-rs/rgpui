#!/usr/bin/env bash
# 框架级热更新开发启动脚本。
#
# 用法：
#   bash scripts/rgpui-dev.sh <bin名> [port]
# 例：
#   bash scripts/rgpui-dev.sh form_gallery
#   bash scripts/rgpui-dev.sh core_gallery 9912
#
# 前提：
#   - 已安装 dioxus-cli（`cargo install dioxus-cli --locked`，0.7.10 及以上；
#     本机实测 0.8.0-alpha.4 可用）
#   - 目标 bin 所在 crate 已透传 `hot-reload` feature（showcase 已配好）
#   - 只改应用 bin（tip crate）里 Render::render 的函数体；改类型/签名/静态变量需重启
#
# 启动后编辑并保存 bin 源码，dx 会增量编译并下发函数级补丁，窗口与实体状态不重建。
#
# 自研 CLI（不依赖 dx，推荐）：
#   cargo run -p rgpui-cli -- dev serve --package showcase --bin form_gallery --port 9913
# 另开终端只看「这次保存能不能出补丁」：
#   cargo run -p rgpui-cli -- dev watch --src examples/showcase/src
# serve 判定为结构改动（签名/字段/static/增删条目）时会自动重建基线；
# 本脚本是保留的 dx 路径：它给 dx 传了 --interactive false，r 键无效，
# 直接收结构补丁的话应用会在 view type must match 上 panic 退出。

set -euo pipefail

BIN="${1:-form_gallery}"
PORT="${2:-9911}"

cd "$(dirname "$0")/.."

exec dx serve \
    --hot-patch \
    --platform server \
    --open false \
    --interactive false \
    --addr 127.0.0.1 \
    --port "$PORT" \
    --package showcase \
    --bin "$BIN" \
    --features hot-reload \
    --profile rgpui-hot
