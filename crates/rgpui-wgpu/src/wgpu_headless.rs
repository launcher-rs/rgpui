//! 无头渲染器：不建窗口，把场景渲染进离屏纹理并回读像素。
//!
//! 视觉测试（`VisualTestAppContext`）与 `#[rgpui::bench]` 都要靠它拿到「这一帧画成了什么」。
//! 关键在于**没有 surface**：真实窗口的交换链帧要等平台事件循环释放才退休，
//! 在主线程里同步回读会一直等不到 GPU 完成（本机 lavapipe 实测：连空提交都
//! `PollError::Timeout`，而无 surface 的设备立刻 `QueueEmpty`）。

use crate::WgpuRenderer;
use image::RgbaImage;
use rgpui::{DevicePixels, PlatformAtlas, PlatformHeadlessRenderer, Scene, Size};
use std::sync::Arc;

/// 离屏渲染器，实现 [`PlatformHeadlessRenderer`]。
///
/// 每个实例自带一套 GPU 资源与精灵图集：测试窗口绘制用的图集必须是它 `sprite_atlas()`
/// 返回的那一个，否则图元拿不到纹理。
pub struct WgpuHeadlessRenderer {
    renderer: WgpuRenderer,
    /// GPU context 是否已主动释放。置位后渲染入口返回可恢复错误，
    /// 避免 `WgpuRenderer::resources()` 在已 take 的资源上 panic。
    gpu_context_released: bool,
}

impl WgpuHeadlessRenderer {
    /// 新建离屏渲染器，初始目标尺寸取 `size`。
    ///
    /// 尺寸只是初值：每次渲染都按传入的 `size` 调整目标，测试里缩放窗口不需要重建渲染器。
    pub fn new(size: Size<DevicePixels>) -> anyhow::Result<Self> {
        // transparent=false 让混合走非预乘的 ALPHA_BLENDING，回读出来的 RGBA 才是直 alpha
        let renderer = WgpuRenderer::new_headless(size, false)?;
        Ok(Self {
            renderer,
            gpu_context_released: false,
        })
    }

    /// 渲染场景并回读 RGBA8 像素，供不需要 `RgbaImage` 的调用方使用。
    pub fn render_to_pixels(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        if size.width.0 <= 0 || size.height.0 <= 0 {
            anyhow::bail!(
                "渲染目标尺寸必须大于 0，收到 {}x{}",
                size.width.0,
                size.height.0
            );
        }
        if self.gpu_context_released {
            anyhow::bail!("无头渲染器的 GPU context 已释放，无法再渲染；请新建渲染器");
        }
        self.renderer.render_scene_to_pixels_at(scene, size)
    }

    /// 已跳过的 Linux dmabuf surface 批次数（可观测降级计数，S3③）。
    pub fn skipped_dmabuf_surface_batches(&self) -> u64 {
        self.renderer.skipped_dmabuf_surface_batches()
    }
}

impl PlatformHeadlessRenderer for WgpuHeadlessRenderer {
    fn render_scene_to_image(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> anyhow::Result<RgbaImage> {
        let (width, height, pixels) = self.render_to_pixels(scene, size)?;
        RgbaImage::from_raw(width, height, pixels)
            .ok_or_else(|| anyhow::anyhow!("回读像素与 {width}x{height} 尺寸不符"))
    }

    fn render_scene(&mut self, scene: &Scene, size: Size<DevicePixels>) -> anyhow::Result<()> {
        // 离屏目标不呈现，回读是确认这一帧真的提交并跑完的唯一手段
        self.render_to_pixels(scene, size)?;
        Ok(())
    }

    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.renderer.sprite_atlas().clone()
    }

    fn destroy_gpu_context(&mut self) {
        if self.gpu_context_released {
            return;
        }
        self.gpu_context_released = true;
        // 先清图集缓存的离屏纹理，再 take 掉 device/queue/pipelines；
        // 之后任何渲染入口都会在 render_to_pixels 里拿到可恢复错误。
        self.renderer.sprite_atlas().clear();
        self.renderer.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgpui::{DevicePixels, PlatformHeadlessRenderer, size};

    fn scene() -> Scene {
        Scene::default()
    }

    #[test]
    fn destroy_gpu_context_is_idempotent_and_blocks_rendering() {
        let target = size(DevicePixels(4), DevicePixels(4));
        let mut renderer = match WgpuHeadlessRenderer::new(target) {
            Ok(renderer) => renderer,
            Err(error) => {
                eprintln!(
                    "[gpu-test] SKIP destroy_gpu_context_is_idempotent_and_blocks_rendering: {error}"
                );
                return;
            }
        };
        renderer.destroy_gpu_context();
        assert!(renderer.gpu_context_released);
        // 重复释放不能 panic，也不重复 take 资源。
        renderer.destroy_gpu_context();
        // 释放后再渲染必须是可恢复错误，而不是在已 take 的资源上 panic。
        let result = renderer.render_scene_to_image(&scene(), target);
        assert!(result.is_err(), "释放 GPU context 后渲染应返回错误");
        let message = result
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(message.contains("已释放"), "错误信息应说明原因: {message}");
    }
}
