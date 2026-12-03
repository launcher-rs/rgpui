# 文档索引

- **现行文档**：`TODO.md`（任务状态板：已完成 / 进行中 / 未开始，含落地位置与回归测试）、
  `rgpui-docs/`（独立文档 crate：用 rgpui 自身渲染的可交互组件文档原型，支持桌面与 WASM；`cargo +stable run` / `trunk serve`）、
  `rgpui-book/`（10 章教程，含 `10-component-picker.md` 组件速查；由 `.github/workflows/docs.yml` 发布到 GitHub Pages）、`web-dom-backend-usage.md`（Web DOM 后端用法指南）、
  `retained-mode.md`（保留模式：实验分支的行为变化、实测收益与应用层契约）、
  `utf8-slice-safety.md`（UTF-8 切片安全：中文 panic 事故与规范）、
  `editor-input-guide.md`（`Input` 与 `EditorInput` 使用指南：各自适用场景、区别与选用）、
  `migration-guide-from-rgpui-component.md`（旧 `rgpui-component` / `rgpui-tokio` / `rgpui-ui` 用户迁移指南）、
  `migration-guide-1.2-to-1.3.md`（1.2→1.3 迁移指南，回调签名统一为主）、
  `mobile/`（移动端开发：Android 接入、iOS 接线、`cargo rgpui` CLI 使用指南与开发计划；
  跨版本持续演进，不随单一版本归档）。
- **版本归档**：`1.1.0/`、`1.2.0/`、`1.3.0/`、`1.4.0/`、`1.4.2/`、`1.5.0/` —— 各版本的开发计划、设计与发布记录。已完成，仅供追溯。
- **历史过程**：`history/` —— 已落地的战略、规划与调研文档（如上游切割、UI 库重组、DOM 后端规划）。
  仅供追溯，内容可能已过期， release 内容以 `CHANGELOG.md` 为准。

> 约定：每个版本的开发文档放在对应版本子目录下（如 `docs/1.2.0/1.2.0-dev-plan.md`），避免顶层混乱。
