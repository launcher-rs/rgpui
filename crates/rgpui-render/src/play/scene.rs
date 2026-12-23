//! 轻量 2D 场景层：层级变换、可见性继承、z 序与场景栈。
//!
//! 采用稳定 `NodeId` 索引的节点数组（非 ECS），节点删除后 ID 不会复用，
//! 便于确定性回放、场景序列化与后续接入 `hecs` 等组件存储。
//! 变换矩阵约定与 [`crate::sprite::OrthoTransform`] 一致：
//! `x' = a·x + c·y + tx`，`y' = b·x + d·y + ty`。

use std::error::Error;
use std::fmt;

/// 二维仿射变换：先缩放、后顺时针旋转、再平移（屏幕坐标系 y 向下）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform2D {
    /// 平移（世界或父节点局部坐标）。
    pub position: [f32; 2],
    /// 顺时针旋转弧度。
    pub rotation: f32,
    /// 横纵缩放。
    pub scale: [f32; 2],
}

impl Default for Transform2D {
    fn default() -> Self {
        Self::identity()
    }
}

impl Transform2D {
    /// 单位变换。
    pub const fn identity() -> Self {
        Self {
            position: [0.0, 0.0],
            rotation: 0.0,
            scale: [1.0, 1.0],
        }
    }

    /// 仅平移的变换。
    pub const fn translation(x: f32, y: f32) -> Self {
        Self {
            position: [x, y],
            rotation: 0.0,
            scale: [1.0, 1.0],
        }
    }

    /// 设置平移。
    pub fn with_position(mut self, x: f32, y: f32) -> Self {
        self.position = [x, y];
        self
    }

    /// 设置顺时针旋转弧度。
    pub fn with_rotation(mut self, radians: f32) -> Self {
        self.rotation = radians;
        self
    }

    /// 设置横纵缩放。
    pub fn with_scale(mut self, x: f32, y: f32) -> Self {
        self.scale = [x, y];
        self
    }

    /// 转为 `[a, b, c, d, tx, ty]` 仿射矩阵，满足 `x' = a·x + c·y + tx`。
    pub fn matrix(&self) -> [f32; 6] {
        let (sin, cos) = self.rotation.sin_cos();
        let (sx, sy) = (self.scale[0], self.scale[1]);
        [
            cos * sx,
            sin * sx,
            -sin * sy,
            cos * sy,
            self.position[0],
            self.position[1],
        ]
    }

    /// 从 `[a, b, c, d, tx, ty]` 反解；行列式接近零时返回 `None`。
    pub fn from_matrix(m: [f32; 6]) -> Option<Self> {
        let [a, b, c, d, tx, ty] = m;
        let det = a * d - b * c;
        let sx = a.hypot(b);
        if !det.is_finite() || !sx.is_finite() || det.abs() < 1e-8 || sx < 1e-8 {
            return None;
        }
        Some(Self {
            position: [tx, ty],
            rotation: b.atan2(a),
            scale: [sx, det / sx],
        })
    }

    /// 把局部点变换到父空间。
    pub fn apply(&self, point: [f32; 2]) -> [f32; 2] {
        let [a, b, c, d, tx, ty] = self.matrix();
        [
            a * point[0] + c * point[1] + tx,
            b * point[0] + d * point[1] + ty,
        ]
    }

    /// 求逆变换；行列式接近零（退化缩放）时返回 `None`。
    pub fn inverse(&self) -> Option<Self> {
        Self::from_matrix(inverse_matrix(self.matrix())?)
    }

    /// 组合两个变换：`compose(parent, child)` 等价于先应用 `child` 再应用 `parent`。
    pub fn compose(parent: Self, child: Self) -> Self {
        Self::from_matrix(multiply_matrix(parent.matrix(), child.matrix())).unwrap_or(parent)
    }
}

/// 左乘组合两个 `[a, b, c, d, tx, ty]` 矩阵。
fn multiply_matrix(p: [f32; 6], c: [f32; 6]) -> [f32; 6] {
    [
        p[0] * c[0] + p[2] * c[1],
        p[1] * c[0] + p[3] * c[1],
        p[0] * c[2] + p[2] * c[3],
        p[1] * c[2] + p[3] * c[3],
        p[0] * c[4] + p[2] * c[5] + p[4],
        p[1] * c[4] + p[3] * c[5] + p[5],
    ]
}

/// 求 `[a, b, c, d, tx, ty]` 的逆矩阵；不可逆时返回 `None`。
fn inverse_matrix(m: [f32; 6]) -> Option<[f32; 6]> {
    let [a, b, c, d, tx, ty] = m;
    let det = a * d - b * c;
    if !det.is_finite() || det.abs() < 1e-8 {
        return None;
    }
    let ia = d / det;
    let ib = -b / det;
    let ic = -c / det;
    let id = a / det;
    Some([ia, ib, ic, id, -(ia * tx + ic * ty), -(ib * tx + id * ty)])
}

/// 场景节点稳定标识符（删除后不复用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u32);

impl NodeId {
    /// 转为 `Scene` 内部数组下标。
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NodeId({})", self.0)
    }
}

/// 场景节点：树结构、局部变换与渲染属性。
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// 便于调试与查找的节点名。
    pub name: String,
    /// 父节点；`None` 表示根节点。
    pub parent: Option<NodeId>,
    /// 子节点列表（按插入顺序）。
    pub children: Vec<NodeId>,
    /// 相对父节点的局部变换。
    pub local: Transform2D,
    /// 是否可见；不可见父节点会屏蔽整棵子树。
    pub visible: bool,
    /// 绘制层级；同层按树深度与插入顺序决定先后。
    pub z: f32,
    /// 局部空间的包围盒 `[min_x, min_y, max_x, max_y]`，用于调试与宽相。
    pub bounds: Option<[f32; 4]>,
    /// 节点透明度乘数 `0..=1`，沿层级相乘。
    pub alpha: f32,
}

impl Node {
    /// 创建一个默认可见的节点。
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            parent: None,
            children: Vec::new(),
            local: Transform2D::identity(),
            visible: true,
            z: 0.0,
            bounds: None,
            alpha: 1.0,
        }
    }

    /// 设置局部变换。
    pub fn with_local(mut self, local: Transform2D) -> Self {
        self.local = local;
        self
    }

    /// 设置绘制层级。
    pub fn with_z(mut self, z: f32) -> Self {
        self.z = z;
        self
    }

    /// 设置局部包围盒。
    pub fn with_bounds(mut self, bounds: [f32; 4]) -> Self {
        self.bounds = Some(bounds);
        self
    }

    /// 设置可见性。
    pub fn with_visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    /// 设置透明度。
    pub fn with_alpha(mut self, alpha: f32) -> Self {
        self.alpha = alpha.clamp(0.0, 1.0);
        self
    }
}

/// 场景操作错误。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SceneError {
    /// 节点不存在或已被删除。
    NotFound(NodeId),
    /// 重挂父节点会形成环。
    Cycle,
    /// 不能把根节点挂到其它节点下或把节点挂给自己。
    InvalidParent,
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(id) => write!(f, "场景节点不存在：{id}"),
            Self::Cycle => write!(f, "父节点重挂会形成环"),
            Self::InvalidParent => write!(f, "非法的父节点"),
        }
    }
}

impl Error for SceneError {}

/// 节点树：以稳定 ID 索引，支持局部/世界变换、可见性继承与 z 序遍历。
#[derive(Clone, Debug, Default)]
pub struct Scene {
    nodes: Vec<Option<Node>>,
    roots: Vec<NodeId>,
    next_id: u32,
}

impl Scene {
    /// 创建空场景。
    pub fn new() -> Self {
        Self::default()
    }

    /// 添加一个根节点，返回其稳定 ID。
    pub fn add_root(&mut self, node: Node) -> NodeId {
        let id = self.allocate(node);
        self.roots.push(id);
        id
    }

    /// 添加一个子节点；父节点不存在时返回 [`SceneError::NotFound`]。
    pub fn add_child(&mut self, parent: NodeId, node: Node) -> Result<NodeId, SceneError> {
        if self.node(parent).is_none() {
            return Err(SceneError::NotFound(parent));
        }
        let child = self.allocate(node);
        if let Some(p) = self.node_mut(parent) {
            p.children.push(child);
        }
        if let Some(n) = self.node_mut(child) {
            n.parent = Some(parent);
        }
        Ok(child)
    }

    /// 分配节点槽位并写入父指针为空的节点。
    fn allocate(&mut self, mut node: Node) -> NodeId {
        let id = NodeId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1);
        node.parent = None;
        node.children.clear();
        if self.nodes.len() <= id.index() {
            self.nodes.resize(id.index() + 1, None);
        }
        self.nodes[id.index()] = Some(node);
        id
    }

    /// 查询节点只读引用。
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.index()).and_then(Option::as_ref)
    }

    /// 查询节点可变引用。
    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.index()).and_then(Option::as_mut)
    }

    /// 根节点列表。
    pub fn roots(&self) -> &[NodeId] {
        &self.roots
    }

    /// 当前存活节点数。
    pub fn len(&self) -> usize {
        self.nodes.iter().filter(|n| n.is_some()).count()
    }

    /// 场景是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 删除节点及其整棵子树，返回被删除的根节；根节点不存在时返回 `None`。
    pub fn remove(&mut self, id: NodeId) -> Option<Node> {
        let mut removed = self.node(id)?.clone();
        let parent = removed.parent;
        removed.parent = None;
        let mut stack = vec![id];
        let mut subtree = Vec::new();
        while let Some(current) = stack.pop() {
            if let Some(node) = self.node(current) {
                stack.extend(node.children.iter().copied());
                subtree.push(current);
            }
        }
        for child in subtree {
            self.nodes[child.index()] = None;
        }
        if let Some(p) = parent {
            if let Some(node) = self.node_mut(p) {
                node.children.retain(|c| *c != id);
            }
        } else {
            self.roots.retain(|r| *r != id);
        }
        Some(removed)
    }

    /// 把节点重挂到新的父节点；`new_parent` 为 `None` 时提升为根节点。
    pub fn set_parent(&mut self, id: NodeId, new_parent: Option<NodeId>) -> Result<(), SceneError> {
        if self.node(id).is_none() {
            return Err(SceneError::NotFound(id));
        }
        if let Some(parent) = new_parent {
            if parent == id {
                return Err(SceneError::InvalidParent);
            }
            if self.node(parent).is_none() {
                return Err(SceneError::NotFound(parent));
            }
            let mut cursor = Some(parent);
            while let Some(ancestor) = cursor {
                if ancestor == id {
                    return Err(SceneError::Cycle);
                }
                cursor = self.node(ancestor).and_then(|n| n.parent);
            }
        }
        let old_parent = self.node(id).and_then(|n| n.parent);
        if old_parent == new_parent {
            return Ok(());
        }
        if let Some(old) = old_parent {
            if let Some(p) = self.node_mut(old) {
                p.children.retain(|c| *c != id);
            }
        } else {
            self.roots.retain(|r| *r != id);
        }
        if let Some(parent) = new_parent {
            if let Some(p) = self.node_mut(parent) {
                p.children.push(id);
            }
        } else {
            self.roots.push(id);
        }
        if let Some(n) = self.node_mut(id) {
            n.parent = new_parent;
        }
        Ok(())
    }

    /// 计算节点到根累积的世界仿射矩阵 `[a, b, c, d, tx, ty]`。
    pub fn world_matrix(&self, id: NodeId) -> Option<[f32; 6]> {
        let mut chain = Vec::new();
        let mut cursor = Some(id);
        while let Some(current) = cursor {
            let node = self.node(current)?;
            chain.push(node.local.matrix());
            cursor = node.parent;
        }
        let mut world = chain.pop()?;
        for local in chain.into_iter().rev() {
            world = multiply_matrix(world, local);
        }
        Some(world)
    }

    /// 计算节点的世界变换（不可达或退化缩放时返回 `None`）。
    pub fn world_transform(&self, id: NodeId) -> Option<Transform2D> {
        Transform2D::from_matrix(self.world_matrix(id)?)
    }

    /// 把节点局部点变换到世界坐标。
    pub fn world_point(&self, id: NodeId, local: [f32; 2]) -> Option<[f32; 2]> {
        let m = self.world_matrix(id)?;
        Some([
            m[0] * local[0] + m[2] * local[1] + m[4],
            m[1] * local[0] + m[3] * local[1] + m[5],
        ])
    }

    /// 把世界点变换回节点局部坐标。
    pub fn local_point(&self, id: NodeId, world: [f32; 2]) -> Option<[f32; 2]> {
        let m = inverse_matrix(self.world_matrix(id)?)?;
        Some([
            m[0] * world[0] + m[2] * world[1] + m[4],
            m[1] * world[0] + m[3] * world[1] + m[5],
        ])
    }

    /// 节点是否沿整条祖先链可见。
    pub fn is_visible(&self, id: NodeId) -> bool {
        let mut cursor = Some(id);
        while let Some(current) = cursor {
            let Some(node) = self.node(current) else {
                return false;
            };
            if !node.visible || node.alpha <= 0.0 {
                return false;
            }
            cursor = node.parent;
        }
        true
    }

    /// 沿整条祖先链累积的透明度。
    pub fn world_alpha(&self, id: NodeId) -> f32 {
        let mut alpha = 1.0;
        let mut cursor = Some(id);
        while let Some(current) = cursor {
            let Some(node) = self.node(current) else {
                return 0.0;
            };
            alpha *= node.alpha.clamp(0.0, 1.0);
            cursor = node.parent;
        }
        alpha
    }

    /// 节点局部包围盒变换到世界坐标后的 AABB `[min_x, min_y, max_x, max_y]`。
    pub fn world_bounds(&self, id: NodeId) -> Option<[f32; 4]> {
        let bounds = self.node(id)?.bounds?;
        let corners = [
            [bounds[0], bounds[1]],
            [bounds[2], bounds[1]],
            [bounds[2], bounds[3]],
            [bounds[0], bounds[3]],
        ];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for corner in corners {
            let p = self.world_point(id, corner)?;
            min_x = min_x.min(p[0]);
            min_y = min_y.min(p[1]);
            max_x = max_x.max(p[0]);
            max_y = max_y.max(p[1]);
        }
        Some([min_x, min_y, max_x, max_y])
    }

    /// 返回可见节点的绘制顺序（按 `z` 升序，同层级按树前序），供精灵批按序提交。
    pub fn draw_order(&self) -> Vec<NodeId> {
        let mut visible = Vec::new();
        let mut stack: Vec<(NodeId, usize)> = self
            .roots
            .iter()
            .rev()
            .copied()
            .map(|id| (id, 0usize))
            .collect();
        while let Some((id, depth)) = stack.pop() {
            let Some(node) = self.node(id) else {
                continue;
            };
            if !node.visible || node.alpha <= 0.0 {
                continue;
            }
            visible.push((id, node.z, depth));
            for child in node.children.iter().rev().copied() {
                stack.push((child, depth + 1));
            }
        }
        // z 为主要排序键，深度与稳定 ID 为次级键，保证相同配置下顺序完全确定。
        visible.sort_by(|a, b| {
            a.1.total_cmp(&b.1)
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.0.cmp(&b.0))
        });
        visible.into_iter().map(|(id, _, _)| id).collect()
    }
}

/// 场景栈：管理菜单/关卡/暂停叠加等场景切换。
#[derive(Clone, Debug, Default)]
pub struct SceneStack {
    scenes: Vec<Scene>,
}

impl SceneStack {
    /// 创建空场景栈。
    pub fn new() -> Self {
        Self::default()
    }

    /// 压入场景（原顶层保留在栈中，如暂停菜单覆盖关卡）。
    pub fn push(&mut self, scene: Scene) {
        self.scenes.push(scene);
    }

    /// 弹出并返回顶层场景。
    pub fn pop(&mut self) -> Option<Scene> {
        self.scenes.pop()
    }

    /// 用新场景替换顶层；栈为空时等同压入。
    pub fn replace(&mut self, scene: Scene) {
        if let Some(top) = self.scenes.last_mut() {
            *top = scene;
        } else {
            self.scenes.push(scene);
        }
    }

    /// 清空场景栈。
    pub fn clear(&mut self) {
        self.scenes.clear();
    }

    /// 顶层场景只读引用。
    pub fn top(&self) -> Option<&Scene> {
        self.scenes.last()
    }

    /// 顶层场景可变引用。
    pub fn top_mut(&mut self) -> Option<&mut Scene> {
        self.scenes.last_mut()
    }

    /// 栈深度。
    pub fn len(&self) -> usize {
        self.scenes.len()
    }

    /// 栈是否为空。
    pub fn is_empty(&self) -> bool {
        self.scenes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transform_composes_and_inverts() {
        let parent = Transform2D::translation(10.0, 20.0)
            .with_rotation(std::f32::consts::FRAC_PI_2)
            .with_scale(2.0, 3.0);
        let child = Transform2D::translation(5.0, 0.0).with_scale(0.5, 0.5);
        let world = Transform2D::compose(parent, child);
        let p = world.apply([2.0, 1.0]);
        let back = world.inverse().unwrap().apply(p);
        assert!((back[0] - 2.0).abs() < 1e-4);
        assert!((back[1] - 1.0).abs() < 1e-4);
        assert!(
            Transform2D::identity()
                .with_scale(0.0, 1.0)
                .inverse()
                .is_none()
        );
    }

    #[test]
    fn hierarchy_world_points_and_bounds() {
        let mut scene = Scene::new();
        let root =
            scene.add_root(Node::new("root").with_local(Transform2D::translation(100.0, 50.0)));
        let child = scene
            .add_child(
                root,
                Node::new("child")
                    .with_local(Transform2D::translation(10.0, 5.0))
                    .with_bounds([-2.0, -3.0, 2.0, 3.0]),
            )
            .unwrap();
        assert_eq!(scene.world_point(child, [0.0, 0.0]), Some([110.0, 55.0]));
        assert_eq!(scene.local_point(child, [110.0, 55.0]), Some([0.0, 0.0]));
        assert_eq!(scene.world_bounds(child), Some([108.0, 52.0, 112.0, 58.0]));
    }

    #[test]
    fn visibility_and_alpha_inherit_from_ancestors() {
        let mut scene = Scene::new();
        let root = scene.add_root(Node::new("root").with_alpha(0.5));
        let hidden = scene
            .add_child(root, Node::new("hidden").with_visible(false))
            .unwrap();
        let shown = scene
            .add_child(root, Node::new("shown").with_alpha(0.8))
            .unwrap();
        assert!(scene.is_visible(root));
        assert!(!scene.is_visible(hidden));
        assert!(scene.is_visible(shown));
        assert!((scene.world_alpha(shown) - 0.4).abs() < 1e-6);
        assert_eq!(scene.draw_order(), vec![root, shown]);
    }

    #[test]
    fn draw_order_sorts_by_z() {
        let mut scene = Scene::new();
        let back = scene.add_root(Node::new("back").with_z(-1.0));
        let front = scene.add_root(Node::new("front").with_z(2.0));
        let mid = scene.add_root(Node::new("mid").with_z(0.0));
        assert_eq!(scene.draw_order(), vec![back, mid, front]);
    }

    #[test]
    fn reparent_rejects_cycles_and_remove_cascades() {
        let mut scene = Scene::new();
        let a = scene.add_root(Node::new("a"));
        let b = scene.add_child(a, Node::new("b")).unwrap();
        let c = scene.add_child(b, Node::new("c")).unwrap();
        assert_eq!(scene.set_parent(c, Some(a)), Ok(()));
        assert_eq!(scene.set_parent(a, Some(c)), Err(SceneError::Cycle));
        assert_eq!(scene.set_parent(a, Some(a)), Err(SceneError::InvalidParent));
        assert_eq!(scene.set_parent(a, None), Ok(()));
        assert_eq!(scene.remove(a).unwrap().name, "a");
        assert_eq!(scene.len(), 0);
        assert_eq!(scene.node(c), None);
    }

    #[test]
    fn scene_stack_push_pop_replace() {
        let mut stack = SceneStack::new();
        let mut level = Scene::new();
        level.add_root(Node::new("player"));
        stack.push(level);
        stack.push(Scene::new());
        assert_eq!(stack.len(), 2);
        assert!(stack.top().unwrap().is_empty());
        stack.replace(Scene::new());
        assert_eq!(stack.pop().unwrap().len(), 0);
        assert_eq!(stack.top().unwrap().len(), 1);
        stack.clear();
        assert!(stack.is_empty());
    }
}
