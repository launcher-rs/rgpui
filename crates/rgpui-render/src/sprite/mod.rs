//! 2D 精灵批渲染：图集、精灵表、正交相机、四边形批处理与 RGBA8 光栅化。
//!
//! 这一层是 [`gpu`] 之上的 2D 渲染原语，不依赖具体平台渲染器，也不修改 `rgpui` 核心管线：
//! - [`Atlas`] 管理 RGBA8 图集像素与命名区域，[`SpriteSheet`] 按网格切分帧，
//!   [`pack_atlas`] 把多张 RGBA8 图像打包为图集并导出 JSON 清单；
//! - [`Sprite`] 描述单个精灵的位置、尺寸、旋转、缩放、tint、UV 区域与 z 序；
//! - [`SpriteBatch`] 把这些精灵按正交相机变换为 [`SpriteQuad`]（可复用于 GPU 实例化
//!   顶点缓冲），做 z 排序、视口与裁剪矩形剔除，再光栅化到 RGBA8 目标缓冲；
//! - 开启 `gpu` feature（默认）后，[`SpriteSurface`] 借窗口设备把结果上传离屏纹理，
//!   经 `surface()` 贴回窗口；无 GPU 设备时仍可独立调用 [`SpriteBatch::render_rgba`]。
//!
//! # 当前实现与边界
//!
//! 推荐路径为 [`paint_batch`]：把 [`SpriteBatch::build`] 的 [`SpriteQuad`] 转为核心
//! `AtlasSprite`，经 `Window::paint_atlas_sprites` 由平台既有 GPU 实例化管线逐精灵绘制
//! （图集只上传一次，不需要 `gpu` feature 或 `with_render_device`）。
//! [`SpriteSurface`] 保留 CPU 光栅化 + 单次纹理上传路径，用于无窗口单测、像素回读与
//! 需要离屏缓冲的场景；CPU 光栅化采用预乘 Alpha 的双线性采样并限制在图集区域内部防渗色。
//!
//! # 示例（元素绘制阶段）
//!
//! ```text
//! use rgpui::prelude::*;
//! use rgpui_render::sprite::{Atlas, Camera2D, Sprite, SpriteBatch, SpriteSurface};
//!
//! fn paint_sprites(window: &mut Window, bounds: Bounds<Pixels>, atlas: &Atlas) {
//!     let Some(mut surface) = SpriteSurface::from_window(window, 320, 240) else {
//!         return; // 当前后端不支持：降级
//!     };
//!     // 实际用法把 surface 与 batch 保存在视图状态中跨帧复用
//!     let mut batch = SpriteBatch::new(320, 240);
//!     batch.push(Sprite::new(atlas.region("hero").unwrap()).position(160.0, 120.0));
//!     let _ = surface.render(window, bounds, atlas, &batch, Camera2D::default(), None, [12, 18, 34, 255]);
//! }
//! ```

use std::collections::HashMap;
use std::error::Error;
use std::fmt;

mod anim;
pub use anim::{
    AnimError, AnimationController, AnimationEvent, AnimationFrame, AnimationId, AnimationMachine,
    AnimationState, ControllerEffect, ControllerState, LoopMode, Transition, TransitionTrigger,
    TriggerId,
};

mod instanced;
pub use instanced::paint_batch;

mod nine_slice;
pub use nine_slice::NineSlice;

mod packer;
pub use packer::{
    AtlasManifest, MANIFEST_VERSION, PackOptions, PackedAtlas, PackerInput, pack_atlas,
};

#[cfg(feature = "atlas-cli")]
mod atlas_cli;
#[cfg(feature = "atlas-cli")]
pub use atlas_cli::{
    PACK_HELP, PackCliOptions, PackCliReport, format_report, pack_png_files, parse_pack_args,
};

#[cfg(feature = "gpu")]
mod surface;
#[cfg(feature = "gpu")]
pub use surface::SpriteSurface;

/// 精灵系统的错误类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpriteError {
    /// 图集或目标缓冲尺寸非法（0 或溢出）。
    InvalidSize,
    /// 像素长度与宽高 × 4 不符。
    InvalidPixelLength {
        /// 期望的 RGBA8 字节数。
        expected: usize,
        /// 实际字节数。
        actual: usize,
    },
    /// 图集区域超出图集边界或尺寸为 0。
    RegionOutOfBounds {
        /// 区域名称（命名区域）或描述。
        name: String,
    },
    /// 上传离屏纹理失败（需 `gpu` feature）。
    #[cfg(feature = "gpu")]
    Gpu(String),
    /// 提交核心 GPU 实例化精灵批失败。
    Paint(String),
    /// 图集打包或清单解析失败。
    PackFailed(String),
}

impl fmt::Display for SpriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSize => write!(f, "精灵图集或目标缓冲尺寸非法"),
            Self::InvalidPixelLength { expected, actual } => {
                write!(f, "RGBA8 像素长度不符：期望 {expected}，实际 {actual}")
            }
            Self::RegionOutOfBounds { name } => write!(f, "图集区域越界：{name}"),
            #[cfg(feature = "gpu")]
            Self::Gpu(message) => write!(f, "上传精灵离屏纹理失败：{message}"),
            Self::Paint(message) => write!(f, "提交核心实例化精灵批失败：{message}"),
            Self::PackFailed(message) => write!(f, "图集打包或清单解析失败：{message}"),
        }
    }
}

impl Error for SpriteError {}

/// 图集内的一块矩形区域（像素坐标，原点在左上角）。
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct AtlasRegion {
    /// 左上角 x（像素）。
    pub x: u32,
    /// 左上角 y（像素）。
    pub y: u32,
    /// 宽度（像素）。
    pub width: u32,
    /// 高度（像素）。
    pub height: u32,
}

impl AtlasRegion {
    /// 转换为 `[u0, v0, u1, v1]` 归一化纹理坐标。
    pub fn uv(&self, atlas_width: u32, atlas_height: u32) -> [f32; 4] {
        let aw = atlas_width.max(1) as f32;
        let ah = atlas_height.max(1) as f32;
        [
            self.x as f32 / aw,
            self.y as f32 / ah,
            (self.x + self.width) as f32 / aw,
            (self.y + self.height) as f32 / ah,
        ]
    }

    /// 区域尺寸 `(width, height)`。
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }
}

/// RGBA8 图集：保存像素与命名区域，供多个精灵共享一次纹理上传。
#[derive(Clone, Debug)]
pub struct Atlas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    regions: HashMap<String, AtlasRegion>,
}

impl Atlas {
    /// 从紧凑 RGBA8 像素创建图集（`pixels.len()` 必须恰为 `width * height * 4`）。
    pub fn from_rgba(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, SpriteError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|count| count.checked_mul(4))
            .ok_or(SpriteError::InvalidSize)?;
        if width == 0 || height == 0 {
            return Err(SpriteError::InvalidSize);
        }
        if pixels.len() != expected {
            return Err(SpriteError::InvalidPixelLength {
                expected,
                actual: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
            regions: HashMap::new(),
        })
    }

    /// 添加命名区域；区域需非零且完整落在图集内。
    pub fn with_region(
        mut self,
        name: impl Into<String>,
        region: AtlasRegion,
    ) -> Result<Self, SpriteError> {
        let name = name.into();
        if region.width == 0 || region.height == 0 {
            return Err(SpriteError::RegionOutOfBounds { name });
        }
        let right = region
            .x
            .checked_add(region.width)
            .ok_or_else(|| SpriteError::RegionOutOfBounds { name: name.clone() })?;
        let bottom = region
            .y
            .checked_add(region.height)
            .ok_or_else(|| SpriteError::RegionOutOfBounds { name: name.clone() })?;
        if right > self.width || bottom > self.height {
            return Err(SpriteError::RegionOutOfBounds { name });
        }
        self.regions.insert(name, region);
        Ok(self)
    }

    /// 图集宽度（像素）。
    pub fn width(&self) -> u32 {
        self.width
    }

    /// 图集高度（像素）。
    pub fn height(&self) -> u32 {
        self.height
    }

    /// RGBA8 像素切片。
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// 所有命名区域。
    pub fn regions(&self) -> &HashMap<String, AtlasRegion> {
        &self.regions
    }

    /// 按名称查找区域。
    pub fn region(&self, name: &str) -> Option<AtlasRegion> {
        self.regions.get(name).copied()
    }

    /// 区域的归一化 UV 坐标 `[u0, v0, u1, v1]`。
    pub fn uv(&self, region: &AtlasRegion) -> [f32; 4] {
        region.uv(self.width, self.height)
    }

    /// 从 JSON 清单与打包好的 RGBA8 像素还原图集。
    ///
    /// 清单版本、图集尺寸与所有区域边界都会被校验，适用于 CLI 打包后在运行时加载。
    pub fn from_manifest(
        manifest: &crate::sprite::AtlasManifest,
        pixels: Vec<u8>,
    ) -> Result<Self, SpriteError> {
        if manifest.version != crate::sprite::MANIFEST_VERSION {
            return Err(SpriteError::PackFailed(format!(
                "不支持的图集清单版本：{}（期望 {}）",
                manifest.version,
                crate::sprite::MANIFEST_VERSION
            )));
        }
        let mut atlas = Self::from_rgba(manifest.width, manifest.height, pixels)?;
        for (name, region) in &manifest.regions {
            atlas = atlas.with_region(name.clone(), *region)?;
        }
        Ok(atlas)
    }
}

/// 按均匀网格切分的精灵表（帧动画常用）。
///
/// 每帧尺寸由 `(图集尺寸 - padding × (行列数 + 1)) / 行列数` 推导，四周与帧间均留
/// `padding` 像素，避免双线性采样时相邻帧渗色。
#[derive(Clone, Debug)]
pub struct SpriteSheet {
    atlas: Atlas,
    columns: u32,
    rows: u32,
    frame_width: u32,
    frame_height: u32,
    padding: u32,
}

impl SpriteSheet {
    /// 按 `columns × rows` 网格切分图集，`padding` 为帧间留白像素。
    pub fn new(atlas: Atlas, columns: u32, rows: u32, padding: u32) -> Result<Self, SpriteError> {
        if columns == 0 || rows == 0 {
            return Err(SpriteError::InvalidSize);
        }
        let usable_w = atlas
            .width()
            .saturating_sub(padding.saturating_mul(columns + 1));
        let usable_h = atlas
            .height()
            .saturating_sub(padding.saturating_mul(rows + 1));
        let frame_width = usable_w / columns;
        let frame_height = usable_h / rows;
        if frame_width == 0 || frame_height == 0 {
            return Err(SpriteError::InvalidSize);
        }
        // 最后一帧必须完整落在图集内。
        let last = AtlasRegion {
            x: padding + (columns - 1) * (frame_width + padding),
            y: padding + (rows - 1) * (frame_height + padding),
            width: frame_width,
            height: frame_height,
        };
        if last.x + last.width > atlas.width() || last.y + last.height > atlas.height() {
            return Err(SpriteError::InvalidSize);
        }
        Ok(Self {
            atlas,
            columns,
            rows,
            frame_width,
            frame_height,
            padding,
        })
    }

    /// 只读图集引用。
    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    /// 列数。
    pub fn columns(&self) -> u32 {
        self.columns
    }

    /// 行数。
    pub fn rows(&self) -> u32 {
        self.rows
    }

    /// 单帧像素尺寸。
    pub fn frame_size(&self) -> (u32, u32) {
        (self.frame_width, self.frame_height)
    }

    /// 总帧数。
    pub fn frame_count(&self) -> usize {
        (self.columns as usize).saturating_mul(self.rows as usize)
    }

    /// 按行优先顺序取第 `index` 帧区域。
    pub fn frame(&self, index: usize) -> Option<AtlasRegion> {
        if index >= self.frame_count() {
            return None;
        }
        let col = (index % self.columns as usize) as u32;
        let row = (index / self.columns as usize) as u32;
        Some(AtlasRegion {
            x: self.padding + col * (self.frame_width + self.padding),
            y: self.padding + row * (self.frame_height + self.padding),
            width: self.frame_width,
            height: self.frame_height,
        })
    }

    /// 按名称取图集区域。
    pub fn named(&self, name: &str) -> Option<AtlasRegion> {
        self.atlas.region(name)
    }
}

/// 单个精灵的世界空间参数。
///
/// 位置表示旋转/缩放后的中心点；`rotation` 为屏幕坐标系下的顺时针弧度；`tint` 与图集
/// 采样颜色逐通道相乘；`z` 越小越先绘制（`$z$` 大的覆盖在上层）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sprite {
    /// 图集区域（决定 UV 与默认宽高）。
    pub region: AtlasRegion,
    /// 世界空间中心坐标。
    pub position: [f32; 2],
    /// 世界空间尺寸（未乘 `scale`）。
    pub size: [f32; 2],
    /// 顺时针旋转弧度。
    pub rotation: f32,
    /// 横纵缩放。
    pub scale: [f32; 2],
    /// 颜色乘算与整体透明度（RGBA8）。
    pub tint: [u8; 4],
    /// 绘制层级（升序，稳定排序）。
    pub z: f32,
    /// 水平翻转 UV。
    pub flip_x: bool,
    /// 垂直翻转 UV。
    pub flip_y: bool,
}

impl Sprite {
    /// 用区域默认尺寸创建精灵，位于原点，无旋转/缩放，白色不透明。
    pub fn new(region: AtlasRegion) -> Self {
        Self {
            region,
            position: [0.0, 0.0],
            size: [region.width as f32, region.height as f32],
            rotation: 0.0,
            scale: [1.0, 1.0],
            tint: [255, 255, 255, 255],
            z: 0.0,
            flip_x: false,
            flip_y: false,
        }
    }

    /// 设置世界空间中心坐标。
    pub fn position(mut self, x: f32, y: f32) -> Self {
        self.position = [x, y];
        self
    }

    /// 设置世界空间尺寸（未乘缩放）。
    pub fn size(mut self, width: f32, height: f32) -> Self {
        self.size = [width, height];
        self
    }

    /// 设置顺时针旋转弧度。
    pub fn rotation(mut self, radians: f32) -> Self {
        self.rotation = radians;
        self
    }

    /// 设置横纵缩放。
    pub fn scale(mut self, x: f32, y: f32) -> Self {
        self.scale = [x, y];
        self
    }

    /// 设置统一缩放。
    pub fn scale_uniform(mut self, value: f32) -> Self {
        self.scale = [value, value];
        self
    }

    /// 设置 tint 与透明度（RGBA8）。
    pub fn tint(mut self, tint: [u8; 4]) -> Self {
        self.tint = tint;
        self
    }

    /// 设置绘制层级。
    pub fn z(mut self, z: f32) -> Self {
        self.z = z;
        self
    }

    /// 设置水平/垂直 UV 翻转。
    pub fn flip(mut self, x: bool, y: bool) -> Self {
        self.flip_x = x;
        self.flip_y = y;
        self
    }
}

/// 正交相机：把世界坐标映射到目标像素坐标。
///
/// `center` 映射到目标中心；`zoom > 1.0` 放大世界，`rotation` 顺时针旋转相机视野。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera2D {
    /// 相机注视的世界坐标。
    pub center: [f32; 2],
    /// 缩放倍率（正数，内部钳制到 `0.01..=100.0`）。
    pub zoom: f32,
    /// 相机旋转弧度（顺时针）。
    pub rotation: f32,
}

impl Default for Camera2D {
    fn default() -> Self {
        Self {
            center: [0.0, 0.0],
            zoom: 1.0,
            rotation: 0.0,
        }
    }
}

impl Camera2D {
    /// 创建正交相机。
    pub fn new(center: [f32; 2], zoom: f32, rotation: f32) -> Self {
        Self {
            center,
            zoom: zoom.clamp(0.01, 100.0),
            rotation,
        }
    }

    /// 设置相机中心。
    pub fn center(mut self, x: f32, y: f32) -> Self {
        self.center = [x, y];
        self
    }

    /// 设置缩放倍率。
    pub fn zoom(mut self, zoom: f32) -> Self {
        self.zoom = zoom.clamp(0.01, 100.0);
        self
    }

    /// 设置旋转弧度。
    pub fn rotation(mut self, radians: f32) -> Self {
        self.rotation = radians;
        self
    }

    /// 为目标视口尺寸生成二维仿射变换矩阵 `[a, b, c, d, tx, ty]`。
    ///
    /// 变换规则：`x' = a·x + c·y + tx`，`y' = b·x + d·y + ty`。
    pub fn transform(&self, viewport: [f32; 2]) -> OrthoTransform {
        let zoom = self.zoom.clamp(0.01, 100.0);
        let (sin, cos) = self.rotation.sin_cos();
        // 相机顺时针旋转 rotation 等价于世界逆时针旋转 -rotation。
        let a = zoom * cos;
        let b = -zoom * sin;
        let c = zoom * sin;
        let d = zoom * cos;
        let tx = viewport[0] * 0.5 - (a * self.center[0] + c * self.center[1]);
        let ty = viewport[1] * 0.5 - (b * self.center[0] + d * self.center[1]);
        OrthoTransform { a, b, c, d, tx, ty }
    }
}

/// 正交相机的二维仿射变换（`x' = a·x + c·y + tx`，`y' = b·x + d·y + ty`）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrthoTransform {
    /// 矩阵元素 a。
    pub a: f32,
    /// 矩阵元素 b。
    pub b: f32,
    /// 矩阵元素 c。
    pub c: f32,
    /// 矩阵元素 d。
    pub d: f32,
    /// 平移 x。
    pub tx: f32,
    /// 平移 y。
    pub ty: f32,
}

impl OrthoTransform {
    /// 把一个世界坐标点变换到目标像素坐标。
    pub fn apply(&self, p: [f32; 2]) -> [f32; 2] {
        [
            self.a * p[0] + self.c * p[1] + self.tx,
            self.b * p[0] + self.d * p[1] + self.ty,
        ]
    }
}

/// 目标像素空间中的矩形裁剪区。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClipRect {
    /// 左上角 x。
    pub x: u32,
    /// 左上角 y。
    pub y: u32,
    /// 宽度。
    pub width: u32,
    /// 高度。
    pub height: u32,
}

impl ClipRect {
    /// 裁剪区右下角（不含）。
    pub fn max(&self) -> (u32, u32) {
        (
            self.x.saturating_add(self.width),
            self.y.saturating_add(self.height),
        )
    }

    /// 判断目标像素点是否落在裁剪区内。
    pub fn contains(&self, x: u32, y: u32) -> bool {
        let (max_x, max_y) = self.max();
        x >= self.x && x < max_x && y >= self.y && y < max_y
    }
}

/// 烘焙后的精灵四边形（供 CPU 光栅化或未来 GPU 实例化使用）。
///
/// 四个角按左上、右上、右下、左下排列，UV 与角一一对应。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteQuad {
    /// 目标像素空间的四个顶点。
    pub corners: [[f32; 2]; 4],
    /// 与顶点对应的图集归一化 UV。
    pub uv: [[f32; 2]; 4],
    /// tint（RGBA8）。
    pub tint: [u8; 4],
    /// 绘制层级。
    pub z: f32,
}

/// 精灵批：累积精灵、按相机烘焙四边形、z 排序并光栅化到 RGBA8 目标缓冲。
#[derive(Clone, Debug, Default)]
pub struct SpriteBatch {
    width: u32,
    height: u32,
    sprites: Vec<Sprite>,
}

impl SpriteBatch {
    /// 创建目标尺寸为 `width × height` 的空精灵批。
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            sprites: Vec::new(),
        }
    }

    /// 调整目标尺寸。
    pub fn resize(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
    }

    /// 目标尺寸 `(width, height)`。
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// 已加入的精灵数量。
    pub fn len(&self) -> usize {
        self.sprites.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.sprites.is_empty()
    }

    /// 加入一个精灵。
    pub fn push(&mut self, sprite: Sprite) {
        self.sprites.push(sprite);
    }

    /// 批量加入精灵。
    pub fn extend(&mut self, sprites: impl IntoIterator<Item = Sprite>) {
        self.sprites.extend(sprites);
    }

    /// 清空精灵（保留目标尺寸与容量）。
    pub fn clear(&mut self) {
        self.sprites.clear();
    }

    /// 已加入精灵的只读切片。
    pub fn sprites(&self) -> &[Sprite] {
        &self.sprites
    }

    /// 按 z 升序稳定排序（同 z 保持加入顺序）。
    pub fn sort_by_z(&mut self) {
        self.sprites.sort_by(|a, b| a.z.total_cmp(&b.z));
    }

    /// 按相机变换烘焙全部精灵并做视口/裁剪剔除，返回按 z 升序排列的四边形。
    ///
    /// 四边形 UV 为图集归一化坐标，由 `atlas` 决定区域映射。
    pub fn build(
        &self,
        atlas: &Atlas,
        camera: Camera2D,
        clip: Option<ClipRect>,
    ) -> Vec<SpriteQuad> {
        if self.width == 0 || self.height == 0 {
            return Vec::new();
        }
        let transform = camera.transform([self.width as f32, self.height as f32]);
        let (min_x, min_y, max_x, max_y) = match clip {
            Some(clip) => {
                let (cx, cy) = clip.max();
                (
                    clip.x.min(self.width) as f32,
                    clip.y.min(self.height) as f32,
                    cx.min(self.width) as f32,
                    cy.min(self.height) as f32,
                )
            }
            None => (0.0, 0.0, self.width as f32, self.height as f32),
        };
        let mut quads: Vec<(f32, usize, SpriteQuad)> = Vec::with_capacity(self.sprites.len());
        for (index, sprite) in self.sprites.iter().enumerate() {
            if sprite.region.width == 0 || sprite.region.height == 0 {
                continue;
            }
            let hw = sprite.size[0] * sprite.scale[0] * 0.5;
            let hh = sprite.size[1] * sprite.scale[1] * 0.5;
            let (sin, cos) = sprite.rotation.sin_cos();
            let local = [[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]];
            let mut corners = [[0.0f32; 2]; 4];
            let mut xs = [f32::MAX; 4];
            let mut ys = [f32::MAX; 4];
            for (i, [lx, ly]) in local.iter().enumerate() {
                let wx = sprite.position[0] + lx * cos - ly * sin;
                let wy = sprite.position[1] + lx * sin + ly * cos;
                let p = transform.apply([wx, wy]);
                corners[i] = p;
                xs[i] = p[0];
                ys[i] = p[1];
            }
            // 视口/裁剪区包围盒剔除：完全在矩形外则跳过。
            let quad_min_x = xs.iter().copied().fold(f32::MAX, f32::min);
            let quad_max_x = xs.iter().copied().fold(f32::MIN, f32::max);
            let quad_min_y = ys.iter().copied().fold(f32::MAX, f32::min);
            let quad_max_y = ys.iter().copied().fold(f32::MIN, f32::max);
            if quad_max_x <= min_x
                || quad_min_x >= max_x
                || quad_max_y <= min_y
                || quad_min_y >= max_y
            {
                continue;
            }
            let [u0, v0, u1, v1] = atlas.uv(&sprite.region);
            let uv_base = [[u0, v0], [u1, v0], [u1, v1], [u0, v1]];
            let uv = match (sprite.flip_x, sprite.flip_y) {
                (false, false) => uv_base,
                (true, false) => [uv_base[1], uv_base[0], uv_base[3], uv_base[2]],
                (false, true) => [uv_base[3], uv_base[2], uv_base[1], uv_base[0]],
                (true, true) => [uv_base[2], uv_base[3], uv_base[0], uv_base[1]],
            };
            quads.push((
                sprite.z,
                index,
                SpriteQuad {
                    corners,
                    uv,
                    tint: sprite.tint,
                    z: sprite.z,
                },
            ));
        }
        quads.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        quads.into_iter().map(|(_, _, quad)| quad).collect()
    }

    /// 把精灵批光栅化到已有的 RGBA8 目标缓冲，返回实际绘制的四边形数。
    ///
    /// 目标缓冲原像素作为背景保留，精灵按 src-over 混合；`clip` 限定可写区域。
    pub fn rasterize(
        &self,
        atlas: &Atlas,
        camera: Camera2D,
        clip: Option<ClipRect>,
        target: &mut [u8],
    ) -> Result<usize, SpriteError> {
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|count| count.checked_mul(4))
            .ok_or(SpriteError::InvalidSize)?;
        if self.width == 0 || self.height == 0 {
            return Err(SpriteError::InvalidSize);
        }
        if target.len() != expected {
            return Err(SpriteError::InvalidPixelLength {
                expected,
                actual: target.len(),
            });
        }
        let quads = self.build(atlas, camera, clip);
        let (min_x, min_y, max_x, max_y) = match clip {
            Some(clip) => {
                let (cx, cy) = clip.max();
                (
                    clip.x.min(self.width) as i32,
                    clip.y.min(self.height) as i32,
                    cx.min(self.width) as i32,
                    cy.min(self.height) as i32,
                )
            }
            None => (0, 0, self.width as i32, self.height as i32),
        };
        let mut drawn = 0usize;
        for quad in &quads {
            if rasterize_quad(atlas, quad, min_x, min_y, max_x, max_y, self.width, target) {
                drawn += 1;
            }
        }
        Ok(drawn)
    }

    /// 用背景色创建 RGBA8 目标缓冲并光栅化全部精灵，返回 `(像素, 绘制四边形数)`。
    pub fn render_rgba(
        &self,
        atlas: &Atlas,
        camera: Camera2D,
        clip: Option<ClipRect>,
        background: [u8; 4],
    ) -> Result<(Vec<u8>, usize), SpriteError> {
        let len = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|count| count.checked_mul(4))
            .ok_or(SpriteError::InvalidSize)?;
        if self.width == 0 || self.height == 0 {
            return Err(SpriteError::InvalidSize);
        }
        let mut target = vec![0u8; len];
        for pixel in target.chunks_exact_mut(4) {
            pixel.copy_from_slice(&background);
        }
        let drawn = self.rasterize(atlas, camera, clip, &mut target)?;
        Ok((target, drawn))
    }
}

/// 将四边形按逆仿射映射逐像素采样并混合到目标缓冲；返回是否实际写入像素。
fn rasterize_quad(
    atlas: &Atlas,
    quad: &SpriteQuad,
    min_x: i32,
    min_y: i32,
    max_x: i32,
    max_y: i32,
    target_width: u32,
    target: &mut [u8],
) -> bool {
    let p0 = quad.corners[0];
    let e0 = [quad.corners[1][0] - p0[0], quad.corners[1][1] - p0[1]];
    let e1 = [quad.corners[3][0] - p0[0], quad.corners[3][1] - p0[1]];
    let det = e0[0] * e1[1] - e0[1] * e1[0];
    if det.abs() < 1e-5 {
        return false;
    }
    let inv_det = 1.0 / det;
    let xs = quad.corners.map(|c| c[0]);
    let ys = quad.corners.map(|c| c[1]);
    let x0 = xs
        .iter()
        .copied()
        .fold(f32::MAX, f32::min)
        .floor()
        .max(min_x as f32) as i32;
    let x1 = xs
        .iter()
        .copied()
        .fold(f32::MIN, f32::max)
        .ceil()
        .min(max_x as f32) as i32;
    let y0 = ys
        .iter()
        .copied()
        .fold(f32::MAX, f32::min)
        .floor()
        .max(min_y as f32) as i32;
    let y1 = ys
        .iter()
        .copied()
        .fold(f32::MIN, f32::max)
        .ceil()
        .min(max_y as f32) as i32;
    if x0 >= x1 || y0 >= y1 {
        return false;
    }
    let uv0 = quad.uv[0];
    let du = [quad.uv[1][0] - uv0[0], quad.uv[1][1] - uv0[1]];
    let dv = [quad.uv[3][0] - uv0[0], quad.uv[3][1] - uv0[1]];
    let aw = atlas.width() as f32;
    let ah = atlas.height() as f32;
    let tint = quad.tint.map(|v| v as f32 / 255.0);
    let mut wrote = false;

    for y in y0..y1 {
        let py = y as f32 + 0.5;
        for x in x0..x1 {
            let px = x as f32 + 0.5;
            let dx = px - p0[0];
            let dy = py - p0[1];
            let u = (dx * e1[1] - dy * e1[0]) * inv_det;
            let v = (e0[0] * dy - e0[1] * dx) * inv_det;
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                continue;
            }
            // 双线性采样限制在区域半像素内，避免读到相邻帧；预乘 Alpha 避免透明边缘发黑。
            let su = (uv0[0] + u * du[0] + v * dv[0]) * aw - 0.5;
            let sv = (uv0[1] + u * du[1] + v * dv[1]) * ah - 0.5;
            let [r, g, b, a] = sample_premultiplied(atlas, su, sv, uv0, du, dv, aw, ah);
            // `sample_premultiplied` 返回 0..=255 的预乘颜色与 alpha，tint 为 0..=1。
            let alpha = (a / 255.0) * tint[3];
            if alpha <= 0.0 {
                continue;
            }
            let sr = r * tint[0] * tint[3];
            let sg = g * tint[1] * tint[3];
            let sb = b * tint[2] * tint[3];
            let idx = (y as u32 * target_width + x as u32) as usize * 4;
            let inv_a = 1.0 - alpha;
            let dst = &mut target[idx..idx + 4];
            dst[0] = (sr + dst[0] as f32 * inv_a).round().clamp(0.0, 255.0) as u8;
            dst[1] = (sg + dst[1] as f32 * inv_a).round().clamp(0.0, 255.0) as u8;
            dst[2] = (sb + dst[2] as f32 * inv_a).round().clamp(0.0, 255.0) as u8;
            dst[3] = (alpha * 255.0 + dst[3] as f32 * inv_a)
                .round()
                .clamp(0.0, 255.0) as u8;
            wrote = true;
        }
    }
    wrote
}

/// 在目标区域内做预乘 Alpha 的双线性采样，返回预乘后的 `[r, g, b, a]`（0..=255 浮点）。
fn sample_premultiplied(
    atlas: &Atlas,
    su: f32,
    sv: f32,
    uv0: [f32; 2],
    du: [f32; 2],
    dv: [f32; 2],
    aw: f32,
    ah: f32,
) -> [f32; 4] {
    // 由 UV 组合范围反推当前精灵所属矩形区域的半像素内边界。
    let u_min = uv0[0]
        .min(uv0[0] + du[0])
        .min(uv0[0] + dv[0])
        .min(uv0[0] + du[0] + dv[0])
        * aw;
    let u_max = uv0[0]
        .max(uv0[0] + du[0])
        .max(uv0[0] + dv[0])
        .max(uv0[0] + du[0] + dv[0])
        * aw;
    let v_min = uv0[1]
        .min(uv0[1] + du[1])
        .min(uv0[1] + dv[1])
        .min(uv0[1] + du[1] + dv[1])
        * ah;
    let v_max = uv0[1]
        .max(uv0[1] + du[1])
        .max(uv0[1] + dv[1])
        .max(uv0[1] + du[1] + dv[1])
        * ah;
    let x0 = su.floor().clamp(u_min, (u_max - 1.0).max(u_min));
    let y0 = sv.floor().clamp(v_min, (v_max - 1.0).max(v_min));
    let x1 = (x0 + 1.0).min(u_max - 1.0).max(u_min);
    let y1 = (y0 + 1.0).min(v_max - 1.0).max(v_min);
    let fx = (su - x0).clamp(0.0, 1.0);
    let fy = (sv - y0).clamp(0.0, 1.0);
    let mut acc = [0.0f32; 4];
    for (y_idx, wy) in [(y0, 1.0 - fy), (y1, fy)] {
        for (ix, wx) in [(x0, 1.0 - fx), (x1, fx)] {
            let w = wx * wy;
            let p = sample_premultiplied_nearest(atlas, ix, y_idx);
            for c in 0..4 {
                acc[c] += p[c] * w;
            }
        }
    }
    acc
}

/// 读取单个预乘 Alpha 图集像素；越界返回全透明。
fn sample_premultiplied_nearest(atlas: &Atlas, x: f32, y: f32) -> [f32; 4] {
    let ix = x.round() as i32;
    let y_idx = y.round() as i32;
    if ix < 0 || y_idx < 0 || ix >= atlas.width() as i32 || y_idx >= atlas.height() as i32 {
        return [0.0; 4];
    }
    let idx = (y_idx as u32 * atlas.width() + ix as u32) as usize * 4;
    let p = &atlas.pixels()[idx..idx + 4];
    let a = p[3] as f32;
    let scale = a / 255.0;
    [
        p[0] as f32 * scale,
        p[1] as f32 * scale,
        p[2] as f32 * scale,
        a,
    ]
}

// 单元测试集中在文件末尾，避免夹在被测实现之间。
#[cfg(test)]
mod tests {
    use super::*;

    /// 创建一张 8×8 图集：左半纯红、右半纯绿，另含一块蓝色命名区域。
    fn test_atlas() -> Atlas {
        let mut pixels = vec![0u8; 8 * 8 * 4];
        for y in 0..8 {
            for x in 0..8 {
                let idx = (y * 8 + x) * 4;
                let color = if x < 4 {
                    [255, 0, 0, 255]
                } else {
                    [0, 255, 0, 255]
                };
                pixels[idx..idx + 4].copy_from_slice(&color);
            }
        }
        Atlas::from_rgba(8, 8, pixels)
            .unwrap()
            .with_region(
                "red",
                AtlasRegion {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 8,
                },
            )
            .unwrap()
            .with_region(
                "green",
                AtlasRegion {
                    x: 4,
                    y: 0,
                    width: 4,
                    height: 8,
                },
            )
            .unwrap()
    }

    /// 世界坐标与目标像素坐标重合（1:1）的相机，方便测试断言。
    fn screen_camera(width: u32, height: u32) -> Camera2D {
        Camera2D::new([width as f32 * 0.5, height as f32 * 0.5], 1.0, 0.0)
    }

    fn pixel_at(buf: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let idx = (y * width + x) as usize * 4;
        [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
    }

    #[test]
    fn atlas_validates_pixels_and_regions() {
        assert_eq!(
            Atlas::from_rgba(2, 2, vec![0; 7]).unwrap_err(),
            SpriteError::InvalidPixelLength {
                expected: 16,
                actual: 7
            }
        );
        assert_eq!(
            Atlas::from_rgba(0, 2, vec![]).unwrap_err(),
            SpriteError::InvalidSize
        );
        let atlas = test_atlas();
        assert_eq!(
            atlas.uv(&atlas.region("red").unwrap()),
            [0.0, 0.0, 0.5, 1.0]
        );
        assert_eq!(
            atlas.uv(&atlas.region("green").unwrap()),
            [0.5, 0.0, 1.0, 1.0]
        );
        assert!(matches!(
            Atlas::from_rgba(4, 4, vec![0; 64]).unwrap().with_region(
                "bad",
                AtlasRegion {
                    x: 2,
                    y: 0,
                    width: 3,
                    height: 2
                }
            ),
            Err(SpriteError::RegionOutOfBounds { .. })
        ));
    }

    #[test]
    fn sprite_sheet_slices_grid_with_padding() {
        let mut pixels = vec![0u8; 12 * 12 * 4];
        for p in pixels.chunks_exact_mut(4) {
            p.copy_from_slice(&[10, 20, 30, 255]);
        }
        let atlas = Atlas::from_rgba(12, 12, pixels).unwrap();
        let sheet = SpriteSheet::new(atlas, 2, 2, 2).unwrap();
        assert_eq!(sheet.frame_size(), (3, 3));
        assert_eq!(sheet.frame_count(), 4);
        assert_eq!(
            sheet.frame(0),
            Some(AtlasRegion {
                x: 2,
                y: 2,
                width: 3,
                height: 3
            })
        );
        assert_eq!(
            sheet.frame(3),
            Some(AtlasRegion {
                x: 7,
                y: 7,
                width: 3,
                height: 3
            })
        );
        assert_eq!(sheet.frame(4), None);
        assert_eq!(
            SpriteSheet::new(test_atlas(), 0, 2, 0).unwrap_err(),
            SpriteError::InvalidSize
        );
    }

    #[test]
    fn camera_ortho_transform_maps_center_zoom_and_rotation() {
        let cam = Camera2D::new([10.0, 20.0], 2.0, 0.0);
        let t = cam.transform([100.0, 80.0]);
        assert_eq!(t.apply([10.0, 20.0]), [50.0, 40.0]);
        assert_eq!(t.apply([15.0, 20.0]), [60.0, 40.0]);
        let rotated =
            Camera2D::new([0.0, 0.0], 1.0, std::f32::consts::FRAC_PI_2).transform([100.0, 100.0]);
        let p = rotated.apply([10.0, 0.0]);
        assert!((p[0] - 50.0).abs() < 1e-4 && (p[1] - 40.0).abs() < 1e-4);
    }

    #[test]
    fn batch_sorts_by_z_and_culls_out_of_view() {
        let atlas = test_atlas();
        let red = atlas.region("red").unwrap();
        let batch = SpriteBatch::new(16, 16);
        let sprites = vec![
            Sprite::new(red).position(8.0, 8.0).z(2.0),
            Sprite::new(red).position(2.0, 8.0).z(-1.0),
            Sprite::new(red).position(-20.0, 8.0).z(0.0),
        ];
        let batch = {
            let mut b = batch;
            b.extend(sprites);
            b
        };
        let quads = batch.build(&atlas, screen_camera(16, 16), None);
        assert_eq!(quads.len(), 2);
        assert_eq!(quads[0].z, -1.0);
        assert_eq!(quads[1].z, 2.0);
        // 裁剪区只保留右半，剔除位于 x=2 的精灵。
        let clipped = batch.build(
            &atlas,
            screen_camera(16, 16),
            Some(ClipRect {
                x: 4,
                y: 0,
                width: 12,
                height: 16,
            }),
        );
        assert_eq!(clipped.len(), 1);
        assert_eq!(clipped[0].z, 2.0);
    }

    #[test]
    fn batch_build_applies_uv_flip() {
        let atlas = test_atlas();
        let mut batch = SpriteBatch::new(16, 16);
        batch.push(Sprite::new(atlas.region("red").unwrap()).position(8.0, 8.0));
        batch.push(
            Sprite::new(atlas.region("green").unwrap())
                .position(8.0, 8.0)
                .flip(true, true),
        );
        let quads = batch.build(&atlas, screen_camera(16, 16), None);
        assert_eq!(quads.len(), 2);
        let normal = atlas.uv(&atlas.region("red").unwrap());
        assert_eq!(quads[0].uv[0], [normal[0], normal[1]]);
        assert_eq!(quads[0].uv[2], [normal[2], normal[3]]);
        let flipped = atlas.uv(&atlas.region("green").unwrap());
        assert_eq!(quads[1].uv[0], [flipped[2], flipped[3]]);
        assert_eq!(quads[1].uv[2], [flipped[0], flipped[1]]);
    }

    #[test]
    fn rasterize_applies_tint_and_clip() {
        let atlas = test_atlas();
        let red = atlas.region("red").unwrap();
        let mut batch = SpriteBatch::new(8, 8);
        batch.push(
            Sprite::new(red)
                .position(4.0, 4.0)
                .size(4.0, 4.0)
                .tint([128, 255, 255, 255]),
        );
        let (out, drawn) = batch
            .render_rgba(&atlas, screen_camera(8, 8), None, [0, 0, 0, 255])
            .unwrap();
        assert_eq!(drawn, 1);
        // 红色区域 × 半强度红 tint = 半红，且仅在 4×4 中心区域。
        assert_eq!(pixel_at(&out, 8, 3, 3), [128, 0, 0, 255]);
        assert_eq!(pixel_at(&out, 8, 0, 0), [0, 0, 0, 255]);

        // 裁剪区限制写入范围：只在右上 4×4 可写。
        let (clipped, drawn) = batch
            .render_rgba(
                &atlas,
                screen_camera(8, 8),
                Some(ClipRect {
                    x: 4,
                    y: 0,
                    width: 4,
                    height: 4,
                }),
                [0, 0, 0, 255],
            )
            .unwrap();
        assert_eq!(drawn, 1);
        assert_eq!(pixel_at(&clipped, 8, 5, 2), [128, 0, 0, 255]);
        assert_eq!(pixel_at(&clipped, 8, 3, 3), [0, 0, 0, 255]);
    }

    #[test]
    fn rasterize_supports_rotation_transparency_and_z_order() {
        let atlas = test_atlas();
        let red = atlas.region("red").unwrap();
        let green = atlas.region("green").unwrap();
        let mut batch = SpriteBatch::new(16, 16);
        batch.push(Sprite::new(red).position(8.0, 8.0).size(8.0, 8.0).z(0.0));
        batch.push(
            Sprite::new(green)
                .position(8.0, 8.0)
                .size(8.0, 8.0)
                .rotation(std::f32::consts::FRAC_PI_4)
                .tint([255, 255, 255, 128])
                .z(1.0),
        );
        let (out, drawn) = batch
            .render_rgba(&atlas, screen_camera(16, 16), None, [0, 0, 0, 255])
            .unwrap();
        assert_eq!(drawn, 2);
        // 旋转 45° 的绿菱形覆盖中心，与底下的红色半透明混合。
        let center = pixel_at(&out, 16, 8, 8);
        assert!(center[1] > 0 && center[0] > 0, "中心应红绿混合：{center:?}");
        // 角落只有红色（绿色菱形未覆盖）。
        assert_eq!(pixel_at(&out, 16, 4, 4), [255, 0, 0, 255]);
    }

    #[test]
    fn rasterize_rejects_wrong_target_length() {
        let atlas = test_atlas();
        let batch = SpriteBatch::new(4, 4);
        assert_eq!(
            batch
                .rasterize(&atlas, Camera2D::default(), None, &mut [0u8; 3])
                .unwrap_err(),
            SpriteError::InvalidPixelLength {
                expected: 64,
                actual: 3
            }
        );
    }
}
