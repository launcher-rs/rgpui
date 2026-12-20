# 文档索引

- **现行文档**：[`CHANGELOG.md`](../CHANGELOG.md)（任务状态板已归档，全部成果按版本收录在此）、
  `rgpui-docs/`（独立文档 crate：用 rgpui 自身渲染的可交互组件文档原型，支持桌面与 WASM；`cargo +stable run` / `trunk serve`）、
  `rgpui-book/`（18 章教程，含 `10-component-picker.md` 组件速查与 `18-editor-input.md` 文档内联编辑；由 `.github/workflows/docs.yml` 发布到 GitHub Pages）、`web-dom-backend-usage.md`（Web DOM 后端用法指南）、
  `mcp.md`（MCP 与控制通道：好处、代价、默认状态、启停方式、暴露策略与 JSON-RPC 示例）、
  `cli.md`（rgpui CLI 使用指南：安装、全部子命令、平台构建、配置、热更新/无头入口、代价风险与卸载）、
  `tui-backend.md`（终端渲染后端 `rgpui-tui`：六种输出模式、接入方式、环境变量与已知限制）、
  `1.9.0-new-features.md`（1.9.0 新能力指南：默认状态、用法、演示与验收索引）、
  `retained-mode.md`（保留模式：实验分支的行为变化、实测收益与应用层契约）、
  `hot-reload.md`（框架级热更新：用法、实测数据、优势/边界、已知问题与优化候选）、
  `own-cli.md`（自研 CLI 替代 dx 的实现蓝图：五环节拆解、链接 shim 技巧、分阶段验证方式）、
  `utf8-slice-safety.md`（UTF-8 切片安全：中文 panic 事故与规范）、
  `window-close-first-click.md`（Windows 自绘标题栏关闭按钮首次点击无响应：根因、修复与再排查手册）、
  `editor-input-guide.md`（`Input` 与 `EditorInput` 使用指南：各自适用场景、区别与选用；教程版见 `rgpui-book/18-editor-input.md`）、
  `migration-guide-from-rgpui-component.md`（旧 `rgpui-component` / `rgpui-tokio` / `rgpui-ui` 用户迁移指南）、
  `migration-guide-1.8-to-1.9.md`（1.8→1.9 迁移指南：feature 拆分、CLI/热更新收敛、Android 宿主升级）、
  `migration-guide-1.2-to-1.3.md`（1.2→1.3 迁移指南，回调签名统一为主）、
  `mobile/`（移动端开发：Android 接入、iOS 接线、Android 专项 CLI 指南与开发计划；
  跨版本持续演进，不随单一版本归档）。
- **历史过程**：`history/` —— 已落地的战略、规划与调研文档（如上游切割、UI 库重组、DOM 后端规划）。
  仅供追溯，内容可能已过期， release 内容以 `CHANGELOG.md` 为准。

> 约定：新版本不再单独建版本子目录（`1.1.0/` ~ `1.5.0/` 归档已清理），
> 阶段性规划与调研统一放 `history/`，发布内容以 `CHANGELOG.md` 为准。
