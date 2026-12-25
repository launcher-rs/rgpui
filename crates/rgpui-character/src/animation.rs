use crate::core::TextureId;

/// 单个动画帧的精灵数据（图集区域 + 翻转 + 颜色乘算）。
///
/// `region` 为图集内像素坐标 `[x, y, width, height]`，与
/// `rgpui_render::sprite::AtlasRegion` 布局一致，宿主应用可直接构造
/// `AtlasRegion { x: region[0], y: region[1], width: region[2], height: region[3] }`。
#[derive(Clone, Debug, PartialEq)]
pub struct FrameSprite {
    /// 帧纹理标识（由宿主渲染层解释为真实图片资源）。
    pub texture: TextureId,
    /// 图集区域像素坐标 `[x, y, width, height]`。
    pub region: [u32; 4],
    /// 是否水平翻转 UV。
    pub flip_x: bool,
    /// 颜色乘算与整体透明度（RGBA8，默认白色不透明）。
    pub tint: [u8; 4],
}

impl FrameSprite {
    /// 用纹理标识与图集区域创建默认帧（无翻转、白色不透明）。
    pub fn new(texture: TextureId, region: [u32; 4]) -> Self {
        Self {
            texture,
            region,
            flip_x: false,
            tint: [255, 255, 255, 255],
        }
    }

    /// 设置水平翻转标志。
    pub fn flip_x(mut self, flip: bool) -> Self {
        self.flip_x = flip;
        self
    }

    /// 设置颜色乘算。
    pub fn tint(mut self, tint: [u8; 4]) -> Self {
        self.tint = tint;
        self
    }
}

/// 一段基于精灵图帧序列的动画片段。
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationClip {
    /// 动画名称。
    pub name: String,
    /// 动画帧精灵序列。
    pub frames: Vec<FrameSprite>,
    /// 每秒播放帧数。
    pub fps: f32,
    /// 是否循环播放。
    pub looped: bool,
}

impl AnimationClip {
    /// 创建一个新的动画片段。
    pub fn new(name: impl Into<String>, frames: Vec<FrameSprite>, fps: f32, looped: bool) -> Self {
        Self {
            name: name.into(),
            frames,
            fps,
            looped,
        }
    }

    /// 从纯纹理序列创建动画片段（区域为默认 `[0, 0, 0, 0]`，宿主按整图解释）。
    ///
    /// 适用于每帧一张独立图片（非图集）的简单场景；图集帧序列请用
    /// [`AnimationClip::new`] 配合 [`FrameSprite`]。
    pub fn from_textures(
        name: impl Into<String>,
        textures: Vec<TextureId>,
        fps: f32,
        looped: bool,
    ) -> Self {
        let frames = textures
            .into_iter()
            .map(|texture| FrameSprite::new(texture, [0, 0, 0, 0]))
            .collect();
        Self::new(name, frames, fps, looped)
    }
}

/// 动画播放器，记录当前播放时间和帧索引。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnimationPlayer {
    /// 当前播放时间，单位为秒。
    pub current_time: f32,
    /// 当前帧索引。
    pub current_frame: usize,
}

impl AnimationPlayer {
    /// 重置播放状态到第一帧。
    pub fn reset(&mut self) {
        self.current_time = 0.0;
        self.current_frame = 0;
    }

    /// 按时间增量推进动画帧。
    pub fn update(&mut self, dt: f32, clip: &AnimationClip) {
        let frame_count = clip.frames.len();
        if frame_count == 0 || clip.fps <= 0.0 {
            self.current_frame = 0;
            return;
        }

        self.current_time += dt.max(0.0);
        let frame = (self.current_time * clip.fps) as usize;
        self.current_frame = if clip.looped {
            frame % frame_count
        } else {
            frame.min(frame_count.saturating_sub(1))
        };
    }
}

/// 角色当前动画状态。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnimationState {
    /// 当前动画名称。
    pub current_clip: Option<String>,
    /// 当前动画播放器。
    pub player: AnimationPlayer,
    /// 当前帧精灵（含图集区域、翻转与颜色乘算）。
    current_frame: Option<FrameSprite>,
}

impl AnimationState {
    /// 切换到指定动画片段。
    pub fn play(&mut self, clip_name: impl Into<String>) {
        let clip_name = clip_name.into();
        if self.current_clip.as_deref() != Some(clip_name.as_str()) {
            self.current_clip = Some(clip_name);
            self.player.reset();
            self.current_frame = None;
        }
    }

    /// 使用动画片段推进当前动画状态。
    pub fn update(&mut self, dt: f32, clip: Option<&AnimationClip>) {
        let Some(clip) = clip else {
            self.current_frame = None;
            return;
        };

        self.player.update(dt, clip);
        self.current_frame = clip.frames.get(self.player.current_frame).cloned();
    }

    /// 返回当前帧精灵。
    pub fn current_frame_sprite(&self) -> Option<&FrameSprite> {
        self.current_frame.as_ref()
    }

    /// 返回当前帧纹理（仅纹理标识，便捷访问）。
    pub fn current_texture(&self) -> Option<&TextureId> {
        self.current_frame.as_ref().map(|frame| &frame.texture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造测试用纹理标识。
    fn texture(id: &str) -> TextureId {
        TextureId::new(id)
    }

    /// 构造测试用帧精灵（默认区域 `[0,0,16,16]`）。
    fn frame(id: &str) -> FrameSprite {
        FrameSprite::new(texture(id), [0, 0, 16, 16])
    }

    #[test]
    /// 验证循环动画会按帧率推进并回绕。
    fn looped_animation_wraps_frame_index() {
        let clip = AnimationClip::new(
            "idle",
            vec![frame("idle-0"), frame("idle-1"), frame("idle-2")],
            10.0,
            true,
        );
        let mut player = AnimationPlayer::default();

        player.update(0.2, &clip);
        assert_eq!(player.current_frame, 2);

        player.update(0.2, &clip);
        assert_eq!(player.current_frame, 1);
    }

    #[test]
    /// 验证非循环动画会停在最后一帧。
    fn non_looped_animation_stops_at_last_frame() {
        let clip = AnimationClip::new(
            "sleep",
            vec![frame("sleep-0"), frame("sleep-1")],
            8.0,
            false,
        );
        let mut player = AnimationPlayer::default();

        player.update(10.0, &clip);

        assert_eq!(player.current_frame, 1);
    }

    #[test]
    /// 验证 current_frame_sprite 返回当前帧的图集区域与翻转标志。
    fn current_frame_sprite_returns_region_and_flip() {
        let clip = AnimationClip::new(
            "walk",
            vec![
                FrameSprite::new(texture("walk-0"), [0, 0, 16, 16]),
                FrameSprite::new(texture("walk-1"), [16, 0, 16, 16]).flip_x(true),
            ],
            10.0,
            true,
        );
        let mut state = AnimationState::default();
        state.play("walk");

        // 第一帧：无翻转
        state.update(0.0, Some(&clip));
        let first = state.current_frame_sprite().unwrap();
        assert_eq!(first.region, [0, 0, 16, 16]);
        assert!(!first.flip_x);

        // 第二帧：水平翻转
        state.update(0.1, Some(&clip));
        let second = state.current_frame_sprite().unwrap();
        assert_eq!(second.region, [16, 0, 16, 16]);
        assert!(second.flip_x);
    }

    #[test]
    /// 验证 from_textures 向后兼容构造器生成零区域帧。
    fn from_textures_creates_zero_region_frames() {
        let clip =
            AnimationClip::from_textures("idle", vec![texture("a"), texture("b")], 10.0, true);
        assert_eq!(clip.frames.len(), 2);
        assert_eq!(clip.frames[0].region, [0, 0, 0, 0]);
        assert_eq!(clip.frames[1].texture, texture("b"));
    }
}
