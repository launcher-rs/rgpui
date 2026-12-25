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

## 中文字体子集

`assets/fonts/NotoSansSC-Regular-subset.ttf` 是 canvas 文本测量与 DOM 覆盖层共用的字体子集。
它必须覆盖应用和依赖库源码中出现的所有汉字：缺字时浏览器会回退到系统字体，
同一个标题里会出现字形不一致，canvas 测出的按钮宽度也会小于浏览器实际绘制宽度，
导致文字被裁切。新增页面文案后重新生成并提交：

```bash
uv run --with fonttools python tools/gen_font_subset.py
# 或：pip install fonttools && python tools/gen_font_subset.py
cargo test --test font_coverage   # 守卫：检查子集是否漏字
```

## 当前取舍

- **默认开启 DOM 覆盖层**：正文由浏览器绘制，可直接拖选复制；组件仍由 canvas 渲染。
  用 `?canvas=1` 可关闭 DOM 层、对比问题是否只出现在 DOM 后端。
- **单线程 Web 平台**：GitHub Pages 无法设置 COOP/COEP，浏览器端使用
  `single_threaded_web()`，不依赖 SharedArrayBuffer。
- **需要 WebGPU**：浏览器需支持 WebGPU；不支持或拿不到 GPU 适配器时，页面会显示错误说明（可改用支持 WebGPU 的浏览器，或直接运行桌面版 `cargo run`）。
- 目前是原型，页面内容仍会继续补全；是否替代 mdBook 或与 mdBook 共存，等本地验证后再决定。

## 部署预留

`trunk.toml` 的 `public_url` 默认是 `/`，本地预览无需修改。部署到 GitHub Pages
子路径时，可以用命令行覆盖，无需改仓库里的配置：

```bash
# Git Bash / MSYS 下必须加 MSYS_NO_PATHCONV=1，否则开头的 / 会被转成 C:/... 本机路径
MSYS_NO_PATHCONV=1 trunk build --release --dist dist-sub --public-url /rgpui/docs/
```

生成后再检查 `dist-sub/index.html` 中的 JS/WASM 引用是否都带 `/rgpui/docs/` 前缀。

GitHub Pages 上同时部署 `rgpui-story`（组件与渲染示例大全）到 `/rgpui/story/`，
由 `.github/workflows/docs.yml` 的 `Build rgpui-story` 步骤构建；文档站顶栏的
「rgpui-story 示例组件」按钮在 WASM 站点内以新标签页打开 `/rgpui/story/`，桌面版则在系统浏览器打开
`https://launcher-rs.github.io/rgpui/story/`。
