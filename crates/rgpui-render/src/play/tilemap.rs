//! Tiled 瓦片地图（TMJ / TSJ 与 TMX / TSX）子集：图层、瓦片集、动画瓦片、视口剔除与碰撞导出。
//!
//! 支持 Tiled 导出的正交 JSON（TMJ / TSJ）与 XML（TMX / TSX）两种格式，解析后
//! 统一为同一 [`TileMap`] 结构，与 [`super::collision`] / [`crate::sprite`] 直接衔接：
//! - [`TileMap::from_json`] / [`TileMap::from_tmx`] 解析内嵌 tileset 的地图，
//!   `*_with_tilesets` 额外解析外部 `"source": "*.tsj"` 或 `<tileset source="*.tsx">`；
//! - [`TileMap::visible_sprites`] 按正交相机做视口剔除与局部帧动画，产出 [`Sprite`]
//!   列表，交给 [`crate::sprite::paint_batch`] 走核心 GPU 实例化管线；
//! - [`TileMap::add_object_colliders`] / [`TileMap::add_tile_colliders`] 把对象层与
//!   带 `collision` 属性的瓦片导出到 [`CollisionWorld`]。
//!
//! 支持无限地图分块（Tiled `chunks` / `<chunk>`，含负坐标），[`TileLayerData::tile_at`] /
//! [`TileLayerData::set_tile_at`] 按分块定位，视口剔除与碰撞导出只遍历可见分块。
//! base64 瓦片数据支持无压缩、zlib、gzip 与 zstd（TMJ 图层 / 分块字符串与 TMX `<data>` / `<chunk>`）。
//! 支持正交、等距（`isometric`）、交错（`staggered`）与六边形（`hexagonal`）网格，
//! 等距/交错/六边形地图由 [`TileMap::tile_to_world`] / [`TileMap::world_to_tile`] 做坐标换算，
//! 视口剔除按外接 AABB 精确裁剪；另支持 WANG/地形集、图像层与图层组
//! （递归合成偏移、不透明度、可见性、着色与 z 基址，最大嵌套 32 层），以及图像集合
//! tileset（每瓦片独立图片，由 [`TileMap::gid_image`] 查询）。
//! 当前不支持：其他未知压缩算法与图层类型；
//! 遇到这些结构返回明确错误或跳过，不会 panic。

use std::collections::HashMap;
use std::error::Error;
use std::fmt;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use serde_json::{Map, Value};

use crate::play::{Collider, ColliderId, CollisionWorld, Shape, SlopeDirection};
use crate::sprite::{AtlasRegion, Camera2D, Sprite};

/// 水平翻转标志（Tiled GID 高位）。
pub const GID_FLIP_H: u32 = 0x8000_0000;
/// 垂直翻转标志。
pub const GID_FLIP_V: u32 = 0x4000_0000;
/// 对角线翻转标志。
pub const GID_FLIP_D: u32 = 0x2000_0000;
/// 全部翻转标志掩码。
pub const GID_FLAGS: u32 = GID_FLIP_H | GID_FLIP_V | GID_FLIP_D;

/// 瓦片地图解析或查询错误。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TileMapError {
    /// JSON 解析失败。
    InvalidJson(String),
    /// XML 解析失败。
    InvalidXml(String),
    /// 必填字段缺失或格式非法。
    InvalidField(String),
    /// 仅支持正交、等距、交错或六边形地图。
    UnsupportedOrientation(String),
    /// 使用了当前不支持的地图/图层结构。
    UnsupportedFeature(String),
    /// 引用了未提供内容的外部 tileset。
    MissingTileset(String),
    /// 瓦片全局 ID 未落在任何 tileset 范围内。
    UnknownTileGid(u32),
    /// 地图或瓦片尺寸非法。
    InvalidSize,
}

impl fmt::Display for TileMapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidJson(message) => write!(f, "瓦片地图 JSON 非法：{message}"),
            Self::InvalidXml(message) => write!(f, "瓦片地图 XML 非法：{message}"),
            Self::InvalidField(field) => write!(f, "瓦片地图字段非法或缺失：{field}"),
            Self::UnsupportedOrientation(orientation) => {
                write!(
                    f,
                    "仅支持正交、等距、交错或六边形地图，实际为 {orientation}"
                )
            }
            Self::UnsupportedFeature(feature) => write!(f, "暂不支持的瓦片地图结构：{feature}"),
            Self::MissingTileset(source) => write!(f, "缺少外部 tileset 内容：{source}"),
            Self::UnknownTileGid(gid) => write!(f, "瓦片 GID 不在任何 tileset 中：{gid}"),
            Self::InvalidSize => write!(f, "瓦片地图或瓦片尺寸非法"),
        }
    }
}

impl Error for TileMapError {}

/// Tiled 自定义属性值。
#[derive(Clone, Debug, PartialEq)]
pub enum TileProperty {
    /// 布尔值。
    Bool(bool),
    /// 整数。
    Int(i64),
    /// 浮点数。
    Float(f64),
    /// 字符串。
    String(String),
}

impl TileProperty {
    /// 按布尔读取（字符串 `"true"` 也视为真）。
    pub fn as_bool(&self) -> bool {
        match self {
            Self::Bool(value) => *value,
            Self::Int(value) => *value != 0,
            Self::Float(value) => *value != 0.0,
            Self::String(value) => value == "true" || value == "1",
        }
    }

    /// 按整数读取。
    pub fn as_i64(&self) -> i64 {
        match self {
            Self::Bool(value) => i64::from(*value),
            Self::Int(value) => *value,
            Self::Float(value) => *value as i64,
            Self::String(value) => value.parse().unwrap_or(0),
        }
    }

    /// 按浮点数读取。
    pub fn as_f64(&self) -> f64 {
        match self {
            Self::Bool(value) => {
                if *value {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Int(value) => *value as f64,
            Self::Float(value) => *value,
            Self::String(value) => value.parse().unwrap_or(0.0),
        }
    }

    /// 按字符串切片读取。
    pub fn as_str(&self) -> &str {
        match self {
            Self::Bool(true) => "true",
            Self::Bool(false) => "false",
            Self::String(value) => value,
            Self::Int(_) | Self::Float(_) => "",
        }
    }
}

fn parse_properties(value: Option<&Value>) -> HashMap<String, TileProperty> {
    let mut out = HashMap::new();
    let Some(Value::Array(items)) = value else {
        return out;
    };
    for item in items {
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let raw = item.get("value").cloned().unwrap_or(Value::Null);
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("string");
        let parsed = match kind {
            "bool" => Some(TileProperty::Bool(raw.as_bool().unwrap_or(false))),
            "int" | "object" => raw.as_i64().map(TileProperty::Int),
            "float" => raw.as_f64().map(TileProperty::Float),
            _ => raw.as_str().map(|s| TileProperty::String(s.to_owned())),
        };
        if let Some(property) = parsed {
            out.insert(name.to_owned(), property);
        }
    }
    out
}

/// 单个动画帧（在 tileset 内的局部瓦片 ID + 持续毫秒）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileAnimationFrame {
    /// tileset 内局部瓦片 ID。
    pub tile_id: u32,
    /// 帧时长（毫秒）。
    pub duration_ms: u32,
}

/// 图像集合 tileset 中单个瓦片对应的独立图片（Tiled collection of images）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileImage {
    /// 图片相对路径（相对地图 / tileset 文件）。
    pub source: String,
    /// 图片宽度（像素）。
    pub width: u32,
    /// 图片高度（像素）。
    pub height: u32,
}

/// tileset 中单个瓦片的定义（动画、独立图片与自定义属性）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TileDef {
    /// tileset 内局部瓦片 ID。
    pub id: u32,
    /// 图像集合 tileset 中该瓦片对应的独立图片；图集 tileset 为 `None`。
    pub image: Option<TileImage>,
    /// 动画帧序列（为空表示静态瓦片）。
    pub animation: Vec<TileAnimationFrame>,
    /// 自定义属性。
    pub properties: HashMap<String, TileProperty>,
}

/// 地形王片 8 方向颜色索引，顺序为「上、右上、右、右下、下、左下、左、左上」。
///
/// `0` 表示该方向无地形，非零值指向 [`WangSet::colors`] 中下标 `值 - 1` 的 [`WangColor`]。
pub type WangId = [u8; 8];

/// 地形集中单个地形颜色的定义。
#[derive(Clone, Debug, PartialEq)]
pub struct WangColor {
    /// 地形名称。
    pub name: String,
    /// 地形颜色（Tiled 十六进制色值）。
    pub color: String,
    /// 代表该地形的小图标瓦片 ID（局部 ID）。
    pub tile: Option<u32>,
    /// 生成概率（`0..=1`，默认 1.0）。
    pub probability: f32,
}

/// 地形王片条目：某瓦片在 8 个方向上的地形颜色组合。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WangTile {
    /// tileset 内局部瓦片 ID。
    pub tile_id: u32,
    /// 8 方向地形颜色索引。
    pub wang_id: WangId,
}

/// 地形集（Tiled Wang set）：角/边地形颜色定义与各瓦片的地形组合，可用于自动拼接。
#[derive(Clone, Debug, PartialEq)]
pub struct WangSet {
    /// 地形集名称。
    pub name: String,
    /// 地形类型（`corner` / `edge` / `mixed` / 自定义）。
    pub kind: String,
    /// 图标瓦片 ID（局部 ID）。
    pub tile: Option<u32>,
    /// 地形颜色表（从颜色索引 1 起，下标 `index - 1`）。
    pub colors: Vec<WangColor>,
    /// 王片条目（按定义顺序，供确定性查找）。
    pub tiles: Vec<WangTile>,
}

impl WangSet {
    /// 查询局部瓦片 ID 对应的 8 方向地形索引。
    pub fn wang_id(&self, tile_id: u32) -> Option<&WangId> {
        self.tiles
            .iter()
            .find(|entry| entry.tile_id == tile_id)
            .map(|entry| &entry.wang_id)
    }

    /// 按 8 方向地形索引查找匹配的瓦片（按定义顺序取第一个）。
    pub fn tile_for(&self, wang_id: &WangId) -> Option<u32> {
        self.tiles
            .iter()
            .find(|entry| &entry.wang_id == wang_id)
            .map(|entry| entry.tile_id)
    }

    /// 按地形颜色索引（1 起）查询地形颜色定义；`0` 表示无地形，返回 `None`。
    pub fn color(&self, index: u8) -> Option<&WangColor> {
        usize::from(index)
            .checked_sub(1)
            .and_then(|i| self.colors.get(i))
    }
}

/// 瓦片集：描述一张瓦片图集的切帧网格与动画。
#[derive(Clone, Debug, PartialEq)]
pub struct Tileset {
    /// tileset 名称。
    pub name: String,
    /// 该 tileset 首个瓦片对应的全局 ID。
    pub first_gid: u32,
    /// 单块瓦片宽度（像素）。
    pub tile_width: u32,
    /// 单块瓦片高度（像素）。
    pub tile_height: u32,
    /// 瓦片之间的间距（像素）。
    pub spacing: u32,
    /// 图集外边距（像素）。
    pub margin: u32,
    /// 图集列数。
    pub columns: u32,
    /// 图集图片路径（相对地图文件）。
    pub image: String,
    /// 图集图片宽度（像素）。
    pub image_width: u32,
    /// 图集图片高度（像素）。
    pub image_height: u32,
    /// 瓦片总数。
    pub tile_count: u32,
    /// 带动画或属性的瓦片定义。
    pub tiles: Vec<TileDef>,
    /// 地形集（Wang sets）。
    pub wangsets: Vec<WangSet>,
}

impl Tileset {
    /// 计算局部瓦片 ID 在图集图片内的矩形区域。
    pub fn region(&self, tile_id: u32) -> Option<AtlasRegion> {
        if self.columns == 0 || tile_id >= self.tile_count {
            return None;
        }
        let col = tile_id % self.columns;
        let row = tile_id / self.columns;
        let x = self.margin + col * (self.tile_width + self.spacing);
        let y = self.margin + row * (self.tile_height + self.spacing);
        if x.saturating_add(self.tile_width) > self.image_width
            || y.saturating_add(self.tile_height) > self.image_height
        {
            return None;
        }
        Some(AtlasRegion {
            x,
            y,
            width: self.tile_width,
            height: self.tile_height,
        })
    }

    /// 查询局部瓦片定义。
    pub fn tile(&self, tile_id: u32) -> Option<&TileDef> {
        self.tiles.iter().find(|tile| tile.id == tile_id)
    }

    /// 按名称查询地形集。
    pub fn wang_set(&self, name: &str) -> Option<&WangSet> {
        self.wangsets.iter().find(|set| set.name == name)
    }

    /// 是否为图像集合 tileset（无整张图集 `image`，每个瓦片各带一张图片）。
    pub fn is_image_collection(&self) -> bool {
        self.image.is_empty()
    }

    /// 查询局部瓦片 ID 对应的独立图片（仅图像集合 tileset 有值）。
    pub fn tile_image(&self, tile_id: u32) -> Option<&TileImage> {
        self.tile(tile_id).and_then(|tile| tile.image.as_ref())
    }

    /// 对给定局部瓦片 ID 求 `elapsed_ms` 时刻应播放的动画帧（模总时长，确定性）。
    pub fn animation_frame(&self, tile_id: u32, elapsed_ms: u32) -> u32 {
        let Some(animation) = self.tile(tile_id).map(|tile| tile.animation.as_slice()) else {
            return tile_id;
        };
        if animation.is_empty() {
            return tile_id;
        }
        let total: u32 = animation.iter().map(|frame| frame.duration_ms.max(1)).sum();
        let mut cursor = elapsed_ms % total.max(1);
        for frame in animation {
            let duration = frame.duration_ms.max(1);
            if cursor < duration {
                return frame.tile_id;
            }
            cursor -= duration;
        }
        animation.last().map_or(tile_id, |frame| frame.tile_id)
    }
}

/// 对象层中的几何形状。
#[derive(Clone, Debug, PartialEq)]
pub enum ObjectShape {
    /// 矩形（支持旋转）。
    Rect,
    /// 椭圆。
    Ellipse,
    /// 单点。
    Point,
    /// 多边形（相对对象原点的顶点）。
    Polygon(Vec<[f32; 2]>),
    /// 折线（相对对象原点的顶点）。
    Polyline(Vec<[f32; 2]>),
    /// 瓦片对象（引用 GID）。
    Tile(u32),
}

/// 对象层中的对象。
#[derive(Clone, Debug, PartialEq)]
pub struct MapObject {
    /// Tiled 对象 ID。
    pub id: u32,
    /// 名称。
    pub name: String,
    /// 类型 / class 字段。
    pub kind: String,
    /// 对象原点 x（像素）。
    pub x: f32,
    /// 对象原点 y（像素）。
    pub y: f32,
    /// 矩形/椭圆宽高（像素）。
    pub width: f32,
    /// 矩形/椭圆高（像素）。
    pub height: f32,
    /// 旋转角度（度，Tiled 约定）。
    pub rotation: f32,
    /// 几何形状。
    pub shape: ObjectShape,
    /// 自定义属性。
    pub properties: HashMap<String, TileProperty>,
}

/// 无限地图分块：`x` / `y` 为分块左上角在图层网格中的坐标（可为负）。
#[derive(Clone, Debug, PartialEq)]
pub struct TileChunk {
    /// 分块左上角列坐标（可为负）。
    pub x: i32,
    /// 分块左上角行坐标（可为负）。
    pub y: i32,
    /// 分块列数。
    pub width: u32,
    /// 分块行数。
    pub height: u32,
    /// 行优先原始 GID（含翻转标志，0 表示空）。
    pub gids: Vec<u32>,
}

/// 瓦片层数据：有限地图用 `width` / `height` + `gids`，无限地图用 `chunks`。
#[derive(Clone, Debug, PartialEq)]
pub struct TileLayerData {
    /// 图层名称。
    pub name: String,
    /// 列数（无限地图可能为 0）。
    pub width: u32,
    /// 行数（无限地图可能为 0）。
    pub height: u32,
    /// 图层偏移（像素）。
    pub offset: [f32; 2],
    /// 不透明度 `0..=1`。
    pub opacity: f32,
    /// 是否可见。
    pub visible: bool,
    /// 绘制层级（越小越先绘制）。
    pub z: f32,
    /// 图层着色（Tiled `tintcolor`，RGBA8，与精灵色相乘）。
    pub tint_color: Option<[u8; 4]>,
    /// 行优先原始 GID（含翻转标志，0 表示空；无限地图为空）。
    pub gids: Vec<u32>,
    /// 无限地图分块（有限地图为空）。
    pub chunks: Vec<TileChunk>,
    /// 自定义属性。
    pub properties: HashMap<String, TileProperty>,
}

impl TileLayerData {
    /// 查询指定格子的原始 GID（非负坐标，等价于 `tile_at(col as i32, row as i32)`）。
    pub fn tile(&self, col: u32, row: u32) -> Option<u32> {
        self.tile_at(col as i32, row as i32)
    }

    /// 修改指定格子的原始 GID，返回旧值（无限地图请用 [`Self::set_tile_at`]）。
    pub fn set_tile(&mut self, col: u32, row: u32, gid: u32) -> Option<u32> {
        if !self.chunks.is_empty() {
            return None;
        }
        if col >= self.width || row >= self.height {
            return None;
        }
        self.gids
            .get_mut((row * self.width + col) as usize)
            .map(|slot| std::mem::replace(slot, gid))
    }

    /// 查询任意格子的原始 GID（支持无限地图负坐标与分块）。
    pub fn tile_at(&self, col: i32, row: i32) -> Option<u32> {
        if !self.chunks.is_empty() {
            for chunk in &self.chunks {
                let lx = col - chunk.x;
                let ly = row - chunk.y;
                if lx >= 0 && ly >= 0 && (lx as u32) < chunk.width && (ly as u32) < chunk.height {
                    return chunk
                        .gids
                        .get((ly as u32 * chunk.width + lx as u32) as usize)
                        .copied();
                }
            }
            return None;
        }
        if col < 0 || row < 0 {
            return None;
        }
        let (col, row) = (col as u32, row as u32);
        if col >= self.width || row >= self.height {
            return None;
        }
        self.gids.get((row * self.width + col) as usize).copied()
    }

    /// 修改任意格子的原始 GID（支持无限地图分块），返回旧值。
    pub fn set_tile_at(&mut self, col: i32, row: i32, gid: u32) -> Option<u32> {
        if !self.chunks.is_empty() {
            for chunk in &mut self.chunks {
                let lx = col - chunk.x;
                let ly = row - chunk.y;
                if lx >= 0 && ly >= 0 && (lx as u32) < chunk.width && (ly as u32) < chunk.height {
                    return chunk
                        .gids
                        .get_mut((ly as u32 * chunk.width + lx as u32) as usize)
                        .map(|slot| std::mem::replace(slot, gid));
                }
            }
            return None;
        }
        if col < 0 || row < 0 {
            return None;
        }
        self.set_tile(col as u32, row as u32, gid)
    }

    /// 图层网格范围 `[min_col, min_row, max_col, max_row)`；空图层返回 `None`。
    pub fn grid_bounds(&self) -> Option<[i32; 4]> {
        if !self.chunks.is_empty() {
            let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            for chunk in &self.chunks {
                bounds[0] = bounds[0].min(chunk.x);
                bounds[1] = bounds[1].min(chunk.y);
                bounds[2] = bounds[2].max(chunk.x + chunk.width as i32);
                bounds[3] = bounds[3].max(chunk.y + chunk.height as i32);
            }
            return Some(bounds);
        }
        if self.width == 0 || self.height == 0 {
            return None;
        }
        Some([0, 0, self.width as i32, self.height as i32])
    }

    /// 遍历与网格范围相交的全部格子（含 GID 0），供剔除与碰撞导出复用。
    fn for_each_tile_in_rect(
        &self,
        min_col: i32,
        min_row: i32,
        max_col: i32,
        max_row: i32,
        mut visit: impl FnMut(i32, i32, u32),
    ) {
        if !self.chunks.is_empty() {
            for chunk in &self.chunks {
                let col_start = chunk.x.max(min_col);
                let row_start = chunk.y.max(min_row);
                let col_end = (chunk.x + chunk.width as i32).min(max_col);
                let row_end = (chunk.y + chunk.height as i32).min(max_row);
                if col_start >= col_end || row_start >= row_end {
                    continue;
                }
                for row in row_start..row_end {
                    for col in col_start..col_end {
                        let lx = (col - chunk.x) as u32;
                        let ly = (row - chunk.y) as u32;
                        if let Some(gid) = chunk.gids.get((ly * chunk.width + lx) as usize) {
                            visit(col, row, *gid);
                        }
                    }
                }
            }
            return;
        }
        let col_start = min_col.max(0);
        let row_start = min_row.max(0);
        let col_end = max_col.min(self.width as i32);
        let row_end = max_row.min(self.height as i32);
        if col_start >= col_end || row_start >= row_end {
            return;
        }
        for row in row_start..row_end {
            for col in col_start..col_end {
                if let Some(gid) = self
                    .gids
                    .get((row as u32 * self.width + col as u32) as usize)
                {
                    visit(col, row, *gid);
                }
            }
        }
    }

    /// 遍历图层全部格子。
    fn for_each_tile(&self, visit: impl FnMut(i32, i32, u32)) {
        if let Some([min_col, min_row, max_col, max_row]) = self.grid_bounds() {
            self.for_each_tile_in_rect(min_col, min_row, max_col, max_row, visit);
        }
    }
}

/// 对象层数据。
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectLayer {
    /// 图层名称。
    pub name: String,
    /// 图层偏移（像素）。
    pub offset: [f32; 2],
    /// 不透明度 `0..=1`。
    pub opacity: f32,
    /// 是否可见。
    pub visible: bool,
    /// 绘制层级。
    pub z: f32,
    /// 图层着色（Tiled `tintcolor`，RGBA8）。
    pub tint_color: Option<[u8; 4]>,
    /// 对象列表。
    pub objects: Vec<MapObject>,
    /// 自定义属性。
    pub properties: HashMap<String, TileProperty>,
}

/// 图像层：整张图片按左上角偏移贴到地图上（如远景背景）。
#[derive(Clone, Debug, PartialEq)]
pub struct ImageLayer {
    /// 图层名称。
    pub name: String,
    /// 图片相对路径。
    pub image: String,
    /// 图片宽度（像素，TMX `<image width>` 提供）。
    pub image_width: u32,
    /// 图片高度（像素，TMX `<image height>` 提供）。
    pub image_height: u32,
    /// 图层偏移。
    pub offset: [f32; 2],
    /// 图层不透明度。
    pub opacity: f32,
    /// 是否可见。
    pub visible: bool,
    /// 绘制层级。
    pub z: f32,
    /// 图层着色（Tiled `tintcolor`，RGBA8）。
    pub tint_color: Option<[u8; 4]>,
    /// 自定义属性。
    pub properties: HashMap<String, TileProperty>,
}

impl ImageLayer {
    /// 图像层在世界空间中的包围盒 `[min_x, min_y, max_x, max_y]`。
    pub fn world_bounds(&self) -> [f32; 4] {
        [
            self.offset[0],
            self.offset[1],
            self.offset[0] + self.image_width as f32,
            self.offset[1] + self.image_height as f32,
        ]
    }
}

/// 图层组：嵌套子图层，渲染/碰撞时把偏移、不透明度、可见性与 z 顺序合成到子层。
#[derive(Clone, Debug, PartialEq)]
pub struct GroupLayer {
    /// 组名称。
    pub name: String,
    /// 图层偏移。
    pub offset: [f32; 2],
    /// 图层不透明度。
    pub opacity: f32,
    /// 是否可见。
    pub visible: bool,
    /// 绘制层级。
    pub z: f32,
    /// 图层着色（Tiled `tintcolor`，RGBA8，会与子层相乘）。
    pub tint_color: Option<[u8; 4]>,
    /// 子图层（按文件顺序）。
    pub layers: Vec<Layer>,
    /// 自定义属性。
    pub properties: HashMap<String, TileProperty>,
}

/// 地图图层。
#[derive(Clone, Debug, PartialEq)]
pub enum Layer {
    /// 瓦片网格层。
    Tiles(TileLayerData),
    /// 对象层。
    Objects(ObjectLayer),
    /// 图像层。
    Image(ImageLayer),
    /// 图层组。
    Group(GroupLayer),
}

impl Layer {
    /// 图层名称。
    pub fn name(&self) -> &str {
        match self {
            Self::Tiles(layer) => &layer.name,
            Self::Objects(layer) => &layer.name,
            Self::Image(layer) => &layer.name,
            Self::Group(layer) => &layer.name,
        }
    }

    /// 图层是否可见。
    pub fn visible(&self) -> bool {
        match self {
            Self::Tiles(layer) => layer.visible,
            Self::Objects(layer) => layer.visible,
            Self::Image(layer) => layer.visible,
            Self::Group(layer) => layer.visible,
        }
    }

    /// 图层不透明度。
    pub fn opacity(&self) -> f32 {
        match self {
            Self::Tiles(layer) => layer.opacity,
            Self::Objects(layer) => layer.opacity,
            Self::Image(layer) => layer.opacity,
            Self::Group(layer) => layer.opacity,
        }
    }

    /// 绘制层级。
    pub fn z(&self) -> f32 {
        match self {
            Self::Tiles(layer) => layer.z,
            Self::Objects(layer) => layer.z,
            Self::Image(layer) => layer.z,
            Self::Group(layer) => layer.z,
        }
    }

    /// 图层偏移。
    pub fn offset(&self) -> [f32; 2] {
        match self {
            Self::Tiles(layer) => layer.offset,
            Self::Objects(layer) => layer.offset,
            Self::Image(layer) => layer.offset,
            Self::Group(layer) => layer.offset,
        }
    }

    /// 图层着色（Tiled `tintcolor`，RGBA8）。
    pub fn tint_color(&self) -> Option<[u8; 4]> {
        match self {
            Self::Tiles(layer) => layer.tint_color,
            Self::Objects(layer) => layer.tint_color,
            Self::Image(layer) => layer.tint_color,
            Self::Group(layer) => layer.tint_color,
        }
    }

    /// 自定义属性。
    pub fn properties(&self) -> &HashMap<String, TileProperty> {
        match self {
            Self::Tiles(layer) => &layer.properties,
            Self::Objects(layer) => &layer.properties,
            Self::Image(layer) => &layer.properties,
            Self::Group(layer) => &layer.properties,
        }
    }
}

/// 图层组上下文：沿组层递归合成的偏移、不透明度、可见性、着色与 z 基址。
///
/// 偏移逐层累加、不透明度逐层相乘、可见性逐层相与；z 基址按组层的 `z` 累加，
/// 使组内子层保持相对绘制顺序，同时整体落在组层的绘制层级附近；着色按通道逐层相乘。
#[derive(Clone, Copy, Debug)]
struct LayerContext {
    offset: [f32; 2],
    opacity: f32,
    visible: bool,
    z: f32,
    tint: [f32; 4],
}

impl LayerContext {
    fn root() -> Self {
        Self {
            offset: [0.0, 0.0],
            opacity: 1.0,
            visible: true,
            z: 0.0,
            tint: [1.0, 1.0, 1.0, 1.0],
        }
    }

    /// 合成单个子图层的属性到当前上下文。
    fn compose(self, layer: &Layer) -> Self {
        let tint = match layer.tint_color() {
            Some(color) => {
                let mut out = [1.0f32; 4];
                for (slot, channel) in out.iter_mut().enumerate() {
                    *channel = self.tint[slot] * color[slot] as f32 / 255.0;
                }
                out
            }
            None => self.tint,
        };
        Self {
            offset: [
                self.offset[0] + layer.offset()[0],
                self.offset[1] + layer.offset()[1],
            ],
            opacity: self.opacity * layer.opacity(),
            visible: self.visible && layer.visible(),
            z: self.z + layer.z(),
            tint,
        }
    }

    /// 合成后的精灵 tint（融合不透明度与逐层着色）。
    fn sprite_tint(&self) -> [u8; 4] {
        let mut out = [0u8; 4];
        for (slot, channel) in out.iter_mut().enumerate() {
            let weight = if slot == 3 { self.opacity } else { 1.0 };
            *channel = (self.tint[slot] * weight * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        out
    }
}

/// 递归遍历全部叶子图层（瓦片层 / 对象层 / 图像层），把组层上下文合成到每个叶子。
///
/// 按文件顺序深度优先遍历；`ctx` 已包含所有祖先组层合成后的属性。
fn for_each_leaf_layer<'a>(
    layers: &'a [Layer],
    ctx: LayerContext,
    visit: &mut dyn FnMut(&'a Layer, LayerContext),
) {
    for layer in layers {
        let composed = ctx.compose(layer);
        match layer {
            Layer::Group(group) => for_each_leaf_layer(&group.layers, composed, visit),
            _ => visit(layer, composed),
        }
    }
}

/// 按名称递归查找图层（含组层内的子图层，深度优先按文件顺序）。
fn find_layer<'a>(layers: &'a [Layer], name: &str) -> Option<&'a Layer> {
    for layer in layers {
        if layer.name() == name {
            return Some(layer);
        }
        if let Layer::Group(group) = layer {
            if let Some(found) = find_layer(&group.layers, name) {
                return Some(found);
            }
        }
    }
    None
}

/// 解码后的 GID 信息。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GidInfo {
    /// 所属 tileset 下标。
    pub tileset_index: usize,
    /// tileset 内局部瓦片 ID。
    pub tile_id: u32,
    /// 水平翻转。
    pub flip_x: bool,
    /// 垂直翻转。
    pub flip_y: bool,
    /// 对角翻转（当前不支持对角变换，仅透出标志）。
    pub flip_d: bool,
}

/// 瓦片地图网格朝向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileOrientation {
    /// 正交网格：矩形瓦片按行列平铺。
    Orthogonal,
    /// 等距网格：菱形瓦片，列向右下、行向左下铺开。
    Isometric,
    /// 交错网格：等距菱形瓦片以行列错开方式排布（Tiled `staggered`）。
    Staggered,
    /// 六边形网格：尖顶或平顶六边形瓦片错开排布（Tiled `hexagonal`）。
    Hexagonal,
}

/// 交错 / 六边形地图的错开轴。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StaggerAxis {
    /// 按列错开（纵向偏移，平顶六边形）。
    X,
    /// 按行错开（横向偏移，尖顶六边形；Tiled 默认）。
    #[default]
    Y,
}

/// 交错 / 六边形地图中被偏移的索引奇偶性。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StaggerIndex {
    /// 偏移奇数行/列（Tiled 默认）。
    #[default]
    Odd,
    /// 偏移偶数行/列。
    Even,
}

/// Tiled 瓦片地图（正交、等距、交错或六边形）。
#[derive(Clone, Debug, PartialEq)]
pub struct TileMap {
    /// 网格朝向。
    pub orientation: TileOrientation,
    /// 地图列数。
    pub width: u32,
    /// 地图行数。
    pub height: u32,
    /// 单块瓦片宽度（像素）。
    pub tile_width: u32,
    /// 单块瓦片高度（像素）。
    pub tile_height: u32,
    /// 交错 / 六边形地图的错开轴（默认 `Y`）。
    pub stagger_axis: StaggerAxis,
    /// 交错 / 六边形地图中被偏移的索引奇偶（默认 `Odd`）。
    pub stagger_index: StaggerIndex,
    /// 六边形边长（仅 `Hexagonal` 生效；`0` 时按 Tiled 默认几何退化）。
    pub hex_side_length: u32,
    /// 背景色（RGBA8，若 Tiled 指定）。
    pub background_color: Option<[u8; 4]>,
    /// 地图图层（按文件顺序）。
    pub layers: Vec<Layer>,
    /// tileset 列表（按 `first_gid` 升序）。
    pub tilesets: Vec<Tileset>,
    /// 地图自定义属性。
    pub properties: HashMap<String, TileProperty>,
}

/// 交错 / 六边形网格几何参数（与 Tiled `HexagonalRenderer::RenderParams` 一致）。
#[derive(Clone, Copy, Debug)]
struct HexParams {
    tile_width: f32,
    tile_height: f32,
    side_length_x: f32,
    side_length_y: f32,
    column_width: f32,
    row_height: f32,
    stagger_x: bool,
    stagger_even: bool,
}

impl HexParams {
    /// 由地图朝向、尺寸与错开参数构造几何参数。
    fn new(map: &TileMap) -> Self {
        let stagger_x = matches!(map.stagger_axis, StaggerAxis::X);
        let stagger_even = matches!(map.stagger_index, StaggerIndex::Even);
        let side_length_x = if map.orientation == TileOrientation::Hexagonal && stagger_x {
            map.hex_side_length as f32
        } else {
            0.0
        };
        let side_length_y = if map.orientation == TileOrientation::Hexagonal && !stagger_x {
            map.hex_side_length as f32
        } else {
            0.0
        };
        let side_offset_x = (map.tile_width as f32 - side_length_x) * 0.5;
        let side_offset_y = (map.tile_height as f32 - side_length_y) * 0.5;
        let column_width = side_offset_x + side_length_x;
        let row_height = side_offset_y + side_length_y;
        Self {
            tile_width: map.tile_width as f32,
            tile_height: map.tile_height as f32,
            side_length_x,
            side_length_y,
            column_width,
            row_height,
            stagger_x,
            stagger_even,
        }
    }

    /// 列是否需要纵向错开。
    fn do_stagger_x(&self, col: i32) -> bool {
        self.stagger_x && ((col & 1) ^ i32::from(self.stagger_even)) != 0
    }

    /// 行是否需要横向错开。
    fn do_stagger_y(&self, row: i32) -> bool {
        !self.stagger_x && ((row & 1) ^ i32::from(self.stagger_even)) != 0
    }

    /// 瓦片外接矩形左上角（对齐 Tiled `tileToScreenCoords`）。
    fn top_left(&self, col: i32, row: i32) -> [f32; 2] {
        if self.stagger_x {
            let mut py = row as f32 * (self.tile_height + self.side_length_y);
            if self.do_stagger_x(col) {
                py += self.row_height;
            }
            [col as f32 * self.column_width, py]
        } else {
            let mut px = col as f32 * (self.tile_width + self.side_length_x);
            if self.do_stagger_y(row) {
                px += self.column_width;
            }
            [px, row as f32 * self.row_height]
        }
    }

    /// 瓦片外接矩形中心。
    fn center(&self, col: i32, row: i32) -> [f32; 2] {
        let [x, y] = self.top_left(col, row);
        [x + self.tile_width * 0.5, y + self.tile_height * 0.5]
    }

    /// 世界坐标所属的瓦片格：在近似格周围 5×5 邻域取中心最近者（确定性）。
    fn nearest_tile(&self, x: f32, y: f32) -> (i32, i32) {
        let (approx_col, approx_row) = if self.stagger_x {
            let col = (x / self.column_width.max(1e-6)).floor() as i32;
            let row = ((y - if self.do_stagger_x(col) {
                self.row_height
            } else {
                0.0
            }) / (self.tile_height + self.side_length_y).max(1e-6))
            .floor() as i32;
            (col, row)
        } else {
            let row = (y / self.row_height.max(1e-6)).floor() as i32;
            let col = ((x - if self.do_stagger_y(row) {
                self.column_width
            } else {
                0.0
            }) / (self.tile_width + self.side_length_x).max(1e-6))
            .floor() as i32;
            (col, row)
        };
        let mut best = (approx_col, approx_row);
        let mut best_dist = f32::INFINITY;
        for dc in -2..=2 {
            for dr in -2..=2 {
                let col = approx_col + dc;
                let row = approx_row + dr;
                let [cx, cy] = self.center(col, row);
                let dist = (x - cx) * (x - cx) + (y - cy) * (y - cy);
                if dist < best_dist {
                    best_dist = dist;
                    best = (col, row);
                }
            }
        }
        best
    }
}

fn field_u32(value: &Value, key: &str, default: u32) -> Result<u32, TileMapError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(raw) => raw
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| TileMapError::InvalidField(key.to_owned())),
    }
}

fn field_i32(value: &Value, key: &str, default: i32) -> Result<i32, TileMapError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(raw) => raw
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| TileMapError::InvalidField(key.to_owned())),
    }
}

fn parse_gids(raw: &[Value], field: &str) -> Result<Vec<u32>, TileMapError> {
    let mut gids = Vec::with_capacity(raw.len());
    for entry in raw {
        gids.push(
            entry
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| TileMapError::InvalidField(field.to_owned()))?,
        );
    }
    Ok(gids)
}

fn field_f32(value: &Value, key: &str, default: f32) -> Result<f32, TileMapError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(raw) => raw
            .as_f64()
            .map(|n| n as f32)
            .ok_or_else(|| TileMapError::InvalidField(key.to_owned())),
    }
}

fn field_str<'a>(value: &'a Value, key: &str, default: &'a str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or(default)
}

/// Tiled 中 `-1` 表示「未设置」的瓦片引用，其余非负整数视作局部瓦片 ID。
fn field_opt_tile(value: &Value, key: &str) -> Option<u32> {
    value
        .get(key)
        .and_then(Value::as_i64)
        .and_then(|raw| u32::try_from(raw).ok())
}

/// 解析 8 方向地形索引数组（每项 0..=255）。
fn parse_wang_id(raw: Option<&Value>, field: &str) -> Result<WangId, TileMapError> {
    let entries = raw
        .and_then(Value::as_array)
        .ok_or_else(|| TileMapError::InvalidField(field.to_owned()))?;
    if entries.len() != 8 {
        return Err(TileMapError::InvalidField(field.to_owned()));
    }
    let mut wang_id = [0u8; 8];
    for (slot, entry) in wang_id.iter_mut().zip(entries) {
        let value = entry
            .as_u64()
            .ok_or_else(|| TileMapError::InvalidField(field.to_owned()))?;
        *slot = u8::try_from(value).map_err(|_| TileMapError::InvalidField(field.to_owned()))?;
    }
    Ok(wang_id)
}

/// 解析 tileset 的 `wangsets` 数组。
fn parse_wangsets(entries: &[Value]) -> Result<Vec<WangSet>, TileMapError> {
    let mut sets = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut colors = Vec::new();
        if let Some(Value::Array(list)) = entry.get("colors") {
            for color in list {
                colors.push(WangColor {
                    name: field_str(color, "name", "").to_owned(),
                    color: field_str(color, "color", "").to_owned(),
                    tile: field_opt_tile(color, "tile"),
                    probability: field_f32(color, "probability", 1.0)?,
                });
            }
        }
        let mut tiles = Vec::new();
        if let Some(Value::Array(list)) = entry.get("wangtiles") {
            for tile in list {
                tiles.push(WangTile {
                    tile_id: field_u32(tile, "tileid", 0)?,
                    wang_id: parse_wang_id(tile.get("wangid"), "wangsets.wangtiles.wangid")?,
                });
            }
        }
        sets.push(WangSet {
            name: field_str(entry, "name", "").to_owned(),
            kind: field_str(entry, "type", field_str(entry, "kind", "")).to_owned(),
            tile: field_opt_tile(entry, "tile"),
            colors,
            tiles,
        });
    }
    Ok(sets)
}

fn parse_tileset(value: &Value, first_gid: u32) -> Result<Tileset, TileMapError> {
    let tile_width = field_u32(value, "tilewidth", 0)?;
    let tile_height = field_u32(value, "tileheight", 0)?;
    if tile_width == 0 || tile_height == 0 {
        return Err(TileMapError::InvalidSize);
    }
    let spacing = field_u32(value, "spacing", 0)?;
    let margin = field_u32(value, "margin", 0)?;
    let columns = field_u32(value, "columns", 0)?;
    let tile_count = field_u32(value, "tilecount", 0)?;
    let image = field_str(value, "image", "").to_owned();
    let image_width = field_u32(value, "imagewidth", 0)?;
    let image_height = field_u32(value, "imageheight", 0)?;
    let image_collection = image.is_empty();
    // 图集 tileset 必须有整张 image 与切帧网格；图像集合 tileset 由每个 tile 自带图片。
    if !image_collection
        && (columns == 0 || tile_count == 0 || image_width == 0 || image_height == 0)
    {
        return Err(TileMapError::InvalidField(
            "tileset.image/columns/tilecount".to_owned(),
        ));
    }
    let mut tiles = Vec::new();
    if let Some(Value::Array(entries)) = value.get("tiles") {
        for entry in entries {
            let id = field_u32(entry, "id", 0)?;
            let tile_image = match entry.get("image").and_then(Value::as_str) {
                Some(source) if !source.is_empty() => Some(TileImage {
                    source: source.to_owned(),
                    width: field_u32(entry, "imagewidth", 0)?,
                    height: field_u32(entry, "imageheight", 0)?,
                }),
                Some(_) => {
                    return Err(TileMapError::InvalidField("tileset.tiles.image".to_owned()));
                }
                None => None,
            };
            let mut animation = Vec::new();
            if let Some(Value::Array(frames)) = entry.get("animation") {
                for frame in frames {
                    animation.push(TileAnimationFrame {
                        tile_id: field_u32(frame, "tileid", 0)?,
                        duration_ms: field_u32(frame, "duration", 100)?,
                    });
                }
            }
            tiles.push(TileDef {
                id,
                image: tile_image,
                animation,
                properties: parse_properties(entry.get("properties")),
            });
        }
    }
    if image_collection && !tiles.iter().any(|tile| tile.image.is_some()) {
        return Err(TileMapError::InvalidField(
            "tileset.image/columns/tilecount".to_owned(),
        ));
    }
    let wangsets = match value.get("wangsets") {
        Some(Value::Array(entries)) => parse_wangsets(entries)?,
        Some(_) => return Err(TileMapError::InvalidField("tileset.wangsets".to_owned())),
        None => Vec::new(),
    };
    Ok(Tileset {
        name: field_str(value, "name", "").to_owned(),
        first_gid,
        tile_width,
        tile_height,
        spacing,
        margin,
        columns,
        image,
        image_width,
        image_height,
        tile_count,
        tiles,
        wangsets,
    })
}

fn parse_object(value: &Value) -> Result<MapObject, TileMapError> {
    let x = field_f32(value, "x", 0.0)?;
    let y = field_f32(value, "y", 0.0)?;
    let width = field_f32(value, "width", 0.0)?;
    let height = field_f32(value, "height", 0.0)?;
    let rotation = field_f32(value, "rotation", 0.0)?;
    let gid = field_u32(value, "gid", 0)?;
    let shape = if value
        .get("ellipse")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        ObjectShape::Ellipse
    } else if value.get("point").and_then(Value::as_bool).unwrap_or(false) {
        ObjectShape::Point
    } else if let Some(Value::Array(points)) = value.get("polygon") {
        ObjectShape::Polygon(parse_points(points)?)
    } else if let Some(Value::Array(points)) = value.get("polyline") {
        ObjectShape::Polyline(parse_points(points)?)
    } else if gid != 0 {
        ObjectShape::Tile(gid)
    } else {
        ObjectShape::Rect
    };
    Ok(MapObject {
        id: field_u32(value, "id", 0)?,
        name: field_str(value, "name", "").to_owned(),
        kind: field_str(value, "type", field_str(value, "class", "")).to_owned(),
        x,
        y,
        width,
        height,
        rotation,
        shape,
        properties: parse_properties(value.get("properties")),
    })
}

fn parse_points(points: &[Value]) -> Result<Vec<[f32; 2]>, TileMapError> {
    points
        .iter()
        .map(|point| Ok([field_f32(point, "x", 0.0)?, field_f32(point, "y", 0.0)?]))
        .collect()
}

/// 从 JSON 图层的 `data` 字段读取 GID：数组按原样解析，字符串按 base64（可压缩）解码。
fn layer_gids_from_value(
    raw: &Value,
    compression: Option<&str>,
    expected: usize,
    field: &str,
) -> Result<Vec<u32>, TileMapError> {
    let (gids, actual) = match raw {
        Value::Array(entries) => (parse_gids(entries, &format!("{field} GID"))?, entries.len()),
        Value::String(encoded) => {
            let gids = decode_base64_gids(encoded, compression, field)?;
            let actual = gids.len();
            (gids, actual)
        }
        _ => return Err(TileMapError::InvalidField(field.to_owned())),
    };
    if actual != expected {
        return Err(TileMapError::InvalidField(format!(
            "{field} 长度：期望 {expected}，实际 {actual}"
        )));
    }
    Ok(gids)
}

/// 图层组最大嵌套深度，防止异常输入导致栈溢出。
const MAX_GROUP_DEPTH: usize = 32;

fn parse_layer(value: &Value, index: usize, depth: usize) -> Result<Layer, TileMapError> {
    if depth > MAX_GROUP_DEPTH {
        return Err(TileMapError::UnsupportedFeature(
            "图层组嵌套过深".to_owned(),
        ));
    }
    let name = field_str(value, "name", "").to_owned();
    let offset = [
        field_f32(value, "offsetx", 0.0)?,
        field_f32(value, "offsety", 0.0)?,
    ];
    let opacity = field_f32(value, "opacity", 1.0)?.clamp(0.0, 1.0);
    let visible = value
        .get("visible")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let z = field_f32(value, "z", index as f32)?;
    let tint_color = value
        .get("tintcolor")
        .and_then(Value::as_str)
        .and_then(parse_hex_color);
    let properties = parse_properties(value.get("properties"));
    match field_str(value, "type", "") {
        "tilelayer" => {
            let width = field_u32(value, "width", 0)?;
            let height = field_u32(value, "height", 0)?;
            if let Some(Value::Array(raw_chunks)) = value.get("chunks") {
                let mut chunks = Vec::with_capacity(raw_chunks.len());
                let layer_compression = value.get("compression").and_then(Value::as_str);
                for raw_chunk in raw_chunks {
                    let x = field_i32(raw_chunk, "x", 0)?;
                    let y = field_i32(raw_chunk, "y", 0)?;
                    let chunk_width = field_u32(raw_chunk, "width", 0)?;
                    let chunk_height = field_u32(raw_chunk, "height", 0)?;
                    if chunk_width == 0 || chunk_height == 0 {
                        return Err(TileMapError::InvalidSize);
                    }
                    let Some(raw) = raw_chunk.get("data") else {
                        return Err(TileMapError::InvalidField(
                            "tilelayer.chunks.data".to_owned(),
                        ));
                    };
                    let expected = (chunk_width as usize).saturating_mul(chunk_height as usize);
                    let compression = raw_chunk
                        .get("compression")
                        .and_then(Value::as_str)
                        .or(layer_compression);
                    let gids =
                        layer_gids_from_value(raw, compression, expected, "tilelayer.chunks.data")?;
                    chunks.push(TileChunk {
                        x,
                        y,
                        width: chunk_width,
                        height: chunk_height,
                        gids,
                    });
                }
                return Ok(Layer::Tiles(TileLayerData {
                    name,
                    width,
                    height,
                    offset,
                    opacity,
                    visible,
                    z,
                    tint_color,
                    gids: Vec::new(),
                    chunks,
                    properties,
                }));
            }
            if width == 0 || height == 0 {
                return Err(TileMapError::InvalidSize);
            }
            let Some(raw) = value.get("data") else {
                return Err(TileMapError::InvalidField("tilelayer.data".to_owned()));
            };
            let expected = (width as usize).saturating_mul(height as usize);
            let gids = layer_gids_from_value(
                raw,
                value.get("compression").and_then(Value::as_str),
                expected,
                "tilelayer.data",
            )?;
            Ok(Layer::Tiles(TileLayerData {
                name,
                width,
                height,
                offset,
                opacity,
                visible,
                z,
                tint_color,
                gids,
                chunks: Vec::new(),
                properties,
            }))
        }
        "objectgroup" => {
            let mut objects = Vec::new();
            if let Some(Value::Array(raw)) = value.get("objects") {
                for entry in raw {
                    objects.push(parse_object(entry)?);
                }
            }
            Ok(Layer::Objects(ObjectLayer {
                name,
                offset,
                opacity,
                visible,
                z,
                tint_color,
                objects,
                properties,
            }))
        }
        "imagelayer" => {
            let image = field_str(value, "image", "").to_owned();
            if image.is_empty() {
                return Err(TileMapError::UnsupportedFeature(format!(
                    "图像层缺少 image 资源 ({name})"
                )));
            }
            Ok(Layer::Image(ImageLayer {
                name,
                image,
                image_width: field_u32(value, "imagewidth", 0)?,
                image_height: field_u32(value, "imageheight", 0)?,
                offset,
                opacity,
                visible,
                z,
                tint_color,
                properties,
            }))
        }
        "group" => {
            let mut children = Vec::new();
            if let Some(Value::Array(entries)) = value.get("layers") {
                for (child_index, entry) in entries.iter().enumerate() {
                    children.push(parse_layer(entry, child_index, depth + 1)?);
                }
            }
            Ok(Layer::Group(GroupLayer {
                name,
                offset,
                opacity,
                visible,
                z,
                tint_color,
                layers: children,
                properties,
            }))
        }
        other => Err(TileMapError::InvalidField(format!("未知图层类型 {other}"))),
    }
}

/// 解析 Tiled 十六进制色值（`#RRGGBB` 或 `#AARRGGBB`）为 RGBA8。
fn parse_hex_color(raw: &str) -> Option<[u8; 4]> {
    let hex = raw.trim_start_matches('#');
    if hex.len() != 6 && hex.len() != 8 {
        return None;
    }
    let byte =
        |start: usize| -> Option<u8> { u8::from_str_radix(hex.get(start..start + 2)?, 16).ok() };
    if hex.len() == 6 {
        Some([byte(0)?, byte(2)?, byte(4)?, 255])
    } else {
        // Tiled 8 位格式Alpha 在前：#AARRGGBB。
        Some([byte(2)?, byte(4)?, byte(6)?, byte(0)?])
    }
}

fn parse_background_color(value: Option<&Value>) -> Option<[u8; 4]> {
    parse_hex_color(value?.as_str()?)
}

/// 轻量 XML 节点树：只保留解析 Tiled TMX/TSX 需要的标签名、属性、子节点与文本。
struct XmlNode {
    name: String,
    attrs: HashMap<String, String>,
    children: Vec<XmlNode>,
    text: String,
}

impl XmlNode {
    /// 读取属性原文。
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.get(key).map(String::as_str)
    }

    /// 查找第一个同名子元素。
    fn child(&self, name: &str) -> Option<&XmlNode> {
        self.children.iter().find(|child| child.name == name)
    }

    /// 遍历同名子元素。
    fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a XmlNode> {
        self.children.iter().filter(move |child| child.name == name)
    }
}

/// 解析 XML 文档为节点树；只支持 Tiled 导出所需的元素、属性、文本与预定义实体。
fn parse_xml_document(source: &str) -> Result<XmlNode, TileMapError> {
    let mut reader = Reader::from_str(source);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root: Option<XmlNode> = None;
    loop {
        let event = reader
            .read_event()
            .map_err(|error| TileMapError::InvalidXml(error.to_string()))?;
        match event {
            Event::Start(start) => stack.push(xml_node_from_start(&start)?),
            Event::Empty(start) => {
                let node = xml_node_from_start(&start)?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(node),
                    None => root = Some(node),
                }
            }
            Event::End(_) => {
                let node = stack
                    .pop()
                    .ok_or_else(|| TileMapError::InvalidXml("多余的结束标签".to_owned()))?;
                match stack.last_mut() {
                    Some(parent) => parent.children.push(node),
                    None => root = Some(node),
                }
            }
            Event::Text(text) => {
                if let Some(parent) = stack.last_mut() {
                    let decoded = text
                        .decode()
                        .map_err(|error| TileMapError::InvalidXml(error.to_string()))?;
                    let unescaped = quick_xml::escape::unescape(&decoded)
                        .map_err(|error| TileMapError::InvalidXml(error.to_string()))?;
                    parent.text.push_str(&unescaped);
                }
            }
            Event::CData(data) => {
                if let Some(parent) = stack.last_mut() {
                    let decoded = data
                        .decode()
                        .map_err(|error| TileMapError::InvalidXml(error.to_string()))?;
                    parent.text.push_str(&decoded);
                }
            }
            Event::GeneralRef(reference) => {
                if let Some(parent) = stack.last_mut() {
                    let resolved = reference
                        .resolve_char_ref()
                        .map_err(|error| TileMapError::InvalidXml(error.to_string()))?;
                    if let Some(ch) = resolved {
                        parent.text.push(ch);
                    } else {
                        let name = reference
                            .decode()
                            .map_err(|error| TileMapError::InvalidXml(error.to_string()))?;
                        let replacement = match name.as_ref() {
                            "amp" => "&",
                            "lt" => "<",
                            "gt" => ">",
                            "quot" => "\"",
                            "apos" => "'",
                            _ => "",
                        };
                        if replacement.is_empty() {
                            parent.text.push('&');
                            parent.text.push_str(&name);
                            parent.text.push(';');
                        } else {
                            parent.text.push_str(replacement);
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if let Some(unclosed) = stack.last() {
        return Err(TileMapError::InvalidXml(format!(
            "标签 <{}> 未闭合",
            unclosed.name
        )));
    }
    root.ok_or_else(|| TileMapError::InvalidXml("缺少根元素".to_owned()))
}

/// 由开始标签构造节点并解转义全部属性。
fn xml_node_from_start(start: &BytesStart<'_>) -> Result<XmlNode, TileMapError> {
    let name = String::from_utf8_lossy(start.name().as_ref()).into_owned();
    let mut attrs = HashMap::new();
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|error| TileMapError::InvalidXml(error.to_string()))?;
        let key = String::from_utf8_lossy(attribute.key.as_ref()).into_owned();
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(|error| TileMapError::InvalidXml(error.to_string()))?
            .into_owned();
        attrs.insert(key, value);
    }
    Ok(XmlNode {
        name,
        attrs,
        children: Vec::new(),
        text: String::new(),
    })
}

/// 把 XML 数字属性转成 JSON 数字，非法值保留为字符串交给后续字段校验报错。
fn xml_number(raw: &str, field: &str) -> Result<Value, TileMapError> {
    let trimmed = raw.trim();
    if let Ok(int) = trimmed.parse::<i64>() {
        return Ok(Value::from(int));
    }
    trimmed
        .parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map(Value::Number)
        .ok_or_else(|| TileMapError::InvalidField(field.to_owned()))
}

/// 解析 Tiled 布尔属性（`1` / `0` / `true` / `false`）。
fn xml_bool(raw: &str, field: &str) -> Result<bool, TileMapError> {
    match raw.trim() {
        "1" | "true" | "True" => Ok(true),
        "0" | "false" | "False" => Ok(false),
        _ => Err(TileMapError::InvalidField(field.to_owned())),
    }
}

/// 把 `<properties>` 子元素转成 TMJ 的属性数组。
fn properties_to_value(node: &XmlNode) -> Value {
    let mut items = Vec::new();
    for property in node.children_named("property") {
        let Some(name) = property.attr("name") else {
            continue;
        };
        let kind = property.attr("type").unwrap_or("string");
        let raw = property
            .attr("value")
            .map(str::to_owned)
            .unwrap_or_else(|| property.text.trim().to_owned());
        let value = match kind {
            "bool" => Value::Bool(matches!(raw.trim(), "true" | "1")),
            "int" | "object" => raw
                .trim()
                .parse::<i64>()
                .map(Value::from)
                .unwrap_or(Value::Null),
            "float" => raw
                .trim()
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            _ => Value::String(raw),
        };
        let mut item = Map::new();
        item.insert("name".to_owned(), Value::String(name.to_owned()));
        item.insert("type".to_owned(), Value::String(kind.to_owned()));
        item.insert("value".to_owned(), value);
        items.push(Value::Object(item));
    }
    Value::Array(items)
}

/// 把 `<tileset>` 节点（内嵌或 TSX 根）转成 TSJ 对象。
fn tileset_to_value(node: &XmlNode) -> Result<Value, TileMapError> {
    let mut object = Map::new();
    if let Some(name) = node.attr("name") {
        object.insert("name".to_owned(), Value::String(name.to_owned()));
    }
    for key in [
        "tilewidth",
        "tileheight",
        "spacing",
        "margin",
        "columns",
        "tilecount",
    ] {
        if let Some(raw) = node.attr(key) {
            object.insert(key.to_owned(), xml_number(raw, key)?);
        }
    }
    if let Some(image) = node.child("image") {
        if let Some(source) = image.attr("source") {
            object.insert("image".to_owned(), Value::String(source.to_owned()));
        }
        if let Some(raw) = image.attr("width") {
            object.insert("imagewidth".to_owned(), xml_number(raw, "image.width")?);
        }
        if let Some(raw) = image.attr("height") {
            object.insert("imageheight".to_owned(), xml_number(raw, "image.height")?);
        }
        // TMX 允许省略 columns / tilecount，按图集尺寸与瓦片尺寸推导。
        let number = |key: &str| object.get(key).and_then(Value::as_u64).unwrap_or(0);
        let tile_w = number("tilewidth");
        let tile_h = number("tileheight");
        let spacing = number("spacing");
        let margin = number("margin");
        let image_w = number("imagewidth");
        let image_h = number("imageheight");
        let step_x = tile_w + spacing;
        let step_y = tile_h + spacing;
        let has_columns = object.contains_key("columns");
        let has_tilecount = object.contains_key("tilecount");
        let derived_columns = if !has_columns && step_x > 0 {
            Some((image_w.saturating_sub(margin * 2) + spacing) / step_x)
        } else {
            None
        };
        let columns = derived_columns.unwrap_or_else(|| number("columns"));
        if let Some(columns) = derived_columns {
            object.insert("columns".to_owned(), Value::from(columns));
        }
        if !has_tilecount && step_y > 0 {
            let rows = (image_h.saturating_sub(margin * 2) + spacing) / step_y;
            object.insert("tilecount".to_owned(), Value::from(columns * rows));
        }
    }
    let mut tiles = Vec::new();
    for tile in node.children_named("tile") {
        let mut entry = Map::new();
        if let Some(raw) = tile.attr("id") {
            entry.insert("id".to_owned(), xml_number(raw, "tile.id")?);
        }
        // 图像集合 tileset 的 `<tile><image source width height/>` 转成 TMJ 字段。
        if let Some(image) = tile.child("image") {
            if let Some(source) = image.attr("source") {
                entry.insert("image".to_owned(), Value::String(source.to_owned()));
            }
            if let Some(raw) = image.attr("width") {
                entry.insert(
                    "imagewidth".to_owned(),
                    xml_number(raw, "tile.image.width")?,
                );
            }
            if let Some(raw) = image.attr("height") {
                entry.insert(
                    "imageheight".to_owned(),
                    xml_number(raw, "tile.image.height")?,
                );
            }
        }
        if let Some(kind) = tile.attr("type").or_else(|| tile.attr("class")) {
            entry.insert("type".to_owned(), Value::String(kind.to_owned()));
        }
        if let Some(properties) = tile.child("properties") {
            entry.insert("properties".to_owned(), properties_to_value(properties));
        }
        let mut frames = Vec::new();
        for animation in tile.children_named("animation") {
            for frame in animation.children_named("frame") {
                let mut entry = Map::new();
                if let Some(raw) = frame.attr("tileid") {
                    entry.insert("tileid".to_owned(), xml_number(raw, "frame.tileid")?);
                }
                if let Some(raw) = frame.attr("duration") {
                    entry.insert("duration".to_owned(), xml_number(raw, "frame.duration")?);
                }
                frames.push(Value::Object(entry));
            }
        }
        if !frames.is_empty() {
            entry.insert("animation".to_owned(), Value::Array(frames));
        }
        tiles.push(Value::Object(entry));
    }
    if !tiles.is_empty() {
        object.insert("tiles".to_owned(), Value::Array(tiles));
    }
    // TMX/TSX 的 `<wangsets>` 转成与 TMJ 一致的 JSON 结构，再走统一解析。
    let mut wangsets = Vec::new();
    for group in node.children_named("wangsets") {
        for set_node in group.children_named("wangset") {
            let mut set = Map::new();
            for key in ["name", "type", "kind"] {
                if let Some(raw) = set_node.attr(key) {
                    set.insert(key.to_owned(), Value::String(raw.to_owned()));
                }
            }
            if let Some(raw) = set_node.attr("tile") {
                set.insert("tile".to_owned(), xml_number(raw, "wangset.tile")?);
            }
            let mut colors = Vec::new();
            for color_node in set_node.children_named("wangcolor") {
                let mut color = Map::new();
                for key in ["name", "color"] {
                    if let Some(raw) = color_node.attr(key) {
                        color.insert(key.to_owned(), Value::String(raw.to_owned()));
                    }
                }
                if let Some(raw) = color_node.attr("tile") {
                    color.insert("tile".to_owned(), xml_number(raw, "wangcolor.tile")?);
                }
                if let Some(raw) = color_node.attr("probability") {
                    color.insert(
                        "probability".to_owned(),
                        xml_number(raw, "wangcolor.probability")?,
                    );
                }
                colors.push(Value::Object(color));
            }
            if !colors.is_empty() {
                set.insert("colors".to_owned(), Value::Array(colors));
            }
            let mut wangtiles = Vec::new();
            for tile_node in set_node.children_named("wangtile") {
                let mut tile = Map::new();
                if let Some(raw) = tile_node.attr("tileid") {
                    tile.insert("tileid".to_owned(), xml_number(raw, "wangtile.tileid")?);
                }
                let raw_id = tile_node.attr("wangid").unwrap_or("");
                let ids: Vec<u8> = raw_id
                    .split(',')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(|part| {
                        part.parse::<u8>()
                            .map_err(|_| TileMapError::InvalidField("wangtile.wangid".to_owned()))
                    })
                    .collect::<Result<_, _>>()?;
                if ids.len() != 8 {
                    return Err(TileMapError::InvalidField("wangtile.wangid".to_owned()));
                }
                tile.insert(
                    "wangid".to_owned(),
                    Value::Array(ids.into_iter().map(Value::from).collect()),
                );
                wangtiles.push(Value::Object(tile));
            }
            if !wangtiles.is_empty() {
                set.insert("wangtiles".to_owned(), Value::Array(wangtiles));
            }
            wangsets.push(Value::Object(set));
        }
    }
    if !wangsets.is_empty() {
        object.insert("wangsets".to_owned(), Value::Array(wangsets));
    }
    Ok(Value::Object(object))
}

/// 解码 base64 瓦片数据为原始字节（不处理压缩）。
fn decode_base64(raw: &str) -> Result<Vec<u8>, TileMapError> {
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in raw.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => {
                return Err(TileMapError::InvalidField(
                    "tilelayer.data base64".to_owned(),
                ));
            }
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1u32 << bits) - 1;
        }
    }
    Ok(out)
}

/// 按 Tiled `compression` 字段解压瓦片数据（`None` / 空串表示无压缩）。
fn decompress_tile_bytes(
    bytes: Vec<u8>,
    compression: Option<&str>,
) -> Result<Vec<u8>, TileMapError> {
    use std::io::Read;
    match compression.unwrap_or("") {
        "" => Ok(bytes),
        "zlib" => {
            let mut out = Vec::new();
            flate2::read::ZlibDecoder::new(bytes.as_slice())
                .read_to_end(&mut out)
                .map_err(|error| {
                    TileMapError::InvalidField(format!("tilelayer.data zlib 解压失败：{error}"))
                })?;
            Ok(out)
        }
        "gzip" => {
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(bytes.as_slice())
                .read_to_end(&mut out)
                .map_err(|error| {
                    TileMapError::InvalidField(format!("tilelayer.data gzip 解压失败：{error}"))
                })?;
            Ok(out)
        }
        "zstd" => zstd_decode_tile_bytes(bytes.as_slice()).map_err(|error| {
            TileMapError::InvalidField(format!("tilelayer.data zstd 解压失败：{error}"))
        }),
        other => Err(TileMapError::UnsupportedFeature(format!(
            "base64 压缩数据 ({other})"
        ))),
    }
}

/// 解码 Zstandard 压缩的瓦片数据（原生平台用 C 实现的 zstd）。
#[cfg(not(target_family = "wasm"))]
fn zstd_decode_tile_bytes(raw: &[u8]) -> Result<Vec<u8>, String> {
    zstd::stream::decode_all(raw).map_err(|error| error.to_string())
}

/// 解码 Zstandard 压缩的瓦片数据（wasm 上走纯 Rust 的 ruzstd，避免 zstd-sys 的 C 构建）。
#[cfg(target_family = "wasm")]
fn zstd_decode_tile_bytes(raw: &[u8]) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut decoder =
        ruzstd::decoding::StreamingDecoder::new(raw).map_err(|error| error.to_string())?;
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|error| error.to_string())?;
    Ok(out)
}

/// 解码 base64（可带 zlib / gzip 压缩）GID 数据为小端 u32 列表。
fn decode_base64_gids(
    raw: &str,
    compression: Option<&str>,
    field: &str,
) -> Result<Vec<u32>, TileMapError> {
    let bytes = decompress_tile_bytes(decode_base64(raw.trim())?, compression)?;
    if !bytes.len().is_multiple_of(4) {
        return Err(TileMapError::InvalidField(format!(
            "{field} base64 字节数不是 4 的倍数"
        )));
    }
    Ok(bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect())
}

/// 解析逗号分隔的 CSV GID 文本。
fn parse_csv_gids(raw: &str, field: &str) -> Result<Vec<u32>, TileMapError> {
    let mut gids = Vec::new();
    for entry in raw.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let gid = entry
            .parse::<u32>()
            .map_err(|_| TileMapError::InvalidField(format!("{field} GID")))?;
        gids.push(gid);
    }
    Ok(gids)
}

/// 把 `<data>` 节点转成 GID 数组（支持 CSV、XML `<tile gid>` 与 base64（含 zlib/gzip））。
fn tile_data_to_value(data: &XmlNode) -> Result<Value, TileMapError> {
    match data.attr("encoding").unwrap_or("xml") {
        "csv" => {
            let gids = parse_csv_gids(&data.text, "tilelayer.data")?;
            Ok(Value::Array(gids.into_iter().map(Value::from).collect()))
        }
        "base64" => {
            let gids = decode_base64_gids(&data.text, data.attr("compression"), "tilelayer.data")?;
            Ok(Value::Array(gids.into_iter().map(Value::from).collect()))
        }
        "xml" | "" => {
            let mut gids = Vec::new();
            for tile in data.children_named("tile") {
                let gid = match tile.attr("gid") {
                    Some(raw) => raw
                        .trim()
                        .parse::<u32>()
                        .map_err(|_| TileMapError::InvalidField("tile.gid".to_owned()))?,
                    None => 0,
                };
                gids.push(Value::from(gid));
            }
            Ok(Value::Array(gids))
        }
        other => Err(TileMapError::UnsupportedFeature(format!(
            "瓦片数据编码 {other}"
        ))),
    }
}

/// 解析 TMX 多边形 / 折线的 `points="x1,y1 x2,y2"` 属性。
fn parse_xml_points(raw: &str) -> Result<Vec<Value>, TileMapError> {
    let mut points = Vec::new();
    for pair in raw.split_whitespace() {
        let mut coords = pair.split(',');
        let x = coords
            .next()
            .ok_or_else(|| TileMapError::InvalidField("object.points".to_owned()))?;
        let y = coords
            .next()
            .ok_or_else(|| TileMapError::InvalidField("object.points".to_owned()))?;
        let mut point = Map::new();
        point.insert("x".to_owned(), xml_number(x, "object.points.x")?);
        point.insert("y".to_owned(), xml_number(y, "object.points.y")?);
        points.push(Value::Object(point));
    }
    Ok(points)
}

/// 把 `<object>` 节点转成 TMJ 对象条目。
fn object_to_value(node: &XmlNode) -> Result<Value, TileMapError> {
    let mut object = Map::new();
    if let Some(name) = node.attr("name") {
        object.insert("name".to_owned(), Value::String(name.to_owned()));
    }
    if let Some(kind) = node.attr("type").or_else(|| node.attr("class")) {
        object.insert("type".to_owned(), Value::String(kind.to_owned()));
    }
    for key in ["id", "gid"] {
        if let Some(raw) = node.attr(key) {
            object.insert(key.to_owned(), xml_number(raw, key)?);
        }
    }
    for key in ["x", "y", "width", "height", "rotation"] {
        if let Some(raw) = node.attr(key) {
            object.insert(key.to_owned(), xml_number(raw, key)?);
        }
    }
    if let Some(properties) = node.child("properties") {
        object.insert("properties".to_owned(), properties_to_value(properties));
    }
    if node.child("ellipse").is_some() {
        object.insert("ellipse".to_owned(), Value::Bool(true));
    }
    if node.child("point").is_some() {
        object.insert("point".to_owned(), Value::Bool(true));
    }
    if let Some(polygon) = node.child("polygon") {
        let points = parse_xml_points(polygon.attr("points").unwrap_or(""))?;
        object.insert("polygon".to_owned(), Value::Array(points));
    }
    if let Some(polyline) = node.child("polyline") {
        let points = parse_xml_points(polyline.attr("points").unwrap_or(""))?;
        object.insert("polyline".to_owned(), Value::Array(points));
    }
    Ok(Value::Object(object))
}

/// 把 `<data>` 中的 `<chunk>` 节点转成 TMJ 的 `chunks` 数组（无限地图）。
///
/// 分块内容随 `<data>` 的 `encoding` / `compression` 取 `<tile gid>` 子节点、
/// base64（可带 zlib/gzip 压缩）或 CSV 文本。
fn chunks_to_value(data: &XmlNode) -> Result<Value, TileMapError> {
    let encoding = data.attr("encoding").unwrap_or("xml");
    let compression = data.attr("compression");
    let mut chunks = Vec::new();
    for chunk in data.children_named("chunk") {
        let mut entry = Map::new();
        for key in ["x", "y", "width", "height"] {
            if let Some(raw) = chunk.attr(key) {
                entry.insert(key.to_owned(), xml_number(raw, key)?);
            }
        }
        let gids = match encoding {
            "base64" => decode_base64_gids(&chunk.text, compression, "tilelayer.chunks.data")?,
            "csv" => parse_csv_gids(&chunk.text, "tilelayer.chunks.data")?,
            "xml" | "" => {
                let mut gids = Vec::new();
                for tile in chunk.children_named("tile") {
                    let gid = match tile.attr("gid") {
                        Some(raw) => raw
                            .trim()
                            .parse::<u32>()
                            .map_err(|_| TileMapError::InvalidField("chunk.tile.gid".to_owned()))?,
                        None => 0,
                    };
                    gids.push(gid);
                }
                gids
            }
            other => {
                return Err(TileMapError::UnsupportedFeature(format!(
                    "瓦片数据编码 {other}"
                )));
            }
        };
        entry.insert(
            "data".to_owned(),
            Value::Array(gids.into_iter().map(Value::from).collect()),
        );
        chunks.push(Value::Object(entry));
    }
    Ok(Value::Array(chunks))
}

/// 把 `<layer>` / `<objectgroup>` / `<imagelayer>` / `<group>` 节点转成 TMJ 图层条目。
fn layer_to_value(node: &XmlNode, kind: &str) -> Result<Value, TileMapError> {
    let mut object = Map::new();
    object.insert("type".to_owned(), Value::String(kind.to_owned()));
    if let Some(name) = node.attr("name") {
        object.insert("name".to_owned(), Value::String(name.to_owned()));
    }
    for key in [
        "id", "width", "height", "offsetx", "offsety", "opacity", "z",
    ] {
        if let Some(raw) = node.attr(key) {
            object.insert(key.to_owned(), xml_number(raw, key)?);
        }
    }
    if let Some(raw) = node.attr("visible") {
        object.insert("visible".to_owned(), Value::Bool(xml_bool(raw, "visible")?));
    }
    if let Some(raw) = node.attr("tintcolor") {
        object.insert("tintcolor".to_owned(), Value::String(raw.to_owned()));
    }
    if let Some(properties) = node.child("properties") {
        object.insert("properties".to_owned(), properties_to_value(properties));
    }
    match kind {
        "tilelayer" => {
            if let Some(data) = node.child("data") {
                if data.child("chunk").is_some() {
                    object.insert("chunks".to_owned(), chunks_to_value(data)?);
                } else {
                    object.insert("data".to_owned(), tile_data_to_value(data)?);
                }
            }
        }
        "objectgroup" => {
            let mut objects = Vec::new();
            for entry in node.children_named("object") {
                objects.push(object_to_value(entry)?);
            }
            object.insert("objects".to_owned(), Value::Array(objects));
        }
        "imagelayer" => {
            if let Some(image) = node.child("image") {
                if let Some(source) = image.attr("source") {
                    object.insert("image".to_owned(), Value::String(source.to_owned()));
                }
                if let Some(raw) = image.attr("width") {
                    object.insert("imagewidth".to_owned(), xml_number(raw, "image.width")?);
                }
                if let Some(raw) = image.attr("height") {
                    object.insert("imageheight".to_owned(), xml_number(raw, "image.height")?);
                }
            }
        }
        "group" => {
            object.insert(
                "layers".to_owned(),
                Value::Array(child_layers_to_value(node)?),
            );
        }
        _ => {}
    }
    Ok(Value::Object(object))
}

/// 把 `<map>` 或 `<group>` 下的图层子节点转成 TMJ 图层数组（按文件顺序）。
fn child_layers_to_value(node: &XmlNode) -> Result<Vec<Value>, TileMapError> {
    let mut layers = Vec::new();
    for child in &node.children {
        let kind = match child.name.as_str() {
            "layer" => "tilelayer",
            "objectgroup" => "objectgroup",
            "imagelayer" => "imagelayer",
            "group" => "group",
            _ => continue,
        };
        layers.push(layer_to_value(child, kind)?);
    }
    Ok(layers)
}

/// 把 TMX 根 `<map>` 转成等价 TMJ 结构；外部 tileset 保留 `source` 交给上层回调读取。
fn xml_to_value(xml: &str) -> Result<Value, TileMapError> {
    let root = parse_xml_document(xml)?;
    if root.name != "map" {
        return Err(TileMapError::InvalidXml(format!(
            "TMX 根元素应为 <map>，实际为 <{}>",
            root.name
        )));
    }
    let mut object = Map::new();
    for key in [
        "orientation",
        "backgroundcolor",
        "staggeraxis",
        "staggerindex",
    ] {
        if let Some(raw) = root.attr(key) {
            object.insert(key.to_owned(), Value::String(raw.to_owned()));
        }
    }
    for key in [
        "width",
        "height",
        "tilewidth",
        "tileheight",
        "hexsidelength",
    ] {
        if let Some(raw) = root.attr(key) {
            object.insert(key.to_owned(), xml_number(raw, key)?);
        }
    }
    if let Some(raw) = root.attr("infinite") {
        object.insert(
            "infinite".to_owned(),
            Value::Bool(xml_bool(raw, "infinite")?),
        );
    }
    if let Some(properties) = root.child("properties") {
        object.insert("properties".to_owned(), properties_to_value(properties));
    }
    let mut tilesets = Vec::new();
    for child in &root.children {
        if child.name != "tileset" {
            continue;
        }
        if let Some(source) = child.attr("source") {
            let mut entry = Map::new();
            entry.insert("source".to_owned(), Value::String(source.to_owned()));
            if let Some(raw) = child.attr("firstgid") {
                entry.insert("firstgid".to_owned(), xml_number(raw, "firstgid")?);
            }
            tilesets.push(Value::Object(entry));
        } else {
            let mut tileset = tileset_to_value(child)?;
            if let Some(raw) = child.attr("firstgid") {
                if let Value::Object(map) = &mut tileset {
                    map.insert("firstgid".to_owned(), xml_number(raw, "firstgid")?);
                }
            }
            tilesets.push(tileset);
        }
    }
    object.insert("tilesets".to_owned(), Value::Array(tilesets));
    object.insert(
        "layers".to_owned(),
        Value::Array(child_layers_to_value(&root)?),
    );
    Ok(Value::Object(object))
}

impl TileMap {
    /// 解析内嵌 tileset 的 Tiled JSON 地图。
    pub fn from_json(json: &str) -> Result<Self, TileMapError> {
        Self::from_json_with_tilesets(json, |_| None)
    }

    /// 解析 TMJ，并为外部 `"source": "*.tsj"` 提供tileset JSON 内容。
    ///
    /// `external` 收到的是 tileset 的 `source` 字符串（例如 `"terrain.tsj"`），
    /// 返回对应 TSJ 文本。
    pub fn from_json_with_tilesets(
        json: &str,
        mut external: impl FnMut(&str) -> Option<String>,
    ) -> Result<Self, TileMapError> {
        let root: Value =
            serde_json::from_str(json).map_err(|e| TileMapError::InvalidJson(e.to_string()))?;
        Self::from_value(root, |source| {
            let content =
                external(source).ok_or_else(|| TileMapError::MissingTileset(source.to_owned()))?;
            serde_json::from_str(&content).map_err(|e| TileMapError::InvalidJson(e.to_string()))
        })
    }

    /// 解析内嵌 tileset 的 Tiled XML 地图（TMX）。
    pub fn from_tmx(xml: &str) -> Result<Self, TileMapError> {
        Self::from_tmx_with_tilesets(xml, |_| None)
    }

    /// 解析 TMX，并为外部 `<tileset source="*.tsx">` 提供 TSX 文本。
    ///
    /// `external` 收到的是 tileset 的 `source` 字符串（例如 `"terrain.tsx"`），
    /// 返回对应 TSX 文本。
    pub fn from_tmx_with_tilesets(
        xml: &str,
        mut external: impl FnMut(&str) -> Option<String>,
    ) -> Result<Self, TileMapError> {
        let root = xml_to_value(xml)?;
        Self::from_value(root, |source| {
            let content =
                external(source).ok_or_else(|| TileMapError::MissingTileset(source.to_owned()))?;
            let node = parse_xml_document(&content)?;
            if node.name != "tileset" {
                return Err(TileMapError::InvalidXml(format!(
                    "外部 tileset 根元素应为 <tileset>，实际为 <{}>",
                    node.name
                )));
            }
            tileset_to_value(&node)
        })
    }

    /// 由统一 JSON 结构（TMJ 或 TMX 转换结果）构造地图。
    fn from_value(
        root: Value,
        mut external: impl FnMut(&str) -> Result<Value, TileMapError>,
    ) -> Result<Self, TileMapError> {
        let orientation = match field_str(&root, "orientation", "orthogonal") {
            "orthogonal" => TileOrientation::Orthogonal,
            "isometric" => TileOrientation::Isometric,
            "staggered" => TileOrientation::Staggered,
            "hexagonal" => TileOrientation::Hexagonal,
            other => {
                return Err(TileMapError::UnsupportedOrientation(other.to_owned()));
            }
        };
        let stagger_axis = match field_str(&root, "staggeraxis", "y") {
            "x" => StaggerAxis::X,
            "y" => StaggerAxis::Y,
            other => return Err(TileMapError::InvalidField(format!("staggeraxis:{other}"))),
        };
        let stagger_index = match field_str(&root, "staggerindex", "odd") {
            "odd" => StaggerIndex::Odd,
            "even" => StaggerIndex::Even,
            other => return Err(TileMapError::InvalidField(format!("staggerindex:{other}"))),
        };
        let hex_side_length = field_u32(&root, "hexsidelength", 0)?;
        let width = field_u32(&root, "width", 0)?;
        let height = field_u32(&root, "height", 0)?;
        let tile_width = field_u32(&root, "tilewidth", 0)?;
        let tile_height = field_u32(&root, "tileheight", 0)?;
        if tile_width == 0 || tile_height == 0 {
            return Err(TileMapError::InvalidSize);
        }
        let infinite = root
            .get("infinite")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if (width == 0 || height == 0) && !infinite {
            return Err(TileMapError::InvalidSize);
        }
        let mut tilesets = Vec::new();
        if let Some(Value::Array(entries)) = root.get("tilesets") {
            for entry in entries {
                let first_gid = field_u32(entry, "firstgid", 0)?;
                if first_gid == 0 {
                    return Err(TileMapError::InvalidField("tilesets.firstgid".to_owned()));
                }
                if let Some(source) = entry.get("source").and_then(Value::as_str) {
                    let mut merged = external(source)?;
                    if let Some(map) = merged.as_object_mut() {
                        map.insert("firstgid".to_owned(), Value::from(first_gid));
                    }
                    tilesets.push(parse_tileset(&merged, first_gid)?);
                } else {
                    tilesets.push(parse_tileset(entry, first_gid)?);
                }
            }
        }
        tilesets.sort_by_key(|set| set.first_gid);
        let Some(Value::Array(raw_layers)) = root.get("layers") else {
            return Err(TileMapError::InvalidField("layers".to_owned()));
        };
        let mut layers = Vec::with_capacity(raw_layers.len());
        for (index, layer) in raw_layers.iter().enumerate() {
            layers.push(parse_layer(layer, index, 0)?);
        }
        Ok(Self {
            orientation,
            width,
            height,
            tile_width,
            tile_height,
            stagger_axis,
            stagger_index,
            hex_side_length,
            background_color: parse_background_color(root.get("backgroundcolor")),
            layers,
            tilesets,
            properties: parse_properties(root.get("properties")),
        })
    }

    /// 单块瓦片在等距网格下的半宽与半高（即菱形横向/纵向半径）。
    fn iso_half_extents(&self) -> (f32, f32) {
        (self.tile_width as f32 * 0.5, self.tile_height as f32 * 0.5)
    }

    /// 等距地图的横向原点偏移：把有限地图的菱形网格平移到世界坐标非负区域。
    ///
    /// 无限地图（`height == 0`）不做偏移，直接以网格坐标原点为中心。
    fn iso_shift_x(&self) -> f32 {
        self.height as f32 * self.iso_half_extents().0
    }

    /// 等距地图的纵向原点偏移（半块瓦片高）。
    fn iso_shift_y(&self) -> f32 {
        self.iso_half_extents().1
    }

    /// 瓦片中心在未叠加图层偏移时的世界坐标。
    ///
    /// 正交地图为 `((col + 0.5) * tile_width, (row + 0.5) * tile_height)`；
    /// 等距地图为 `((col - row) * half_w + height * half_w, (col + row) * half_h + half_h)`，
    /// 有限地图因此整体落在 `[0, (width + height) * half_w] × [0, (width + height) * half_h]`；
    /// 交错 / 六边形地图按 Tiled `tileToScreenCoords` 求瓦片外接矩形左上角后加半宽半高。
    pub fn tile_to_world(&self, col: i32, row: i32) -> [f32; 2] {
        match self.orientation {
            TileOrientation::Orthogonal => [
                (col as f32 + 0.5) * self.tile_width as f32,
                (row as f32 + 0.5) * self.tile_height as f32,
            ],
            TileOrientation::Isometric => {
                let (half_w, half_h) = self.iso_half_extents();
                [
                    (col - row) as f32 * half_w + self.iso_shift_x(),
                    (col + row) as f32 * half_h + self.iso_shift_y(),
                ]
            }
            TileOrientation::Staggered | TileOrientation::Hexagonal => {
                HexParams::new(self).center(col, row)
            }
        }
    }

    /// 世界坐标（未叠加图层偏移）所在的瓦片格，不做地图边界检查。
    ///
    /// 等距地图中菱形瓦片对应瓦片坐标空间里以 `(col, row)` 为中心的单位正方形，
    /// 因此取最近的瓦片坐标；交错 / 六边形地图取外接矩形中心最近的瓦片格。
    pub fn world_to_tile(&self, x: f32, y: f32) -> (i32, i32) {
        match self.orientation {
            TileOrientation::Orthogonal => (
                (x / self.tile_width as f32).floor() as i32,
                (y / self.tile_height as f32).floor() as i32,
            ),
            TileOrientation::Isometric => {
                let (half_w, half_h) = self.iso_half_extents();
                let du = (x - self.iso_shift_x()) / half_w;
                let dv = (y - self.iso_shift_y()) / half_h;
                (
                    ((du + dv) * 0.5 + 0.5).floor() as i32,
                    ((dv - du) * 0.5 + 0.5).floor() as i32,
                )
            }
            TileOrientation::Staggered | TileOrientation::Hexagonal => {
                HexParams::new(self).nearest_tile(x, y)
            }
        }
    }

    /// 交错 / 六边形网格矩形 `[min_col, min_row, max_col, max_row)` 的世界包围盒（含图层偏移）。
    fn hex_rect_world_bounds(
        &self,
        offset: [f32; 2],
        min_col: i32,
        min_row: i32,
        max_col: i32,
        max_row: i32,
    ) -> [f32; 4] {
        let p = HexParams::new(self);
        if min_col >= max_col || min_row >= max_row {
            return [offset[0], offset[1], offset[0], offset[1]];
        }
        let (min_x, max_x, min_y, max_y) = if p.stagger_x {
            let step_y = p.tile_height + p.side_length_y;
            let min_x = min_col as f32 * p.column_width;
            let max_x = (max_col - 1) as f32 * p.column_width + p.tile_width;
            let span = max_col - min_col;
            let extra = if p.do_stagger_x(min_col) {
                p.row_height
            } else {
                0.0
            };
            let (min_extra, max_extra) = if span >= 2 {
                (0.0, p.row_height)
            } else if span == 1 {
                (0.0, extra)
            } else {
                (extra, extra)
            };
            let min_y = min_row as f32 * step_y + min_extra;
            let max_y = (max_row - 1) as f32 * step_y + max_extra + p.tile_height;
            (min_x, max_x, min_y, max_y)
        } else {
            let step_x = p.tile_width + p.side_length_x;
            let min_y = min_row as f32 * p.row_height;
            let max_y = (max_row - 1) as f32 * p.row_height + p.tile_height;
            let span = max_row - min_row;
            let extra = if p.do_stagger_y(min_row) {
                p.column_width
            } else {
                0.0
            };
            let (min_extra, max_extra) = if span >= 2 {
                (0.0, p.column_width)
            } else if span == 1 {
                (0.0, extra)
            } else {
                (extra, extra)
            };
            let min_x = min_col as f32 * step_x + min_extra;
            let max_x = (max_col - 1) as f32 * step_x + max_extra + p.tile_width;
            (min_x, max_x, min_y, max_y)
        };
        [
            offset[0] + min_x,
            offset[1] + min_y,
            offset[0] + max_x,
            offset[1] + max_y,
        ]
    }

    /// 网格矩形 `[min_col, min_row, max_col, max_row)` 的世界包围盒（含图层偏移）。
    fn grid_rect_world_bounds(
        &self,
        offset: [f32; 2],
        min_col: i32,
        min_row: i32,
        max_col: i32,
        max_row: i32,
    ) -> [f32; 4] {
        match self.orientation {
            TileOrientation::Orthogonal => [
                offset[0] + min_col as f32 * self.tile_width as f32,
                offset[1] + min_row as f32 * self.tile_height as f32,
                offset[0] + max_col as f32 * self.tile_width as f32,
                offset[1] + max_row as f32 * self.tile_height as f32,
            ],
            TileOrientation::Isometric => {
                let (half_w, half_h) = self.iso_half_extents();
                let shift_x = self.iso_shift_x();
                let shift_y = self.iso_shift_y();
                [
                    offset[0] + (min_col - max_row) as f32 * half_w + shift_x,
                    offset[1] + (min_col + min_row) as f32 * half_h + shift_y - half_h,
                    offset[0] + (max_col - min_row) as f32 * half_w + shift_x,
                    offset[1] + (max_col + max_row) as f32 * half_h + shift_y - half_h,
                ]
            }
            TileOrientation::Staggered | TileOrientation::Hexagonal => {
                self.hex_rect_world_bounds(offset, min_col, min_row, max_col, max_row)
            }
        }
    }

    /// 地图在世界空间中的包围盒 `[min_x, min_y, max_x, max_y]`。
    ///
    /// 有限地图按行列尺寸计算（等距地图为菱形网格的整体外接矩形）；
    /// 无限地图合并各瓦片层的分块网格范围（可能含负坐标），空地图返回零矩形。
    pub fn world_bounds(&self) -> [f32; 4] {
        let mut has_chunks = false;
        for_each_leaf_layer(&self.layers, LayerContext::root(), &mut |layer, _| {
            if matches!(layer, Layer::Tiles(tile_layer) if !tile_layer.chunks.is_empty()) {
                has_chunks = true;
            }
        });
        if self.width > 0 && self.height > 0 && !has_chunks {
            return match self.orientation {
                TileOrientation::Orthogonal => [
                    0.0,
                    0.0,
                    self.width as f32 * self.tile_width as f32,
                    self.height as f32 * self.tile_height as f32,
                ],
                TileOrientation::Isometric => {
                    let (half_w, half_h) = self.iso_half_extents();
                    let extent = (self.width + self.height) as f32;
                    [0.0, 0.0, extent * half_w, extent * half_h]
                }
                TileOrientation::Staggered | TileOrientation::Hexagonal => self
                    .hex_rect_world_bounds([0.0, 0.0], 0, 0, self.width as i32, self.height as i32),
            };
        }
        // 无限地图：合并各瓦片层的分块网格范围（可能含负坐标），空地图返回零矩形。
        let mut bounds = [0.0f32; 4];
        let mut first = true;
        for_each_leaf_layer(&self.layers, LayerContext::root(), &mut |layer, ctx| {
            let Layer::Tiles(tile_layer) = layer else {
                return;
            };
            let Some([min_col, min_row, max_col, max_row]) = tile_layer.grid_bounds() else {
                return;
            };
            let rect = self.grid_rect_world_bounds(ctx.offset, min_col, min_row, max_col, max_row);
            if first {
                bounds = rect;
                first = false;
            } else {
                bounds[0] = bounds[0].min(rect[0]);
                bounds[1] = bounds[1].min(rect[1]);
                bounds[2] = bounds[2].max(rect[2]);
                bounds[3] = bounds[3].max(rect[3]);
            }
        });
        bounds
    }

    /// 按名称查找顶层图层下标。
    pub fn layer_index(&self, name: &str) -> Option<usize> {
        self.layers.iter().position(|layer| layer.name() == name)
    }

    /// 按名称递归查找瓦片层（含组层内的子图层）。
    pub fn tile_layer(&self, name: &str) -> Option<&TileLayerData> {
        match find_layer(&self.layers, name)? {
            Layer::Tiles(layer) => Some(layer),
            _ => None,
        }
    }

    /// 按名称递归查找对象层（含组层内的子图层）。
    pub fn object_layer(&self, name: &str) -> Option<&ObjectLayer> {
        match find_layer(&self.layers, name)? {
            Layer::Objects(layer) => Some(layer),
            _ => None,
        }
    }

    /// 解码原始 GID（含翻转标志）到 tileset 与局部 ID。
    pub fn gid_info(&self, raw_gid: u32) -> Option<GidInfo> {
        let gid = raw_gid & !GID_FLAGS;
        if gid == 0 {
            return None;
        }
        let tileset_index = self.tilesets.iter().rposition(|set| set.first_gid <= gid)?;
        let tileset = &self.tilesets[tileset_index];
        let tile_id = gid - tileset.first_gid;
        // 图像集合 tileset 可能不写 tilecount，按存在的瓦片定义判定范围。
        if tile_id >= tileset.tile_count
            && !(tileset.is_image_collection() && tileset.tile(tile_id).is_some())
        {
            return None;
        }
        Some(GidInfo {
            tileset_index,
            tile_id,
            flip_x: raw_gid & GID_FLIP_H != 0,
            flip_y: raw_gid & GID_FLIP_V != 0,
            flip_d: raw_gid & GID_FLIP_D != 0,
        })
    }

    /// 查询原始 GID（含翻转标志）在图像集合 tileset 中对应的独立图片。
    ///
    /// 调用方据此把图片加载进图集并映射为 [`AtlasRegion`]，再交给
    /// [`Self::visible_sprites`] 的 `region_for_gid` 渲染。
    pub fn gid_image(&self, raw_gid: u32) -> Option<&TileImage> {
        let info = self.gid_info(raw_gid)?;
        self.tilesets[info.tileset_index].tile_image(info.tile_id)
    }

    /// 按 `elapsed_ms` 求动画瓦片应显示的原始 GID（保留翻转标志）。
    pub fn animated_gid(&self, raw_gid: u32, elapsed_ms: u32) -> u32 {
        let Some(info) = self.gid_info(raw_gid) else {
            return 0;
        };
        let frame = self.tilesets[info.tileset_index].animation_frame(info.tile_id, elapsed_ms);
        (self.tilesets[info.tileset_index].first_gid + frame) | (raw_gid & GID_FLAGS)
    }

    /// 世界坐标范围在相机视口内可见的瓦片层精灵列表。
    ///
    /// `region_for_gid` 收到已应用动画帧、仍带翻转标志的原始 GID，返回该 GID 在
    /// 图集中的区域（例如由 `Atlas::from_manifest` 或 tileset 切帧查表得到）；
    /// 返回 `None` 则跳过该瓦片。`elapsed_ms` 为确定性模拟累计毫秒。
    pub fn visible_sprites(
        &self,
        camera: Camera2D,
        viewport: [f32; 2],
        elapsed_ms: u32,
        region_for_gid: impl FnMut(u32) -> Option<AtlasRegion>,
    ) -> Vec<Sprite> {
        self.visible_sprites_filtered(camera, viewport, elapsed_ms, |_| true, region_for_gid)
    }

    /// 只采集指定名称的瓦片层，便于给远景层单独应用视差相机。
    pub fn visible_sprites_in_layer(
        &self,
        layer_name: &str,
        camera: Camera2D,
        viewport: [f32; 2],
        elapsed_ms: u32,
        region_for_gid: impl FnMut(u32) -> Option<AtlasRegion>,
    ) -> Vec<Sprite> {
        self.visible_sprites_filtered(
            camera,
            viewport,
            elapsed_ms,
            |layer| layer.name == layer_name,
            region_for_gid,
        )
    }

    /// 相机视口对应的世界空间可见 AABB（已外扩一块瓦片以覆盖旋转与边界）。
    fn visible_world_aabb(&self, camera: Camera2D, viewport: [f32; 2]) -> Option<[f32; 4]> {
        if viewport[0] <= 0.0 || viewport[1] <= 0.0 {
            return None;
        }
        // 用相机逆变换的四个视口角求世界空间可见 AABB，再外扩一块瓦片覆盖旋转与边界。
        let transform = camera.transform(viewport);
        let det = transform.a * transform.d - transform.b * transform.c;
        if det.abs() < 1e-6 {
            return None;
        }
        let inv_a = transform.d / det;
        let inv_b = -transform.b / det;
        let inv_c = -transform.c / det;
        let inv_d = transform.a / det;
        let corners = [
            [0.0, 0.0],
            [viewport[0], 0.0],
            [viewport[0], viewport[1]],
            [0.0, viewport[1]],
        ];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for corner in corners {
            let dx = corner[0] - transform.tx;
            let dy = corner[1] - transform.ty;
            let wx = inv_a * dx + inv_c * dy;
            let wy = inv_b * dx + inv_d * dy;
            min_x = min_x.min(wx);
            min_y = min_y.min(wy);
            max_x = max_x.max(wx);
            max_y = max_y.max(wy);
        }
        let pad_x = self.tile_width as f32;
        let pad_y = self.tile_height as f32;
        Some([min_x - pad_x, min_y - pad_y, max_x + pad_x, max_y + pad_y])
    }

    /// 视口内可见的图像层精灵列表（按图层顺序，供远景背景等使用）。
    ///
    /// `region_for_image` 收到图片相对路径，返回图集中对应区域；返回 `None` 则跳过该层。
    /// 显示尺寸优先取 `ImageLayer::{image_width, image_height}`，未提供时退化为区域尺寸。
    pub fn visible_image_sprites(
        &self,
        camera: Camera2D,
        viewport: [f32; 2],
        mut region_for_image: impl FnMut(&str) -> Option<AtlasRegion>,
    ) -> Vec<Sprite> {
        let Some([min_x, min_y, max_x, max_y]) = self.visible_world_aabb(camera, viewport) else {
            return Vec::new();
        };
        let mut sprites = Vec::new();
        for_each_leaf_layer(&self.layers, LayerContext::root(), &mut |layer, ctx| {
            let Layer::Image(layer) = layer else {
                return;
            };
            if !ctx.visible || ctx.opacity <= 0.0 {
                return;
            }
            let Some(region) = region_for_image(&layer.image) else {
                return;
            };
            let width = if layer.image_width > 0 {
                layer.image_width as f32
            } else {
                region.width as f32
            };
            let height = if layer.image_height > 0 {
                layer.image_height as f32
            } else {
                region.height as f32
            };
            let bounds = [
                ctx.offset[0],
                ctx.offset[1],
                ctx.offset[0] + width,
                ctx.offset[1] + height,
            ];
            if bounds[0] > max_x || bounds[1] > max_y || bounds[2] < min_x || bounds[3] < min_y {
                return;
            }
            sprites.push(
                Sprite::new(region)
                    .position(ctx.offset[0] + width * 0.5, ctx.offset[1] + height * 0.5)
                    .size(width, height)
                    .tint(ctx.sprite_tint())
                    .z(ctx.z),
            );
        });
        sprites
    }

    fn visible_sprites_filtered(
        &self,
        camera: Camera2D,
        viewport: [f32; 2],
        elapsed_ms: u32,
        mut include_layer: impl FnMut(&TileLayerData) -> bool,
        mut region_for_gid: impl FnMut(u32) -> Option<AtlasRegion>,
    ) -> Vec<Sprite> {
        let Some([min_x, min_y, max_x, max_y]) = self.visible_world_aabb(camera, viewport) else {
            return Vec::new();
        };

        let mut sprites = Vec::new();
        for_each_leaf_layer(&self.layers, LayerContext::root(), &mut |layer, ctx| {
            let Layer::Tiles(layer) = layer else {
                return;
            };
            if !ctx.visible || ctx.opacity <= 0.0 || !include_layer(layer) {
                return;
            }
            let Some([min_col, min_row, max_col, max_row]) = layer.grid_bounds() else {
                return;
            };
            let layer_rect =
                self.grid_rect_world_bounds(ctx.offset, min_col, min_row, max_col, max_row);
            if layer_rect[0] > max_x
                || layer_rect[1] > max_y
                || layer_rect[2] < min_x
                || layer_rect[3] < min_y
            {
                return;
            }
            let local_min_x = min_x - ctx.offset[0];
            let local_min_y = min_y - ctx.offset[1];
            let local_max_x = max_x - ctx.offset[0];
            let local_max_y = max_y - ctx.offset[1];
            let tint = ctx.sprite_tint();
            let tile_w = self.tile_width as f32;
            let tile_h = self.tile_height as f32;
            let layer_offset = ctx.offset;
            let layer_z = ctx.z;
            let mut emit = |col: i32, row: i32, raw: u32| {
                if raw & !GID_FLAGS == 0 {
                    return;
                }
                let animated = self.animated_gid(raw, elapsed_ms);
                let Some(region) = region_for_gid(animated) else {
                    return;
                };
                let [cx, cy] = self.tile_to_world(col, row);
                sprites.push(
                    Sprite::new(region)
                        .position(cx + layer_offset[0], cy + layer_offset[1])
                        .size(tile_w, tile_h)
                        .tint(tint)
                        .z(layer_z)
                        .flip(raw & GID_FLIP_H != 0, raw & GID_FLIP_V != 0),
                );
            };
            match self.orientation {
                TileOrientation::Orthogonal => {
                    let col_start = (local_min_x / tile_w).floor() as i32;
                    let row_start = (local_min_y / tile_h).floor() as i32;
                    let col_end = (local_max_x / tile_w).ceil() as i32;
                    let row_end = (local_max_y / tile_h).ceil() as i32;
                    layer.for_each_tile_in_rect(col_start, row_start, col_end, row_end, &mut emit);
                }
                TileOrientation::Isometric => {
                    let (half_w, half_h) = self.iso_half_extents();
                    let shift_x = self.iso_shift_x();
                    let shift_y = self.iso_shift_y();
                    let mut min_u = f32::INFINITY;
                    let mut min_v = f32::INFINITY;
                    let mut max_u = f32::NEG_INFINITY;
                    let mut max_v = f32::NEG_INFINITY;
                    for (wx, wy) in [
                        (local_min_x, local_min_y),
                        (local_max_x, local_min_y),
                        (local_max_x, local_max_y),
                        (local_min_x, local_max_y),
                    ] {
                        let du = (wx - shift_x) / half_w;
                        let dv = (wy - shift_y) / half_h;
                        let u = (du + dv) * 0.5;
                        let v = (dv - du) * 0.5;
                        min_u = min_u.min(u);
                        min_v = min_v.min(v);
                        max_u = max_u.max(u);
                        max_v = max_v.max(v);
                    }
                    let col_start = min_u.floor() as i32 - 1;
                    let row_start = min_v.floor() as i32 - 1;
                    let col_end = max_u.ceil() as i32 + 2;
                    let row_end = max_v.ceil() as i32 + 2;
                    layer.for_each_tile_in_rect(
                        col_start,
                        row_start,
                        col_end,
                        row_end,
                        |col, row, raw| {
                            let [cx, cy] = self.tile_to_world(col, row);
                            // 菱形瓦片的外接 AABB 与（已外扩一块瓦片的）可见矩形相交才输出。
                            if cx + half_w < local_min_x
                                || cx - half_w > local_max_x
                                || cy + half_h < local_min_y
                                || cy - half_h > local_max_y
                            {
                                return;
                            }
                            emit(col, row, raw);
                        },
                    );
                }
                TileOrientation::Staggered | TileOrientation::Hexagonal => {
                    let p = HexParams::new(self);
                    // 由可见矩形反推候选行列范围，再逐块用外接 AABB 精确剔除。
                    let (col_start, col_end, row_start, row_end) = if p.stagger_x {
                        let col_start = (local_min_x / p.column_width.max(1e-6)).floor() as i32;
                        let col_end = (local_max_x / p.column_width.max(1e-6)).ceil() as i32 + 1;
                        let step_y = p.tile_height + p.side_length_y;
                        let row_start = (local_min_y / step_y.max(1e-6)).floor() as i32 - 1;
                        let row_end = (local_max_y / step_y.max(1e-6)).ceil() as i32 + 1;
                        (col_start, col_end, row_start, row_end)
                    } else {
                        let row_start = (local_min_y / p.row_height.max(1e-6)).floor() as i32;
                        let row_end = (local_max_y / p.row_height.max(1e-6)).ceil() as i32 + 1;
                        let step_x = p.tile_width + p.side_length_x;
                        let col_start = (local_min_x / step_x.max(1e-6)).floor() as i32 - 1;
                        let col_end = (local_max_x / step_x.max(1e-6)).ceil() as i32 + 1;
                        (col_start, col_end, row_start, row_end)
                    };
                    let half_w = tile_w * 0.5;
                    let half_h = tile_h * 0.5;
                    layer.for_each_tile_in_rect(
                        col_start,
                        row_start,
                        col_end,
                        row_end,
                        |col, row, raw| {
                            let [cx, cy] = self.tile_to_world(col, row);
                            if cx + half_w < local_min_x
                                || cx - half_w > local_max_x
                                || cy + half_h < local_min_y
                                || cy - half_h > local_max_y
                            {
                                return;
                            }
                            emit(col, row, raw);
                        },
                    );
                }
            }
        });
        sprites
    }

    /// 把对象层中的对象导出为碰撞体，返回新增的 [`ColliderId`] 列表。
    ///
    /// `include` 可按名称、type/class 或 `properties` 筛选需要碰撞的对象；
    /// 多边形/折线按每条线段生成一个细 OBB，矩形按 Tiled 旋转角生成 OBB（0° 时 AABB）。
    pub fn add_object_colliders(
        &self,
        world: &mut CollisionWorld,
        layer: u32,
        mask: u32,
        include: impl Fn(&MapObject) -> bool,
    ) -> Vec<ColliderId> {
        let mut ids = Vec::new();
        for_each_leaf_layer(&self.layers, LayerContext::root(), &mut |map_layer, ctx| {
            let Layer::Objects(object_layer) = map_layer else {
                return;
            };
            if !ctx.visible {
                return;
            }
            for object in &object_layer.objects {
                if !include(object) {
                    continue;
                }
                let ox = object.x + ctx.offset[0];
                let oy = object.y + ctx.offset[1];
                let rotation = object.rotation.to_radians();
                let shapes = match &object.shape {
                    ObjectShape::Point => continue,
                    ObjectShape::Rect => vec![Shape::obb(
                        [ox + object.width * 0.5, oy + object.height * 0.5],
                        [object.width * 0.5, object.height * 0.5],
                        rotation,
                    )],
                    ObjectShape::Ellipse => vec![Shape::circle(
                        [ox + object.width * 0.5, oy + object.height * 0.5],
                        object.width.max(object.height) * 0.5,
                    )],
                    ObjectShape::Tile(gid) => {
                        let Some(info) = self.gid_info(*gid) else {
                            continue;
                        };
                        let tileset = &self.tilesets[info.tileset_index];
                        // 图像集合 tileset 的瓦片尺寸可各不相同，优先取该瓦片独立图片尺寸。
                        let (tw, th) = tileset
                            .tile_image(info.tile_id)
                            .map(|image| (image.width, image.height))
                            .unwrap_or((tileset.tile_width, tileset.tile_height));
                        vec![Shape::aabb(
                            [ox + tw as f32 * 0.5, oy + th as f32 * 0.5],
                            [tw as f32 * 0.5, th as f32 * 0.5],
                        )]
                    }
                    ObjectShape::Polygon(points) | ObjectShape::Polyline(points) => {
                        let mut segments = Vec::new();
                        for pair in points.windows(2) {
                            let [x0, y0] = pair[0];
                            let [x1, y1] = pair[1];
                            let dx = x1 - x0;
                            let dy = y1 - y0;
                            let length = dx.hypot(dy);
                            if length < 1e-4 {
                                continue;
                            }
                            segments.push(Shape::obb(
                                [ox + (x0 + x1) * 0.5, oy + (y0 + y1) * 0.5],
                                [length * 0.5, 1.0],
                                dy.atan2(dx) + rotation,
                            ));
                        }
                        segments
                    }
                };
                for shape in shapes {
                    let mut collider = Collider::new(shape, layer, mask);
                    if object
                        .properties
                        .get("sensor")
                        .is_some_and(TileProperty::as_bool)
                    {
                        collider = collider.sensor(true);
                    }
                    ids.push(world.insert(collider));
                }
            }
        });
        ids
    }

    /// 导出对象层中所有非点对象的碰撞体。
    pub fn colliders(&self, world: &mut CollisionWorld, layer: u32, mask: u32) -> Vec<ColliderId> {
        self.add_object_colliders(world, layer, mask, |_| true)
    }

    /// 把 tileset 中带 `collision = true`、`slope` 或 `ladder` 属性的瓦片导出成碰撞体。
    ///
    /// 正交瓦片为 `tile_width × tile_height` 的 AABB；等距瓦片按菱形外接 AABB
    /// （`tile_width × tile_height`）近似导出。`slope` 字符串属性（`rising_right` /
    /// `rising_left`，也接受 `right` / `left`）标记单向斜坡，`ladder = true` 标记梯子区域。
    pub fn add_tile_colliders(
        &self,
        world: &mut CollisionWorld,
        layer: u32,
        mask: u32,
        layer_name: Option<&str>,
    ) -> Vec<ColliderId> {
        let mut ids = Vec::new();
        for_each_leaf_layer(&self.layers, LayerContext::root(), &mut |map_layer, ctx| {
            let Layer::Tiles(tile_layer) = map_layer else {
                return;
            };
            if !ctx.visible || layer_name.is_some_and(|name| name != tile_layer.name) {
                return;
            }
            tile_layer.for_each_tile(|col, row, raw| {
                let Some(info) = self.gid_info(raw) else {
                    return;
                };
                let tileset = &self.tilesets[info.tileset_index];
                let def = tileset.tile(info.tile_id);
                let solid = def
                    .and_then(|tile| tile.properties.get("collision"))
                    .is_some_and(TileProperty::as_bool);
                let slope =
                    def.and_then(|tile| tile.properties.get("slope"))
                        .and_then(|property| match property.as_str() {
                            "rising_right" | "right" => Some(SlopeDirection::RisingRight),
                            "rising_left" | "left" => Some(SlopeDirection::RisingLeft),
                            _ => None,
                        });
                let ladder = def
                    .and_then(|tile| tile.properties.get("ladder"))
                    .is_some_and(TileProperty::as_bool);
                if !solid && slope.is_none() && !ladder {
                    return;
                }
                let [mut cx, mut cy] = self.tile_to_world(col, row);
                cx += ctx.offset[0];
                cy += ctx.offset[1];
                let center = [cx, cy];
                let half = [self.tile_width as f32 * 0.5, self.tile_height as f32 * 0.5];
                let mut collider = Collider::new(Shape::aabb(center, half), layer, mask);
                if let Some(direction) = slope {
                    collider = collider.slope(direction);
                }
                if ladder {
                    collider = collider.ladder(true);
                }
                if def
                    .and_then(|tile| tile.properties.get("sensor"))
                    .is_some_and(TileProperty::as_bool)
                {
                    collider = collider.sensor(true);
                }
                ids.push(world.insert(collider));
            });
        });
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把字节编码为标准 base64（供压缩瓦片数据测试构造输入）。
    fn encode_base64(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let n = (u32::from(chunk[0]) << 16)
                | (chunk.get(1).copied().unwrap_or(0) as u32) << 8
                | chunk.get(2).copied().unwrap_or(0) as u32;
            out.push(TABLE[((n >> 18) & 63) as usize] as char);
            out.push(TABLE[((n >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[((n >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(n & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    /// 把 GID 序列按 Tiled 小端 u32 编码后做 zstd 压缩并转 base64。
    fn zstd_base64_gids(gids: &[u32]) -> String {
        let mut raw = Vec::with_capacity(gids.len() * 4);
        for gid in gids {
            raw.extend_from_slice(&gid.to_le_bytes());
        }
        encode_base64(&zstd::stream::encode_all(raw.as_slice(), 0).unwrap())
    }

    fn sample_map() -> &'static str {
        r##"{
          "orientation": "orthogonal",
          "width": 4, "height": 3, "tilewidth": 16, "tileheight": 16,
          "backgroundcolor": "#1a2b3c",
          "properties": [{"name":"theme","type":"string","value":"cave"}],
          "tilesets": [{
            "firstgid": 1, "name": "terrain", "tilewidth": 16, "tileheight": 16,
            "spacing": 2, "margin": 1, "columns": 4, "tilecount": 8,
            "image": "terrain.png", "imagewidth": 75, "imageheight": 38,
            "tiles": [
              {"id": 0, "animation": [
                {"tileid": 0, "duration": 100}, {"tileid": 1, "duration": 300}
              ], "properties": [{"name":"collision","type":"bool","value":true}]},
              {"id": 2, "properties": [{"name":"collision","type":"bool","value":true}]}
            ]
          }],
          "layers": [
            {"type":"tilelayer","name":"ground","width":4,"height":3,"data":[
              1,2,3,0,
              0,5,0,0,
              4,0,0,0
            ]},
            {"type":"objectgroup","name":"entities","objects":[
              {"id":1,"name":"spawn","type":"player","x":8,"y":16,"width":16,"height":16},
              {"id":2,"name":"hazard","type":"spike","x":32,"y":32,"width":16,"height":16,"ellipse":true},
              {"id":3,"name":"wall","type":"solid","x":0,"y":0,"width":0,"height":0,
               "polyline":[{"x":0,"y":0},{"x":16,"y":0},{"x":16,"y":16}]}
            ]}
          ]
        }"##
    }

    #[test]
    fn parses_tmj_tileset_animation_and_properties() {
        let map = TileMap::from_json(sample_map()).unwrap();
        assert_eq!(map.world_bounds(), [0.0, 0.0, 64.0, 48.0]);
        assert_eq!(map.background_color, Some([26, 43, 60, 255]));
        assert_eq!(
            map.properties.get("theme"),
            Some(&TileProperty::String("cave".to_owned()))
        );
        assert_eq!(map.tilesets.len(), 1);
        let tileset = &map.tilesets[0];
        assert_eq!(
            tileset.region(0),
            Some(AtlasRegion {
                x: 1,
                y: 1,
                width: 16,
                height: 16
            })
        );
        assert_eq!(
            tileset.region(3),
            Some(AtlasRegion {
                x: 55,
                y: 1,
                width: 16,
                height: 16
            })
        );
        assert_eq!(tileset.region(8), None);
        assert_eq!(tileset.animation_frame(0, 0), 0);
        assert_eq!(tileset.animation_frame(0, 99), 0);
        assert_eq!(tileset.animation_frame(0, 100), 1);
        assert_eq!(tileset.animation_frame(0, 450), 0);
        assert_eq!(map.animated_gid(1 | GID_FLIP_H, 150), 2 | GID_FLIP_H);
        let ground = map.tile_layer("ground").unwrap();
        assert_eq!(ground.tile(0, 0), Some(1));
        assert_eq!(ground.tile(3, 0), Some(0));
        assert_eq!(ground.tile(4, 0), None);
    }

    #[test]
    fn decodes_gid_flip_flags_and_unknown_gids() {
        let map = TileMap::from_json(sample_map()).unwrap();
        let info = map.gid_info(GID_FLIP_H | GID_FLIP_V | 4).unwrap();
        assert_eq!(info.tileset_index, 0);
        assert_eq!(info.tile_id, 3);
        assert!(info.flip_x && info.flip_y && !info.flip_d);
        assert_eq!(map.gid_info(0), None);
        assert_eq!(map.gid_info(100), None);
        assert_eq!(map.animated_gid(0, 0), 0);
    }

    #[test]
    fn culls_visible_tiles_and_applies_animation() {
        let map = TileMap::from_json(sample_map()).unwrap();
        let camera = Camera2D::new([32.0, 24.0], 1.0, 0.0);
        let sprites = map.visible_sprites(camera, [32.0, 32.0], 0, |gid| {
            let info = map.gid_info(gid)?;
            map.tilesets[info.tileset_index].region(info.tile_id)
        });
        // 视口覆盖世界 x∈[16,48], y∈[8,40]，外扩一格后覆盖 col 0..3, row 0..2
        assert!(!sprites.is_empty());
        let first = sprites.iter().find(|s| s.position == [8.0, 8.0]).unwrap();
        assert_eq!(first.tint, [255, 255, 255, 255]);
        assert_eq!(
            first.region,
            AtlasRegion {
                x: 1,
                y: 1,
                width: 16,
                height: 16
            }
        );
        let later = map.visible_sprites(camera, [32.0, 32.0], 150, |gid| {
            let info = map.gid_info(gid)?;
            map.tilesets[info.tileset_index].region(info.tile_id)
        });
        let animated = later.iter().find(|s| s.position == [8.0, 8.0]).unwrap();
        // GID 1 的动画第 2 帧为局部 ID 2 -> 图集第 2 列
        assert_eq!(
            animated.region,
            AtlasRegion {
                x: 19,
                y: 1,
                width: 16,
                height: 16
            }
        );

        let zoomed_out = map.visible_sprites(
            Camera2D::new([0.0, 0.0], 0.01, 0.0),
            [1000.0, 1000.0],
            0,
            |_| {
                Some(AtlasRegion {
                    x: 0,
                    y: 0,
                    width: 16,
                    height: 16,
                })
            },
        );
        assert_eq!(zoomed_out.len(), 5);
        assert_eq!(
            map.visible_sprites_in_layer("unknown", camera, [32.0, 32.0], 0, |_| Some(
                AtlasRegion {
                    x: 0,
                    y: 0,
                    width: 16,
                    height: 16
                }
            ))
            .len(),
            0
        );
    }

    #[test]
    fn exports_object_and_tile_colliders() {
        let map = TileMap::from_json(sample_map()).unwrap();
        let mut world = CollisionWorld::new(32.0);
        let object_ids = map.add_object_colliders(&mut world, 1, 2, |object| {
            object.kind == "solid" || object.kind == "spike"
        });
        assert_eq!(object_ids.len(), 3); // 椭圆 1 个 + 折线 2 段
        assert_eq!(
            world.get(object_ids[0]).unwrap().shape,
            Shape::circle([40.0, 40.0], 8.0)
        );
        assert!(!world.get(object_ids[0]).unwrap().sensor);

        let tile_ids = map.add_tile_colliders(&mut world, 1, 2, Some("ground"));
        // GID 1 与 GID 3 的 tile 属性 collision=true；GID 5 为局部 ID 4（无属性）
        assert_eq!(tile_ids.len(), 2);
        assert_eq!(world.len(), 5);
        assert_eq!(
            world.get(tile_ids[0]).unwrap().shape,
            Shape::aabb([8.0, 8.0], [8.0, 8.0])
        );
    }

    #[test]
    fn exports_slope_and_ladder_tile_colliders() {
        let json = r#"{
          "orientation":"orthogonal","width":3,"height":1,"tilewidth":16,"tileheight":16,
          "tilesets":[{"firstgid":1,"name":"t","tilewidth":16,"tileheight":16,
            "columns":4,"tilecount":4,"image":"t.png","imagewidth":64,"imageheight":16,
            "tiles":[
              {"id":0,"properties":[{"name":"slope","type":"string","value":"rising_right"}]},
              {"id":1,"properties":[{"name":"ladder","type":"bool","value":true}]},
              {"id":2,"properties":[{"name":"slope","type":"string","value":"left"}]}
            ]}],
          "layers":[{"type":"tilelayer","name":"ground","width":3,"height":1,"data":[1,2,3]}]
        }"#;
        let map = TileMap::from_json(json).unwrap();
        let mut world = CollisionWorld::new(16.0);
        let ids = map.add_tile_colliders(&mut world, 1, 2, Some("ground"));
        assert_eq!(ids.len(), 3);
        let first = world.get(ids[0]).unwrap();
        assert_eq!(first.slope, Some(SlopeDirection::RisingRight));
        assert!(!first.ladder);
        let second = world.get(ids[1]).unwrap();
        assert!(second.ladder);
        assert_eq!(second.slope, None);
        let third = world.get(ids[2]).unwrap();
        assert_eq!(third.slope, Some(SlopeDirection::RisingLeft));
    }

    #[test]
    fn parses_infinite_map_chunks_and_queries_negative_coords() {
        let json = r#"{
          "orientation":"orthogonal","infinite":true,"width":0,"height":0,
          "tilewidth":16,"tileheight":16,
          "tilesets":[{
            "firstgid":1,"name":"terrain","tilewidth":16,"tileheight":16,
            "columns":4,"tilecount":8,"image":"terrain.png","imagewidth":64,"imageheight":32,
            "tiles":[
              {"id":0,"properties":[{"name":"collision","type":"bool","value":true}]},
              {"id":2,"properties":[{"name":"collision","type":"bool","value":true}]}
            ]
          }],
          "layers":[
            {"type":"tilelayer","name":"ground","width":0,"height":0,"chunks":[
              {"x":-2,"y":-1,"width":2,"height":2,"data":[1,0,0,3]},
              {"x":1,"y":0,"width":1,"height":2,"data":[2,0]}
            ]}
          ]
        }"#;
        let map = TileMap::from_json(json).unwrap();
        let layer = map.tile_layer("ground").unwrap();
        assert!(layer.gids.is_empty());
        assert_eq!(layer.chunks.len(), 2);
        assert_eq!(layer.chunks[0].x, -2);
        assert_eq!(layer.chunks[0].y, -1);
        assert_eq!(layer.grid_bounds(), Some([-2, -1, 2, 2]));
        assert_eq!(map.world_bounds(), [-32.0, -16.0, 32.0, 32.0]);
        assert_eq!(layer.tile_at(-2, -1), Some(1));
        assert_eq!(layer.tile_at(-1, -1), Some(0));
        assert_eq!(layer.tile_at(-2, 0), Some(0));
        assert_eq!(layer.tile_at(-1, 0), Some(3));
        assert_eq!(layer.tile_at(1, 0), Some(2));
        assert_eq!(layer.tile_at(1, 1), Some(0));
        // 分块之间的空洞与分块外的格子均无数据。
        assert_eq!(layer.tile_at(0, 0), None);
        assert_eq!(layer.tile_at(-3, -1), None);
        assert_eq!(layer.tile_at(2, 0), None);
        assert_eq!(layer.tile(0, 0), None);

        let mut edited = layer.clone();
        assert_eq!(edited.set_tile_at(-1, -1, 5), Some(0));
        assert_eq!(edited.tile_at(-1, -1), Some(5));
        assert_eq!(edited.set_tile_at(0, 0, 5), None);
        // 有限接口不会写入分块图层。
        assert_eq!(edited.set_tile(0, 0, 5), None);

        // 右侧相机只能看到正坐标分块的 (1,0)；左侧相机只看到负坐标分块。
        let region = |_: u32| {
            Some(AtlasRegion {
                x: 0,
                y: 0,
                width: 16,
                height: 16,
            })
        };
        let right = map.visible_sprites(
            Camera2D::new([40.0, 24.0], 1.0, 0.0),
            [32.0, 32.0],
            0,
            region,
        );
        assert_eq!(right.len(), 1);
        assert_eq!(right[0].position, [24.0, 8.0]);
        let left = map.visible_sprites(
            Camera2D::new([-16.0, -8.0], 1.0, 0.0),
            [32.0, 32.0],
            0,
            region,
        );
        let mut positions: Vec<[f32; 2]> = left.iter().map(|sprite| sprite.position).collect();
        positions.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(positions, vec![[-24.0, -8.0], [-8.0, 8.0]]);

        // 分块内带 collision 的瓦片（GID 1 与 GID 3）按世界坐标导出 AABB。
        let mut world = CollisionWorld::new(16.0);
        let ids = map.add_tile_colliders(&mut world, 1, 2, Some("ground"));
        assert_eq!(ids.len(), 2);
        let mut centers: Vec<[f32; 2]> = ids
            .iter()
            .map(|id| match world.get(*id).unwrap().shape {
                Shape::Aabb { center, .. } => center,
                _ => panic!("瓦片碰撞体应为 AABB"),
            })
            .collect();
        centers.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(centers, vec![[-24.0, -8.0], [-8.0, 8.0]]);
    }

    #[test]
    fn loads_external_tsj() {
        let map_json = r#"{
            "orientation":"orthogonal","width":1,"height":1,"tilewidth":8,"tileheight":8,
            "tilesets":[{"firstgid":10,"source":"terrain.tsj"}],
            "layers":[{"type":"tilelayer","name":"l","width":1,"height":1,"data":[10]}]
        }"#;
        let tsj = r#"{
            "name":"terrain","tilewidth":8,"tileheight":8,"columns":2,"tilecount":2,
            "image":"terrain.png","imagewidth":16,"imageheight":8
        }"#;
        assert_eq!(
            TileMap::from_json(map_json).unwrap_err(),
            TileMapError::MissingTileset("terrain.tsj".to_owned())
        );
        let map = TileMap::from_json_with_tilesets(map_json, |source| {
            (source == "terrain.tsj").then(|| tsj.to_owned())
        })
        .unwrap();
        assert_eq!(map.tilesets[0].first_gid, 10);
        assert_eq!(map.gid_info(10).unwrap().tile_id, 0);
    }

    #[test]
    fn decodes_compressed_base64_tile_data_and_chunks() {
        // TMJ：有限图层 base64 + zlib；分块图层 base64 + gzip。
        let json = r#"{
          "orientation":"orthogonal","width":2,"height":2,"tilewidth":8,"tileheight":8,
          "layers":[
            {"type":"tilelayer","name":"finite","width":2,"height":2,
             "encoding":"base64","compression":"zlib",
             "data":"eJxjZGBgYAJiZiBmAWIAAGAACw=="},
            {"type":"tilelayer","name":"chunks","width":0,"height":0,
             "encoding":"base64","compression":"gzip",
             "chunks":[{"x":-1,"y":2,"width":2,"height":2,
                        "data":"H4sIAO5uK2sC/2NkYGBgAmJmBggAALhDZyAQAAAA"}]}
          ]
        }"#;
        let map = TileMap::from_json(json).unwrap();
        assert_eq!(map.tile_layer("finite").unwrap().gids, vec![1, 2, 3, 4]);
        let chunks = map.tile_layer("chunks").unwrap();
        assert_eq!(chunks.chunks[0].gids, vec![1, 2, 3, 0]);
        assert_eq!(chunks.tile_at(-1, 2), Some(1));
        assert_eq!(chunks.tile_at(-1, 3), Some(3));
        assert_eq!(chunks.tile_at(0, 3), Some(0));

        // 解码后的 GID 数量与图层尺寸不符仍报 InvalidField。
        let wrong_len = r#"{"orientation":"orthogonal","width":2,"height":2,
          "tilewidth":8,"tileheight":8,"layers":[{"type":"tilelayer","name":"l",
          "width":2,"height":2,"encoding":"base64","compression":"zlib",
          "data":"eJxjZWBgYANiAABIAAw="}]}"#;
        assert!(matches!(
            TileMap::from_json(wrong_len),
            Err(TileMapError::InvalidField(_))
        ));

        // TMX：base64 + zlib 压缩的 <chunk> 文本。
        let xml = r#"<map orientation="orthogonal" infinite="1" width="0" height="0"
            tilewidth="8" tileheight="8">
            <layer name="l" width="0" height="0">
                <data encoding="base64" compression="zlib"><chunk x="-1" y="2"
                    width="2" height="2">eJxjZGBgYAJiZgYIAAAAUAAH</chunk></data>
            </layer></map>"#;
        let map = TileMap::from_tmx(xml).unwrap();
        let layer = map.tile_layer("l").unwrap();
        assert_eq!(layer.chunks.len(), 1);
        assert_eq!(layer.chunks[0].gids, vec![1, 2, 3, 0]);
        assert_eq!(layer.tile_at(-1, 2), Some(1));
        assert_eq!(layer.tile_at(-1, 3), Some(3));
    }

    #[test]
    fn decodes_zstd_compressed_base64_layers_and_chunks() {
        let finite = zstd_base64_gids(&[1, 2, 3, 4]);
        let chunk = zstd_base64_gids(&[1, 2, 3, 0]);
        let json = format!(
            r#"{{
              "orientation":"orthogonal","width":2,"height":2,"tilewidth":8,"tileheight":8,
              "layers":[
                {{"type":"tilelayer","name":"finite","width":2,"height":2,
                  "encoding":"base64","compression":"zstd","data":"{finite}"}},
                {{"type":"tilelayer","name":"chunks","width":0,"height":0,
                  "encoding":"base64","compression":"zstd",
                  "chunks":[{{"x":-1,"y":2,"width":2,"height":2,"data":"{chunk}"}}]}}
              ]
            }}"#
        );
        let map = TileMap::from_json(&json).unwrap();
        assert_eq!(map.tile_layer("finite").unwrap().gids, vec![1, 2, 3, 4]);
        let chunks = map.tile_layer("chunks").unwrap();
        assert_eq!(chunks.chunks[0].gids, vec![1, 2, 3, 0]);
        assert_eq!(chunks.tile_at(-1, 2), Some(1));
        assert_eq!(chunks.tile_at(-1, 3), Some(3));

        // TMX：<data> 与 <chunk> 均支持 zstd 压缩。
        let tmx = format!(
            r#"<map orientation="orthogonal" width="2" height="2" tilewidth="8" tileheight="8">
              <layer name="l" width="2" height="2">
                <data encoding="base64" compression="zstd">{finite}</data>
              </layer>
            </map>"#
        );
        let map = TileMap::from_tmx(&tmx).unwrap();
        assert_eq!(map.tile_layer("l").unwrap().gids, vec![1, 2, 3, 4]);
        let tmx_chunk = format!(
            r#"<map orientation="orthogonal" infinite="1" width="0" height="0"
                tilewidth="8" tileheight="8">
              <layer name="l" width="0" height="0">
                <data encoding="base64" compression="zstd"><chunk x="-1" y="2"
                    width="2" height="2">{chunk}</chunk></data>
              </layer>
            </map>"#
        );
        let map = TileMap::from_tmx(&tmx_chunk).unwrap();
        assert_eq!(
            map.tile_layer("l").unwrap().chunks[0].gids,
            vec![1, 2, 3, 0]
        );

        // 解压成功但 GID 数量不符、或压缩数据损坏，均报 InvalidField。
        let too_short = zstd_base64_gids(&[1, 2, 3]);
        let wrong_len = format!(
            r#"{{"orientation":"orthogonal","width":2,"height":2,"tilewidth":8,"tileheight":8,
              "layers":[{{"type":"tilelayer","name":"l","width":2,"height":2,
                "encoding":"base64","compression":"zstd","data":"{too_short}"}}]}}"#
        );
        assert_eq!(
            TileMap::from_json(&wrong_len).unwrap_err(),
            TileMapError::InvalidField("tilelayer.data 长度：期望 4，实际 3".to_owned())
        );
        let corrupt = r#"{"orientation":"orthogonal","width":1,"height":1,"tilewidth":8,"tileheight":8,
          "layers":[{"type":"tilelayer","name":"l","width":1,"height":1,
            "encoding":"base64","compression":"zstd","data":"AAAA"}]}"#;
        assert!(matches!(
            TileMap::from_json(corrupt),
            Err(TileMapError::InvalidField(_))
        ));
        // 未知压缩算法仍明确报错。
        let unknown = r#"{"orientation":"orthogonal","width":1,"height":1,"tilewidth":8,"tileheight":8,
          "layers":[{"type":"tilelayer","name":"l","width":1,"height":1,
            "encoding":"base64","compression":"lz4","data":"AAAA"}]}"#;
        assert_eq!(
            TileMap::from_json(unknown).unwrap_err(),
            TileMapError::UnsupportedFeature("base64 压缩数据 (lz4)".to_owned())
        );
    }

    #[test]
    fn isometric_map_positions_tiles_and_picks_coordinates() {
        let json = r#"{
          "orientation":"isometric","width":2,"height":2,"tilewidth":16,"tileheight":8,
          "tilesets":[{
            "firstgid":1,"name":"t","tilewidth":16,"tileheight":8,
            "columns":1,"tilecount":2,"image":"t.png","imagewidth":16,"imageheight":16,
            "tiles":[{"id":0,"properties":[{"name":"collision","type":"bool","value":true}]}]
          }],
          "layers":[{"type":"tilelayer","name":"ground","width":2,"height":2,"data":[1,2,0,0]}]
        }"#;
        let map = TileMap::from_json(json).unwrap();
        assert_eq!(map.orientation, TileOrientation::Isometric);
        assert_eq!(map.world_bounds(), [0.0, 0.0, 32.0, 16.0]);
        assert_eq!(map.tile_to_world(0, 0), [16.0, 4.0]);
        assert_eq!(map.tile_to_world(1, 0), [24.0, 8.0]);
        assert_eq!(map.tile_to_world(0, 1), [8.0, 8.0]);
        assert_eq!(map.tile_to_world(1, 1), [16.0, 12.0]);
        assert_eq!(map.world_to_tile(16.0, 4.0), (0, 0));
        assert_eq!(map.world_to_tile(24.0, 8.0), (1, 0));
        assert_eq!(map.world_to_tile(8.0, 8.0), (0, 1));
        assert_eq!(map.world_to_tile(16.0, 12.0), (1, 1));
        // 菱形内部采样：上半菱形落在 (1,1)，靠近 (0,0) 中心落在 (0,0)。
        assert_eq!(map.world_to_tile(16.0, 10.0), (1, 1));
        assert_eq!(map.world_to_tile(17.0, 5.0), (0, 0));

        let region = |_: u32| {
            Some(AtlasRegion {
                x: 0,
                y: 0,
                width: 16,
                height: 8,
            })
        };
        let sprites = map.visible_sprites(
            Camera2D::new([16.0, 8.0], 1.0, 0.0),
            [32.0, 16.0],
            0,
            region,
        );
        let mut positions: Vec<[f32; 2]> = sprites.iter().map(|sprite| sprite.position).collect();
        positions.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(positions, vec![[16.0, 4.0], [24.0, 8.0]]);
        assert!(sprites.iter().all(|sprite| sprite.size == [16.0, 8.0]));

        // 等距瓦片碰撞按菱形外接 AABB 导出，中心为菱形中心。
        let mut world = CollisionWorld::new(16.0);
        let ids = map.add_tile_colliders(&mut world, 1, 2, Some("ground"));
        assert_eq!(ids.len(), 1);
        assert_eq!(
            world.get(ids[0]).unwrap().shape,
            Shape::aabb([16.0, 4.0], [8.0, 4.0])
        );

        // 4×4 等距地图：相机只覆盖上方区域，按菱形外接 AABB 精确剔除。
        let tiles = vec!["1"; 16].join(",");
        let big = format!(
            r#"{{
              "orientation":"isometric","width":4,"height":4,"tilewidth":16,"tileheight":8,
              "tilesets":[{{"firstgid":1,"name":"t","tilewidth":16,"tileheight":8,
                "columns":1,"tilecount":1,"image":"t.png","imagewidth":16,"imageheight":8}}],
              "layers":[{{"type":"tilelayer","name":"ground","width":4,"height":4,
                "data":[{tiles}]}}]
            }}"#
        );
        let big = TileMap::from_json(&big).unwrap();
        assert_eq!(big.world_bounds(), [0.0, 0.0, 64.0, 32.0]);
        let visible = big.visible_sprites(
            Camera2D::new([32.0, 4.0], 1.0, 0.0),
            [32.0, 16.0],
            0,
            |_| {
                Some(AtlasRegion {
                    x: 0,
                    y: 0,
                    width: 16,
                    height: 8,
                })
            },
        );
        // 仅最下方的 (3,3)（中心 y=28）落在可见矩形外，其余 15 块可见。
        assert_eq!(visible.len(), 15);
        assert!(visible.iter().all(|sprite| sprite.position != [32.0, 28.0]));

        // 无限等距地图的分块包围盒同样按菱形外接矩形计算。
        let chunked = r#"{
          "orientation":"isometric","infinite":true,"width":0,"height":0,
          "tilewidth":16,"tileheight":8,
          "layers":[{"type":"tilelayer","name":"ground","width":0,"height":0,
            "chunks":[{"x":-1,"y":0,"width":1,"height":1,"data":[1]}]}]
        }"#;
        let chunked = TileMap::from_json(chunked).unwrap();
        assert_eq!(chunked.tile_to_world(-1, 0), [-8.0, 0.0]);
        assert_eq!(chunked.world_bounds(), [-16.0, -4.0, 0.0, 4.0]);
    }

    #[test]
    fn reports_unsupported_and_invalid_inputs() {
        assert!(matches!(
            TileMap::from_json("not json"),
            Err(TileMapError::InvalidJson(_))
        ));
        let iso = r#"{"orientation":"isometric","width":1,"height":1,"tilewidth":8,"tileheight":8,"layers":[]}"#;
        let iso_map = TileMap::from_json(iso).unwrap();
        assert_eq!(iso_map.orientation, TileOrientation::Isometric);
        let staggered = r#"{"orientation":"staggered","width":1,"height":1,"tilewidth":8,"tileheight":8,"layers":[]}"#;
        assert_eq!(
            TileMap::from_json(staggered).unwrap().orientation,
            TileOrientation::Staggered
        );
        let oblique = r#"{"orientation":"oblique","width":1,"height":1,"tilewidth":8,"tileheight":8,"layers":[]}"#;
        assert_eq!(
            TileMap::from_json(oblique).unwrap_err(),
            TileMapError::UnsupportedOrientation("oblique".to_owned())
        );
        // 无限地图（尚无分块）现在允许解析，空地图包围盒为零矩形。
        let infinite = r#"{"orientation":"orthogonal","infinite":true,"width":0,"height":0,"tilewidth":8,"tileheight":8,"layers":[]}"#;
        let map = TileMap::from_json(infinite).unwrap();
        assert_eq!(map.world_bounds(), [0.0, 0.0, 0.0, 0.0]);
        let zero_size = r#"{"orientation":"orthogonal","width":0,"height":0,"tilewidth":8,"tileheight":8,"layers":[]}"#;
        assert_eq!(
            TileMap::from_json(zero_size).unwrap_err(),
            TileMapError::InvalidSize
        );
        let bad_chunk_data = r#"{"orientation":"orthogonal","infinite":true,"width":0,"height":0,"tilewidth":8,"tileheight":8,"layers":[{"type":"tilelayer","name":"l","width":0,"height":0,"chunks":[{"x":0,"y":0,"width":1,"height":1,"data":[1,2]}]}]}"#;
        assert!(matches!(
            TileMap::from_json(bad_chunk_data),
            Err(TileMapError::InvalidField(_))
        ));
        let zero_chunk = r#"{"orientation":"orthogonal","infinite":true,"width":0,"height":0,"tilewidth":8,"tileheight":8,"layers":[{"type":"tilelayer","name":"l","width":0,"height":0,"chunks":[{"x":0,"y":0,"width":0,"height":1,"data":[]}]}]}"#;
        assert_eq!(
            TileMap::from_json(zero_chunk).unwrap_err(),
            TileMapError::InvalidSize
        );
    }

    fn sample_tmx() -> &'static str {
        r##"<?xml version="1.0" encoding="UTF-8"?>
<map version="1.10" orientation="orthogonal" renderorder="right-down"
     width="4" height="3" tilewidth="16" tileheight="16" infinite="0" backgroundcolor="#1a2b3c">
 <properties>
  <property name="theme" value="cave"/>
  <property name="dark" type="bool" value="true"/>
  <property name="layer_count" type="int" value="2"/>
  <property name="gravity" type="float" value="1.5"/>
  <property name="note">a &amp; b</property>
 </properties>
 <tileset firstgid="1" name="terrain" tilewidth="16" tileheight="16"
          spacing="2" margin="1" tilecount="8" columns="4">
  <image source="terrain.png" width="75" height="38"/>
  <tile id="0">
   <properties><property name="collision" type="bool" value="true"/></properties>
   <animation><frame tileid="0" duration="100"/><frame tileid="1" duration="300"/></animation>
  </tile>
  <tile id="2">
   <properties><property name="collision" type="bool" value="true"/></properties>
  </tile>
 </tileset>
 <layer id="1" name="ground" width="4" height="3">
  <data encoding="csv">
1,2,3,0,
0,5,0,0,
4,0,0,0
  </data>
 </layer>
 <objectgroup id="2" name="entities">
  <object id="1" name="spawn" type="player" x="8" y="16" width="16" height="16"/>
  <object id="2" name="hazard" type="spike" x="32" y="32" width="16" height="16"><ellipse/></object>
  <object id="3" name="wall" type="solid" x="0" y="0"><polyline points="0,0 16,0 16,16"/></object>
  <object id="4" name="flag" type="goal" x="48" y="8"><point/></object>
  <object id="5" name="zone" type="trigger" x="4" y="4" width="8" height="8">
   <polygon points="0,0 8,0 8,8"/>
   <properties><property name="sensor" type="bool" value="true"/></properties>
  </object>
 </objectgroup>
</map>"##
    }

    #[test]
    fn parses_tmx_tileset_animation_properties_and_objects() {
        let map = TileMap::from_tmx(sample_tmx()).unwrap();
        assert_eq!(map.world_bounds(), [0.0, 0.0, 64.0, 48.0]);
        assert_eq!(map.background_color, Some([26, 43, 60, 255]));
        assert_eq!(
            map.properties.get("theme"),
            Some(&TileProperty::String("cave".to_owned()))
        );
        assert_eq!(map.properties.get("dark"), Some(&TileProperty::Bool(true)));
        assert_eq!(
            map.properties.get("layer_count"),
            Some(&TileProperty::Int(2))
        );
        assert_eq!(
            map.properties.get("gravity"),
            Some(&TileProperty::Float(1.5))
        );
        assert_eq!(
            map.properties.get("note"),
            Some(&TileProperty::String("a & b".to_owned()))
        );
        let tileset = &map.tilesets[0];
        assert_eq!(tileset.name, "terrain");
        assert_eq!(tileset.first_gid, 1);
        assert_eq!(
            tileset.region(0),
            Some(AtlasRegion {
                x: 1,
                y: 1,
                width: 16,
                height: 16
            })
        );
        assert_eq!(tileset.animation_frame(0, 100), 1);
        assert_eq!(
            tileset.tile(0).unwrap().properties.get("collision"),
            Some(&TileProperty::Bool(true))
        );
        let ground = map.tile_layer("ground").unwrap();
        assert_eq!(ground.tile(0, 0), Some(1));
        assert_eq!(ground.tile(1, 1), Some(5));
        assert_eq!(ground.tile(3, 2), Some(0));

        let entities = map.object_layer("entities").unwrap();
        assert_eq!(entities.objects.len(), 5);
        assert_eq!(entities.objects[0].kind, "player");
        assert_eq!(entities.objects[0].shape, ObjectShape::Rect);
        assert_eq!(entities.objects[1].shape, ObjectShape::Ellipse);
        assert_eq!(
            entities.objects[2].shape,
            ObjectShape::Polyline(vec![[0.0, 0.0], [16.0, 0.0], [16.0, 16.0]])
        );
        assert_eq!(entities.objects[3].shape, ObjectShape::Point);
        assert_eq!(
            entities.objects[4].shape,
            ObjectShape::Polygon(vec![[0.0, 0.0], [8.0, 0.0], [8.0, 8.0]])
        );
        assert_eq!(
            entities.objects[4].properties.get("sensor"),
            Some(&TileProperty::Bool(true))
        );

        // 与 JSON 路径产出一致的碰撞导出。
        let mut world = CollisionWorld::new(32.0);
        let object_ids = map.add_object_colliders(&mut world, 1, 2, |object| {
            object.kind == "solid" || object.kind == "spike"
        });
        assert_eq!(object_ids.len(), 3);
        let tile_ids = map.add_tile_colliders(&mut world, 1, 2, Some("ground"));
        assert_eq!(tile_ids.len(), 2);
    }

    #[test]
    fn loads_external_tsx_and_base64_layer_data() {
        let map_xml = r#"<map orientation="orthogonal" width="1" height="1" tilewidth="8" tileheight="8">
            <tileset firstgid="10" source="terrain.tsx"/>
            <layer name="l" width="1" height="1"><data encoding="base64">CgAAAA==</data></layer>
        </map>"#;
        let tsx = r#"<tileset version="1.10" name="terrain" tilewidth="8" tileheight="8" tilecount="2" columns="2">
            <image source="terrain.png" width="16" height="8"/>
        </tileset>"#;
        assert_eq!(
            TileMap::from_tmx(map_xml).unwrap_err(),
            TileMapError::MissingTileset("terrain.tsx".to_owned())
        );
        let map = TileMap::from_tmx_with_tilesets(map_xml, |source| {
            (source == "terrain.tsx").then(|| tsx.to_owned())
        })
        .unwrap();
        assert_eq!(map.tilesets[0].first_gid, 10);
        assert_eq!(map.gid_info(10).unwrap().tile_id, 0);
        assert_eq!(map.tile_layer("l").unwrap().tile(0, 0), Some(10));
    }

    #[test]
    fn derives_tileset_grid_and_reads_xml_tile_elements() {
        let map_xml = r#"<map orientation="orthogonal" width="2" height="1" tilewidth="8" tileheight="8">
            <tileset firstgid="1" name="t" tilewidth="8" tileheight="8">
                <image source="t.png" width="24" height="8"/>
            </tileset>
            <layer name="l" width="2" height="1">
                <data><tile gid="1"/><tile gid="2147483650"/></data>
            </layer>
        </map>"#;
        let map = TileMap::from_tmx(map_xml).unwrap();
        let tileset = &map.tilesets[0];
        assert_eq!(tileset.columns, 3);
        assert_eq!(tileset.tile_count, 3);
        let layer = map.tile_layer("l").unwrap();
        assert_eq!(layer.tile(0, 0), Some(1));
        let info = map.gid_info(layer.tile(1, 0).unwrap()).unwrap();
        assert_eq!(info.tile_id, 1);
        assert!(info.flip_x);
        assert!(!info.flip_y);
    }

    #[test]
    fn reports_tmx_unsupported_and_invalid_inputs() {
        assert!(matches!(
            TileMap::from_tmx("<map><layer></map>"),
            Err(TileMapError::InvalidXml(_))
        ));
        assert!(matches!(
            TileMap::from_tmx("<tileset name=\"x\"/>"),
            Err(TileMapError::InvalidXml(_))
        ));
        // 无限地图与 chunks 现在受支持；仅有 chunks 时同样按分块解析。
        let infinite = r#"<map orientation="orthogonal" infinite="1" width="0" height="0"
            tilewidth="8" tileheight="8"><layer name="l" width="0" height="0">
            <data><chunk x="-2" y="-1" width="2" height="2">
                <tile gid="0"/><tile gid="1"/><tile gid="0"/><tile gid="0"/>
            </chunk></data></layer></map>"#;
        let map = TileMap::from_tmx(infinite).unwrap();
        let layer = map.tile_layer("l").unwrap();
        assert_eq!(layer.chunks.len(), 1);
        assert_eq!(layer.chunks[0].x, -2);
        assert_eq!(layer.chunks[0].y, -1);
        assert_eq!(layer.tile_at(-1, -1), Some(1));
        assert_eq!(layer.tile_at(-2, -1), Some(0));
        assert_eq!(layer.tile_at(0, 0), None);
        assert_eq!(layer.tile_at(-3, -1), None);
        // zlib / gzip 压缩的 base64 瓦片数据现在受支持。
        let compressed = r#"<map orientation="orthogonal" width="2" height="2" tilewidth="8" tileheight="8">
            <layer name="l" width="2" height="2">
                <data encoding="base64" compression="zlib">eJxjZGBgYAJiZiBmAWIAAGAACw==</data>
            </layer></map>"#;
        let map = TileMap::from_tmx(compressed).unwrap();
        assert_eq!(map.tile_layer("l").unwrap().gids, vec![1, 2, 3, 4]);
        let gzipped = r#"<map orientation="orthogonal" width="2" height="2" tilewidth="8" tileheight="8">
            <layer name="l" width="2" height="2">
                <data encoding="base64" compression="gzip">H4sIAMxuK2sC/2NkYGBgAmJmIGYBYgDv1AWvEAAAAA==</data>
            </layer></map>"#;
        let map = TileMap::from_tmx(gzipped).unwrap();
        assert_eq!(map.tile_layer("l").unwrap().gids, vec![1, 2, 3, 4]);
        let zstd = r#"<map orientation="orthogonal" width="1" height="1" tilewidth="8" tileheight="8">
            <layer name="l" width="1" height="1">
                <data encoding="base64" compression="zstd">AAAA</data>
            </layer></map>"#;
        assert!(matches!(
            TileMap::from_tmx(zstd),
            Err(TileMapError::InvalidField(_))
        ));
        let corrupt = r#"<map orientation="orthogonal" width="1" height="1" tilewidth="8" tileheight="8">
            <layer name="l" width="1" height="1">
                <data encoding="base64" compression="zlib">AAAA</data>
            </layer></map>"#;
        assert!(matches!(
            TileMap::from_tmx(corrupt),
            Err(TileMapError::InvalidField(_))
        ));
        let imagelayer = r#"<map orientation="orthogonal" width="1" height="1" tilewidth="8" tileheight="8">
            <imagelayer name="bg"/></map>"#;
        assert!(matches!(
            TileMap::from_tmx(imagelayer),
            Err(TileMapError::UnsupportedFeature(_))
        ));
        let iso =
            r#"<map orientation="isometric" width="1" height="1" tilewidth="8" tileheight="8"/>"#;
        assert_eq!(
            TileMap::from_tmx(iso).unwrap().orientation,
            TileOrientation::Isometric
        );
        let staggered =
            r#"<map orientation="staggered" width="1" height="1" tilewidth="8" tileheight="8"/>"#;
        assert_eq!(
            TileMap::from_tmx(staggered).unwrap().orientation,
            TileOrientation::Staggered
        );
        let oblique =
            r#"<map orientation="oblique" width="1" height="1" tilewidth="8" tileheight="8"/>"#;
        assert_eq!(
            TileMap::from_tmx(oblique).unwrap_err(),
            TileMapError::UnsupportedOrientation("oblique".to_owned())
        );
    }

    #[test]
    fn mutates_tiles_in_place() {
        let mut map = TileMap::from_json(sample_map()).unwrap();
        let layer = map
            .layers
            .iter_mut()
            .find_map(|layer| match layer {
                Layer::Tiles(data) => Some(data),
                _ => None,
            })
            .unwrap();
        assert_eq!(layer.set_tile(3, 0, 7), Some(0));
        assert_eq!(layer.tile(3, 0), Some(7));
        assert_eq!(layer.set_tile(99, 0, 1), None);
    }

    #[test]
    fn parses_tmj_and_tmx_wangsets_and_autotile_lookup() {
        let json = r##"{
          "orientation":"orthogonal","width":1,"height":1,"tilewidth":16,"tileheight":16,
          "tilesets":[{"firstgid":1,"name":"terrain","tilewidth":16,"tileheight":16,
            "columns":4,"tilecount":4,"image":"t.png","imagewidth":64,"imageheight":16,
            "wangsets":[{
              "name":"grass","type":"corner","tile":-1,
              "colors":[{"name":"grass","color":"#55aa33","tile":0,"probability":0.75}],
              "wangtiles":[
                {"tileid":0,"wangid":[0,0,0,1,1,1,0,0]},
                {"tileid":1,"wangid":[1,0,0,0,0,0,1,1]}
              ]
            }]}],
          "layers":[{"type":"tilelayer","name":"ground","width":1,"height":1,"data":[1]}]
        }"##;
        let map = TileMap::from_json(json).unwrap();
        let set = map.tilesets[0].wang_set("grass").unwrap();
        assert_eq!(set.kind, "corner");
        assert_eq!(set.tile, None);
        assert_eq!(set.colors.len(), 1);
        assert_eq!(set.colors[0].name, "grass");
        assert_eq!(set.colors[0].tile, Some(0));
        assert_eq!(set.colors[0].probability, 0.75);
        assert_eq!(set.color(0), None);
        assert_eq!(set.color(1).unwrap().color, "#55aa33");
        assert_eq!(set.color(2), None);
        assert_eq!(set.wang_id(0), Some(&[0, 0, 0, 1, 1, 1, 0, 0]));
        assert_eq!(set.wang_id(9), None);
        assert_eq!(set.tile_for(&[1, 0, 0, 0, 0, 0, 1, 1]), Some(1));
        assert_eq!(set.tile_for(&[0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(map.tilesets[0].wang_set("missing"), None);

        let tmx = r##"<map orientation="orthogonal" width="1" height="1" tilewidth="16" tileheight="16">
          <tileset firstgid="1" name="terrain" tilewidth="16" tileheight="16" columns="4" tilecount="4">
            <image source="t.png" width="64" height="16"/>
            <wangsets>
              <wangset name="grass" type="corner" tile="-1">
                <wangcolor name="grass" color="#55aa33" tile="0" probability="0.75"/>
                <wangtile tileid="0" wangid="0,0,0,1,1,1,0,0"/>
                <wangtile tileid="1" wangid="1,0,0,0,0,0,1,1"/>
              </wangset>
            </wangsets>
          </tileset>
          <layer name="ground" width="1" height="1"><data encoding="csv">1</data></layer>
        </map>"##;
        let from_tmx = TileMap::from_tmx(tmx).unwrap();
        assert_eq!(from_tmx.tilesets[0].wangsets, map.tilesets[0].wangsets);

        // 王片方向数不为 8、色值越界或格式错误均报错。
        let bad_json = json.replace("[0,0,0,1,1,1,0,0]", "[0,0,0,1,1,1,0]");
        assert_eq!(
            TileMap::from_json(&bad_json).unwrap_err(),
            TileMapError::InvalidField("wangsets.wangtiles.wangid".to_owned())
        );
        let bad_tmx = tmx.replace("0,0,0,1,1,1,0,0", "0,0,0,1,1,1,0,256");
        assert_eq!(
            TileMap::from_tmx(&bad_tmx).unwrap_err(),
            TileMapError::InvalidField("wangtile.wangid".to_owned())
        );
        let bad_tmx_len = tmx.replace("0,0,0,1,1,1,0,0", "0,0,0,1");
        assert_eq!(
            TileMap::from_tmx(&bad_tmx_len).unwrap_err(),
            TileMapError::InvalidField("wangtile.wangid".to_owned())
        );
    }

    #[test]
    fn staggered_and_hexagonal_maps_position_cull_and_export_colliders() {
        // 交错（等距菱形错开）：staggeraxis=y, staggerindex=odd, 16×16 瓦片。
        let staggered_json = r#"{
          "orientation":"staggered","width":2,"height":2,"tilewidth":16,"tileheight":16,
          "staggeraxis":"y","staggerindex":"odd",
          "tilesets":[{"firstgid":1,"name":"t","tilewidth":16,"tileheight":16,
            "columns":1,"tilecount":1,"image":"t.png","imagewidth":16,"imageheight":16,
            "tiles":[{"id":0,"properties":[{"name":"collision","type":"bool","value":true}]}]}],
          "layers":[{"type":"tilelayer","name":"ground","width":2,"height":2,"data":[1,1,1,1]}]
        }"#;
        let staggered = TileMap::from_json(staggered_json).unwrap();
        assert_eq!(staggered.orientation, TileOrientation::Staggered);
        assert_eq!(staggered.stagger_axis, StaggerAxis::Y);
        assert_eq!(staggered.stagger_index, StaggerIndex::Odd);
        assert_eq!(staggered.tile_to_world(0, 0), [8.0, 8.0]);
        assert_eq!(staggered.tile_to_world(0, 1), [16.0, 16.0]);
        assert_eq!(staggered.tile_to_world(1, 0), [24.0, 8.0]);
        assert_eq!(staggered.tile_to_world(1, 1), [32.0, 16.0]);
        assert_eq!(staggered.world_bounds(), [0.0, 0.0, 40.0, 24.0]);
        for (col, row) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let [cx, cy] = staggered.tile_to_world(col, row);
            assert_eq!(staggered.world_to_tile(cx, cy), (col, row));
            assert_eq!(staggered.world_to_tile(cx + 1.0, cy + 1.0), (col, row));
        }
        let mut world = CollisionWorld::new(16.0);
        let ids = staggered.add_tile_colliders(&mut world, 1, 2, Some("ground"));
        assert_eq!(ids.len(), 4);
        assert_eq!(
            world.get(ids[2]).unwrap().shape,
            Shape::aabb([16.0, 16.0], [8.0, 8.0])
        );

        // staggerindex=even：偏移偶数行，(0,0) 向内缩 8px。
        let even: TileMap =
            TileMap::from_json(&staggered_json.replace("\"odd\"", "\"even\"")).unwrap();
        assert_eq!(even.stagger_index, StaggerIndex::Even);
        assert_eq!(even.tile_to_world(0, 0), [16.0, 8.0]);
        assert_eq!(even.tile_to_world(0, 1), [8.0, 16.0]);
        assert_eq!(even.world_to_tile(16.0, 8.0), (0, 0));

        // 六边形 staggeraxis=y：边长 8，行高 20，列步 32。
        let hex_json = r##"{
          "orientation":"hexagonal","width":2,"height":2,"tilewidth":32,"tileheight":32,
          "staggeraxis":"y","staggerindex":"odd","hexsidelength":8,
          "tilesets":[{"firstgid":1,"name":"t","tilewidth":32,"tileheight":32,
            "columns":1,"tilecount":1,"image":"t.png","imagewidth":32,"imageheight":32}],
          "layers":[{"type":"tilelayer","name":"ground","width":2,"height":2,"data":[1,1,1,1]}]
        }"##;
        let hex = TileMap::from_json(hex_json).unwrap();
        assert_eq!(hex.orientation, TileOrientation::Hexagonal);
        assert_eq!(hex.hex_side_length, 8);
        assert_eq!(hex.tile_to_world(0, 0), [16.0, 16.0]);
        assert_eq!(hex.tile_to_world(0, 1), [32.0, 36.0]);
        assert_eq!(hex.tile_to_world(1, 0), [48.0, 16.0]);
        assert_eq!(hex.tile_to_world(1, 1), [64.0, 36.0]);
        assert_eq!(hex.world_bounds(), [0.0, 0.0, 80.0, 52.0]);
        for (col, row) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let [cx, cy] = hex.tile_to_world(col, row);
            assert_eq!(hex.world_to_tile(cx, cy), (col, row));
            assert_eq!(hex.world_to_tile(cx + 2.0, cy + 1.0), (col, row));
        }

        // 六边形 staggeraxis=x：边长 8，列宽 20，行步 32。
        let hex_x = TileMap::from_json(&hex_json.replace("\"y\"", "\"x\"")).unwrap();
        assert_eq!(hex_x.stagger_axis, StaggerAxis::X);
        assert_eq!(hex_x.tile_to_world(0, 0), [16.0, 16.0]);
        assert_eq!(hex_x.tile_to_world(1, 0), [36.0, 32.0]);
        assert_eq!(hex_x.tile_to_world(0, 1), [16.0, 48.0]);
        assert_eq!(hex_x.tile_to_world(1, 1), [36.0, 64.0]);
        assert_eq!(hex_x.world_bounds(), [0.0, 0.0, 52.0, 80.0]);
        for (col, row) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let [cx, cy] = hex_x.tile_to_world(col, row);
            assert_eq!(hex_x.world_to_tile(cx, cy), (col, row));
        }

        // TMX 属性与 JSON 统一解析。
        let tmx = r##"<map orientation="hexagonal" width="2" height="2" tilewidth="32" tileheight="32"
            staggeraxis="y" staggerindex="odd" hexsidelength="8">
          <tileset firstgid="1" name="t" tilewidth="32" tileheight="32" columns="1" tilecount="1">
            <image source="t.png" width="32" height="32"/>
          </tileset>
          <layer name="ground" width="2" height="2"><data encoding="csv">1,1,1,1</data></layer>
        </map>"##;
        let hex_tmx = TileMap::from_tmx(tmx).unwrap();
        assert_eq!(hex_tmx.stagger_axis, StaggerAxis::Y);
        assert_eq!(hex_tmx.stagger_index, StaggerIndex::Odd);
        assert_eq!(hex_tmx.hex_side_length, 8);
        assert_eq!(hex_tmx.tile_to_world(0, 1), hex.tile_to_world(0, 1));

        // 6×4 六边形地图的视口剔除：只保留视口附近的瓦片。
        let big_json = r##"{
          "orientation":"hexagonal","width":6,"height":4,"tilewidth":32,"tileheight":32,
          "staggeraxis":"y","staggerindex":"odd","hexsidelength":8,
          "tilesets":[{"firstgid":1,"name":"t","tilewidth":32,"tileheight":32,
            "columns":1,"tilecount":1,"image":"t.png","imagewidth":32,"imageheight":32}],
          "layers":[{"type":"tilelayer","name":"ground","width":6,"height":4,
            "data":[1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1]}]
        }"##;
        let big = TileMap::from_json(big_json).unwrap();
        let region = |_: u32| {
            Some(AtlasRegion {
                x: 0,
                y: 0,
                width: 32,
                height: 32,
            })
        };
        let sprites = big.visible_sprites(
            Camera2D::new([60.0, 30.0], 1.0, 0.0),
            [64.0, 64.0],
            0,
            region,
        );
        assert!(sprites.len() < 24 && !sprites.is_empty());
        assert!(sprites.iter().all(|sprite| {
            sprite.position[0] > -16.0
                && sprite.position[0] < 156.0
                && sprite.position[1] > -32.0
                && sprite.position[1] < 124.0
        }));

        // 非法的错开轴 / 奇偶索引报错。
        let bad_axis = hex_json.replace("\"staggeraxis\":\"y\"", "\"staggeraxis\":\"z\"");
        assert_eq!(
            TileMap::from_json(&bad_axis).unwrap_err(),
            TileMapError::InvalidField("staggeraxis:z".to_owned())
        );
        let bad_index = hex_json.replace("\"staggerindex\":\"odd\"", "\"staggerindex\":\"middle\"");
        assert_eq!(
            TileMap::from_json(&bad_index).unwrap_err(),
            TileMapError::InvalidField("staggerindex:middle".to_owned())
        );
    }

    #[test]
    fn parses_image_layers_and_emits_visible_sprites() {
        let json = r#"{
          "orientation":"orthogonal","width":8,"height":4,"tilewidth":8,"tileheight":8,
          "layers":[
            {"type":"imagelayer","name":"bg","image":"bg.png","imagewidth":128,"imageheight":64,
             "opacity":0.5,"z":-10,"offsetx":0,"offsety":0},
            {"type":"imagelayer","name":"far","image":"far.png","imagewidth":64,"imageheight":64,
             "offsetx":-200,"offsety":0}
          ]
        }"#;
        let map = TileMap::from_json(json).unwrap();
        let tmx = r#"<map orientation="orthogonal" width="8" height="4" tilewidth="8" tileheight="8">
          <imagelayer name="bg" opacity="0.5" z="-10" offsetx="0" offsety="0">
            <image source="bg.png" width="128" height="64"/>
          </imagelayer>
          <imagelayer name="far" offsetx="-200" offsety="0">
            <image source="far.png" width="64" height="64"/>
          </imagelayer>
        </map>"#;
        let from_tmx = TileMap::from_tmx(tmx).unwrap();
        assert_eq!(from_tmx.layers, map.layers);
        let Layer::Image(bg) = &map.layers[0] else {
            panic!("首层应为图像层");
        };
        assert_eq!(bg.world_bounds(), [0.0, 0.0, 128.0, 64.0]);
        assert_eq!(bg.name, "bg");
        assert_eq!(bg.opacity, 0.5);
        assert_eq!(bg.z, -10.0);
        assert_eq!(map.layers[1].offset(), [-200.0, 0.0]);

        let region = |path: &str| {
            Some(AtlasRegion {
                x: 0,
                y: 0,
                width: if path == "bg.png" { 128 } else { 64 },
                height: 64,
            })
        };
        let sprites =
            map.visible_image_sprites(Camera2D::new([64.0, 32.0], 1.0, 0.0), [64.0, 64.0], region);
        assert_eq!(sprites.len(), 1, "视口外的 far 层应被剔除");
        assert_eq!(sprites[0].position, [64.0, 32.0]);
        assert_eq!(sprites[0].size, [128.0, 64.0]);
        assert_eq!(sprites[0].z, -10.0);
        assert_eq!(sprites[0].tint, [255, 255, 255, 128]);
        assert!(
            map.visible_image_sprites(Camera2D::new([64.0, 32.0], 1.0, 0.0), [64.0, 64.0], |_| {
                None
            },)
                .is_empty()
        );
    }

    #[test]
    fn composes_group_layers_offset_opacity_visibility_and_z() {
        let json = r#"{
          "orientation":"orthogonal","width":2,"height":2,"tilewidth":16,"tileheight":16,
          "tilesets":[{"firstgid":1,"name":"t","tilewidth":16,"tileheight":16,
            "columns":2,"tilecount":2,"image":"t.png","imagewidth":32,"imageheight":16,
            "tiles":[{"id":0,"properties":[{"name":"collision","type":"bool","value":true}]}]}],
          "layers":[
            {"type":"tilelayer","name":"ground","width":2,"height":2,"z":0,"data":[1,0,0,0]},
            {"type":"group","name":"village","offsetx":10,"offsety":20,"opacity":0.5,
             "z":1,"properties":[{"name":"kind","type":"string","value":"town"}],
             "layers":[
               {"type":"tilelayer","name":"houses","width":2,"height":2,
                "offsetx":4,"offsety":8,"opacity":0.8,"z":0,"data":[1,2,0,0]},
               {"type":"group","name":"inner","offsetx":100,"offsety":0,"opacity":0.5,"z":1,
                "layers":[
                  {"type":"imagelayer","name":"banner","image":"banner.png",
                   "imagewidth":32,"imageheight":16,"offsetx":2,"offsety":3,"z":0},
                  {"type":"objectgroup","name":"npcs","z":1,"objects":[
                    {"id":1,"type":"npc","x":4,"y":6,"width":8,"height":8}
                  ]}
                ]},
               {"type":"objectgroup","name":"guard","z":2,"objects":[
                 {"id":2,"type":"guard","x":0,"y":0,"width":8,"height":8}
               ]}
             ]},
            {"type":"group","name":"hidden","visible":false,"offsetx":1000,"offsety":0,"z":2,
             "layers":[
               {"type":"tilelayer","name":"secret","width":2,"height":2,"z":0,"data":[1,1,1,1]}
             ]}
          ]
        }"#;
        let map = TileMap::from_json(json).unwrap();
        let tmx = r#"<map orientation="orthogonal" width="2" height="2" tilewidth="16" tileheight="16">
          <tileset firstgid="1" name="t" tilewidth="16" tileheight="16" columns="2" tilecount="2">
            <image source="t.png" width="32" height="16"/>
            <tile id="0"><properties>
              <property name="collision" type="bool" value="true"/>
            </properties></tile>
          </tileset>
          <layer name="ground" width="2" height="2" z="0"><data encoding="csv">1,0,0,0</data></layer>
          <group name="village" offsetx="10" offsety="20" opacity="0.5" z="1">
            <properties><property name="kind" value="town"/></properties>
            <layer name="houses" width="2" height="2" offsetx="4" offsety="8" opacity="0.8" z="0">
              <data encoding="csv">1,2,0,0</data>
            </layer>
            <group name="inner" offsetx="100" offsety="0" opacity="0.5" z="1">
              <imagelayer name="banner" offsetx="2" offsety="3" z="0">
                <image source="banner.png" width="32" height="16"/>
              </imagelayer>
              <objectgroup name="npcs" z="1">
                <object id="1" type="npc" x="4" y="6" width="8" height="8"/>
              </objectgroup>
            </group>
            <objectgroup name="guard" z="2">
              <object id="2" type="guard" x="0" y="0" width="8" height="8"/>
            </objectgroup>
          </group>
          <group name="hidden" visible="0" offsetx="1000" offsety="0" z="2">
            <layer name="secret" width="2" height="2" z="0">
              <data encoding="csv">1,1,1,1</data>
            </layer>
          </group>
        </map>"#;
        assert_eq!(
            TileMap::from_tmx(tmx).unwrap(),
            map,
            "TMX 与 TMJ 组层应一致"
        );

        // 顶层下标只含顶层图层；按名称查找可递归进入组层。
        assert_eq!(map.layer_index("village"), Some(1));
        assert_eq!(map.layer_index("houses"), None);
        assert!(map.tile_layer("houses").is_some());
        assert!(map.tile_layer("secret").is_some());
        assert!(map.object_layer("npcs").is_some());
        assert!(map.object_layer("guard").is_some());
        assert!(map.object_layer("missing").is_none());
        let Layer::Group(village) = &map.layers[1] else {
            panic!("第二层应为组层");
        };
        assert_eq!(village.name, "village");
        assert_eq!(village.offset, [10.0, 20.0]);
        assert_eq!(village.opacity, 0.5);
        assert_eq!(village.z, 1.0);
        assert!(village.visible);
        assert_eq!(
            village.properties.get("kind"),
            Some(&TileProperty::String("town".to_owned()))
        );
        assert_eq!(village.layers.len(), 3);

        // 精灵合成：偏移累加、透明度相乘、z 基址累加、可见性继承。
        let camera = Camera2D::new([500.0, 300.0], 1.0, 0.0);
        let viewport = [1400.0, 1000.0];
        let region = |_: u32| {
            Some(AtlasRegion {
                x: 0,
                y: 0,
                width: 16,
                height: 16,
            })
        };
        let sprites = map.visible_sprites(camera, viewport, 0, region);
        // ground (0,0) 与 houses (0,0)/(1,0)；hidden 组内的 secret 不应输出。
        assert_eq!(sprites.len(), 3, "隐藏组内的瓦片层应被剔除");
        let ground = sprites
            .iter()
            .find(|sprite| sprite.position == [8.0, 8.0])
            .unwrap();
        assert_eq!(ground.tint, [255, 255, 255, 255]);
        assert_eq!(ground.z, 0.0);
        let houses = sprites
            .iter()
            .find(|sprite| sprite.position == [22.0, 36.0])
            .unwrap();
        assert_eq!(houses.tint, [255, 255, 255, 102]); // 0.5 * 0.8 * 255
        assert_eq!(houses.z, 1.0); // village z(1) + houses z(0)
        assert!(
            sprites
                .iter()
                .any(|sprite| sprite.position == [38.0, 36.0] && sprite.z == 1.0)
        );

        // 图像层同样受组偏移、透明度与 z 影响。
        let image_sprites = map.visible_image_sprites(camera, viewport, |path| {
            (path == "banner.png").then(|| AtlasRegion {
                x: 0,
                y: 0,
                width: 32,
                height: 16,
            })
        });
        assert_eq!(image_sprites.len(), 1);
        assert_eq!(image_sprites[0].position, [128.0, 31.0]); // [10+100+2+16, 20+0+3+8]
        assert_eq!(image_sprites[0].tint, [255, 255, 255, 64]); // 0.5 * 0.5 * 255
        assert_eq!(image_sprites[0].z, 2.0); // village(1) + inner(1) + banner(0)

        // 碰撞导出应用组偏移并跳过隐藏组。
        let mut world = CollisionWorld::new(16.0);
        let tile_ids = map.add_tile_colliders(&mut world, 1, 2, None);
        let mut centers: Vec<[f32; 2]> = tile_ids
            .iter()
            .map(|id| match world.get(*id).unwrap().shape {
                Shape::Aabb { center, .. } => center,
                _ => panic!("瓦片碰撞体应为 AABB"),
            })
            .collect();
        centers.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(centers, vec![[8.0, 8.0], [22.0, 36.0]]);
        assert_eq!(
            map.add_tile_colliders(&mut world, 1, 2, Some("houses"))
                .len(),
            1
        );

        let object_ids = map.add_object_colliders(&mut world, 1, 2, |_| true);
        assert_eq!(object_ids.len(), 2);
        let mut obj_centers: Vec<[f32; 2]> = object_ids
            .iter()
            .map(|id| world.get(*id).unwrap().shape.center())
            .collect();
        obj_centers.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert_eq!(obj_centers, vec![[14.0, 24.0], [118.0, 30.0]]);
    }

    #[test]
    fn rejects_excessive_group_layer_nesting() {
        let mut nested =
            String::from(r#"{"type":"tilelayer","name":"deep","width":1,"height":1,"data":[1]}"#);
        for _ in 0..=MAX_GROUP_DEPTH {
            nested = format!(r#"{{"type":"group","name":"g","layers":[{nested}]}}"#);
        }
        let json = format!(
            r#"{{"orientation":"orthogonal","width":1,"height":1,"tilewidth":8,"tileheight":8,"layers":[{nested}]}}"#
        );
        assert_eq!(
            TileMap::from_json(&json).unwrap_err(),
            TileMapError::UnsupportedFeature("图层组嵌套过深".to_owned())
        );
        // 恰好达到最大深度仍可解析。
        let mut allowed =
            String::from(r#"{"type":"tilelayer","name":"deep","width":1,"height":1,"data":[1]}"#);
        for _ in 0..MAX_GROUP_DEPTH {
            allowed = format!(r#"{{"type":"group","name":"g","layers":[{allowed}]}}"#);
        }
        let ok = format!(
            r#"{{"orientation":"orthogonal","width":1,"height":1,"tilewidth":8,"tileheight":8,"layers":[{allowed}]}}"#
        );
        assert!(TileMap::from_json(&ok).is_ok());
    }

    #[test]
    fn parses_image_collection_tilesets_tmj_and_tmx() {
        let json = r#"{
          "orientation":"orthogonal","width":2,"height":1,"tilewidth":16,"tileheight":16,
          "tilesets":[{"firstgid":1,"name":"props","tilewidth":16,"tileheight":16,
            "tiles":[
              {"id":0,"image":"grass.png","imagewidth":16,"imageheight":16,
               "properties":[{"name":"collision","type":"bool","value":true}]},
              {"id":1,"image":"tree.png","imagewidth":24,"imageheight":32},
              {"id":2,"animation":[{"tileid":0,"duration":100},{"tileid":1,"duration":100}]}
            ]}],
          "layers":[
            {"type":"tilelayer","name":"ground","width":2,"height":1,"data":[1,2]},
            {"type":"objectgroup","name":"objects","objects":[
              {"id":1,"type":"tree","gid":2,"x":16,"y":0,"width":0,"height":0}
            ]}
          ]
        }"#;
        let map = TileMap::from_json(json).unwrap();
        let tileset = &map.tilesets[0];
        assert!(tileset.is_image_collection());
        assert_eq!(tileset.region(0), None);
        assert_eq!(
            tileset.tile_image(0),
            Some(&TileImage {
                source: "grass.png".to_owned(),
                width: 16,
                height: 16,
            })
        );
        assert_eq!(
            tileset.tile_image(1),
            Some(&TileImage {
                source: "tree.png".to_owned(),
                width: 24,
                height: 32,
            })
        );
        assert_eq!(tileset.tile_image(2), None);
        assert_eq!(tileset.tile_image(9), None);
        assert_eq!(
            map.gid_image(1 | GID_FLIP_H),
            Some(&TileImage {
                source: "grass.png".to_owned(),
                width: 16,
                height: 16,
            })
        );
        assert_eq!(map.gid_image(3), None, "图像集合中的动画瓦片无独立图片");
        assert_eq!(map.gid_image(0), None);
        assert_eq!(map.animated_gid(3, 150), 2);

        let tmx = r#"<map orientation="orthogonal" width="2" height="1" tilewidth="16" tileheight="16">
          <tileset firstgid="1" name="props" tilewidth="16" tileheight="16">
            <tile id="0">
              <image source="grass.png" width="16" height="16"/>
              <properties><property name="collision" type="bool" value="true"/></properties>
            </tile>
            <tile id="1"><image source="tree.png" width="24" height="32"/></tile>
            <tile id="2">
              <animation><frame tileid="0" duration="100"/><frame tileid="1" duration="100"/></animation>
            </tile>
          </tileset>
          <layer name="ground" width="2" height="1"><data encoding="csv">1,2</data></layer>
          <objectgroup name="objects">
            <object id="1" type="tree" gid="2" x="16" y="0" width="0" height="0"/>
          </objectgroup>
        </map>"#;
        assert_eq!(
            TileMap::from_tmx(tmx).unwrap(),
            map,
            "TMX 与 TMJ 图像集合应一致"
        );

        // 图像集合瓦片对象按其独立图片尺寸导出碰撞体。
        let mut world = CollisionWorld::new(32.0);
        let ids = map.add_object_colliders(&mut world, 1, 2, |_| true);
        assert_eq!(ids.len(), 1);
        assert_eq!(
            world.get(ids[0]).unwrap().shape,
            Shape::aabb([28.0, 16.0], [12.0, 16.0])
        );

        // 无 tileset image 且没有任何 tile 图片时仍报字段非法。
        let empty = r#"{"orientation":"orthogonal","width":1,"height":1,"tilewidth":8,"tileheight":8,
          "tilesets":[{"firstgid":1,"name":"t","tilewidth":8,"tileheight":8}],
          "layers":[]}"#;
        assert_eq!(
            TileMap::from_json(empty).unwrap_err(),
            TileMapError::InvalidField("tileset.image/columns/tilecount".to_owned())
        );
        let empty_tmx = r#"<map orientation="orthogonal" width="1" height="1" tilewidth="8" tileheight="8">
          <tileset firstgid="1" name="t" tilewidth="8" tileheight="8"/>
        </map>"#;
        assert_eq!(
            TileMap::from_tmx(empty_tmx).unwrap_err(),
            TileMapError::InvalidField("tileset.image/columns/tilecount".to_owned())
        );
    }

    #[test]
    fn composes_layer_tint_color_through_groups() {
        let json = r##"{
          "orientation":"orthogonal","width":1,"height":1,"tilewidth":8,"tileheight":8,
          "backgroundcolor":"#80ff8040",
          "layers":[
            {"type":"group","name":"night","tintcolor":"#ff804020","opacity":0.5,"layers":[
              {"type":"tilelayer","name":"ground","width":1,"height":1,"data":[1],
               "tintcolor":"#ffff8080"},
              {"type":"imagelayer","name":"banner","image":"b.png","imagewidth":8,"imageheight":8,
               "tintcolor":"#8080ff00"}
            ]},
            {"type":"tilelayer","name":"plain","width":1,"height":1,"data":[1],
             "tintcolor":"#ff0080ff"}
          ]
        }"##;
        let map = TileMap::from_json(json).unwrap();
        assert_eq!(map.background_color, Some([255, 128, 64, 128]));
        let tmx = r##"<map orientation="orthogonal" width="1" height="1" tilewidth="8" tileheight="8"
            backgroundcolor="#80ff8040">
          <group name="night" tintcolor="#ff804020" opacity="0.5">
            <layer name="ground" width="1" height="1" tintcolor="#ffff8080">
              <data encoding="csv">1</data>
            </layer>
            <imagelayer name="banner" tintcolor="#8080ff00">
              <image source="b.png" width="8" height="8"/>
            </imagelayer>
          </group>
          <layer name="plain" width="1" height="1" tintcolor="#ff0080ff">
            <data encoding="csv">1</data>
          </layer>
        </map>"##;
        assert_eq!(TileMap::from_tmx(tmx).unwrap(), map, "TMX 与 TMJ 着色一致");
        let Layer::Group(night) = &map.layers[0] else {
            panic!("首层应为组层");
        };
        assert_eq!(night.tint_color, Some([128, 64, 32, 255]));

        let camera = Camera2D::new([4.0, 4.0], 1.0, 0.0);
        let viewport = [64.0, 64.0];
        let region = |_: u32| {
            Some(AtlasRegion {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            })
        };
        let sprites = map.visible_sprites(camera, viewport, 0, region);
        assert_eq!(sprites.len(), 2);
        // night([128,64,32,255], opacity 0.5) × ground([255,128,128,255]) → [128,32,16,128]。
        let tinted = sprites.iter().find(|sprite| sprite.z == 0.0).unwrap();
        assert_eq!(tinted.tint, [128, 32, 16, 128]);
        // 顶层 plain 无组着色继承，仅自身着色与不透明度。
        let plain = sprites.iter().find(|sprite| sprite.z == 1.0).unwrap();
        assert_eq!(plain.tint, [0, 128, 255, 255]);

        let images = map.visible_image_sprites(camera, viewport, |_| {
            Some(AtlasRegion {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            })
        });
        assert_eq!(images.len(), 1);
        // night([128,64,32,255], opacity 0.5) × banner([128,255,0,128]) → [64,64,0,64]。
        assert_eq!(images[0].tint, [64, 64, 0, 64]);

        // 非法色值（长度不对）被忽略为无色。
        let bad = json.replace("#ff804020", "#12345");
        let map = TileMap::from_json(&bad).unwrap();
        let Layer::Group(night) = &map.layers[0] else {
            panic!("首层应为组层");
        };
        assert_eq!(night.tint_color, None);
    }
}
