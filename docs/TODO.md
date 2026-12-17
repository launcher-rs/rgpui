# 任务状态板：已归档

1.9.0 相关的全部待办已合并到本文件。原先分散的以下三个清单已并入此处并删除：

- `docs/TODO-1.9.0-gaps.md`（1.9.0 待补目标）
- `docs/mobile/1.9.0-todo.md`（移动端 1.9.0 差距待办）
- `crates/rgpui-tui/TODO.md`（rgpui-tui 后续缺口与实施清单）

所有任务均已完成或判定不做，成果已统一合并进 [`CHANGELOG.md`](../CHANGELOG.md)
的 `[Unreleased]` 段（按「外部 surface 与视频互操作 / 多端自适应 / 编辑器 / 终端后端 /
AI 编码护栏 / 平台与组件缺口 / 上游修复 / 性能」分节）。

## 归档来源

- **主任务板**（原 `docs/TODO.md`）：外部 surface 与视频互操作（S1–S10）、多端自适应
  （M1–M10）、编辑器 gaps、终端后端 `rgpui-tui`、AI 编码护栏（A1–A6），均已完成；
  各项修复（C1–C17、P0/U、retained P2a、TUI 三修、CI）见 CHANGELOG「修复」段。
- **1.9.0 待补目标**（原 `docs/TODO-1.9.0-gaps.md`）：编辑器长行性能、可观察性与宿主钩子、
  交互细节，以及 Wayland/X11 平台缺口均已全部完成（见 CHANGELOG「编辑器长行与新宿主钩子」
  与「CI / 平台修复」条目）。retained P2b stretch splice 性能优化经评估判定不做，
  理由见 CHANGELOG「修复」段。
- **移动端 1.9.0 差距**（原 `docs/mobile/1.9.0-todo.md`）：A1–A8 全部完成（Android 无障碍
  API 30+ 可用、组件适配、热更新真机端到端、PlatformView 真机合成、通知/SAF 验收、性能、
  分屏、Linux/macOS 重绘钩子），见 CHANGELOG「Android 移动端能力闭环」「Android 热更新
  阶段 0/1」「Linux 桌面热更新链路补齐」条目。A1.1（`accesskit_android` 覆盖 Android 9
  及更早）、iOS 真机验收、mach-o `__chkstk` 均评估判定不做。
- **rgpui-tui 后续缺口**（原 `crates/rgpui-tui/TODO.md`）：审计清单 P0/P1/P2 共 15 项 +
  集成后 3 项修复（resize cell_size 同步、定时器单 worker 改造、stdout 全局锁）全部完成，
  见 CHANGELOG「终端渲染后端 rgpui-tui」与「rgpui-tui 集成后修复」条目。按终端能力边界
  明确降级的项（多窗口同屏、OSC 52 读取、IME、部分 Scene 图元等）保留在
  [`crates/rgpui-tui/README.md`](../crates/rgpui-tui/README.md) 的「已知限制」段。

历史落地细节、验证收据与判定不做的理由保留在提交历史与 `.workbuddy/memory/` 工作日志中，
本文件不再维护活动待办。
