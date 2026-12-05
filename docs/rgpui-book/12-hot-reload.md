# 热更新（实验功能）

rgpui 正在试验一套**可选、仅调试构建生效**的热更新机制。它解决的问题很具体：改界面代码时，不必重新编译并重启整个应用，也不用手动恢复现场。

## 基本思路

热更新把职责切成两半：

- **宿主**：持有窗口、事件循环、GPU 资源和应用状态，负责把数据翻译成 rgpui 元素树；
- **热模块**：只返回一段固定格式的纯数据，例如标题、颜色、步长，以及一个处理点击的小函数。

两者之间只传递定长字节帧，不传递 rgpui 的视图、实体或元素。这样热模块可以单独、快速地重新编译，而不会把整个框架重新链接进动态库。

原型提供两条通道：

- **原生模块通道**：桌面调试构建中监听 `examples/hot_reload_view/src/lib.rs`，自动增量编译并校验后换入；
- **纯数据通道**：监听 `examples/hot_reload/assets/hot_frame.txt`，只解析文本、不编译也不加载原生代码。iOS / Android 调试构建走这条通道，文件由开发机通过 `adb push` 或局域网调试服务推送到应用工作目录。数据帧优先于原生模块的描述。

## 运行示例

```bash
cargo run -p hot_reload --features hot-reload
```

窗口打开后，改 `examples/hot_reload_view/src/lib.rs` 的 `generation` / 颜色 / 标题，或把 `reduce` 里的步长从 1 改成 2：界面与点击行为都会变化，宿主里的计数器和窗口不会重建。

也可以直接改 `examples/hot_reload/assets/hot_frame.txt`（例如 `generation=3` → `generation=4`、`step=2` → `step=3`），无需编译即可刷新。数据帧是 `key=value` 文本，支持 `generation`、`step`、`accent`、`title`、`hint`，`#` 开头的是注释。

不打开窗口也能自检：

```bash
cargo run -p hot_reload --features hot-reload -- --verify
```

如果新代码或新数据帧校验失败，窗口会保持上一版界面并显示错误摘要。

## 发布构建

热更新默认关闭，必须显式启用 `hot-reload` feature；即使启用了，发布构建也会走空实现，不启动监听线程、不加载动态库、不产生额外运行时开销：

```bash
cargo build -p hot_reload --release
```

## 当前边界

- 只能热替换「数据帧」和简单处理逻辑，不能替换类型定义、函数签名、窗口代码或框架本身；
- 这类变化需要重启应用，并由业务侧自己负责状态快照；
- 真机移动端只验证了通道隔离与编译，未在设备上实跑；
- 这是实验原型，完整设计依据、实测数据与验证记录见 `docs/hot-reload-prototype.md`。
