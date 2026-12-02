# rgpui-docs

rgpui 的可交互文档站原型。它不是 mdBook 的替代品，而是用来验证：

- 文档能否直接用 rgpui 自己渲染；
- 组件说明、实时预览、代码片段能否放在同一页；
- 点击同一组件的不同样式时，预览和代码能否同步切换；
- 用法代码块能否一键复制（canvas 文本不适合手动选中）；
- 同一个 crate 能否同时跑桌面和浏览器（WASM）。

## 本地运行

前置：

```bash
rustup toolchain install nightly
rustup target add wasm32-unknown-unknown --toolchain nightly
cargo install trunk
```

浏览器：

```bash
cd docs/rgpui-docs
trunk serve
```

桌面：

```bash
cd docs/rgpui-docs
cargo run
```

## 当前取舍

- **不开启 DOM 覆盖层**：`rgpui` 的 DOM 后端 v1 会隐藏 canvas，且只支持 `div`/文本；
  组件画廊需要 canvas 渲染 Button、Input、Sidebar 等组件，所以这里保持 canvas 渲染。
- **单线程 Web 平台**：GitHub Pages 无法设置 COOP/COEP，浏览器端使用
  `single_threaded_web()`，不依赖 SharedArrayBuffer。
- **需要 WebGPU**：浏览器需支持 WebGPU；不支持时页面会停在加载状态。
- 目前是原型，页面内容仍会继续补全；是否替代 mdBook 或与 mdBook 共存，等本地验证后再决定。

## 部署预留

`trunk.toml` 的 `public_url` 默认是 `/`，本地预览无需修改。部署到 GitHub Pages
子路径时，可以用命令行覆盖，无需改仓库里的配置：

```bash
# Git Bash / MSYS 下必须加 MSYS_NO_PATHCONV=1，否则开头的 / 会被转成 C:/... 本机路径
MSYS_NO_PATHCONV=1 trunk build --release --dist dist-sub --public-url /rgpui/docs/
```

生成后再检查 `dist-sub/index.html` 中的 JS/WASM 引用是否都带 `/rgpui/docs/` 前缀。
