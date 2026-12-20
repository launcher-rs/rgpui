//! 视图系统 —— 提供 AnyView、ViewContext 等核心视图抽象与渲染管线。

/// 内部不变量：值为 `None` 说明前提被破坏（视图类型不符、元素缺失等），必须立刻暴露。
///
/// 统一走这里而不是散落的 `unwrap`：语义与原先一致（同样 panic），但把「这是不变量
/// 断言」的意图写进调用点，模块级 `deny` 仍能拦住随手写的 unwrap。
#[inline]
#[allow(clippy::panic)] // 不变量断言：前提被破坏必须立刻暴露
fn invariant<T>(value: Option<T>, message: &str) -> T {
    match value {
        Some(value) => value,
        None => panic!("{message}"),
    }
}

/// 内部不变量：结果为 `Err` 说明前提被破坏（类型 downcast 失败等），必须立刻暴露。
#[inline]
#[allow(clippy::panic)] // 不变量断言：前提被破坏必须立刻暴露
fn invariant_result<T, E>(result: Result<T, E>, message: &str) -> T {
    match result {
        Ok(value) => value,
        Err(_) => panic!("{message}"),
    }
}

use crate::collections::FxHashSet;
use crate::refineable::Refineable;
use crate::{
    AnyElement, AnyEntity, AnyWeakEntity, App, Bounds, ContentMask, Context, Element, ElementId,
    Entity, EntityId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, PaintIndex,
    Pixels, PrepaintStateIndex, Render, RenderOnce, Style, StyleRefinement, TextStyle, WeakEntity,
};
use crate::{Empty, Window};
use anyhow::Result;
use std::mem;
use std::{any::TypeId, fmt, ops::Range};

/// 可向下转型为特定 `Entity<V>` 的动态类型视图句柄。
///
/// 这是 [`ViewElement`] 的类型擦除对应物：它持有一个实体及其渲染函数指针，
/// 本身也是一个 [`View`]，因此将其作为元素嵌入时会经过与任何其他视图相同的
/// [`ViewElement`] 机制。
#[derive(Clone, Debug)]
pub struct AnyView {
    entity: AnyEntity,
    render: fn(&AnyView, &mut Window, &mut App) -> AnyElement,
}

impl<V: Render> From<Entity<V>> for AnyView {
    fn from(value: Entity<V>) -> Self {
        AnyView {
            entity: value.into_any(),
            render: any_view::render::<V>,
        }
    }
}

impl AnyView {
    /// 将此视图嵌入为使用 `style` 布局的缓存 [`ViewElement`]。
    ///
    /// 渲染的子树将从上一帧回收，除非自渲染以来在支撑实体上调用了
    /// [Context::notify]（或调用了 [Window::refresh]，它会忽略缓存）。
    pub fn cached(self, style: StyleRefinement) -> ViewElement<AnyView> {
        ViewElement::new(self).cached(style)
    }

    /// 转换为弱句柄。
    pub fn downgrade(&self) -> AnyWeakView {
        AnyWeakView {
            entity: self.entity.downgrade(),
            render: self.render,
        }
    }

    /// 转换为特定类型的 [Entity]。
    /// 如果此句柄不包含指定类型的视图，则在 `Err` 变体中返回自身。
    pub fn downcast<T: 'static>(self) -> Result<Entity<T>, Self> {
        match self.entity.downcast() {
            Ok(entity) => Ok(entity),
            Err(entity) => Err(Self {
                entity,
                render: self.render,
            }),
        }
    }

    /// 获取底层视图的 [TypeId]。
    pub fn entity_type(&self) -> TypeId {
        self.entity.entity_type
    }

    /// 此视图的 [`EntityId`]。
    pub fn entity_id(&self) -> EntityId {
        self.entity.entity_id()
    }
}

impl PartialEq for AnyView {
    fn eq(&self, other: &Self) -> bool {
        self.entity == other.entity
    }
}

impl Eq for AnyView {}

/// `AnyView` 是 [`View`] 的类型擦除版本：其 `render` 是函数指针而非具体类型，
/// 但它通过 [`ViewElement`] 与任何其他视图一样参与响应式图。
impl View for AnyView {
    fn entity_id(&self) -> Option<EntityId> {
        Some(self.entity.entity_id())
    }

    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // 注意：这里**不能**挂热更新边界。
        //
        // 补丁 so 里也有一份 `AnyView::render`，而 `AnyView` 的 `render` 字段是
        // **主镜像里那个函数指针**。一旦把这一层交给跳板表，执行流就整体进了补丁 so，
        // so 里再往下走时拿着主镜像的指针一跳，又回到旧代码——「补丁装载成功、
        // 界面一动不动」正是这么来的。
        //
        // 边界下沉到 [`any_view::render`] 里，只包住「用户 render 函数体」这一次调用：
        // 树构建、实体更新仍然跑在主镜像里，只有被改的那段函数体来自补丁。
        (self.render)(&self, window, cx)
    }
}

impl<V: 'static + Render> IntoElement for Entity<V> {
    type Element = ViewElement<Entity<V>>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

impl IntoElement for AnyView {
    type Element = ViewElement<AnyView>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

/// 弱引用的动态类型视图句柄。
pub struct AnyWeakView {
    entity: AnyWeakEntity,
    render: fn(&AnyView, &mut Window, &mut App) -> AnyElement,
}

impl AnyWeakView {
    /// 如果视图仍然存活，升级为强引用 `AnyView` 句柄。
    pub fn upgrade(&self) -> Option<AnyView> {
        let entity = self.entity.upgrade()?;
        Some(AnyView {
            entity,
            render: self.render,
        })
    }
}

impl<V: 'static + Render> From<WeakEntity<V>> for AnyWeakView {
    fn from(view: WeakEntity<V>) -> Self {
        AnyWeakView {
            entity: view.into(),
            render: any_view::render::<V>,
        }
    }
}

impl PartialEq for AnyWeakView {
    fn eq(&self, other: &Self) -> bool {
        self.entity == other.entity
    }
}

impl std::fmt::Debug for AnyWeakView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnyWeakView")
            .field("entity_id", &self.entity.entity_id)
            .finish_non_exhaustive()
    }
}

/// 修复补丁 dylib 里的 `__chkstk` 调用跳板（仅 Windows + 热更新）。
///
/// ## 根因
///
/// dx/subsecond 生成的增量 dylib 把所有跨镜像调用写成
/// `movabs rax, <绝对地址>; jmp rax` 跳板。这些跳板的 8 字节立即数
/// **不在 PE 的 `.reloc` 重定位表里**（实测 708 个跳板，0 个被覆盖），
/// `apply_patch` 只平移 `JumpTable::map` 里的地址，管不到它们。
///
/// 更要命的是这个跳板**先占用 `rax` 再跳转**。而 Windows x64 上栈帧超过 4KB 的
/// 函数序言是 `push rbp; mov eax, <帧大小>; call __chkstk; sub rsp, rax`——
/// `__chkstk` 的入参就在 `rax` 里。于是它收到的是一个函数地址（`0x7ff7...`），
/// 一路探测踩爆栈的 guard page。实测跳板地址完全正确也照样崩：问题不是地址，
/// 是寄存器被吃掉了。
///
/// - 栈帧 > 4KB：序言调用 `__chkstk`，必崩；
/// - 栈帧 < 4KB：序言只 `sub rsp, imm`，不探测，正常跑。
///
/// ## 修复方式
///
/// 扫 dylib `.text` 里 `mov eax, <帧大小>; call <thunk>` 形态的栈探测点，把 thunk
/// 原地改写成**不触碰任何通用寄存器**的内存间接跳转
/// `ff 25 02 00 00 00`（`jmp qword ptr [rip+2]`），原立即数原样保留在其后作为
/// 数据槽。必须在 `apply_patch` 之后、下一次 `render` 之前调用。
///
/// 返回改写的跳板数；无法修复时返回 0（调用方不应视为致命错误）。
#[cfg(all(feature = "hot-reload", debug_assertions, target_os = "windows"))]
pub(crate) fn repair_stack_probe_thunks() -> usize {
    use core::ffi::c_void;
    use core::mem::size_of;
    use std::collections::HashMap;
    use windows::Win32::System::Memory::{
        MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, VirtualProtect,
        VirtualQuery,
    };

    unsafe fn query(addr: usize) -> Option<MEMORY_BASIC_INFORMATION> {
        if addr < 0x10000 {
            return None;
        }
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `VirtualQuery` 接受任意地址查询，不要求地址已映射；`info` 是有效栈变量，
        // 缓冲区大小与 `MEMORY_BASIC_INFORMATION` 一致；失败时返回 0。
        let written = unsafe {
            VirtualQuery(
                Some(addr as *const c_void),
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        (written != 0).then_some(info)
    }

    // SAFETY: 仅在热重载已连接、跳转表已由 subsecond 安装后调用；返回值已判空。
    let Some(table) = (unsafe { subsecond::get_jump_table() }) else {
        return 0;
    };

    // 宿主镜像基址：`aslr_reference` 是本进程 `main` 的地址。
    // SAFETY: `aslr_reference` 是本进程 `main` 的地址，作为查询地址合法（`query` 自身也做下限检查）。
    let host_base =
        unsafe { query(table.aslr_reference as usize) }.map(|info| info.AllocationBase as usize);

    // 补丁 dylib 基址：在 map 的「新地址」里投票，取不属于宿主镜像的那个分配基址。
    let mut votes: HashMap<usize, usize> = HashMap::new();
    for value in table.map.values() {
        // SAFETY: 跳转表里的地址来自 devserver 校验过的补丁映射；`query` 对任意地址安全。
        let Some(info) = (unsafe { query(*value as usize) }) else {
            continue;
        };
        let base = info.AllocationBase as usize;
        if Some(base) != host_base {
            *votes.entry(base).or_insert(0) += 1;
        }
    }
    let Some((base, vote_count)) = votes.into_iter().max_by_key(|(_, count)| *count) else {
        return 0;
    };

    // PE 解析：定位 `.text` 节。
    let mut text = (0usize, 0usize);
    // SAFETY: `base` 来自 `VirtualQuery` 报告的已映射模块分配基址，按 PE 头布局读取
    // DOS 头、NT 头与节表；读取范围都在该模块已提交的映像内（PE 解析前已确认是模块基址）。
    unsafe {
        let dos = base as *const u8;
        let pe_off = *(dos.add(0x3c) as *const u32) as usize;
        let pe = dos.add(pe_off);
        let section_count = *(pe.add(6) as *const u16) as usize;
        let optional_size = *(pe.add(20) as *const u16) as usize;
        let section = pe.add(24 + optional_size);
        for index in 0..section_count {
            let entry = section.add(index * 40);
            let name = std::slice::from_raw_parts(entry, 8);
            if name.starts_with(b".text") {
                let size = *(entry.add(8) as *const u32) as usize;
                let rva = *(entry.add(12) as *const u32) as usize;
                text = (base + rva, size);
            }
        }
    }
    let (text_start, text_size) = text;
    if text_size < 16 {
        eprintln!("[rgpui-hot] 未找到补丁 dylib 的 .text 节");
        return 0;
    }
    // SAFETY: `text_start` / `text_size` 来自 PE 节表，指向已加载模块内 `.text` 节；
    // `text_size >= 16` 已检查，该区间在调用期间保持映射且不再被改写（仅本函数原地打补丁）。
    let code = unsafe { std::slice::from_raw_parts(text_start as *const u8, text_size) };

    // 扫 `mov eax,<frame>`（b8 + imm32）+ `call rel32`，且 call 目标是
    // `48 b8 <imm64> ff e0` 跳板 —— 即 `__chkstk` 调用点。
    // 按**位置**去重：多个调用点共用同一跳板时只记一次，但不同跳板即使
    // 立即数相同也必须各改一次。
    let mut hits: Vec<(usize, u64, u32)> = Vec::new();
    let mut index = 0usize;
    while index + 15 <= code.len() {
        if code[index] == 0xb8 && code[index + 5] == 0xe8 {
            let frame = u32::from_le_bytes([
                code[index + 1],
                code[index + 2],
                code[index + 3],
                code[index + 4],
            ]);
            let rel = i32::from_le_bytes([
                code[index + 6],
                code[index + 7],
                code[index + 8],
                code[index + 9],
            ]) as isize;
            let slot = index as isize + 10 + rel;
            // 改写需要 16 字节（6 字节跳转 + 2 字节填充 + 8 字节数据槽），必须完整落在节内。
            if slot > 0 && (slot as usize) + 16 <= code.len() {
                let slot = slot as usize;
                if code[slot] == 0x48
                    && code[slot + 1] == 0xb8
                    && code[slot + 10] == 0xff
                    && code[slot + 11] == 0xe0
                    && !hits.iter().any(|(existing, _, _)| *existing == slot)
                {
                    let imm = u64::from_le_bytes([
                        code[slot + 2],
                        code[slot + 3],
                        code[slot + 4],
                        code[slot + 5],
                        code[slot + 6],
                        code[slot + 7],
                        code[slot + 8],
                        code[slot + 9],
                    ]);
                    hits.push((slot, imm, frame));
                }
            }
        }
        index += 1;
    }
    if hits.is_empty() {
        return 0;
    }

    let mut old_protect = PAGE_PROTECTION_FLAGS(0);
    // SAFETY: `text_start` / `text_size` 是已映射的 `.text` 节范围，`old_protect` 是有效栈变量；
    // 调用期间映像保持加载，返回的旧保护属性用于结尾恢复。
    let writable = unsafe {
        VirtualProtect(
            text_start as *const c_void,
            text_size,
            PAGE_EXECUTE_READWRITE,
            &mut old_protect,
        )
        .is_ok()
    };
    if !writable {
        eprintln!("[rgpui-hot] 无法改写 dylib .text（VirtualProtect 失败）");
        return 0;
    }
    // 原地把 `movabs rax, <imm64>; jmp rax`（12 字节 + 4 字节对齐填充）改写成：
    //
    //   ff 25 02 00 00 00   jmp qword ptr [rip+2]   ; rip = thunk+6，+2 → thunk+8
    //   00 00               对齐填充
    //   <imm64>             数据槽（原立即数原样保留）
    //
    // 改成内存间接跳转后不触碰任何通用寄存器，`eax` 得以原样传给 `__chkstk`。
    let mut patched = 0usize;
    for (slot, imm, _) in &hits {
        let mut bytes = [0u8; 16];
        bytes[..6].copy_from_slice(&[0xff, 0x25, 0x02, 0x00, 0x00, 0x00]);
        bytes[8..].copy_from_slice(&imm.to_le_bytes());
        // SAFETY: 前面已把 `.text` 设为可读写执行；`slot + 16 <= code.len()` 已检查，
        // 目标范围落在 `.text` 节内，`bytes` 与目标不重叠。
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                (text_start + slot) as *mut u8,
                bytes.len(),
            );
        }
        patched += 1;
    }
    let mut ignored = PAGE_PROTECTION_FLAGS(0);
    // SAFETY: `text_start` / `text_size` 仍指向同一已映射节区，`old_protect` 来自前一次成功调用；
    // 这里恢复原保护属性，返回值可忽略。
    let _ = unsafe {
        VirtualProtect(
            text_start as *const c_void,
            text_size,
            old_protect,
            &mut ignored,
        )
    };
    // x86/x64 的指令缓存与数据缓存一致，改写代码段后不需要额外 flush。

    eprintln!(
        "[rgpui-hot] 栈探测跳板已改写 {patched} 处（dylib_base={base:#x}，映射条目 {vote_count} 条）"
    );
    patched
}

mod any_view {
    use super::{call_render, invariant_result};
    use crate::{AnyElement, AnyView, App, Render, Window};

    pub(crate) fn render<V: 'static + Render>(
        view: &AnyView,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let view = invariant_result(view.clone().downcast::<V>(), "view type must match");
        // Record the view's Render type name so the accessibility debug dump can
        // attribute nodes to the view that produced them.
        #[cfg(debug_assertions)]
        window
            .a11y
            .view_type_names
            .insert(view.entity_id(), std::any::type_name::<V>());
        view.update(cx, |view, cx| call_render(view, window, cx))
    }
}

/// 把「渲染一个有状态实体」收敛成**一个可命名的函数指针签名**，供热更新边界使用。
///
/// [`Render::render`] 返回 `impl IntoElement`（RPITIT），返回类型不可命名，因此没法
/// 直接取成 `fn(..) -> _` 交给 `subsecond::HotFn`。这个中间函数把返回类型固定成
/// [`AnyElement`]，函数指针就能写出来了。
///
/// 关键性质：本函数是**泛型**的，`render_view::<HelloMobile>` 这类实例只在应用
/// crate（tip crate）里单态化——所以它的地址会出现在 `rgpui dev` 生成的跳板表里，
/// 补丁 so 里的新副本再直接调 `Render::render`，解析到同一 dylib 内的新函数体。
#[inline]
fn render_view<V: Render>(this: &mut V, window: &mut Window, cx: &mut Context<V>) -> AnyElement {
    Render::render(this, window, cx).into_any_element()
}

/// 同上，用于无状态组件（[`RenderOnce`]）。
#[inline]
fn render_once_view<T: RenderOnce>(this: T, window: &mut Window, cx: &mut App) -> AnyElement {
    RenderOnce::render(this, window, cx).into_any_element()
}

/// 框架级热更新边界：把**用户 render 函数体**这一次调用交给 subsecond 跳板表。
///
/// 边界必须落在这一层，不能上提到 `AnyView::render` / `ViewElement` 那一层。
/// 原因：补丁 so 里也有一份框架代码，而 `AnyView` 里存的是主镜像的函数指针——
/// 一旦整层被重定向，执行流进了 so，so 再拿着主镜像的指针往下跳，就回到旧代码了
/// （表现为「补丁装载成功、界面一动不动」）。只把叶子函数换掉，树构建与实体更新
/// 仍然跑在主镜像里，状态和指针都不会串。
///
/// 发布构建走 else 分支，直接调用原函数，零额外开销。
#[cfg(all(feature = "hot-reload", debug_assertions))]
#[inline]
fn call_render<V: Render>(this: &mut V, window: &mut Window, cx: &mut Context<V>) -> AnyElement {
    let render: fn(&mut V, &mut Window, &mut Context<V>) -> AnyElement = render_view::<V>;
    trace_hot_boundary::<V>(render as usize);
    subsecond::HotFn::current(render).call((this, window, cx))
}

#[cfg(not(all(feature = "hot-reload", debug_assertions)))]
#[inline]
fn call_render<V: Render>(this: &mut V, window: &mut Window, cx: &mut Context<V>) -> AnyElement {
    render_view(this, window, cx)
}

/// 无状态组件版本的热更新边界，语义同 [`call_render`]。
#[cfg(all(feature = "hot-reload", debug_assertions))]
#[inline]
fn call_render_once<T: RenderOnce>(this: T, window: &mut Window, cx: &mut App) -> AnyElement {
    let render: fn(T, &mut Window, &mut App) -> AnyElement = render_once_view::<T>;
    trace_hot_boundary::<T>(render as usize);
    subsecond::HotFn::current(render).call((this, window, cx))
}

#[cfg(not(all(feature = "hot-reload", debug_assertions)))]
#[inline]
fn call_render_once<T: RenderOnce>(this: T, window: &mut Window, cx: &mut App) -> AnyElement {
    render_once_view(this, window, cx)
}

/// 热更新边界的一次性诊断：把「边界函数地址 → 跳板表目标地址」打一行到 stderr。
///
/// 只在调试构建 + `hot-reload` 下编译，最多打印 [`TRACE_LIMIT`] 行，不会每帧刷屏。
/// 补丁还没到时跳板表是空的，此时查任何地址都会落空——那不代表边界有问题，
/// 所以整段逻辑等表装载之后再启用。
#[cfg(all(feature = "hot-reload", debug_assertions))]
fn trace_hot_boundary<T>(boundary: usize) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    const TRACE_LIMIT: usize = 8;
    static TRACED: AtomicUsize = AtomicUsize::new(0);
    if !crate::hot_reload::jump_table_ready() {
        return;
    }
    if TRACED.fetch_add(1, Ordering::Relaxed) >= TRACE_LIMIT {
        return;
    }
    let name = std::any::type_name::<T>();
    match crate::hot_reload::jump_target(boundary) {
        Some(target) if target == boundary => {
            eprintln!("[rgpui-hot] 边界 {name} 未重定向（{boundary:#x}）：跳板表目标与原文相同")
        }
        Some(target) => {
            eprintln!("[rgpui-hot] 边界 {name} 已重定向：{boundary:#x} → {target:#x}");
        }
        None => {
            eprintln!("[rgpui-hot] 边界 {name} 不在跳板表（{boundary:#x}）：此调用点不会被补丁接管")
        }
    }
}

/// 参与 RGPUI 响应式图的可渲染物 — 这是 [`Render`] 和 [`RenderOnce`] 背后的统一模型。
///
/// 当 `entity_id()` 返回 `Some` 时，该 id 成为视图的标识：它获得一个唯一的
/// 元素 id 空间（因此内部的 `use_state` / `.id(..)` 不会在兄弟节点间冲突），
/// 并且在该实体上执行 `cx.notify()` 只会重新渲染此视图的子树。
/// `None` 的行为类似无状态组件。
///
/// 很少直接实现 `View`。`Entity<T: Render>` 和任何 `T: RenderOnce`
/// 在下面有泛型实现；仅当组件同时需要父级提供的属性*和*用于标识的支撑实体时
/// 才需要手动实现。
pub trait View: 'static + Sized {
    /// 此视图的标识（如果有的话）。视图通常将支撑实体作为字段持有，
    /// 并在此处返回其 [`EntityId`]。
    ///
    /// 该 id 成为此视图的 [`ElementId`]，因此以同一实体为键的两个视图
    /// 不得在元素树中的相同位置渲染（例如作为同一父节点下的子节点）：
    /// 它们的内部元素状态（`use_state`、滚动偏移等）会静默冲突。
    /// 嵌套是可以的 — id 由父路径限定作用域。
    fn entity_id(&self) -> Option<EntityId>;

    /// 将此视图渲染为元素树，消耗 `self`。
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement;
}

/// 无状态组件（`RenderOnce`）是没有标识的 `View`。
impl<T: RenderOnce> View for T {
    fn entity_id(&self) -> Option<EntityId> {
        None
    }

    #[inline]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // 与 `Entity<T>` 同理：无状态组件的 render 函数体也要能被补丁替换。
        call_render_once(self, window, cx)
    }
}

/// 渲染自身的实体（`Render`）是以自身 id 为键的 `View`。
impl<T: Render> View for Entity<T> {
    fn entity_id(&self) -> Option<EntityId> {
        Some(Entity::entity_id(self))
    }

    #[inline]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // 热更新边界在 `call_render` 里（只包住用户的 render 函数体）。
        self.update(cx, |this, cx| call_render(this, window, cx))
    }
}

impl<T: Render> Entity<T> {
    /// 将此实体嵌入为使用 `style` 布局的缓存 [`ViewElement`]。
    ///
    /// 渲染的子树将被复用，直到实体收到通知（或缓存的边界/文本样式更改）。
    /// 缓存需要确定的大小：缓存的视图从 `style` 布局，而*不是*从其内容测量。
    /// 对于非缓存情况，请使用 [`ViewElement::new`]（或 `.child(entity)`）。
    #[track_caller]
    pub fn cached(self, style: StyleRefinement) -> ViewElement<Entity<T>> {
        ViewElement::new(self).cached(style)
    }
}

/// [`View`] 实现的元素类型。包装一个 `View` 并将其挂接到布局、预绘制和绘制中。
/// 通过 [`ViewElement::new`] 构造。
#[doc(hidden)]
pub struct ViewElement<V: View> {
    view: Option<V>,
    entity_id: Option<EntityId>,
    cached_style: Option<StyleRefinement>,
    /// 布局阶段记录的访问集（Retained P2a）：供 prepaint 存入元素状态，复用时重放。
    pending_accessed_entities: Option<FxHashSet<EntityId>>,
    /// 布局阶段记录的依赖快照（Retained P2a）：与 prepaint／paint 期记录合并后存储。
    pending_dependencies: Option<crate::fast::dependencies::DependencySet>,
    #[cfg(debug_assertions)]
    source: &'static core::panic::Location<'static>,
}

impl<V: View> ViewElement<V> {
    /// 将 [`View`] 包装为元素。
    #[track_caller]
    pub fn new(view: V) -> Self {
        let entity_id = view.entity_id();
        ViewElement {
            entity_id,
            cached_style: None,
            view: Some(view),
            pending_accessed_entities: None,
            pending_dependencies: None,
            #[cfg(debug_assertions)]
            source: core::panic::Location::caller(),
        }
    }

    /// 启用此视图渲染子树的缓存，使用 `style` 布局。
    /// 组合器提供布局样式，因为缓存会跳过渲染内容来测量它们。
    ///
    /// 有意设为 crate 私有：缓存仅对实体支撑的视图是健全的，
    /// 其中 [`Context::notify`] 是打破缓存的契约。无状态视图没有这样的契约，
    /// 因此冻结的子树永远无法失效。
    /// 通过 [`Entity::cached`] 或 [`AnyView::cached`] 到达此处，
    /// 它们在构造时就是实体支撑的。
    pub(crate) fn cached(mut self, style: StyleRefinement) -> Self {
        self.cached_style = Some(style);
        self
    }
}

impl<V: View> IntoElement for ViewElement<V> {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

struct ViewElementState {
    prepaint_range: Range<PrepaintStateIndex>,
    paint_range: Range<PaintIndex>,
    cache_key: ViewElementCacheKey,
    accessed_entities: FxHashSet<EntityId>,
    /// 上次绘制记录的依赖快照（Retained P1）：读过的实体／全局变化即旁路复用。
    /// 只会多重建、不会复用过期帧；paint 阶段读取 P2 再纳入。
    dependencies: crate::fast::dependencies::DependencySet,
    /// 记录帧序号（Retained 范围守卫）：复用要求 `frame_seq + 1 == 当前帧`，
    /// 即区间必须来自上一帧；缺席一帧即重建。
    frame_seq: u64,
    /// 记录焦点代际（Retained 焦点守卫）：`focus`/`blur` 即重建，
    /// 保证 `is_focused` 门控的处理器注册与聚焦外观不过期。
    focus_generation: u64,
}

struct ViewElementCacheKey {
    bounds: Bounds<Pixels>,
    content_mask: ContentMask<Pixels>,
    text_style: TextStyle,
}

impl<V: View> Element for ViewElement<V> {
    type RequestLayoutState = Option<AnyElement>;
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        self.entity_id.map(ElementId::View)
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        #[cfg(debug_assertions)]
        return Some(self.source);

        #[cfg(not(debug_assertions))]
        return None;
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        if let Some(entity_id) = self.entity_id {
            // Stateful path: create a reactive boundary.
            window.with_rendered_view(entity_id, |window| {
                // 检查器打开期间禁用视图缓存，保证树/hitbox 完整新鲜；
                // 关闭时零额外开销（条件恒为 false）。
                #[cfg(any(feature = "inspector", debug_assertions))]
                let caching_disabled = window.is_inspector_open();
                #[cfg(not(any(feature = "inspector", debug_assertions)))]
                let caching_disabled = false;
                match self.cached_style.as_ref() {
                    Some(style) if !caching_disabled => {
                        let mut root_style = Style::default();
                        root_style.refine(style);
                        let layout_id = window.request_layout(root_style, None, cx);
                        (layout_id, None)
                    }
                    _ => {
                        // Retained P2a：渲染期同步记录访问集与依赖快照，
                        // 供 prepaint 复用判定与元素状态存储。
                        // 注：曾尝试干净视图跳过 render（P3b），但 render 附带不可判定的
                        // 副作用（定时器泵、keyed-state 生命周期、Rc 簿记），回退为始终渲染；
                        // prepaint／paint 复用与布局保留仍然生效。
                        cx.begin_dependency_recording();
                        let ((element, layout_id), accessed_entities) = cx
                            .detect_accessed_entities(|cx| {
                                let mut element =
                                    invariant(self.view.take(), "view must exist before rendering")
                                        .render(window, cx)
                                        .into_any_element();
                                let layout_id = element.request_layout(window, cx);
                                (element, layout_id)
                            });
                        let dependencies = cx.end_dependency_recording();
                        self.pending_accessed_entities = Some(accessed_entities);
                        self.pending_dependencies = Some(dependencies);
                        (layout_id, Some(element))
                    }
                }
            })
        } else {
            // Stateless path: isolate subtree via type name (no entity identity).
            window.with_id(
                ElementId::Name(std::any::type_name::<V>().into()),
                |window| {
                    let mut element =
                        invariant(self.view.take(), "view must exist before rendering")
                            .render(window, cx)
                            .into_any_element();
                    let layout_id = element.request_layout(window, cx);
                    (layout_id, Some(element))
                },
            )
        }
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if let Some(entity_id) = self.entity_id {
            // Stateful path.
            window.set_view_id(entity_id);
            window.with_rendered_view(entity_id, |window| {
                let prepaint_start = window.prepaint_index();
                window.with_element_state::<ViewElementState, _>(
                    invariant(global_id, "view with an id must have a global element id"),
                    |mut element_state, window| {
                        let content_mask = window.content_mask();
                        let text_style = window.text_style();
                        // 检查器打开时禁用 prepaint 复用，保证树记录完整。
                        // 面板自举期（`inspector` 暂存、`suspended` 置位）同样禁用：
                        // 此时 `is_open` 瞬时为假，不补门会复用过期面板帧。
                        #[cfg(any(feature = "inspector", debug_assertions))]
                        let inspector_reuse_disabled =
                            window.is_inspector_open() || window.inspector_tree_suspended;
                        #[cfg(not(any(feature = "inspector", debug_assertions)))]
                        let inspector_reuse_disabled = false;
                        // DOM 树在 prepaint 阶段收集；复用会整棵跳过该阶段，使后端误删保留子树。
                        #[cfg(feature = "dom-backend")]
                        let dom_reuse_disabled = window.dom_builder_active();
                        #[cfg(not(feature = "dom-backend"))]
                        let dom_reuse_disabled = false;

                        // Retained P2a：干净视图复用上帧输出，
                        // 无论本帧是否渲染（非缓存视图照常渲染，仅输出被丢弃）。
                        if let Some(state) = element_state.as_mut()
                            && state.cache_key.bounds == bounds
                            && state.cache_key.content_mask == content_mask
                            && state.cache_key.text_style == text_style
                            && !window.dirty_views.contains(&entity_id)
                            // 全量重执行门：`refresh()` 语义即要求重跑（滚动偏移等
                            // Rc 状态不经过代际系统，prepaint 期 processor 亦只在
                            // 重建时执行），refresh-draw 不复用。
                            && !window.refreshing
                            // 焦点守卫：`is_focused` 门控的处理器注册只在渲染期发生，
                            // 且 draw 期内 `focus()` 不置 refreshing 旗（见 keyboard
                            // activation 回归）；代际变化即重建。
                            && state.focus_generation == window.focus_generation
                            && !inspector_reuse_disabled
                            && !dom_reuse_disabled
                            // 总开关关闭即全量重建（oracle 对照基线；默认跟随环境变量）。
                            && window.retention_enabled()
                            // 无障碍激活时禁用复用（焦点／树 bookkeeping 在绘制期，跳过即过期）。
                            && !window.a11y.is_active()
                            // 范围守卫：区间必须来自上一帧（缺席一帧即重建）。
                            && state.frame_seq.wrapping_add(1) == window.frame_seq
                            && !state.dependencies.is_stale(
                                &|id| cx.entity_generation(id),
                                &|global_type| cx.global_generation_by_type(global_type),
                            )
                        {
                            // 丢弃本帧渲染产物（布局树本帧末清空，无残留）。
                            let _ = element.take();
                            self.pending_accessed_entities = None;
                            self.pending_dependencies = None;
                            let mut element_state =
                                invariant(element_state, "view element state must exist");
                            window.reuse_prepaint(element_state.prepaint_range.clone());
                            cx.entities
                                .extend_accessed(&element_state.accessed_entities);
                            let prepaint_end = window.prepaint_index();
                            element_state.prepaint_range = prepaint_start..prepaint_end;
                            element_state.frame_seq = window.frame_seq;
                            window.fast_stats.note_view_reused();

                            return (None, element_state);
                        }

                        window.fast_stats.note_view_rebuilt();
                        if let Some(mut element) = element.take() {
                            // 布局阶段已渲染并布局：直接 prepaint，
                            // 并把布局阶段记录与本阶段记录合并后存储。
                            let accessed_entities =
                                self.pending_accessed_entities.take().unwrap_or_default();
                            let mut dependencies =
                                self.pending_dependencies.take().unwrap_or_default();
                            cx.begin_dependency_recording();
                            element.prepaint(window, cx);
                            dependencies.merge(cx.end_dependency_recording());
                            let prepaint_end = window.prepaint_index();
                            let mut element_state =
                                element_state.unwrap_or_else(|| ViewElementState {
                                    accessed_entities: FxHashSet::default(),
                                    dependencies: crate::fast::dependencies::DependencySet::default(
                                    ),
                                    prepaint_range: prepaint_start.clone()..prepaint_end.clone(),
                                    paint_range: PaintIndex::default()..PaintIndex::default(),
                                    cache_key: ViewElementCacheKey {
                                        bounds,
                                        content_mask,
                                        text_style: text_style.clone(),
                                    },
                                    frame_seq: window.frame_seq,
                                    focus_generation: window.focus_generation,
                                });
                            element_state.accessed_entities = accessed_entities;
                            element_state.dependencies = dependencies;
                            element_state.prepaint_range = prepaint_start..prepaint_end;
                            element_state.frame_seq = window.frame_seq;
                            element_state.focus_generation = window.focus_generation;
                            element_state.cache_key = ViewElementCacheKey {
                                bounds,
                                content_mask,
                                text_style,
                            };
                            return (Some(element), element_state);
                        }

                        let refreshing = mem::replace(&mut window.refreshing, true);
                        // Retained P1：绘制前后开关依赖记录。
                        cx.begin_dependency_recording();
                        let (mut element, accessed_entities) = cx.detect_accessed_entities(|cx| {
                            let mut element =
                                invariant(self.view.take(), "view must exist before rendering")
                                    .render(window, cx)
                                    .into_any_element();
                            element.layout_as_root(bounds.size.into(), window, cx);
                            element.prepaint_at(bounds.origin, window, cx);
                            element
                        });
                        let dependencies = cx.end_dependency_recording();

                        let prepaint_end = window.prepaint_index();
                        window.refreshing = refreshing;

                        (
                            Some(element),
                            ViewElementState {
                                accessed_entities,
                                dependencies,
                                prepaint_range: prepaint_start..prepaint_end,
                                paint_range: PaintIndex::default()..PaintIndex::default(),
                                cache_key: ViewElementCacheKey {
                                    bounds,
                                    content_mask,
                                    text_style,
                                },
                                frame_seq: window.frame_seq,
                                focus_generation: window.focus_generation,
                            },
                        )
                    },
                )
            })
        } else {
            // Stateless path: just prepaint the element.
            window.with_id(
                ElementId::Name(std::any::type_name::<V>().into()),
                |window| {
                    invariant(element.as_mut(), "view element must exist").prepaint(window, cx);
                },
            );
            Some(invariant(element.take(), "view element must exist"))
        }
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        element: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(entity_id) = self.entity_id {
            // Stateful path.
            window.with_rendered_view(entity_id, |window| {
                #[cfg(any(feature = "inspector", debug_assertions))]
                let caching_disabled = window.is_inspector_open();
                #[cfg(not(any(feature = "inspector", debug_assertions)))]
                let caching_disabled = false;
                if self.cached_style.is_some() && !caching_disabled {
                    window.with_element_state::<ViewElementState, _>(
                        invariant(global_id, "view with an id must have a global element id"),
                        |element_state, window| {
                            let mut element_state =
                                invariant(element_state, "view element state must exist");

                            let paint_start = window.paint_index();

                            if let Some(element) = element {
                                // 重建：旧绘制区间不重放，先把旧图元占据的像素标脏，
                                // 否则增量重画会在视图缩小/移动处留下残影。
                                window.note_rebuilt_bounds(element_state.paint_range.clone());
                                let refreshing = mem::replace(&mut window.refreshing, true);
                                element.paint(window, cx);
                                window.refreshing = refreshing;
                            } else {
                                window.reuse_paint(element_state.paint_range.clone());
                            }

                            let paint_end = window.paint_index();
                            element_state.paint_range = paint_start..paint_end;

                            ((), element_state)
                        },
                    )
                } else if let Some(mut fresh) = element.take() {
                    // 非缓存视图新鲜绘制：记录 paint 区间并存入元素状态，
                    // 把 paint 期读取并入快照（三阶段记录闭环）。
                    let paint_start = window.paint_index();
                    cx.begin_dependency_recording();
                    fresh.paint(window, cx);
                    let paint_reads = cx.end_dependency_recording();
                    let paint_end = window.paint_index();
                    window.with_element_state::<ViewElementState, _>(
                        invariant(global_id, "view with an id must have a global element id"),
                        |element_state, window| {
                            let mut element_state =
                                invariant(element_state, "view element state must exist");
                            // 重建：旧图元不重放，先标脏旧区间防止增量重画残留。
                            window.note_rebuilt_bounds(element_state.paint_range.clone());
                            element_state.paint_range = paint_start..paint_end;
                            element_state.dependencies.merge(paint_reads);
                            (Some(fresh), element_state)
                        },
                    );
                } else {
                    // prepaint 已复用：重放 paint 区间。
                    window.with_element_state::<ViewElementState, _>(
                        invariant(global_id, "view with an id must have a global element id"),
                        |element_state, window| {
                            let mut element_state =
                                invariant(element_state, "view element state must exist");
                            let paint_start = window.paint_index();
                            window.reuse_paint(element_state.paint_range.clone());
                            let paint_end = window.paint_index();
                            element_state.paint_range = paint_start..paint_end;
                            ((), element_state)
                        },
                    );
                }
            });
        } else {
            // Stateless path: just paint the element.
            window.with_id(
                ElementId::Name(std::any::type_name::<V>().into()),
                |window| {
                    invariant(element.as_mut(), "view element must exist").paint(window, cx);
                },
            );
        }
    }
}

/// 不渲染任何内容的视图
pub struct EmptyView;

impl Render for EmptyView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppContext, ParentElement, SharedString, TestAppContext, div};

    /// 静态探针视图：无实体／全局读取，帧间恒定。
    struct StaticProbe;

    impl Render for StaticProbe {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().child(SharedString::from("static"))
        }
    }

    /// 无变化第二帧复用视图输出（P2a 验收：复用计数增长见证）。
    #[test]
    fn static_view_reused_across_frames() {
        let mut test_app = TestAppContext::single();
        let window = test_app.add_window(|_, _| StaticProbe);
        let any_window = window.into();

        let draw = |test_app: &mut TestAppContext| {
            test_app
                .update_window(any_window, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.fast_stats.snapshot()
                })
                .unwrap()
        };

        let first = draw(&mut test_app);
        assert!(first.views_rebuilt > 0);
        let second = draw(&mut test_app);
        // 静态帧必有复用（窗口创建时可能已绘制过首帧，故不断言绝对值，只看增量）。
        assert!(second.views_reused > first.views_reused);
        // 复用帧不应比重建帧写入更多新图元：脏区只统计本次新写入的场景图元。
        assert!(second.damaged_pixels < first.damaged_pixels.max(1));
    }

    /// DOM 后端每帧需要完整 prepaint 树，局部重绘时不得复用并漏掉保留子树。
    #[cfg(feature = "dom-backend")]
    #[test]
    fn dom_backend_disables_view_reuse() {
        let mut test_app = TestAppContext::single();
        let window = test_app.add_window(|_, _| StaticProbe);
        let any_window = window.into();
        test_app
            .update_window(any_window, |_, window, _| {
                window.dom_builder = Some(crate::DomTreeBuilder::new());
            })
            .unwrap();

        let draw = |test_app: &mut TestAppContext| {
            test_app
                .update_window(any_window, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.fast_stats.snapshot()
                })
                .unwrap()
        };

        let first = draw(&mut test_app);
        let second = draw(&mut test_app);
        assert_eq!(second.views_reused, first.views_reused);
        assert!(second.views_rebuilt > first.views_rebuilt);
    }
}
