use crate::core::{TextureId, Vec2};

/// 角色运行时输出的渲染命令。
///
/// `DrawSprite` 的字段布局与 `rgpui_render::sprite::Sprite` 一一对应，
/// 宿主应用可直接翻译，无需二次查询资源表：
/// - `region` → `AtlasRegion { x: region[0], y: region[1], width: region[2], height: region[3] }`
/// - `position` / `scale` / `rotation` → `Sprite::position` / `scale` / `rotation`
/// - `flip_x` / `tint` → `Sprite::flip_x` / `Sprite::tint`
#[derive(Clone, Debug, PartialEq)]
pub enum RenderCommand {
    /// 绘制一个 sprite 纹理（含图集区域、翻转与颜色乘算）。
    DrawSprite {
        /// 要绘制的纹理标识。
        texture: TextureId,
        /// 图集区域像素坐标 `[x, y, width, height]`。
        region: [u32; 4],
        /// 是否水平翻转 UV。
        flip_x: bool,
        /// 颜色乘算与整体透明度（RGBA8）。
        tint: [u8; 4],
        /// 绘制位置。
        position: Vec2,
        /// 绘制缩放。
        scale: Vec2,
        /// 绘制旋转角度，单位为弧度。
        rotation: f32,
    },
}

/// 渲染后端桥接接口。
pub trait RenderBackend {
    /// 绘制一条角色渲染命令。
    fn draw_sprite(&mut self, cmd: &RenderCommand);
}
