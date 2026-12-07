# rgpui-cli

`rgpui` 移动端开发 CLI：环境检查、项目创建、构建部署一站式工具。

> 当前版本面向 **Android**；iOS 仅做结构预留，CLI 暂不产出 iOS 包。

## 安装

在仓库根目录执行：

```bash
cargo install --path crates/rgpui-cli
```

安装后得到二进制 `rgpui`（`[[bin]] name = "rgpui"`）。仓库文档中的示例统一写作 `cargo rgpui <子命令>`；实际调用以本地安装出的命令名为准。

## 命令

| 命令 | 作用 |
|------|------|
| `rgpui doctor` | 检查移动端开发环境（JDK / Android SDK / NDK / Rust target / cargo-ndk / llvm-strip / 设备） |
| `rgpui new <name>` | 生成新的 rgpui 移动端项目骨架 |
| `rgpui build [--release] [--abi <abi>] [--no-strip]` | `cargo ndk` → `llvm-strip` → `gradlew assemble` |
| `rgpui install [--release] [--abi <abi>] [--no-strip]` | 构建并 `adb install -r -d` 到设备 |
| `rgpui run [--release] [--abi <abi>] [--no-strip]` | 构建 + 安装 + 启动 Activity + 实时 logcat |
| `rgpui config show` | 显示合并后的生效配置及来源 |
| `rgpui config init` | 在当前目录生成 `rgpui.toml`（已存在则不覆盖） |

## 典型流程

```bash
rgpui doctor
rgpui new my_app
cd my_app
rgpui run
```

## 配置

CLI 使用 `rgpui.toml`，优先级从高到低：

```text
CLI 参数 > 项目 ./rgpui.toml > 全局 <config-dir>/rgpui/config.toml > 内置默认
```

`rgpui new` 会把本次生效配置写入新项目的 `rgpui.toml`；`rgpui config init` 在当前目录生成带注释的默认模板。

## 详细文档

- 使用指南：[`docs/mobile/cli-guide.md`](../../docs/mobile/cli-guide.md)
- 实现状态/设计依据：[`docs/mobile/cli-tool-plan.md`](../../docs/mobile/cli-tool-plan.md)
- Android 环境配置：[`docs/mobile/android-guide.md`](../../docs/mobile/android-guide.md)
