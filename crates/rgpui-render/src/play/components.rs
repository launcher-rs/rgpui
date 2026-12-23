//! 轻量组件表：按 [`NodeId`] 索引同类型组件，供场景节点挂载游戏数据。
//!
//! 不引入完整 ECS 框架（不强制系统调度与 archetype 布局），只提供两块积木：
//! - [`ComponentTable<T>`]：按 `NodeId` 升序存储与迭代（确定性顺序），支持
//!   `insert` / `remove` / `retain` / `iter_mut`；
//! - [`ComponentWorld`]：用 [`TypeId`] 把多张组件表装在一起，按组件类型读写，
//!   `query2` 返回同时拥有两种组件的实体，`remove_entity` / `retain` 在删除场景
//!   节点或切场景时清理组件。
//!
//! 需要完整 ECS（系统调度、查询组合、并行）时可在外部接入 `hecs` 等后端，
//! 本模块保持最小、零新依赖、确定性。

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};

use super::scene::NodeId;

/// 稀疏组件表：按 [`NodeId`] 升序索引同类型组件，迭代顺序确定。
#[derive(Clone, Debug)]
pub struct ComponentTable<T> {
    entries: BTreeMap<NodeId, T>,
}

impl<T> Default for ComponentTable<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ComponentTable<T> {
    /// 创建空组件表。
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// 写入组件并返回被替换的旧值。
    pub fn insert(&mut self, id: NodeId, value: T) -> Option<T> {
        self.entries.insert(id, value)
    }

    /// 移除组件并返回旧值。
    pub fn remove(&mut self, id: NodeId) -> Option<T> {
        self.entries.remove(&id)
    }

    /// 读取组件。
    pub fn get(&self, id: NodeId) -> Option<&T> {
        self.entries.get(&id)
    }

    /// 可变读取组件。
    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut T> {
        self.entries.get_mut(&id)
    }

    /// 实体是否挂有该组件。
    pub fn contains(&self, id: NodeId) -> bool {
        self.entries.contains_key(&id)
    }

    /// 组件数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否为空表。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按 `NodeId` 升序返回持有组件的实体 ID。
    pub fn ids(&self) -> Vec<NodeId> {
        self.entries.keys().copied().collect()
    }

    /// 按 `NodeId` 升序遍历 `(实体, 组件)`。
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, &T)> {
        self.entries.iter().map(|(id, value)| (*id, value))
    }

    /// 按 `NodeId` 升序可变遍历 `(实体, 组件)`。
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (NodeId, &mut T)> {
        self.entries.iter_mut().map(|(id, value)| (*id, value))
    }

    /// 保留满足条件的组件，其余移除。
    pub fn retain(&mut self, mut keep: impl FnMut(NodeId, &mut T) -> bool) {
        self.entries.retain(|id, value| keep(*id, value));
    }

    /// 清空全部组件。
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// 类型擦除的组件表接口（内部）。
trait AnyTable: Any {
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn remove_entity(&mut self, id: NodeId);
    fn clear(&mut self);
    fn ids(&self) -> Vec<NodeId>;
}

impl<T: 'static> AnyTable for ComponentTable<T> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn remove_entity(&mut self, id: NodeId) {
        self.remove(id);
    }

    fn clear(&mut self) {
        ComponentTable::clear(self);
    }

    fn ids(&self) -> Vec<NodeId> {
        ComponentTable::ids(self)
    }
}

/// 多类型组件容器：按 [`TypeId`] 分表，把任意 `'static` 组件挂到 [`NodeId`] 上。
#[derive(Default)]
pub struct ComponentWorld {
    tables: HashMap<TypeId, Box<dyn AnyTable>>,
}

impl ComponentWorld {
    /// 创建空组件容器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 写入组件并返回旧值。
    pub fn insert<T: 'static>(&mut self, id: NodeId, value: T) -> Option<T> {
        self.table_or_insert::<T>().insert(id, value)
    }

    /// 移除并返回指定类型的组件。
    pub fn remove<T: 'static>(&mut self, id: NodeId) -> Option<T> {
        self.table_mut::<T>()?.remove(id)
    }

    /// 读取指定类型的组件。
    pub fn get<T: 'static>(&self, id: NodeId) -> Option<&T> {
        self.table::<T>()?.get(id)
    }

    /// 可变读取指定类型的组件。
    pub fn get_mut<T: 'static>(&mut self, id: NodeId) -> Option<&mut T> {
        self.table_mut::<T>()?.get_mut(id)
    }

    /// 实体是否挂有指定类型的组件。
    pub fn has<T: 'static>(&self, id: NodeId) -> bool {
        self.get::<T>(id).is_some()
    }

    /// 读取某种组件类型的表（尚未写入过该类型时为 `None`）。
    pub fn table<T: 'static>(&self) -> Option<&ComponentTable<T>> {
        self.tables
            .get(&TypeId::of::<T>())?
            .as_any()
            .downcast_ref::<ComponentTable<T>>()
    }

    /// 可变读取某种组件类型的表（尚未写入过该类型时为 `None`）。
    pub fn table_mut<T: 'static>(&mut self) -> Option<&mut ComponentTable<T>> {
        self.tables
            .get_mut(&TypeId::of::<T>())?
            .as_any_mut()
            .downcast_mut::<ComponentTable<T>>()
    }

    /// 双组件查询：按 `NodeId` 升序返回同时拥有 `A` 与 `B` 的实体。
    pub fn query2<A: 'static, B: 'static>(&self) -> Vec<(NodeId, &A, &B)> {
        let Some(a) = self.table::<A>() else {
            return Vec::new();
        };
        let Some(b) = self.table::<B>() else {
            return Vec::new();
        };
        a.iter()
            .filter_map(|(id, a)| b.get(id).map(|b| (id, a, b)))
            .collect()
    }

    /// 从所有组件表移除指定实体（场景删除节点或切场景时调用）。
    pub fn remove_entity(&mut self, id: NodeId) {
        for table in self.tables.values_mut() {
            table.remove_entity(id);
        }
    }

    /// 只保留 `keep` 返回真的实体，清理其余实体的全部组件。
    pub fn retain(&mut self, mut keep: impl FnMut(NodeId) -> bool) {
        for table in self.tables.values_mut() {
            let stale: Vec<NodeId> = table.ids().into_iter().filter(|id| !keep(*id)).collect();
            for id in stale {
                table.remove_entity(id);
            }
        }
    }

    /// 清空全部组件表。
    pub fn clear(&mut self) {
        for table in self.tables.values_mut() {
            table.clear();
        }
    }

    /// 取得某种类型的组件表，不存在时创建空表。
    fn table_or_insert<T: 'static>(&mut self) -> &mut ComponentTable<T> {
        let entry = self
            .tables
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(ComponentTable::<T>::new()));
        entry
            .as_any_mut()
            .downcast_mut::<ComponentTable<T>>()
            .expect("组件表按 TypeId 分表，类型一致")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Position([f32; 2]);

    #[derive(Debug, PartialEq)]
    struct Health(i32);

    #[test]
    fn table_insert_replace_remove_and_order() {
        let mut table = ComponentTable::new();
        let a = NodeId(2);
        let b = NodeId(0);
        let c = NodeId(5);
        assert!(table.is_empty());
        assert_eq!(table.insert(a, Position([1.0, 2.0])), None);
        assert_eq!(table.insert(b, Position([3.0, 4.0])), None);
        assert_eq!(table.insert(c, Position([5.0, 6.0])), None);
        assert_eq!(table.len(), 3);
        // 迭代按 NodeId 升序，与插入顺序无关。
        assert_eq!(table.ids(), vec![b, a, c]);

        // 重复写入替换旧值。
        assert_eq!(
            table.insert(b, Position([9.0, 9.0])),
            Some(Position([3.0, 4.0]))
        );
        assert_eq!(table.ids(), vec![b, a, c]);
        table.get_mut(a).unwrap().0[0] = 7.0;
        assert_eq!(table.get(a), Some(&Position([7.0, 2.0])));
        assert!(table.contains(c));
        assert!(!table.contains(NodeId(99)));

        assert_eq!(table.remove(b), Some(Position([9.0, 9.0])));
        assert_eq!(table.remove(b), None);
        assert_eq!(table.ids(), vec![a, c]);
        let visited: Vec<_> = table.iter().map(|(id, _)| id).collect();
        assert_eq!(visited, vec![a, c]);

        // retain 只保留满足条件的组件。
        table.insert(b, Position([0.0, 0.0]));
        table.retain(|id, value| id != a && value.0[0] < 10.0);
        assert_eq!(table.ids(), vec![b, c]);
        assert!(table.get(a).is_none());
        table.clear();
        assert!(table.is_empty());
    }

    #[test]
    fn iter_mut_updates_components_in_place() {
        let mut table = ComponentTable::new();
        for index in 0..4u32 {
            table.insert(NodeId(index), Health(index as i32 * 10));
        }
        for (_, health) in table.iter_mut() {
            health.0 += 1;
        }
        let values: Vec<_> = table.iter().map(|(_, h)| h.0).collect();
        assert_eq!(values, vec![1, 11, 21, 31]);
    }

    #[test]
    fn world_separates_types_and_queries_intersection() {
        let mut world = ComponentWorld::new();
        let a = NodeId(1);
        let b = NodeId(2);
        let c = NodeId(3);
        world.insert(a, Position([0.0, 0.0]));
        world.insert(b, Position([10.0, 0.0]));
        world.insert(c, Position([20.0, 0.0]));
        world.insert(a, Health(100));
        world.insert(c, Health(30));

        assert!(world.has::<Position>(b));
        assert!(!world.has::<Health>(b));
        assert!(world.table::<i64>().is_none());
        assert_eq!(world.table::<Position>().unwrap().len(), 3);

        // query2 按 NodeId 升序返回交集。
        let pairs: Vec<_> = world
            .query2::<Position, Health>()
            .into_iter()
            .map(|(id, pos, hp)| (id, pos.0[0], hp.0))
            .collect();
        assert_eq!(pairs, vec![(a, 0.0, 100), (c, 20.0, 30)]);
        assert_eq!(world.query2::<Health, Position>().len(), 2);
        assert!(world.query2::<Position, String>().is_empty());

        world.get_mut::<Health>(a).unwrap().0 -= 25;
        assert_eq!(world.get::<Health>(a), Some(&Health(75)));
        assert_eq!(world.remove::<Health>(a), Some(Health(75)));
        assert!(!world.has::<Health>(a));
        assert_eq!(world.remove::<Health>(a), None);
    }

    #[test]
    fn remove_entity_retain_and_clear_cover_all_tables() {
        let mut world = ComponentWorld::new();
        for index in 0..4u32 {
            let id = NodeId(index);
            world.insert(id, Position([index as f32, 0.0]));
            if index % 2 == 0 {
                world.insert(id, Health(index as i32));
            }
        }
        world.remove_entity(NodeId(0));
        assert!(!world.has::<Position>(NodeId(0)));
        assert!(!world.has::<Health>(NodeId(0)));
        assert!(world.has::<Health>(NodeId(2)));

        world.retain(|id| id != NodeId(2));
        assert!(!world.has::<Position>(NodeId(2)));
        assert!(!world.has::<Health>(NodeId(2)));
        assert_eq!(
            world.table::<Position>().unwrap().ids(),
            vec![NodeId(1), NodeId(3)]
        );
        assert_eq!(world.table::<Health>().unwrap().len(), 0);

        world.clear();
        assert_eq!(world.table::<Position>().unwrap().len(), 0);
    }
}
