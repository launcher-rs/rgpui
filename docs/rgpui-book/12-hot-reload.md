# 热更新（实验功能）

rgpui 提供两套实验性的热更新机制，都是**可选、仅调试构建生效**：

| 方案 | 改什么 | 生效方式 | 适用 |
|------|--------|----------|------|
| **框架级热补丁**（推荐） | 应用 bin 里 `Render::render` 的函数体 | 机器码补丁，进程与状态不重建 | 桌面开发，改任意 UI 代码 |
| 数据帧原型（早期） | 指定的小模块 / 数据文件 | 动态库换入或纯文本解析 | 需要移动端通道的场景 |

## 框架级热补丁

这是想要的效果：改界面代码、保存、界面自动更新，不用重新编译整个应用，也不用手动恢复现场。

### 原理

框架在视图渲染的统一调度点（`AnyView` 的函数指针）埋入 `subsecond` 补丁边界，进程启动时连接 `dx` devserver。保存代码后，dx 只增量编译应用 bin（tip crate），把新函数体作为机器码补丁下发；框架把旧函数地址重定向到新实现。**进程不重启，实体状态不重建**。

### 开启方法

应用侧不需要写任何代码，只需三步：

1. 在 `Cargo.toml` 打开 feature：

   ```toml
   [dependencies]
   rgpui = { version = "1.8.6", features = ["hot-reload"] }
   ```

2. 安装 `dx` 0.7.10（需要支持大依赖树的 argfile 修复版，见设计文档）：

   ```bash
   cargo install dioxus-cli --version 0.7.10 --locked --force
   ```

3. 用热补丁模式启动（仓库里已封装好脚本）：

   ```bash
   bash scripts/rgpui-dev.sh form_gallery
   # 或指定 bin 与端口：bash scripts/rgpui-dev.sh core_gallery 9912
   ```

   脚本等价于：

   ```bash
   dx serve --hot-patch --platform server --open false \
     --package showcase --bin form_gallery \
     --features hot-reload --profile rgpui-hot
   ```

启动后编辑 `examples/showcase/src/bin/form_gallery.rs` 里 `FormGallery::render` 的字符串并保存，终端看到「热补丁已装载」即生效。

### 边界与约束

- 只有**函数体**改动能热补丁。改类型、函数签名、结构体字段、`static` 变量需要重启。
- 只 patch 应用 bin（tip crate）里的函数；库 crate 里的改动不会生效。
- 状态放在实体（[Entity]）里，不要放在 `static` 或缓存的视图结构中，否则补丁后内存布局对不上。
- 只支持桌面；iOS / Android 走下面数据帧原型的纯数据通道。
- 依赖外部 `dx` CLI，且大型 workspace 在 Windows 上需要修复版 dx（见设计文档）。
- 发布构建（`--release`）中补丁边界直接调用原函数，**零额外开销**。

## 数据帧原型（早期方案）

`examples/hot_reload` 演示了不依赖 `subsecond` 的轻量方案：宿主持有状态，热模块只返回固定格式的纯数据帧。

```bash
cargo run -p hot_reload --features hot-reload
```

两条通道：

- **原生模块通道**：监听 `examples/hot_reload_view/src/lib.rs`，增量编译小动态库并校验后换入（桌面调试构建）；
- **纯数据通道**：监听 `examples/hot_reload/assets/hot_frame.txt`，只解析 `key=value` 文本，不编译。iOS / Android 调试构建走这条通道。

无界面自检：`cargo run -p hot_reload --features hot-reload -- --verify`。

若新代码或数据帧校验失败，窗口保持上一版界面并显示错误摘要。

## 发布构建

热更新默认关闭，必须显式启用 `hot-reload` feature；即使启用了，发布构建也不连接 devserver、不加载动态库、不产生额外运行时开销：

```bash
cargo build -p showcase --bin form_gallery --release
```

完整设计依据、实测数据与验证记录见 `docs/hot-reload-prototype.md`。
