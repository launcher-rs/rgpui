//! Tiled JSON 瓦片地图（TMJ / TSJ）子集：图层、瓦片集、动画瓦片、视口剔除与碰撞导出。
//!
//! 零新依赖（仅用 `serde_json`），与 [`super::collision`] / [`crate::sprite`] 直接衔接：
//! - [`TileMap::from_json`] 解析 Tiled 导出的正交 TMJ（含内嵌 tileset），
//!   [`TileMap::from_json_with_tilesets`] 额外解析外部 `"source": "*.tsj"`；
//! - [`TileMap::visible_sprites`] 按正交相机做视口剔除与局部帧动画，产出 [`Sprite`]
//!   列表，交给 [`crate::sprite::paint_batch`] 走核心 GPU 实例化管线；
//! - [`TileMap::add_object_colliders`] / [`TileMap::add_tile_colliders`] 把对象层与
//!   带 `collision` 属性的瓦片导出到 [`CollisionWorld`]。
//!
//! 当前不支持：等距/六边形地图、无限地图 chunks、WANG/地形集、图像层与组层；
//! 遇到这些结构返回明确错误或跳过，不会 panic。

use std::collections::HashMap;
use std::error::Error;
use std::fmt;

use serde_json::Value;

use crate::play::{Collider, ColliderId, CollisionWorld, Shape};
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
    /// 必填字段缺失或格式非法。
    InvalidField(String),
    /// 仅支持正交地图。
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
            Self::InvalidField(field) => write!(f, "瓦片地图字段非法或缺失：{field}"),
            Self::UnsupportedOrientation(orientation) => {
                write!(f, "仅支持正交地图，实际为 {orientation}")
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

/// tileset 中单个瓦片的定义（动画与自定义属性）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TileDef {
    /// tileset 内局部瓦片 ID。
    pub id: u32,
    /// 动画帧序列（为空表示静态瓦片）。
    pub animation: Vec<TileAnimationFrame>,
    /// 自定义属性。
    pub properties: HashMap<String, TileProperty>,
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

/// 瓦片层数据（行优先 GID 数组）。
#[derive(Clone, Debug, PartialEq)]
pub struct TileLayerData {
    /// 图层名称。
    pub name: String,
    /// 列数。
    pub width: u32,
    /// 行数。
    pub height: u32,
    /// 图层偏移（像素）。
    pub offset: [f32; 2],
    /// 不透明度 `0..=1`。
    pub opacity: f32,
    /// 是否可见。
    pub visible: bool,
    /// 绘制层级（越小越先绘制）。
    pub z: f32,
    /// 行优先原始 GID（含翻转标志，0 表示空）。
    pub gids: Vec<u32>,
    /// 自定义属性。
    pub properties: HashMap<String, TileProperty>,
}

impl TileLayerData {
    /// 查询指定格子的原始 GID。
    pub fn tile(&self, col: u32, row: u32) -> Option<u32> {
        if col >= self.width || row >= self.height {
            return None;
        }
        self.gids.get((row * self.width + col) as usize).copied()
    }

    /// 修改指定格子的原始 GID，返回旧值。
    pub fn set_tile(&mut self, col: u32, row: u32, gid: u32) -> Option<u32> {
        if col >= self.width || row >= self.height {
            return None;
        }
        self.gids
            .get_mut((row * self.width + col) as usize)
            .map(|slot| std::mem::replace(slot, gid))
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
    /// 对象列表。
    pub objects: Vec<MapObject>,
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
}

impl Layer {
    /// 图层名称。
    pub fn name(&self) -> &str {
        match self {
            Self::Tiles(layer) => &layer.name,
            Self::Objects(layer) => &layer.name,
        }
    }

    /// 图层是否可见。
    pub fn visible(&self) -> bool {
        match self {
            Self::Tiles(layer) => layer.visible,
            Self::Objects(layer) => layer.visible,
        }
    }

    /// 图层不透明度。
    pub fn opacity(&self) -> f32 {
        match self {
            Self::Tiles(layer) => layer.opacity,
            Self::Objects(layer) => layer.opacity,
        }
    }

    /// 绘制层级。
    pub fn z(&self) -> f32 {
        match self {
            Self::Tiles(layer) => layer.z,
            Self::Objects(layer) => layer.z,
        }
    }

    /// 图层偏移。
    pub fn offset(&self) -> [f32; 2] {
        match self {
            Self::Tiles(layer) => layer.offset,
            Self::Objects(layer) => layer.offset,
        }
    }

    /// 自定义属性。
    pub fn properties(&self) -> &HashMap<String, TileProperty> {
        match self {
            Self::Tiles(layer) => &layer.properties,
            Self::Objects(layer) => &layer.properties,
        }
    }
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

/// 正交 Tiled 瓦片地图。
#[derive(Clone, Debug, PartialEq)]
pub struct TileMap {
    /// 地图列数。
    pub width: u32,
    /// 地图行数。
    pub height: u32,
    /// 单块瓦片宽度（像素）。
    pub tile_width: u32,
    /// 单块瓦片高度（像素）。
    pub tile_height: u32,
    /// 背景色（RGBA8，若 Tiled 指定）。
    pub background_color: Option<[u8; 4]>,
    /// 地图图层（按文件顺序）。
    pub layers: Vec<Layer>,
    /// tileset 列表（按 `first_gid` 升序）。
    pub tilesets: Vec<Tileset>,
    /// 地图自定义属性。
    pub properties: HashMap<String, TileProperty>,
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
    if columns == 0 || tile_count == 0 || image_width == 0 || image_height == 0 || image.is_empty()
    {
        return Err(TileMapError::InvalidField(
            "tileset.image/columns/tilecount".to_owned(),
        ));
    }
    let mut tiles = Vec::new();
    if let Some(Value::Array(entries)) = value.get("tiles") {
        for entry in entries {
            let id = field_u32(entry, "id", 0)?;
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
                animation,
                properties: parse_properties(entry.get("properties")),
            });
        }
    }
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

fn parse_layer(value: &Value, index: usize) -> Result<Layer, TileMapError> {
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
    let properties = parse_properties(value.get("properties"));
    match field_str(value, "type", "") {
        "tilelayer" => {
            if value.get("chunks").is_some() {
                return Err(TileMapError::UnsupportedFeature(
                    "无限地图 chunks".to_owned(),
                ));
            }
            let width = field_u32(value, "width", 0)?;
            let height = field_u32(value, "height", 0)?;
            if width == 0 || height == 0 {
                return Err(TileMapError::InvalidSize);
            }
            let Some(Value::Array(raw)) = value.get("data") else {
                return Err(TileMapError::InvalidField("tilelayer.data".to_owned()));
            };
            let expected = (width as usize).saturating_mul(height as usize);
            if raw.len() != expected {
                return Err(TileMapError::InvalidField(format!(
                    "tilelayer.data 长度：期望 {expected}，实际 {}",
                    raw.len()
                )));
            }
            let mut gids = Vec::with_capacity(expected);
            for entry in raw {
                gids.push(
                    entry
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(|| {
                            TileMapError::InvalidField("tilelayer.data GID".to_owned())
                        })?,
                );
            }
            Ok(Layer::Tiles(TileLayerData {
                name,
                width,
                height,
                offset,
                opacity,
                visible,
                z,
                gids,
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
                objects,
                properties,
            }))
        }
        "imagelayer" | "group" => Err(TileMapError::UnsupportedFeature(format!(
            "图层类型 {} ({name})",
            field_str(value, "type", "")
        ))),
        other => Err(TileMapError::InvalidField(format!("未知图层类型 {other}"))),
    }
}

fn parse_background_color(value: Option<&Value>) -> Option<[u8; 4]> {
    let raw = value?.as_str()?;
    let hex = raw.trim_start_matches('#');
    if hex.len() != 6 && hex.len() != 8 {
        return None;
    }
    let mut channels = [255u8; 4];
    for (index, chunk) in hex.as_bytes().chunks(2).enumerate() {
        let text = std::str::from_utf8(chunk).ok()?;
        channels[index] = u8::from_str_radix(text, 16).ok()?;
    }
    Some(channels)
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
        let orientation = field_str(&root, "orientation", "orthogonal");
        if orientation != "orthogonal" {
            return Err(TileMapError::UnsupportedOrientation(orientation.to_owned()));
        }
        let width = field_u32(&root, "width", 0)?;
        let height = field_u32(&root, "height", 0)?;
        let tile_width = field_u32(&root, "tilewidth", 0)?;
        let tile_height = field_u32(&root, "tileheight", 0)?;
        if width == 0 || height == 0 || tile_width == 0 || tile_height == 0 {
            return Err(TileMapError::InvalidSize);
        }
        if root
            .get("infinite")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err(TileMapError::UnsupportedFeature("无限地图".to_owned()));
        }
        let mut tilesets = Vec::new();
        if let Some(Value::Array(entries)) = root.get("tilesets") {
            for entry in entries {
                let first_gid = field_u32(entry, "firstgid", 0)?;
                if first_gid == 0 {
                    return Err(TileMapError::InvalidField("tilesets.firstgid".to_owned()));
                }
                if let Some(source) = entry.get("source").and_then(Value::as_str) {
                    let content = external(source)
                        .ok_or_else(|| TileMapError::MissingTileset(source.to_owned()))?;
                    let tsj: Value = serde_json::from_str(&content)
                        .map_err(|e| TileMapError::InvalidJson(e.to_string()))?;
                    let mut merged = tsj;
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
            layers.push(parse_layer(layer, index)?);
        }
        Ok(Self {
            width,
            height,
            tile_width,
            tile_height,
            background_color: parse_background_color(root.get("backgroundcolor")),
            layers,
            tilesets,
            properties: parse_properties(root.get("properties")),
        })
    }

    /// 地图在世界空间中的包围盒 `[min_x, min_y, max_x, max_y]`。
    pub fn world_bounds(&self) -> [f32; 4] {
        [
            0.0,
            0.0,
            self.width as f32 * self.tile_width as f32,
            self.height as f32 * self.tile_height as f32,
        ]
    }

    /// 按名称查找图层下标。
    pub fn layer_index(&self, name: &str) -> Option<usize> {
        self.layers.iter().position(|layer| layer.name() == name)
    }

    /// 按名称查找瓦片层。
    pub fn tile_layer(&self, name: &str) -> Option<&TileLayerData> {
        match self.layers.get(self.layer_index(name)?) {
            Some(Layer::Tiles(layer)) => Some(layer),
            _ => None,
        }
    }

    /// 按名称查找对象层。
    pub fn object_layer(&self, name: &str) -> Option<&ObjectLayer> {
        match self.layers.get(self.layer_index(name)?) {
            Some(Layer::Objects(layer)) => Some(layer),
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
        if tile_id >= tileset.tile_count {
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

    fn visible_sprites_filtered(
        &self,
        camera: Camera2D,
        viewport: [f32; 2],
        elapsed_ms: u32,
        mut include_layer: impl FnMut(&TileLayerData) -> bool,
        mut region_for_gid: impl FnMut(u32) -> Option<AtlasRegion>,
    ) -> Vec<Sprite> {
        if viewport[0] <= 0.0 || viewport[1] <= 0.0 {
            return Vec::new();
        }
        // 用相机逆变换的四个视口角求世界空间可见 AABB，再外扩一块瓦片覆盖旋转与边界。
        let transform = camera.transform(viewport);
        let det = transform.a * transform.d - transform.b * transform.c;
        if det.abs() < 1e-6 {
            return Vec::new();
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
        min_x -= pad_x;
        min_y -= pad_y;
        max_x += pad_x;
        max_y += pad_y;

        let mut sprites = Vec::new();
        for layer in &self.layers {
            let Layer::Tiles(layer) = layer else {
                continue;
            };
            if !layer.visible || layer.opacity <= 0.0 || !include_layer(layer) {
                continue;
            }
            let layer_max_x = layer.offset[0] + (self.width * self.tile_width) as f32;
            let layer_max_y = layer.offset[1] + (self.height * self.tile_height) as f32;
            if layer.offset[0] > max_x
                || layer.offset[1] > max_y
                || layer_max_x < min_x
                || layer_max_y < min_y
            {
                continue;
            }
            let local_min_x = min_x - layer.offset[0];
            let local_min_y = min_y - layer.offset[1];
            let local_max_x = max_x - layer.offset[0];
            let local_max_y = max_y - layer.offset[1];
            let col_start = (local_min_x / self.tile_width as f32).floor().max(0.0) as u32;
            let row_start = (local_min_y / self.tile_height as f32).floor().max(0.0) as u32;
            let col_end = ((local_max_x / self.tile_width as f32).ceil() as u32)
                .min(layer.width)
                .max(col_start.min(layer.width));
            let row_end = ((local_max_y / self.tile_height as f32).ceil() as u32)
                .min(layer.height)
                .max(row_start.min(layer.height));
            for row in row_start..row_end {
                for col in col_start..col_end {
                    let Some(raw) = layer.tile(col, row) else {
                        continue;
                    };
                    if raw & !GID_FLAGS == 0 {
                        continue;
                    }
                    let animated = self.animated_gid(raw, elapsed_ms);
                    let Some(region) = region_for_gid(animated) else {
                        continue;
                    };
                    let alpha = (layer.opacity * 255.0).round().clamp(0.0, 255.0) as u8;
                    sprites.push(
                        Sprite::new(region)
                            .position(
                                (col as f32 + 0.5) * self.tile_width as f32 + layer.offset[0],
                                (row as f32 + 0.5) * self.tile_height as f32 + layer.offset[1],
                            )
                            .size(self.tile_width as f32, self.tile_height as f32)
                            .tint([255, 255, 255, alpha])
                            .z(layer.z)
                            .flip(raw & GID_FLIP_H != 0, raw & GID_FLIP_V != 0),
                    );
                }
            }
        }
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
        for map_layer in &self.layers {
            let Layer::Objects(object_layer) = map_layer else {
                continue;
            };
            if !object_layer.visible {
                continue;
            }
            for object in &object_layer.objects {
                if !include(object) {
                    continue;
                }
                let ox = object.x + object_layer.offset[0];
                let oy = object.y + object_layer.offset[1];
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
                        vec![Shape::aabb(
                            [
                                ox + tileset.tile_width as f32 * 0.5,
                                oy + tileset.tile_height as f32 * 0.5,
                            ],
                            [
                                tileset.tile_width as f32 * 0.5,
                                tileset.tile_height as f32 * 0.5,
                            ],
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
        }
        ids
    }

    /// 导出对象层中所有非点对象的碰撞体。
    pub fn colliders(&self, world: &mut CollisionWorld, layer: u32, mask: u32) -> Vec<ColliderId> {
        self.add_object_colliders(world, layer, mask, |_| true)
    }

    /// 把 tileset 中带 `collision = true` 属性的瓦片导出成 AABB 碰撞体。
    pub fn add_tile_colliders(
        &self,
        world: &mut CollisionWorld,
        layer: u32,
        mask: u32,
        layer_name: Option<&str>,
    ) -> Vec<ColliderId> {
        let mut ids = Vec::new();
        for map_layer in &self.layers {
            let Layer::Tiles(tile_layer) = map_layer else {
                continue;
            };
            if !tile_layer.visible || layer_name.is_some_and(|name| name != tile_layer.name) {
                continue;
            }
            for row in 0..tile_layer.height {
                for col in 0..tile_layer.width {
                    let Some(raw) = tile_layer.tile(col, row) else {
                        continue;
                    };
                    let Some(info) = self.gid_info(raw) else {
                        continue;
                    };
                    let tileset = &self.tilesets[info.tileset_index];
                    let solid = tileset
                        .tile(info.tile_id)
                        .and_then(|def| def.properties.get("collision"))
                        .is_some_and(TileProperty::as_bool);
                    if !solid {
                        continue;
                    }
                    let center = [
                        tile_layer.offset[0] + (col as f32 + 0.5) * self.tile_width as f32,
                        tile_layer.offset[1] + (row as f32 + 0.5) * self.tile_height as f32,
                    ];
                    let half = [self.tile_width as f32 * 0.5, self.tile_height as f32 * 0.5];
                    let mut collider = Collider::new(Shape::aabb(center, half), layer, mask);
                    if tileset
                        .tile(info.tile_id)
                        .and_then(|def| def.properties.get("sensor"))
                        .is_some_and(TileProperty::as_bool)
                    {
                        collider = collider.sensor(true);
                    }
                    ids.push(world.insert(collider));
                }
            }
        }
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn reports_unsupported_and_invalid_inputs() {
        assert!(matches!(
            TileMap::from_json("not json"),
            Err(TileMapError::InvalidJson(_))
        ));
        let iso = r#"{"orientation":"isometric","width":1,"height":1,"tilewidth":8,"tileheight":8,"layers":[]}"#;
        assert_eq!(
            TileMap::from_json(iso).unwrap_err(),
            TileMapError::UnsupportedOrientation("isometric".to_owned())
        );
        let infinite = r#"{"orientation":"orthogonal","infinite":true,"width":1,"height":1,"tilewidth":8,"tileheight":8,"layers":[]}"#;
        assert_eq!(
            TileMap::from_json(infinite).unwrap_err(),
            TileMapError::UnsupportedFeature("无限地图".to_owned())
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
}
