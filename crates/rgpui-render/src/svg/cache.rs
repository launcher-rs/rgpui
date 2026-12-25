//! 静态 [`SvgPath`](super::SvgPath) 的跨元素缓存。
//!
//! 静态矢量元素在父组件重渲染时会被重新构建；把「path 字符串 → 解析命令」和
//! 「解析几何 + 布局 → 预构建路径」放进有界 LRU，可以避免重复解析与描边展开。
//!
//! 动画元素不走这里：`AnimatedSvg` 自己持有解析几何与按布局的 `PathBuildCache`，
//! 不需要全局锁。全局缓存仅用于没有跨帧缓存句柄的静态 `SvgPath`。

use std::sync::{LazyLock, Mutex};

use rgpui::{Bounds, Pixels, SharedString};

use super::renderer::{PreparedPaths, SvgGeometry, SvgPaintData};

/// 每类全局缓存保留的最大条目数。
const CACHE_CAPACITY: usize = 64;

/// 极简 LRU 缓存：容量小，线性查找即可，避免为扩展库引入额外依赖。
struct LruCache<K, V> {
    /// `(键, 值, 最近使用时刻)`。
    entries: Vec<(K, V, u64)>,
    /// 单调递增的使用时刻。
    clock: u64,
    /// 容量上限。
    capacity: usize,
}

impl<K: PartialEq, V: Clone> LruCache<K, V> {
    /// 创建指定容量的空缓存。
    fn new(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
            clock: 0,
            capacity,
        }
    }

    /// 查询缓存；命中时刷新最近使用时刻。
    fn get(&mut self, key: &K) -> Option<V> {
        let clock = self.next_clock();
        for entry in &mut self.entries {
            if &entry.0 == key {
                entry.2 = clock;
                return Some(entry.1.clone());
            }
        }
        None
    }

    /// 写入缓存；已存在则覆盖并刷新，满容时淘汰最久未使用的条目。
    fn insert(&mut self, key: K, value: V) {
        let clock = self.next_clock();
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.0 == key) {
            entry.1 = value;
            entry.2 = clock;
            return;
        }
        if self.entries.len() >= self.capacity
            && let Some((index, _)) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.2)
        {
            self.entries.remove(index);
        }
        self.entries.push((key, value, clock));
    }

    /// 当前条目数。
    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }

    /// 推进并返回使用时刻（从 1 开始，避免初始条目全部为 0）。
    fn next_clock(&mut self) -> u64 {
        self.clock = self.clock.wrapping_add(1);
        self.clock
    }
}

/// 解析缓存键：path 数据 + 视口。
#[derive(Clone, PartialEq)]
struct ParseKey {
    /// 原始 path 数据。
    path_data: SharedString,
    /// 视口位模式。
    view_box: [u32; 4],
}

/// 路径构建缓存键：几何 + 布局 + 影响轮廓的参数（颜色与发光强度不参与）。
#[derive(Clone, PartialEq)]
struct BuildKey {
    /// 原始 path 数据。
    path_data: SharedString,
    /// 视口位模式。
    view_box: [u32; 4],
    /// 布局 bounds 位模式。
    bounds: [u32; 4],
    /// 描边宽度位模式。
    stroke_width: u32,
    /// 发光半径位模式（无发光时为 0）。
    glow_radius: u32,
    /// 发光层数（无发光时为 0）。
    glow_layers: u8,
    /// 仿射变换（平移 / 缩放 / 旋转）位模式。
    transform: [u32; 4],
    /// 需要构建的部件位标记：bit0 填充、bit1 描边、bit2 发光层。
    parts: u8,
}

/// 全局缓存状态。
struct CacheState {
    /// 解析后的路径几何。
    geometry: LruCache<ParseKey, SvgGeometry>,
    /// 按布局预构建的路径集合。
    paths: LruCache<BuildKey, std::sync::Arc<PreparedPaths>>,
}

/// 全局静态缓存（首次使用时初始化）。
static CACHE: LazyLock<Mutex<CacheState>> = LazyLock::new(|| {
    Mutex::new(CacheState {
        geometry: LruCache::new(CACHE_CAPACITY),
        paths: LruCache::new(CACHE_CAPACITY),
    })
});

/// 取得全局缓存锁；锁中毒时取回内部状态继续工作（缓存只是加速，不应拖垮渲染）。
fn lock_cache() -> std::sync::MutexGuard<'static, CacheState> {
    CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 视口 bounds 的位模式键。
fn view_box_bits(bounds: &Bounds<f32>) -> [u32; 4] {
    [
        bounds.origin.x.to_bits(),
        bounds.origin.y.to_bits(),
        bounds.size.width.to_bits(),
        bounds.size.height.to_bits(),
    ]
}

/// 布局 bounds 的位模式键。
fn bounds_bits(bounds: &Bounds<Pixels>) -> [u32; 4] {
    [
        bounds.origin.x.as_f32().to_bits(),
        bounds.origin.y.as_f32().to_bits(),
        bounds.size.width.as_f32().to_bits(),
        bounds.size.height.as_f32().to_bits(),
    ]
}

/// 从跨元素缓存取得（或解析并缓存）路径几何。
///
/// 同一 path 字符串与视口在多个静态元素、多次父级重渲染之间共享解析结果。
pub(crate) fn cached_geometry(
    path_data: impl Into<SharedString>,
    view_box: Bounds<f32>,
) -> SvgGeometry {
    let path_data = path_data.into();
    let key = ParseKey {
        path_data: path_data.clone(),
        view_box: view_box_bits(&view_box),
    };
    if let Some(geometry) = lock_cache().geometry.get(&key) {
        return geometry;
    }
    let geometry = SvgGeometry::parse(path_data, view_box);
    lock_cache().geometry.insert(key, geometry.clone());
    geometry
}

/// 从跨元素缓存取得（或按布局构建并缓存）预构建路径。
///
/// 仅用于没有实例级 `PathBuildCache` 的静态 `SvgPath`；动画元素仍走自身缓存，
/// 不争用全局锁。
pub(crate) fn cached_paths(
    data: &SvgPaintData,
    bounds: &Bounds<Pixels>,
) -> std::sync::Arc<PreparedPaths> {
    let geometry = data.geometry();
    let key = BuildKey {
        path_data: geometry.path_data().clone(),
        view_box: view_box_bits(geometry.view_box_ref()),
        bounds: bounds_bits(bounds),
        stroke_width: data.stroke_width.to_bits(),
        glow_radius: data
            .glow
            .filter(|glow| glow.radius.as_f32() > 0.0 && glow.layers() > 0)
            .map(|glow| glow.radius.as_f32().to_bits())
            .unwrap_or(0),
        glow_layers: data
            .glow
            .filter(|glow| glow.radius.as_f32() > 0.0 && glow.layers() > 0)
            .map(|glow| glow.layers())
            .unwrap_or(0),
        transform: data.transform.bits(),
        parts: (data.fill.is_some() as u8)
            | ((data.stroke.is_some() as u8) << 1)
            | (((data.glow.is_some()
                && data
                    .glow
                    .is_some_and(|glow| glow.radius.as_f32() > 0.0 && glow.layers() > 0))
                as u8)
                << 2),
    };
    if let Some(paths) = lock_cache().paths.get(&key) {
        return paths;
    }
    let paths = std::sync::Arc::new(PreparedPaths::build(data, bounds));
    lock_cache().paths.insert(key, paths.clone());
    paths
}

#[cfg(test)]
mod tests {
    use super::LruCache;

    /// 容量满时淘汰最久未使用的条目；访问会刷新最近使用时刻。
    #[test]
    fn lru_evicts_least_recently_used() {
        let mut cache: LruCache<u32, &'static str> = LruCache::new(2);
        cache.insert(1, "a");
        cache.insert(2, "b");
        // 访问 1 后，2 成为最久未使用。
        assert_eq!(cache.get(&1), Some("a"));
        cache.insert(3, "c");
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&2), None);
        assert_eq!(cache.get(&1), Some("a"));
        assert_eq!(cache.get(&3), Some("c"));
    }

    /// 重复插入同一键覆盖旧值而不是增加条目。
    #[test]
    fn lru_overwrites_existing_key() {
        let mut cache: LruCache<u32, u32> = LruCache::new(4);
        cache.insert(1, 10);
        cache.insert(1, 20);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(&1), Some(20));
    }
}
