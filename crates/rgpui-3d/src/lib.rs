//! rgpui-3d: 将 scenekit 3D 渲染引擎集成到 rgpui 中。
//!
//! 本 crate 提供：
//! - [`Scenix3D`]：管理 wgpu 设备、离屏渲染目标和 scenekit GPU 场景资源
//! - [`RenderResult`]：渲染结果，包含 BGRA 像素数据和尺寸，可通过
//!   [`RenderResult::into_rgba`] 转为 RGBA
//! - 与 rgpui 的 `RenderImage` 转换支持（自动 BGRA8 → RGBA8）
//!
//! 模块结构：
//! - [`shader`]：WGSL 着色器源码
//! - [`types`]：GPU uniform 类型、顶点类型、动画数据结构
//! - [`math`]：数学辅助函数
//! - [`context`]：Scenix3D 渲染上下文与渲染管线
//!
//! # 示例
//! ```ignore
//! use rgpui_3d::Scenix3D;
//!
//! let mut ctx = Scenix3D::new(800, 600).await?;
//! let result = ctx.render(&mut scene, &camera)?;
//! let image = result.into_render_image();
//! ```

// 生产代码禁用 `unwrap` / `expect` / `panic!`（与 rgpui 核心同一口径）；
// 测试代码由根目录 `clippy.toml` 的 `allow-*-in-tests` 放行。
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

/// 重新导出 scenekit 公开类型
pub use scenekit;

mod context;
mod math;
mod shader;
mod types;

pub use context::{RenderResult, Scenix3D};

#[cfg(test)]
mod tests {
    use crate::shader::{SHADER_SRC, SKIN_SHADER_SRC};

    /// WebGPU 默认 maxBindGroups = 4，所有管线（含蒙皮）的着色器
    /// 都只能使用 @group(0..=3)，否则创建管线时会被设备校验拒绝。
    #[test]
    fn shader_bind_groups_fit_webgpu_default_limit() {
        for src in [SHADER_SRC, SKIN_SHADER_SRC] {
            for line in src.lines() {
                if let Some(rest) = line.strip_prefix("@group(") {
                    let group: u32 = rest
                        .split(')')
                        .next()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                    assert!(
                        group < 4,
                        "着色器绑定组 @group({group}) 超出 WebGPU 默认上限 4：{line}"
                    );
                }
            }
        }
    }
}
