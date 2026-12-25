# rgpui_story（组件大全 Storybook）

rgpui 组件示例大全：左侧侧边栏分类导航，右侧内容区展示对应组件用法。
覆盖核心基础组件、输入/表单、菜单、对话框、列表、表格、标签页、
扩展组件与特效/图表（feature 门控），以及：

- **高级渲染（rgpui-render）**：RTT 后处理链（`EffectSurface` + Bloom / Screen /
  ACES / 色差 / 暗角）、GPU 精灵批（`SpriteBatch` + `paint_batch`）、粒子系统
  （`ParticleSurface::paint_instanced_all`）、Lottie 矢量动画（`LottieView`）；
- **3D 渲染（rgpui-3d）**：内置 glTF 场景（scenekit 管线，桌面后台线程 / WebGPU
  异步回读），支持拖拽旋转与滚轮缩放。

找组件用法时先看这里。

「平台契约」分组展示本框架**看似跨平台、实际有平台差异**的 API 实时读数：
- 平台能力：OS / 合成器 / 网络 / 显卡 / 主显示器 / 按钮布局 / 聚焦窗口 / 权限 /
  滚动条自动隐藏（GNOME overlay-scrolling 实时同步）/ 热状态（Linux 未做，如实标注）
- 窗口契约：`window_controls` / `window_decorations` / 可调整大小 / 可最小化，
  可点按钮请求 Client / Server 装饰并重新读取实际值，观察回退与标题栏收敛

每项附平台差异说明；完整审计见 `docs/linux-api-parity-audit.md`，
待专项设计项见 `docs/linux-parity-followups.md`。

## 运行

```text
# 桌面
cargo run -p rgpui_story

# Web（wasm32，需 trunk；debug wasm 体积过大，建议 release）
cd examples/rgpui_story && trunk serve --release
# 深链直达某个故事：http://127.0.0.1:8080/?demo=RTT%20后处理特效
# 桌面同样可用环境变量 RGPUI_STORY_TITLE="RTT 后处理特效"
```

GitHub Pages 部署在 `/rgpui/story/`（见 `.github/workflows/docs.yml`）；
文档站顶栏「组件示例」入口跳转至此。

Web 端中文字体使用 `fonts/NotoSansSC-Regular-subset.ttf` 子集；新增中文文案后运行：

```text
cd examples/rgpui_story
uv run --with fonttools python tools/gen_font_subset.py
```
