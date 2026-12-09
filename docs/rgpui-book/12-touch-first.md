# 触摸优先约束

> 面向 Android / iOS 的界面编写规则。桌面端可以只做「鼠标 + 键盘」，移动端必须
> 额外满足触摸的物理限制：手指比光标粗、没有悬停、没有右键、没有精确像素。
> 本文给出一组可执行的最小规则，以及 rgpui 已经内建的兜底行为。

## 1. 判定入口

平台差异不要散落在业务代码里，统一查 `rgpui::mobile`：

```rust
use rgpui::mobile::{self, IS_MOBILE, HAS_HOVER, MIN_TAP_TARGET, min_tap_target};

if IS_MOBILE {
    // 移动端专属布局：抽屉导航、底部操作条、更大的行高
}
```

| 项 | 含义 | 桌面 | 移动 |
|---|---|---|---|
| `IS_MOBILE` | 编译期常量，当前目标是否 Android / iOS | `false` | `true` |
| `HAS_HOVER` | 是否存在指针悬停 | `true` | `false` |
| `MIN_TAP_TARGET` | 最小点击目标边长（逻辑像素） | — | `44.0` |
| `min_tap_target()` | 同上，`Pixels` 形式，直接喂 `.min_h()` | — | — |

这些常量都在编译期求值，桌面端不会为移动分支付出任何运行时开销。

## 2. 最小点击目标 44pt

Material Design 建议 48dp、Apple HIG 建议 44pt，rgpui 取公共下限 **44 逻辑像素**。
命中区小于它，用户就会觉得「明明点到了却没反应」。

内置组件已按此兜底（仅在 `IS_MOBILE` 时生效，桌面端密度不变）：

| 组件 | 移动端行为 |
|---|---|
| `Button` | 高度 ≥ 44；纯图标按钮宽高都 ≥ 44 |
| `Checkbox` / `Radio` / `Switch` | 整行高度 ≥ 44，且垂直居中 |
| `Slider` | 水平滑杆整体高度 ≥ 44，细轨道也拖得住 |
| `Toggle` | 复用 `Button`，自动继承 |

自己拼交互元素时照抄同一套：

```rust
div()
    .id("row")
    .flex()
    .items_center()
    .when(mobile::IS_MOBILE, |this| this.min_h(min_tap_target()))
    .on_click(cx.listener(|this, _, _, cx| { /* ... */ }))
```

**不要**用「内边距凑高度」代替 `min_h`：内边距会跟着文字大小走，字体调小后命中区
又缩回去了。

## 3. 没有 hover：别把信息只放在悬停里

移动端 `HAS_HOVER == false`，`.hover(...)` 永远不会触发。rgpui 在平台层做了两件事
避免「悬停态卡死」：

- `PlatformWindow::is_hovered()` 在 Android 恒返回 `false`（触摸屏没有指针悬停）。
- 手指抬起后核心会把指针位置移出内容区并补发一次移动事件，让 `.hover(...)` 样式
  和 tooltip 立刻退场，不会出现「点过的按钮一直高亮」。

因此下面这些写法在移动端等于没有：

```rust
// ✗ 移动端看不到
div().hover(|this| this.bg(hover_color))
// ✗ 移动端永远不会弹出
div().tooltip(|window, cx| Tooltip::new("删除").build(window, cx))
```

替代通道，按场景选：

| 原本用 hover 表达 | 移动端替代 |
|---|---|
| 悬停高亮 | 按下态 `.active(...)`（触摸会触发） |
| 悬停出提示 | 关键信息常显；或长按 `on_long_press` 弹菜单 |
| 悬停出操作按钮 | 常显按钮，或整行点击后进详情页 |
| 悬停出 tooltip | 用 `.aria_label(...)` 交给屏幕阅读器 |

`.active(...)` 在触摸设备上可靠：手指按下即进入按下态，抬起退场。

## 4. 滚动与手势

- 滚动条：Android 平台声明 `should_auto_hide_scrollbars() == true`，主题据此走
  `ScrollbarShow::Scrolling`——只在滑动时出现，静止即隐。
- 单指拖动转滚动：核心把触摸 `Moved` 事件转成 `ScrollWheelEvent`，位移超过
  8 逻辑像素才判定为拖动，避免手抖把点击吃掉。
- 拖动过程中指针被移出内容区（`(-1, -1)`），所以手指划过列表不会出现整行高亮；
  抬手也不会补一次点击。

## 5. 布局

- 内容宽度用 `w_full().max_w(px(N))`，不要写死 `w(px(N))`：窄屏（360dp 左右）下
  固定宽度会把卡片顶出屏幕。
- 横向排列的次要操作在窄屏改纵向堆叠，配合 `flex_wrap()`。
- 固定宽度的表格 / 代码块改折行（`whitespace_normal()`），不要靠横向滚动条兜底。
- 侧边导航在窄屏收进抽屉，不要和内容争宽度。

## 6. 键盘与输入

- 触摸设备上软键盘弹出会压缩可用高度，平台已经把键盘高度从 `content_size()`
  里扣掉，业务侧不需要自己躲键盘。
- 点击空白处会先清焦点再派发 `mouse_down`，点空白收起软键盘是默认行为。
- 快捷键（`Keymap`）在移动端仍可用（外接键盘），但**不能是唯一入口**。

## 7. 自查清单

- [ ] 所有可点元素命中区 ≥ 44×44（移动端）
- [ ] 没有把关键信息只放在 `.hover(...)` 或 tooltip 里
- [ ] 360dp 宽度下无横向溢出、无被裁切的固定宽度块
- [ ] 列表可滑动，滑动不误触点击
- [ ] 软键盘弹出时输入框仍可见
- [ ] 关键操作有 `.aria_label(...)`，TalkBack 能读出来
