//! 布局引擎：基于 taffy 的 Flexbox / Grid 布局计算。

use crate::collections::{FxHashMap, FxHashSet};
use crate::{
    AbsoluteLength, App, Bounds, DefiniteLength, Edges, GridTemplate, Length, Pixels, Point, Size,
    Style, Window, size,
    util::{
        ceil_to_device_pixel, round_half_toward_zero, round_stroke_to_device_pixel,
        round_to_device_pixel,
    },
};
use stacksafe::{StackSafe, stacksafe};
use std::{fmt::Debug, ops::Range};
use taffy::{
    TaffyTree,
    geometry::{Point as TaffyPoint, Rect as TaffyRect, Size as TaffySize},
    prelude::{max_content, min_content},
    style::AvailableSpace as TaffyAvailableSpace,
    tree::NodeId,
};

type NodeMeasureFn = StackSafe<
    Box<
        dyn FnMut(
            Size<Option<Pixels>>,
            Size<AvailableSpace>,
            &mut Window,
            &mut App,
        ) -> Size<Pixels>,
    >,
>;

struct NodeContext {
    measure: NodeMeasureFn,
}

/// 跨帧保留的布局节点记录（P3a）。
///
/// 节点按 [`LayoutSlot`](crate::fast::layout_key::LayoutSlot)（路径键 + 本帧出现
/// 序号）复用：命中后仍全量比对样式与子节点（正确性不依赖键）；
/// 测量节点另比对测量指纹（文本 carry）。
struct RetainedNode {
    node: NodeId,
    children: Vec<NodeId>,
    /// 测量指纹（`request_measured_layout` 调用方提供；`None` 永不 carry）。
    measure_fingerprint: Option<u64>,
    /// 是否带测量闭包（种类切换时重写上下文）。
    has_measure: bool,
    /// 上次测量的文本状态（carry 时交还调用方，使新元素直接持有旧测量）。
    measured_state: Option<crate::TextLayout>,
}

/// 一帧布局保留统计（帧末汇总入 `FrameStats`，量化口径）。
#[derive(Default)]
pub(crate) struct LayoutFrameStats {
    /// 无写入复用（样式／子节点／测量全命中，Taffy 缓存保留）。
    pub(crate) reused_clean: u64,
    /// 命中但改写（样式或子节点或测量变化，仅省分配）。
    pub(crate) rewritten: u64,
    /// 新分配（含同键重复请求新开的槽位）。
    pub(crate) allocated: u64,
}

pub struct TaffyLayoutEngine {
    taffy: TaffyTree<NodeContext>,
    /// 每个节点的绝对布局（像素对齐 bounds 与未舍入 origin 同条缓存）。
    absolute_layouts: FxHashMap<LayoutId, AbsoluteLayout>,
    computed_layouts: FxHashSet<LayoutId>,
    layout_bounds_scratch_space: Vec<LayoutId>,
    /// 槽位 → 保留节点（跨帧常驻；`end_frame` 释放无人认领者）。
    ///
    /// 槽位是路径键 + 本帧出现序号：同一条路径一帧内被请求多次时各占一个槽位、
    /// 各持一个节点（见
    /// [`LayoutSlot`](crate::fast::layout_key::LayoutSlot)）。这样第二次请求不会
    /// 复用或共享第一次的节点 —— 共享会让 Taffy 里出现双父残留，错位与 panic
    /// 都源自那里。
    retained: FxHashMap<crate::fast::layout_key::LayoutSlot, RetainedNode>,
    /// 本帧各路径键已出现的次数（`begin_frame` 清空，用于分配出现序号）。
    occurrences: FxHashMap<crate::fast::layout_key::LayoutKey, u32>,
    /// 本帧已认领的节点（sweep 存活依据）。
    claimed_nodes: FxHashSet<NodeId>,
    /// 帧是否已开（首个请求时开；跳过绘制的帧不开也不释放）。
    frame_open: bool,
    /// 各计算根上次的可用空间（空间变化而样式不变时仍须致脏，否则读缓存旧尺寸）。
    last_spaces: FxHashMap<LayoutId, Size<AvailableSpace>>,
    layout_nodes_reused: u64,
    layout_nodes_rewritten: u64,
    layout_nodes_allocated: u64,
}

/// 节点在窗口坐标中的最终位置，由祖先布局递推得到。
#[derive(Clone, Copy)]
struct AbsoluteLayout {
    /// 逻辑像素下像素对齐的边界。
    bounds: Bounds<Pixels>,
    /// 未舍入的边框框左上角（设备像素），子元素据此定位。
    origin: Point<f32>,
}

const EXPECT_MESSAGE: &str = "we should avoid taffy layout errors by construction if possible";

/// taffy 布局操作的结果：节点 id 失效等属框架内部不变量被破坏，必须立刻暴露。
///
/// 统一走这里而不是散落的 `expect`：语义与原先完全一致（同样 panic、同样消息），
/// 但把「这是不变量断言」的意图写进调用点，模块级 `deny` 仍能拦住随手写的 unwrap。
#[inline]
#[allow(clippy::panic)] // 不变量断言：失败即框架被破坏，必须立刻暴露
fn taffy_invariant<T>(result: Result<T, taffy::TaffyError>, message: &str) -> T {
    match result {
        Ok(value) => value,
        Err(_) => panic!("{message}"),
    }
}

impl TaffyLayoutEngine {
    pub fn new() -> Self {
        let mut taffy = TaffyTree::new();
        taffy.disable_rounding();
        TaffyLayoutEngine {
            taffy,
            absolute_layouts: FxHashMap::default(),
            computed_layouts: FxHashSet::default(),
            layout_bounds_scratch_space: Vec::new(),
            retained: FxHashMap::default(),
            occurrences: FxHashMap::default(),
            claimed_nodes: FxHashSet::default(),
            frame_open: false,
            last_spaces: FxHashMap::default(),
            layout_nodes_reused: 0,
            layout_nodes_rewritten: 0,
            layout_nodes_allocated: 0,
        }
    }

    /// 开始一帧的布局请求收集（首个请求时惰性调用亦可）。
    ///
    /// 只重置出现序号、认领集、计算标记与备注缓存；Taffy 树与保留节点跨帧常驻。
    /// `LayoutId` 跨帧稳定，故备注缓存必须每帧清空，否则读到上帧边界。
    pub fn begin_frame(&mut self) {
        self.occurrences.clear();
        self.claimed_nodes.clear();
        self.computed_layouts.clear();
        self.absolute_layouts.clear();
        self.layout_nodes_reused = 0;
        self.layout_nodes_rewritten = 0;
        self.layout_nodes_allocated = 0;
        self.frame_open = true;
    }

    /// 结束一帧：释放无人认领的保留节点，返回本帧统计。
    ///
    /// 未开帧时直接返回零统计（跳过绘制的帧不释放任何节点）。
    /// 保留关闭时恢复旧行为（整树清空，零逐节点开销；基准诚实）。
    pub fn end_frame(&mut self, retain: bool) -> LayoutFrameStats {
        if !self.frame_open {
            return LayoutFrameStats::default();
        }
        if !retain {
            self.taffy.clear();
            self.retained.clear();
            self.claimed_nodes.clear();
            self.occurrences.clear();
            self.last_spaces.clear();
            self.frame_open = false;
            return LayoutFrameStats {
                reused_clean: 0,
                rewritten: 0,
                allocated: self.layout_nodes_allocated,
            };
        }

        // 收出无人认领的保留节点，并按【先子后父】顺序删除。
        //
        // `TaffyTree::remove` 会把被删节点的子节点 parent 指针清空，并按
        // `parents[node]` 把自己从父节点的 `children` 列表里摘除。一致树上父先子后
        // 同样成立，但一旦树里出现「父节点的 children 列表里挂着已删子节点」的残留
        // （历史缺陷：同键第二次请求会 `new_with_children` 抢走第一次的子节点），
        // 删除父节点时就会在 `self.parents[child] = None` 处索引到已失效的键而 panic。
        // 先子后父让这种残留在删到子节点时就自行解体，顺序也不再取决于哈希遍历次序。
        let mut doomed = Vec::new();
        self.retained.retain(|_, retained| {
            if self.claimed_nodes.contains(&retained.node) {
                return true;
            }
            doomed.push(retained.node);
            false
        });
        let doomed_set: FxHashSet<NodeId> = doomed.iter().copied().collect();
        let mut ordered = Vec::with_capacity(doomed.len());
        let mut visited = FxHashSet::default();
        let mut stack: Vec<(NodeId, bool)> = doomed.iter().map(|node| (*node, false)).collect();
        while let Some((node, expanded)) = stack.pop() {
            // 第二趟（expanded）才落盘，保证子节点先于父节点。
            if expanded {
                if visited.insert(node) {
                    ordered.push(node);
                }
                continue;
            }
            stack.push((node, true));
            for child in taffy_invariant(self.taffy.children(node), EXPECT_MESSAGE) {
                if doomed_set.contains(&child) {
                    stack.push((child, false));
                }
            }
        }
        for node in ordered {
            taffy_invariant(self.taffy.remove(node), EXPECT_MESSAGE);
        }
        self.claimed_nodes.clear();
        self.occurrences.clear();
        self.frame_open = false;
        LayoutFrameStats {
            reused_clean: self.layout_nodes_reused,
            rewritten: self.layout_nodes_rewritten,
            allocated: self.layout_nodes_allocated,
        }
    }

    /// 确保帧已开（请求入口调用）。
    fn ensure_frame_open(&mut self) {
        if !self.frame_open {
            self.begin_frame();
        }
    }

    /// 取本帧给定路径键的下一个槽位（同键重复请求各占一个）。
    ///
    /// 除首次出现外，`occurrence > 0` 说明元素树里两处共享了同一个 `ElementId`：
    /// 最常见的是默认 id 取自调用点的组件（`caller_element_id`）被放进循环、又没显式
    /// 传 id。布局侧已按槽位分开，不会再损坏 Taffy 树；但 id 撞车通常同时意味着
    /// keyed state 与命中测试取错实例，故用 debug 日志点出来，便于应用方定位。
    fn next_slot(
        &mut self,
        key: crate::fast::layout_key::LayoutKey,
    ) -> crate::fast::layout_key::LayoutSlot {
        let occurrence = self.occurrences.entry(key).or_insert(0);
        let slot = crate::fast::layout_key::LayoutSlot::new(key, *occurrence);
        *occurrence += 1;
        if slot.occurrence() > 0 {
            log::debug!(
                "同帧内布局键重复：{slot:?}（元素树里两处共享同一路径，通常是组件默认 id 进了循环而未显式传 id）"
            );
        }
        slot
    }

    /// 把已挂在别的父节点上的子节点摘下来（正常路径不会走到）。
    ///
    /// `taffy::new_with_children` 只改写子节点的 parent 指针，不会把子节点从旧父节点
    /// 的 `children` 列表里摘除，所以挂载前必须自己做一次。留双父残留的后果见
    /// [`LayoutSlot`] 的文档。
    fn detach_if_parented(&mut self, child: NodeId) {
        let Some(old_parent) = self.taffy.parent(child) else {
            return;
        };
        log::debug!(
            "布局节点 {child:?} 被重复挂载，先从其旧父节点 {old_parent:?} 摘除，避免 Taffy 树出现双父残留"
        );
        // 直接调 `remove_child` 会在「旧父节点的列表里没有这个子节点」时自身 panic，
        // 这里改成先查位置（`children` 返回克隆，仅这条异常路径上付出分配）。
        if let Ok(siblings) = self.taffy.children(old_parent)
            && let Some(index) = siblings.iter().position(|sibling| *sibling == child)
        {
            let _ = self.taffy.remove_child_at_index(old_parent, index);
        }
    }

    /// 新建一个布局节点并挂上给定子节点。
    ///
    /// 调用点只有两处：槽位首次出现、以及保留关闭时的每帧新分配；两种情况下子节点
    /// 都应当是本帧新建、尚无父节点的节点。挂载前仍统一做一次
    /// [`detach_if_parented`](Self::detach_if_parented)，把「双父残留」从
    /// 「依赖调用方不漏」变成「结构上不可能」。
    fn new_node(&mut self, style: taffy::style::Style, children: &[LayoutId]) -> NodeId {
        for child in children {
            self.detach_if_parented((*child).into());
        }
        taffy_invariant(
            if children.is_empty() {
                self.taffy.new_leaf(style)
            } else {
                self.taffy.new_with_children(
                    style,
                    // This is safe because LayoutId is repr(transparent) to taffy::tree::NodeId.
                    LayoutId::to_taffy_slice(children),
                )
            },
            EXPECT_MESSAGE,
        )
    }

    pub fn request_layout(
        &mut self,
        style: Style,
        rem_size: Pixels,
        scale_factor: f32,
        children: &[LayoutId],
        key: crate::fast::layout_key::LayoutKey,
        retain: bool,
    ) -> LayoutId {
        self.ensure_frame_open();
        let taffy_style = style.to_taffy(rem_size, scale_factor);

        // 保留关闭：旧行为（每帧新分配，帧末整树清空；不跟踪槽位）。
        // 注意 `children_nodes` 在此之后才构造：关闭路径沿用零分配切片。
        if !retain {
            let node = self.new_node(taffy_style, children);
            self.layout_nodes_allocated += 1;
            return LayoutId::from(node);
        }

        let children_nodes: Vec<NodeId> = children.iter().map(|id| NodeId::from(*id)).collect();
        let slot = self.next_slot(key);

        if let Some(retained) = self.retained.get_mut(&slot) {
            let node = retained.node;
            self.claimed_nodes.insert(node);
            let mut clean = true;
            // 样式比对：不写即不脏，Taffy 布局缓存保留（核心收益）。
            if taffy_invariant(self.taffy.style(node), EXPECT_MESSAGE) != &taffy_style {
                taffy_invariant(self.taffy.set_style(node, taffy_style), EXPECT_MESSAGE);
                clean = false;
            }
            if retained.children != children_nodes {
                taffy_invariant(
                    self.taffy.set_children(node, &children_nodes),
                    EXPECT_MESSAGE,
                );
                retained.children = children_nodes;
                clean = false;
            }
            // 之前是测量节点、现在不是：清除上下文（致脏，正确）。
            if retained.has_measure {
                taffy_invariant(self.taffy.set_node_context(node, None), EXPECT_MESSAGE);
                retained.has_measure = false;
                retained.measure_fingerprint = None;
                clean = false;
            }
            if clean {
                self.layout_nodes_reused += 1;
            } else {
                self.layout_nodes_rewritten += 1;
            }
            return LayoutId::from(node);
        }

        let node = self.new_node(taffy_style, children);
        self.claimed_nodes.insert(node);
        self.retained.insert(
            slot,
            RetainedNode {
                node,
                children: children_nodes,
                measure_fingerprint: None,
                has_measure: false,
                measured_state: None,
            },
        );
        self.layout_nodes_allocated += 1;
        LayoutId::from(node)
    }

    pub fn request_measured_layout(
        &mut self,
        style: Style,
        rem_size: Pixels,
        scale_factor: f32,
        fingerprint: Option<u64>,
        text_state: Option<crate::TextLayout>,
        measure: impl FnMut(
            Size<Option<Pixels>>,
            Size<AvailableSpace>,
            &mut Window,
            &mut App,
        ) -> Size<Pixels>
        + 'static,
        key: crate::fast::layout_key::LayoutKey,
        retain: bool,
    ) -> (LayoutId, Option<crate::TextLayout>) {
        self.ensure_frame_open();
        let taffy_style = style.to_taffy(rem_size, scale_factor);

        // 保留关闭：旧行为（每帧新分配，帧末整树清空；不跟踪槽位）。
        if !retain {
            let node = taffy_invariant(
                self.taffy.new_leaf_with_context(
                    taffy_style,
                    NodeContext {
                        measure: StackSafe::new(Box::new(measure)),
                    },
                ),
                EXPECT_MESSAGE,
            );
            self.layout_nodes_allocated += 1;
            return (LayoutId::from(node), None);
        }

        let slot = self.next_slot(key);

        if let Some(retained) = self.retained.get_mut(&slot) {
            let node = retained.node;
            self.claimed_nodes.insert(node);
            // 文本 carry：指纹俱在且相等 → 不碰闭包，节点保持干净，
            // 并把上次测量的文本状态交还调用方（新元素直接持有旧测量）。
            let carried = match (fingerprint, retained.measure_fingerprint) {
                (Some(new), Some(old)) if new == old => retained.measured_state.clone(),
                _ => None,
            };
            let mut clean = carried.is_some();
            if taffy_invariant(self.taffy.style(node), EXPECT_MESSAGE) != &taffy_style {
                taffy_invariant(self.taffy.set_style(node, taffy_style), EXPECT_MESSAGE);
                clean = false;
            }
            if !retained.children.is_empty() {
                taffy_invariant(self.taffy.set_children(node, &[]), EXPECT_MESSAGE);
                retained.children = Vec::new();
                clean = false;
            }
            if carried.is_none() {
                taffy_invariant(
                    self.taffy.set_node_context(
                        node,
                        Some(NodeContext {
                            measure: StackSafe::new(Box::new(measure)),
                        }),
                    ),
                    EXPECT_MESSAGE,
                );
                retained.measure_fingerprint = fingerprint;
                retained.measured_state = text_state;
                retained.has_measure = true;
                clean = false;
            }
            if clean {
                self.layout_nodes_reused += 1;
            } else {
                self.layout_nodes_rewritten += 1;
            }
            return (LayoutId::from(node), carried);
        }

        let node = taffy_invariant(
            self.taffy.new_leaf_with_context(
                taffy_style,
                NodeContext {
                    measure: StackSafe::new(Box::new(measure)),
                },
            ),
            EXPECT_MESSAGE,
        );
        self.claimed_nodes.insert(node);
        self.retained.insert(
            slot,
            RetainedNode {
                node,
                children: Vec::new(),
                measure_fingerprint: fingerprint,
                has_measure: true,
                measured_state: text_state,
            },
        );
        self.layout_nodes_allocated += 1;
        (LayoutId::from(node), None)
    }

    /// 将给定节点样式的任何 `auto` 尺寸视为填充 `size`。
    ///
    /// 这在布局之前应用于窗口根节点，使其行为类似于 Web 上的根元素，
    /// 除非给定显式尺寸，否则会拉伸以填充初始包含块（视口）。显式样式化的
    /// 尺寸会被保留。
    pub fn stretch_auto_size_to_fill(
        &mut self,
        id: LayoutId,
        size: Size<Pixels>,
        scale_factor: f32,
    ) {
        let style = taffy_invariant(self.taffy.style(id.0), EXPECT_MESSAGE);
        let stretch_width = style.size.width.is_auto();
        let stretch_height = style.size.height.is_auto();
        if !stretch_width && !stretch_height {
            return;
        }
        let mut stretched = style.clone();
        if stretch_width {
            stretched.size.width =
                taffy::style::Dimension::length(round_to_device_pixel(size.width.0, scale_factor));
        }
        if stretch_height {
            stretched.size.height =
                taffy::style::Dimension::length(round_to_device_pixel(size.height.0, scale_factor));
        }
        // Retained：样式不变不写，否则每帧致脏根节点、布局缓存全废。
        if stretched != *style {
            taffy_invariant(self.taffy.set_style(id.0, stretched), EXPECT_MESSAGE);
        }
    }

    // Used to understand performance

    #[stacksafe]
    pub fn compute_layout(
        &mut self,
        id: LayoutId,
        available_space: Size<AvailableSpace>,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Leaving this here until we have a better instrumentation approach.
        // println!("Laying out {} children", self.count_all_children(id)?);
        // println!("Max layout depth: {}", self.max_depth(0, id)?);

        // Output the edges (branches) of the tree in Mermaid format for visualization.
        // println!("Edges:");
        // for (a, b) in self.get_edges(id)? {
        // }
        //

        // Taffy 缓存不感知可用空间变化：空间变化而样式不变时仍须致脏，
        // 否则读到旧尺寸下的缓存布局（窗口缩放场景）。
        let space_changed = self
            .last_spaces
            .get(&id)
            .is_none_or(|last| *last != available_space);
        if space_changed {
            taffy_invariant(self.taffy.mark_dirty(id.into()), EXPECT_MESSAGE);
            self.last_spaces.insert(id, available_space);
        }

        if !self.computed_layouts.insert(id) {
            let stack = &mut self.layout_bounds_scratch_space;
            stack.push(id);
            while let Some(id) = stack.pop() {
                self.absolute_layouts.remove(&id);
                stack.extend(
                    taffy_invariant(self.taffy.children(id.into()), EXPECT_MESSAGE)
                        .into_iter()
                        .map(LayoutId::from),
                );
            }
        }

        let scale_factor = window.scale_factor();

        let transform = |v: AvailableSpace| match v {
            AvailableSpace::Definite(pixels) => {
                AvailableSpace::Definite(Pixels(pixels.0 * scale_factor))
            }
            AvailableSpace::MinContent => AvailableSpace::MinContent,
            AvailableSpace::MaxContent => AvailableSpace::MaxContent,
        };
        let available_space = size(
            transform(available_space.width),
            transform(available_space.height),
        );

        taffy_invariant(
            self.taffy.compute_layout_with_measure(
                id.into(),
                available_space.into(),
                |inputs: taffy::tree::LayoutInput,
                 _node_id,
                 node_context: Option<&mut NodeContext>,
                 style: &taffy::style::Style| {
                    taffy::compute_leaf_layout(
                        inputs,
                        style,
                        |_, _| 0.0,
                        |known_dimensions, available_space| {
                            let known_dimensions = Size {
                                width: known_dimensions.width.map(|e| Pixels(e / scale_factor)),
                                height: known_dimensions.height.map(|e| Pixels(e / scale_factor)),
                            };
                            let available_space: Size<AvailableSpace> = available_space.into();
                            let untransform = |ev: AvailableSpace| match ev {
                                AvailableSpace::Definite(pixels) => {
                                    AvailableSpace::Definite(Pixels(pixels.0 / scale_factor))
                                }
                                AvailableSpace::MinContent => AvailableSpace::MinContent,
                                AvailableSpace::MaxContent => AvailableSpace::MaxContent,
                            };
                            let available_space = size(
                                untransform(available_space.width),
                                untransform(available_space.height),
                            );
                            let Some(node_context) = node_context else {
                                return taffy::geometry::Size::default();
                            };
                            let measured_size: Size<Pixels> = (node_context.measure)(
                                known_dimensions,
                                available_space,
                                window,
                                cx,
                            );
                            snap_measured_size_to_device_pixels(measured_size, scale_factor).into()
                        },
                    )
                },
            ),
            EXPECT_MESSAGE,
        );
    }

    // Pixel snapping
    //
    // Painting primitives at non-integer pixel coordinates produces blurry
    // output. Pixel snapping converts layout coordinates into integer
    // device-pixel coordinates so painted edges land exactly on physical
    // pixel boundaries.
    //
    // Non-integer coordinates can arise for several reasons, including:
    //   - flex distribution, percentages, centering, and text measurement
    //     can produce fractional element sizes and positions;
    //   - at fractional scale factors (for example 125% or 150%), integer
    //     logical-pixel values can map to non-integer device-pixel values.
    //
    // We pixel-snap by rounding in device-pixel space, after multiplying
    // by `scale_factor`, so that snapping targets physical pixels. Bounds
    // are divided by `scale_factor` before being returned to RGPUI.
    //
    // Midpoints are rounded toward zero. This is a stylistic choice: a
    // 1-logical-pixel line at 150% scale should render as 1 dp rather than
    // 2 dp.
    //
    // Pixel snapping is done in two phases:
    //
    //  1. Pre-layout metric snapping. Before Taffy computes layout, all
    //     authored absolute lengths are rounded in `to_taffy`. This
    //     includes borders, padding, gaps, and explicit sizes.
    //     Custom-measured leaf nodes have their measured sizes rounded up
    //     to integer device-pixel lengths.
    //
    //  2. Post-layout edge snapping. After Taffy resolves the tree, layout
    //     relationships such as flex shares, grid tracks, percentages, and
    //     centering can produce new fractional edge positions. Boxes now
    //     have edges in absolute coordinates, and snapping must decide
    //     where those edges land on the device-pixel grid.
    //
    // Ideally, post-layout snapping would satisfy:
    //
    //  - Edge closure. Two raw layout edges at the same absolute position
    //    should snap to the same pixel column.
    //  - Translation stability. A component's internal geometry should not
    //    change when it moves to a new absolute position.
    //
    // These goals are in tension because rounding is not associative.
    // The simple local schemes make different tradeoffs:
    //
    //  - Absolute edge rounding gives each window coordinate one answer,
    //    so coincident edges always close globally. But a span's snapped
    //    length is `round(far) - round(near)`, which may change by 1 dp
    //    as its absolute origin moves.
    //
    //  - Parent-relative edge rounding rounds each child inside its
    //    parent's coordinate space. This guarantees translation stability,
    //    but a shared edge reached through different parents can
    //    accumulate different rounding, causing non-closure between
    //    cousins.
    //
    //  - Length rounding rounds each width, height, and thickness
    //    independently and then places boxes from those rounded lengths.
    //    Sizes stay stable under translation, but neighboring boxes derive
    //    their shared boundary from different sources, so closure is not
    //    guaranteed.
    //
    // We apply absolute edge rounding for each element's outer box in
    // post-layout rounding to preserve closure. Border and padding widths
    // are not touched by post-layout rounding; they keep their pre-layout
    // rounded value so that they remain stable under translation.
    //
    // This gives both closure and translation stability in the case that
    // all local metrics are integer device-pixel lengths. Pre-layout
    // rounding covers that in most cases. The exception is metrics
    // resolved by layout relationships, such as percentages. Outer box
    // edges will still close globally, and painted border widths are still
    // snapped independently, but the raw content-box origin can carry a
    // 1dp residual into descendants.

    pub fn layout_bounds(&mut self, id: LayoutId, scale_factor: f32) -> Bounds<Pixels> {
        self.absolute_layout(id, scale_factor).bounds
    }

    /// 返回节点的绝对布局。递归直接拿父节点的 origin，无需像旧实现那样
    /// 先 `layout_bounds(parent)` 再回查一张独立的 origin map（那次回查
    /// 的 `expect` 曾在真实环境里偶发触发）。两张 map 合并为一条缓存后，
    /// 每次 cache miss 少一次查找与一次插入，布局结果保持不变。
    fn absolute_layout(&mut self, id: LayoutId, scale_factor: f32) -> AbsoluteLayout {
        if let Some(layout) = self.absolute_layouts.get(&id) {
            return *layout;
        }

        let layout = taffy_invariant(self.taffy.layout(id.into()), EXPECT_MESSAGE);
        let layout_location = Point::from(layout.location);
        let layout_size = Size::from(layout.size);

        let origin = match self.taffy.parent(id.0) {
            Some(parent_id) => {
                self.absolute_layout(parent_id.into(), scale_factor).origin + layout_location
            }
            None => layout_location,
        };

        let far = origin + Point::from(layout_size);
        let snapped_bounds = Bounds::from_corners(
            origin.map(round_half_toward_zero),
            far.map(round_half_toward_zero),
        );

        let absolute = AbsoluteLayout {
            bounds: (snapped_bounds / scale_factor).map(Pixels),
            origin,
        };
        self.absolute_layouts.insert(id, absolute);
        absolute
    }
}

/// 布局节点的唯一标识符，在向 Taffy 请求布局时生成。
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
#[repr(transparent)]
pub struct LayoutId(NodeId);

impl LayoutId {
    fn to_taffy_slice(node_ids: &[Self]) -> &[taffy::NodeId] {
        // SAFETY: LayoutId is repr(transparent) to taffy::tree::NodeId.
        unsafe { std::mem::transmute::<&[LayoutId], &[taffy::NodeId]>(node_ids) }
    }
}

impl std::hash::Hash for LayoutId {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        u64::from(self.0).hash(state);
    }
}

impl From<NodeId> for LayoutId {
    fn from(node_id: NodeId) -> Self {
        Self(node_id)
    }
}

impl From<LayoutId> for NodeId {
    fn from(layout_id: LayoutId) -> NodeId {
        layout_id.0
    }
}

fn snap_measured_size_to_device_pixels(size: Size<Pixels>, scale_factor: f32) -> Size<f32> {
    size.map(|d| ceil_to_device_pixel(d.0.max(0.0), scale_factor))
}

fn border_widths_to_taffy(
    widths: &Edges<AbsoluteLength>,
    rem_size: Pixels,
    scale_factor: f32,
) -> TaffyRect<taffy::style::LengthPercentage> {
    let snap = |w: &AbsoluteLength| {
        taffy::style::LengthPercentage::length(round_stroke_to_device_pixel(
            w.to_pixels(rem_size).0,
            scale_factor,
        ))
    };
    TaffyRect {
        top: snap(&widths.top),
        right: snap(&widths.right),
        bottom: snap(&widths.bottom),
        left: snap(&widths.left),
    }
}

trait ToTaffy<Output> {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> Output;
}

impl ToTaffy<taffy::style::Style> for Style {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::Style {
        use taffy::style_helpers::{fr, length, minmax, repeat};

        fn to_grid_line(
            placement: &Range<crate::GridPlacement>,
        ) -> taffy::Line<taffy::GridPlacement> {
            taffy::Line {
                start: placement.start.into(),
                end: placement.end.into(),
            }
        }

        fn to_grid_repeat<T: taffy::style::CheapCloneStr>(
            unit: &Option<GridTemplate>,
        ) -> Vec<taffy::GridTemplateComponent<T>> {
            unit.map(|template| {
                match template.min_size {
                    // grid-template-*: repeat(<number>, minmax(0, 1fr));
                    crate::GridTemplateMinSize::Zero => {
                        vec![repeat(
                            template.repeat,
                            vec![minmax(length(0.0_f32), fr(1.0_f32))],
                        )]
                    }
                    // grid-template-*: repeat(<number>, minmax(min-content, 1fr));
                    crate::GridTemplateMinSize::MinContent => {
                        vec![repeat(
                            template.repeat,
                            vec![minmax(min_content(), fr(1.0_f32))],
                        )]
                    }
                    // grid-template-*: repeat(<number>, minmax(0, max-content))
                    crate::GridTemplateMinSize::MaxContent => {
                        vec![repeat(
                            template.repeat,
                            vec![minmax(length(0.0_f32), max_content())],
                        )]
                    }
                }
            })
            .unwrap_or_default()
        }

        let mut taffy_style = taffy::style::Style {
            display: self.display.into(),
            overflow: self.overflow.into(),
            scrollbar_width: self.scrollbar_width.to_taffy(rem_size, scale_factor),
            position: self.position.into(),
            inset: self.inset.to_taffy(rem_size, scale_factor),
            size: self.size.to_taffy(rem_size, scale_factor),
            min_size: self.min_size.to_taffy(rem_size, scale_factor),
            max_size: self.max_size.to_taffy(rem_size, scale_factor),
            aspect_ratio: self.aspect_ratio,
            margin: self.margin.to_taffy(rem_size, scale_factor),
            padding: self.padding.to_taffy(rem_size, scale_factor),
            border: border_widths_to_taffy(&self.border_widths, rem_size, scale_factor),
            align_items: self
                .align_items
                .map(Into::into)
                .unwrap_or(taffy::style::AlignItems::NORMAL),
            align_self: self.align_self.map(Into::into),
            align_content: self
                .align_content
                .map(Into::into)
                .unwrap_or(taffy::style::AlignContent::NORMAL),
            justify_content: self
                .justify_content
                .map(Into::into)
                .unwrap_or(taffy::style::AlignContent::NORMAL),
            gap: self.gap.to_taffy(rem_size, scale_factor),
            flex_direction: self.flex_direction.into(),
            flex_wrap: self.flex_wrap.into(),
            flex_basis: self.flex_basis.to_taffy(rem_size, scale_factor),
            flex_grow: self.flex_grow,
            flex_shrink: self.flex_shrink,
            grid_template_rows: to_grid_repeat(&self.grid_rows),
            grid_template_columns: to_grid_repeat(&self.grid_cols),
            grid_row: self
                .grid_location
                .as_ref()
                .map(|location| to_grid_line(&location.row))
                .unwrap_or_default(),
            grid_column: self
                .grid_location
                .as_ref()
                .map(|location| to_grid_line(&location.column))
                .unwrap_or_default(),
            ..Default::default()
        };
        // TUI 终端按整字符格落格：亚格 margin/padding/gap 既无法表达间距，
        // 又会把元素推离格边界，令本应占一格的悬停高亮跨两格盖住相邻控件。
        // 统一量化到最近整格，桌面端（未注入 cell 尺寸）完全不受影响。
        if let Some((cell_w, cell_h)) = crate::tui_cell_size() {
            use taffy::style::{
                ExpandedLengthPercentage as ELP, ExpandedLengthPercentageAuto as ELPA,
            };
            let cw = cell_w as f32;
            let ch = cell_h as f32;
            let snap_lp = |v: taffy::style::LengthPercentage, cell: f32| {
                if let ELP::Length(px) = v.expand() {
                    taffy::style::LengthPercentage::length((px / cell).round() * cell)
                } else {
                    v
                }
            };
            let snap_lpa = |v: taffy::style::LengthPercentageAuto, cell: f32| {
                if let ELPA::Length(px) = v.expand() {
                    taffy::style::LengthPercentageAuto::length((px / cell).round() * cell)
                } else {
                    v
                }
            };
            taffy_style.margin.top = snap_lpa(taffy_style.margin.top, ch);
            taffy_style.margin.bottom = snap_lpa(taffy_style.margin.bottom, ch);
            taffy_style.margin.left = snap_lpa(taffy_style.margin.left, cw);
            taffy_style.margin.right = snap_lpa(taffy_style.margin.right, cw);
            taffy_style.padding.top = snap_lp(taffy_style.padding.top, ch);
            taffy_style.padding.bottom = snap_lp(taffy_style.padding.bottom, ch);
            taffy_style.padding.left = snap_lp(taffy_style.padding.left, cw);
            taffy_style.padding.right = snap_lp(taffy_style.padding.right, cw);
            taffy_style.gap.width = snap_lp(taffy_style.gap.width, cw);
            taffy_style.gap.height = snap_lp(taffy_style.gap.height, ch);
            // 亚格边框（典型 1px/2px）会被字符层吸附成一整格，压住同一格里的文字
            // （菜单顶框与首行文字重叠、分隔线与「保存」重叠）；TUI 下只保留整格边框。
            taffy_style.border.top = snap_lp(taffy_style.border.top, ch);
            taffy_style.border.bottom = snap_lp(taffy_style.border.bottom, ch);
            taffy_style.border.left = snap_lp(taffy_style.border.left, cw);
            taffy_style.border.right = snap_lp(taffy_style.border.right, cw);
        }
        taffy_style
    }
}

impl ToTaffy<f32> for AbsoluteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> f32 {
        round_to_device_pixel(self.to_pixels(rem_size).0, scale_factor)
    }
}

impl ToTaffy<taffy::style::LengthPercentageAuto> for Length {
    fn to_taffy(
        &self,
        rem_size: Pixels,
        scale_factor: f32,
    ) -> taffy::prelude::LengthPercentageAuto {
        match self {
            Length::Definite(length) => length.to_taffy(rem_size, scale_factor),
            Length::Auto => taffy::prelude::LengthPercentageAuto::auto(),
        }
    }
}

impl ToTaffy<taffy::style::Dimension> for Length {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::prelude::Dimension {
        match self {
            Length::Definite(length) => length.to_taffy(rem_size, scale_factor),
            Length::Auto => taffy::prelude::Dimension::auto(),
        }
    }
}

impl ToTaffy<taffy::style::LengthPercentage> for DefiniteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::LengthPercentage {
        match self {
            DefiniteLength::Absolute(length) => length.to_taffy(rem_size, scale_factor),
            DefiniteLength::Fraction(fraction) => {
                taffy::style::LengthPercentage::percent(*fraction)
            }
        }
    }
}

impl ToTaffy<taffy::style::LengthPercentageAuto> for DefiniteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::LengthPercentageAuto {
        match self {
            DefiniteLength::Absolute(length) => length.to_taffy(rem_size, scale_factor),
            DefiniteLength::Fraction(fraction) => {
                taffy::style::LengthPercentageAuto::percent(*fraction)
            }
        }
    }
}

impl ToTaffy<taffy::style::Dimension> for DefiniteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::Dimension {
        match self {
            DefiniteLength::Absolute(length) => length.to_taffy(rem_size, scale_factor),
            DefiniteLength::Fraction(fraction) => taffy::style::Dimension::percent(*fraction),
        }
    }
}

impl ToTaffy<taffy::style::LengthPercentage> for AbsoluteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::LengthPercentage {
        taffy::style::LengthPercentage::length(self.to_taffy(rem_size, scale_factor))
    }
}

impl ToTaffy<taffy::style::LengthPercentageAuto> for AbsoluteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::LengthPercentageAuto {
        taffy::style::LengthPercentageAuto::length(self.to_taffy(rem_size, scale_factor))
    }
}

impl ToTaffy<taffy::style::Dimension> for AbsoluteLength {
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> taffy::style::Dimension {
        taffy::style::Dimension::length(self.to_taffy(rem_size, scale_factor))
    }
}

impl<T, T2> From<TaffyPoint<T>> for Point<T2>
where
    T: Into<T2>,
    T2: Clone + Debug + Default + PartialEq,
{
    fn from(point: TaffyPoint<T>) -> Point<T2> {
        Point {
            x: point.x.into(),
            y: point.y.into(),
        }
    }
}

impl<T, T2> From<Point<T>> for TaffyPoint<T2>
where
    T: Into<T2> + Clone + Debug + Default + PartialEq,
{
    fn from(val: Point<T>) -> Self {
        TaffyPoint {
            x: val.x.into(),
            y: val.y.into(),
        }
    }
}

impl<T, U> ToTaffy<TaffySize<U>> for Size<T>
where
    T: ToTaffy<U> + Clone + Debug + Default + PartialEq,
{
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> TaffySize<U> {
        TaffySize {
            width: self.width.to_taffy(rem_size, scale_factor),
            height: self.height.to_taffy(rem_size, scale_factor),
        }
    }
}

impl<T, U> ToTaffy<TaffyRect<U>> for Edges<T>
where
    T: ToTaffy<U> + Clone + Debug + Default + PartialEq,
{
    fn to_taffy(&self, rem_size: Pixels, scale_factor: f32) -> TaffyRect<U> {
        TaffyRect {
            top: self.top.to_taffy(rem_size, scale_factor),
            right: self.right.to_taffy(rem_size, scale_factor),
            bottom: self.bottom.to_taffy(rem_size, scale_factor),
            left: self.left.to_taffy(rem_size, scale_factor),
        }
    }
}

impl<T, U> From<TaffySize<T>> for Size<U>
where
    T: Into<U>,
    U: Clone + Debug + Default + PartialEq,
{
    fn from(taffy_size: TaffySize<T>) -> Self {
        Size {
            width: taffy_size.width.into(),
            height: taffy_size.height.into(),
        }
    }
}

impl<T, U> From<Size<T>> for TaffySize<U>
where
    T: Into<U> + Clone + Debug + Default + PartialEq,
{
    fn from(size: Size<T>) -> Self {
        TaffySize {
            width: size.width.into(),
            height: size.height.into(),
        }
    }
}

/// 元素可用于布局的空间
#[derive(Copy, Clone, Default, Debug, Eq, PartialEq)]
pub enum AvailableSpace {
    /// 可用空间量是指定的像素数
    Definite(Pixels),
    /// 可用空间量是无限的，节点应在最小内容约束下布局
    #[default]
    MinContent,
    /// 可用空间量是无限的，节点应在最大内容约束下布局
    MaxContent,
}

impl AvailableSpace {
    /// 返回宽度和高度都设置为 `AvailableSpace::MinContent` 的 `Size`。
    ///
    /// 当您想为两个维度创建具有最小内容约束的 `Size` 时，此函数很有用。
    ///
    /// # 示例
    ///
    /// ```
    /// use rgpui::AvailableSpace;
    /// let min_content_size = AvailableSpace::min_size();
    /// assert_eq!(min_content_size.width, AvailableSpace::MinContent);
    /// assert_eq!(min_content_size.height, AvailableSpace::MinContent);
    /// ```
    pub const fn min_size() -> Size<Self> {
        Size {
            width: Self::MinContent,
            height: Self::MinContent,
        }
    }
}

impl From<AvailableSpace> for TaffyAvailableSpace {
    fn from(space: AvailableSpace) -> TaffyAvailableSpace {
        match space {
            AvailableSpace::Definite(Pixels(value)) => TaffyAvailableSpace::Definite(value),
            AvailableSpace::MinContent => TaffyAvailableSpace::MinContent,
            AvailableSpace::MaxContent => TaffyAvailableSpace::MaxContent,
        }
    }
}

impl From<TaffyAvailableSpace> for AvailableSpace {
    fn from(space: TaffyAvailableSpace) -> AvailableSpace {
        match space {
            TaffyAvailableSpace::Definite(value) => AvailableSpace::Definite(Pixels(value)),
            TaffyAvailableSpace::MinContent => AvailableSpace::MinContent,
            TaffyAvailableSpace::MaxContent => AvailableSpace::MaxContent,
        }
    }
}

impl From<Pixels> for AvailableSpace {
    fn from(pixels: Pixels) -> Self {
        AvailableSpace::Definite(pixels)
    }
}

impl From<Size<Pixels>> for Size<AvailableSpace> {
    fn from(size: Size<Pixels>) -> Self {
        Size {
            width: AvailableSpace::Definite(size.width),
            height: AvailableSpace::Definite(size.height),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 请求一帧：同一条「父 → 子」路径出现两次（模拟同帧两处元素共享 `ElementId`），
    /// 两次各带自己的子节点，返回 `(父A, 子A, 父B, 子B)`。
    fn request_duplicated_frame(
        engine: &mut TaffyLayoutEngine,
        keys: &mut crate::fast::layout_key::WindowLayout,
        style: &Style,
    ) -> (LayoutId, LayoutId, LayoutId, LayoutId) {
        let mut occurrence =
            |engine: &mut TaffyLayoutEngine, keys: &mut crate::fast::layout_key::WindowLayout| {
                let parent_key = keys.begin_node(None);
                let child_key = keys.begin_node(None);
                let child =
                    engine.request_layout(style.clone(), Pixels(16.0), 1.0, &[], child_key, true);
                keys.end_node();
                let parent = engine.request_layout(
                    style.clone(),
                    Pixels(16.0),
                    1.0,
                    &[child],
                    parent_key,
                    true,
                );
                keys.end_node();
                (parent, child)
            };
        let (parent_a, child_a) = occurrence(engine, keys);
        let (parent_b, child_b) = occurrence(engine, keys);
        (parent_a, child_a, parent_b, child_b)
    }

    /// 同键重复请求必须各占一个槽位：节点不复用、子节点不共享、且都跨帧保留。
    ///
    /// 回归 1.4 的保留式布局缺陷。旧实现把同键的第二次请求做成「临时节点」：它与
    /// 第一次共享子节点时，`new_with_children` 只把子节点的 parent 指针改指到临时节点，
    /// 第一次的父节点 `children` 列表里仍留着这个子节点，帧末删临时节点又把子节点清成
    /// 无父（`layout_bounds` 随即把它当成根节点、子树整体错位），再往后清理父节点就在
    /// taffy 的 `parents[child] = None` 处索引到失效键而 panic（`invalid SlotMap key used`）。
    #[test]
    fn duplicated_layout_key_uses_its_own_slot() {
        let mut engine = TaffyLayoutEngine::new();
        let mut keys = crate::fast::layout_key::WindowLayout::new();
        let style = Style::default();

        // 帧 1：一条「父 → 子」路径，全部新分配。
        engine.begin_frame();
        let parent_key = keys.begin_node(None);
        let child_key = keys.begin_node(None);
        let child = engine.request_layout(style.clone(), Pixels(16.0), 1.0, &[], child_key, true);
        keys.end_node();
        let parent =
            engine.request_layout(style.clone(), Pixels(16.0), 1.0, &[child], parent_key, true);
        keys.end_node();
        let first = engine.end_frame(true);
        assert_eq!(first.allocated, 2);
        assert_eq!(engine.taffy.parent(child.into()), Some(parent.into()));

        // 帧 2：同一条路径出现两次（两处元素共享同一个 `ElementId`）。
        engine.begin_frame();
        keys.begin_frame();
        let (parent_a, child_a, parent_b, child_b) =
            request_duplicated_frame(&mut engine, &mut keys, &style);
        let second = engine.end_frame(true);

        assert_eq!(second.reused_clean, 2, "第一次出现应命中上帧槽位");
        assert_eq!(second.allocated, 2, "第二次出现应新开槽位");
        assert_eq!(second.rewritten, 0);
        assert_eq!(parent_a, parent);
        assert_eq!(child_a, child);
        assert_ne!(parent_b, parent_a, "同键两次请求必须是两个节点");
        assert_ne!(child_b, child_a, "同键两次请求必须是两个节点");
        // 子节点的父指针必须仍指向自己的父节点 —— 错位的根因就在这里。
        assert_eq!(engine.taffy.parent(child_a.into()), Some(parent_a.into()));
        assert_eq!(engine.taffy.parent(child_b.into()), Some(parent_b.into()));
        // 两次请求的节点都要活到帧末：旧实现的第二次是临时节点，这里只会剩 2 个。
        assert_eq!(engine.taffy.total_node_count(), 4);

        // 帧 3：同样的重复结构再现，四个槽位全部无写入复用（旧实现每帧重开并丢弃两个节点）。
        engine.begin_frame();
        keys.begin_frame();
        let _ = request_duplicated_frame(&mut engine, &mut keys, &style);
        let third = engine.end_frame(true);
        assert_eq!(third.reused_clean, 4);
        assert_eq!(third.allocated, 0);
        assert_eq!(third.rewritten, 0);

        // 帧 4：整条路径消失，四个节点按先子后父清理，不得 panic。
        engine.begin_frame();
        keys.begin_frame();
        let swept = engine.end_frame(true);
        assert_eq!(swept.reused_clean, 0);
        assert!(engine.retained.is_empty());
        assert_eq!(engine.taffy.total_node_count(), 0);
    }

    #[test]
    fn border_widths_to_taffy_use_stroke_snapping() {
        let border_widths = Edges {
            top: Pixels(0.0).into(),
            right: Pixels(0.4).into(),
            bottom: Pixels(0.5).into(),
            left: Pixels(1.6).into(),
        };
        let taffy_border = border_widths_to_taffy(&border_widths, Pixels(16.0), 1.0);

        assert_eq!(
            taffy_border.top,
            taffy::style::LengthPercentage::length(0.0)
        );
        assert_eq!(
            taffy_border.right,
            taffy::style::LengthPercentage::length(1.0)
        );
        assert_eq!(
            taffy_border.bottom,
            taffy::style::LengthPercentage::length(1.0)
        );
        assert_eq!(
            taffy_border.left,
            taffy::style::LengthPercentage::length(2.0)
        );
    }
}
