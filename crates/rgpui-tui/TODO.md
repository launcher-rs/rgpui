# rgpui-tui 后续缺口与实施清单：已归档

审计清单 P0/P1/P2 共 15 项 + 集成后 3 项修复（resize cell_size 同步、定时器单 worker 改造、
stdout 全局锁）全部完成，成果已合并进 [`../../CHANGELOG.md`](../../CHANGELOG.md)
的 `[Unreleased]` 段（见「终端渲染后端 rgpui-tui」与「rgpui-tui 集成后修复」）。

按终端能力边界明确降级的项（多窗口同屏、OSC 52 读取、IME、部分 Scene 图元等）
保留在 [`README.md`](README.md) 的「已知限制」段。本文件不再维护活动待办，
历史细节见提交历史与 `.workbuddy/memory/` 工作日志。
