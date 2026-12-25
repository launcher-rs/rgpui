# rgpui-character

rgpui 桌宠与 UI 角色运行时系统：轻量角色模型、行为状态机、帧动画调度与渲染命令输出。

## 功能

- **角色模型**：`Character`（位置/速度/缩放/旋转/朝向）与 `CharacterState`（空闲/行走/睡眠/拖拽/自定义）
- **行为系统**：`Behavior` trait + `BehaviorContext` / `BehaviorAction`，内置 `IdleBehavior` 与 `ConstantMoveBehavior`
- **帧动画**：`AnimationClip` + `AnimationPlayer` / `AnimationState`，循环/单次播放
- **图集帧精灵**：`FrameSprite`（图集区域 `[u32;4]`、水平翻转、颜色乘算 `[u8;4]`），`RenderCommand::DrawSprite` 输出字段布局与 `rgpui_render::sprite::Sprite` 一一对应，宿主应用可直接翻译喂给 `paint_batch`
- **物理**：`PhysicsConfig`（摩擦、活动边界、反弹）
- **资源管理**：`AssetManager`（纹理与动画索引）
- **运行时调度**：`CharacterRuntime` 多角色批量更新，输出 `Vec<RenderCommand>`

## 与 rgpui-render 的关系

`rgpui-character` 不直接依赖 `rgpui-render`，保持纯逻辑运行时（零 GPU 栈）。渲染命令通过适配器模式由宿主应用翻译为 `sprite::Sprite` 后提交 GPU 实例化管线。

## 依赖

无外部依赖（仅 `thiserror`），纯 Rust 实现。
