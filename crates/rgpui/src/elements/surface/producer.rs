//! 生产者 seam：只回答「这一帧有没有新画面」，不掺播放控制与 UI 布局。
//!
//! 视频解码、3D 视口、录屏、远端桌面最终都归到这个单方法上：
//! 谁有帧谁实现它，`Surface` 元素与播放器只认这个 trait，因此
//! 「只有 surface、没有 transport」的生产者也能直接复用同一套组件。

use super::SurfaceSource;

/// 单方法的生产者接口。
pub trait SurfaceProducer {
    /// 取下一帧。
    ///
    /// 返回 `None` 表示**本帧没有新画面**，调用方应继续显示上一帧（last-good），
    /// 不要把画面清空：解码器按墙钟节拍出帧，UI 帧率往往比视频帧率高，
    /// `None` 是常态而不是错误。
    fn next_frame(&mut self) -> Option<SurfaceSource>;

    /// 绘制阶段借到平台渲染设备时取帧（TODO S2 生产者侧）。
    ///
    /// 某些生产者必须复用窗口自己的 GPU 设备才能产出可用纹理（例如 Windows 上
    /// 直接建同设备纹理走 C18 快路径），这类实现覆写本方法：在
    /// [`crate::Window::with_render_device`] 的回调里拿到类型擦除句柄后传入。
    /// 默认实现退回 [`Self::next_frame`]，因此已有生产者无需改动。
    ///
    /// `device` 是平台 crate 导出的可 downcast 句柄（Windows 为
    /// `rgpui_windows::WindowsRenderDevice`）。不认识该类型时返回 `None` 降级，
    /// 不要 panic；调用方按 last-good 语义沿用上一帧。
    fn next_frame_with_device(&mut self, _device: &mut dyn std::any::Any) -> Option<SurfaceSource> {
        self.next_frame()
    }
}

/// 单帧生产者：只交付一次，之后一直返回 `None`。
///
/// 用于截图预览、静态贴图、以及验证渲染路径的测试。
pub struct StaticSurfaceProducer {
    frame: Option<SurfaceSource>,
}

impl StaticSurfaceProducer {
    /// 用一帧初始化。
    pub fn new(frame: impl Into<SurfaceSource>) -> Self {
        Self {
            frame: Some(frame.into()),
        }
    }

    /// 换一帧新的（例如截图刷新），下次 `next_frame` 会重新交付。
    pub fn replace(&mut self, frame: impl Into<SurfaceSource>) {
        self.frame = Some(frame.into());
    }

    /// 丢弃待交付的帧。
    pub fn clear(&mut self) {
        self.frame = None;
    }

    /// 是否还有未交付的帧。
    pub fn has_pending(&self) -> bool {
        self.frame.is_some()
    }
}

impl SurfaceProducer for StaticSurfaceProducer {
    fn next_frame(&mut self) -> Option<SurfaceSource> {
        self.frame.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 各平台各造一帧；不支持的平台直接跳过测试。
    fn sample_source() -> Option<SurfaceSource> {
        #[cfg(target_os = "windows")]
        {
            Some(SurfaceSource::SharedTexture(
                crate::SharedTextureFrame::new(
                    1,
                    crate::size(crate::DevicePixels(2), crate::DevicePixels(2)),
                    0,
                ),
            ))
        }
        #[cfg(target_os = "linux")]
        {
            Some(SurfaceSource::DmaBuf(crate::DmaBufFrame::new(
                1,
                crate::size(crate::DevicePixels(2), crate::DevicePixels(2)),
                0x3231_564e,
                0,
            )))
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            None
        }
    }

    #[test]
    fn static_producer_delivers_once() {
        let Some(source) = sample_source() else {
            return;
        };
        let mut producer = StaticSurfaceProducer::new(source);
        assert!(producer.has_pending());
        assert!(producer.next_frame().is_some());
        // 第二次是 None：调用方据此沿用 last-good，而不是判为出错。
        assert!(producer.next_frame().is_none());
        assert!(!producer.has_pending());
    }

    #[test]
    fn replace_rearms_producer() {
        let Some(source) = sample_source() else {
            return;
        };
        let mut producer = StaticSurfaceProducer::new(source.clone());
        assert!(producer.next_frame().is_some());
        producer.replace(source);
        assert!(producer.next_frame().is_some());
        producer.clear();
        assert!(!producer.has_pending());
    }
}
