//! 热更新编辑守卫的判定核心。
//!
//! # 它回答的问题
//!
//! 「刚才这次保存，dx 会出补丁，还是会重新构建并重启进程？」
//!
//! 热补丁只能替换**函数体**的机器码。改签名、改结构体字段、加新函数、改静态
//! 变量都会改变符号/内存布局，dx 只能重新构建整个应用（进程重启，实体状态
//! 全丢）。实践中这两种结果在终端里长得几乎一样——都要等几秒，都要看日志才
//! 知道——于是很容易把「状态丢了」误判成「热更新坏了」。
//!
//! 这里的做法：把一份源文件解析成「结构指纹」和「内容指纹」两部分——
//!
//! - **结构**（签名、字段、泛型、`impl` 头、`static` 全部内容、`use`/`type`/宏 …）
//! - **内容**（函数体、`const` 的值、`trait` 方法的默认实现）
//!
//! 改前改后按条目名对齐比较：结构没动、只有内容动 ⇒ 可补丁；结构动了 ⇒ 需重启。
//!
//! # 为什么用 syn，而不是自己扫括号
//!
//! 手写扫描器在 `'{'`、raw string、宏、嵌套 `impl` 这些地方会误判，而误判的代价
//! 正好抵消它存在的意义（守卫一旦误报，用户就不再信它）。`syn` 已经在
//! workspace 依赖里（`rgpui-macros` 用），加这一处不引入新的编译成本。
//!
//! # 有意为之的取舍
//!
//! - `const` 的**值**算内容：`const VERSION: u32 = 6` 改成 7 会被内联进函数体，
//!   实测就是热补丁最可靠的自检方式（`rgpui_ceshi` 一直这么验）。若把它算成结构，
//!   守卫会对这条唯一可靠的验证路径天天误报。
//! - `static` 全部算结构：可变静态的地址/布局一变，补丁后访问的就是旧对象。
//! - 属性（`#[cfg]` 等）算结构：它决定这段代码在不在编译结果里。
//!
//! 判定是**启发式**的，最终以日志里的「热补丁已装载」为准；守卫只负责提前
//! 给出一句人话，不拦任何操作。
//!
//! 原为独立 crate `rgpui-hot-guard`，因唯一消费者就是 `dev serve` / `dev watch`，
//! 已随统一 CLI 收编为 `dev` 的一个内部模块（见 `docs/own-cli.md`）。

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// 条目种类。只用于给人看的中文标签和语气，不影响判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Fn,
    Const,
    Static,
    Struct,
    Enum,
    Union,
    Trait,
    Impl,
    Mod,
    Type,
    Use,
    Macro,
    Other,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Fn => "函数",
            Kind::Const => "常量",
            Kind::Static => "静态变量",
            Kind::Struct => "结构体",
            Kind::Enum => "枚举",
            Kind::Union => "union",
            Kind::Trait => "trait",
            Kind::Impl => "impl",
            Kind::Mod => "mod",
            Kind::Type => "类型别名",
            Kind::Use => "use",
            Kind::Macro => "宏",
            Kind::Other => "条目",
        }
    }

    /// 结构变了以后，用哪个动词提示更准确。
    pub fn structure_verb(self) -> &'static str {
        match self {
            Kind::Fn => "改签名",
            Kind::Const => "改常量名/类型",
            Kind::Static => "改静态变量",
            Kind::Struct | Kind::Enum | Kind::Union => "改字段/变体",
            Kind::Trait => "改 trait",
            Kind::Impl => "改 impl",
            _ => "改结构",
        }
    }
}

/// 一个条目在「结构/内容」两个维度上的指纹。
#[derive(Debug, Clone)]
pub struct Slot {
    /// 条目路径，形如 `HotTest::render`、`mod util -> fn helper`。同时充当对齐用的 key。
    pub path: String,
    pub kind: Kind,
    /// 结构指纹：签名、字段、泛型、属性、静态变量全部内容。
    pub structure: u64,
    /// 内容指纹：函数体、`const` 的值、trait 默认实现。无内容时为 0。
    pub body: u64,
}

impl Slot {
    /// 「函数 render」这种给人看的写法。
    pub fn display(&self) -> String {
        format!("{} {}", self.kind.label(), self.path)
    }
}

/// 一份源文件解析后的条目表。
#[derive(Debug, Clone)]
pub struct Analysis {
    pub slots: BTreeMap<String, Slot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Structure,
}

impl ChangeKind {
    pub fn label(self) -> &'static str {
        match self {
            ChangeKind::Added => "新增",
            ChangeKind::Removed => "删除",
            ChangeKind::Structure => "改动",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Change {
    pub kind: ChangeKind,
    pub slot: Slot,
    /// 给「改动」类变化补充动词，如「改签名」。
    pub verb: &'static str,
}

/// 一次保存的判定结果。
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// 需要重启的变化（新增/删除/结构改动）。
    pub structural: Vec<Change>,
    /// 只改了内容的条目。
    pub bodies: Vec<Slot>,
}

impl Report {
    /// 是否有任何实质改动（编辑器里「保存」但什么都没变时为空）。
    pub fn is_silent(&self) -> bool {
        self.structural.is_empty() && self.bodies.is_empty()
    }

    /// 这次改动是否只能靠重启生效。
    pub fn needs_restart(&self) -> bool {
        !self.structural.is_empty()
    }

    /// 是否应该出热补丁。
    pub fn is_patchable(&self) -> bool {
        self.structural.is_empty() && !self.bodies.is_empty()
    }
}

/// 解析一份 Rust 源码。
///
/// 解析失败是常见情况（编辑器自动保存到一半、代码正写到一半），调用方应当把它
/// 当作「这次跳过判定」，不要当错误报给用户。
pub fn analyze(source: &str) -> Result<Analysis, syn::Error> {
    let file = syn::parse_file(source)?;
    let mut slots = BTreeMap::new();
    collect_items("", &file.items, &mut slots);
    Ok(Analysis { slots })
}

/// 比较同一文件的前后两次解析结果。
pub fn diff(old: &Analysis, new: &Analysis) -> Report {
    let mut report = Report::default();

    for (key, new_slot) in &new.slots {
        match old.slots.get(key) {
            None => report.structural.push(Change {
                kind: ChangeKind::Added,
                slot: new_slot.clone(),
                verb: "新增",
            }),
            Some(old_slot) => {
                if old_slot.structure != new_slot.structure || old_slot.kind != new_slot.kind {
                    report.structural.push(Change {
                        kind: ChangeKind::Structure,
                        slot: new_slot.clone(),
                        verb: new_slot.kind.structure_verb(),
                    });
                } else if old_slot.body != new_slot.body {
                    report.bodies.push(new_slot.clone());
                }
            }
        }
    }

    for (key, old_slot) in &old.slots {
        if !new.slots.contains_key(key) {
            report.structural.push(Change {
                kind: ChangeKind::Removed,
                slot: old_slot.clone(),
                verb: "删除",
            });
        }
    }

    report
}

fn digest(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// 插入一个条目；同名条目（如两个 `use`）追加序号避免互相覆盖。
fn insert(out: &mut BTreeMap<String, Slot>, path: String, kind: Kind, structure: u64, body: u64) {
    let mut key = path.clone();
    let mut nth = 2;
    while out.contains_key(&key) {
        key = format!("{path}#{nth}");
        nth += 1;
    }
    out.insert(
        key.clone(),
        Slot {
            path: key,
            kind,
            structure,
            body,
        },
    );
}

fn collect_items(prefix: &str, items: &[syn::Item], out: &mut BTreeMap<String, Slot>) {
    for item in items {
        collect_item(prefix, item, out);
    }
}

fn collect_item(prefix: &str, item: &syn::Item, out: &mut BTreeMap<String, Slot>) {
    match item {
        syn::Item::Fn(f) => insert(
            out,
            format!("{prefix}{}", f.sig.ident),
            Kind::Fn,
            digest(&format!("{:?}{:?}{:?}", f.attrs, f.vis, f.sig)),
            digest(&format!("{:?}", f.block)),
        ),
        syn::Item::Const(c) => insert(
            out,
            format!("{prefix}{}", c.ident),
            Kind::Const,
            digest(&format!("{:?}{:?}{:?}", c.attrs, c.vis, c.ty)),
            digest(&format!("{:?}", c.expr)),
        ),
        syn::Item::Static(s) => insert(
            out,
            format!("{prefix}{}", s.ident),
            Kind::Static,
            digest(&format!("{s:?}")),
            0,
        ),
        syn::Item::Struct(s) => insert(
            out,
            format!("{prefix}{}", s.ident),
            Kind::Struct,
            digest(&format!(
                "{:?}{:?}{:?}{:?}",
                s.attrs, s.vis, s.generics, s.fields
            )),
            0,
        ),
        syn::Item::Enum(e) => insert(
            out,
            format!("{prefix}{}", e.ident),
            Kind::Enum,
            digest(&format!(
                "{:?}{:?}{:?}{:?}",
                e.attrs, e.vis, e.generics, e.variants
            )),
            0,
        ),
        syn::Item::Union(u) => insert(
            out,
            format!("{prefix}{}", u.ident),
            Kind::Union,
            digest(&format!("{u:?}")),
            0,
        ),
        syn::Item::Trait(t) => {
            insert(
                out,
                format!("{prefix}trait {}", t.ident),
                Kind::Trait,
                digest(&format!("{t:?}")),
                0,
            );
            let inner = format!("{prefix}trait {}::", t.ident);
            for item in &t.items {
                collect_trait_item(&inner, item, out);
            }
        }
        syn::Item::Impl(i) => {
            let self_ty = type_name(&i.self_ty);
            let head = format!(
                "{:?}{:?}{:?}{:?}",
                i.attrs, i.modifiers, i.generics, i.trait_
            );
            insert(
                out,
                format!("{prefix}impl {self_ty}"),
                Kind::Impl,
                digest(&head),
                0,
            );
            // 内部条目按 `HotTest::new` 这样的路径记录，读起来比 `impl <Debug> :: new` 清楚。
            let inner = format!("{prefix}{self_ty}::");
            for item in &i.items {
                collect_impl_item(&inner, item, out);
            }
        }
        syn::Item::Mod(m) => {
            insert(
                out,
                format!("{prefix}mod {}", m.ident),
                Kind::Mod,
                digest(&format!("{:?}{:?}", m.attrs, m.vis)),
                0,
            );
            if let Some((_, items)) = &m.content {
                let inner = format!("{prefix}mod {}::", m.ident);
                collect_items(&inner, items, out);
            }
        }
        syn::Item::Type(t) => insert(
            out,
            format!("{prefix}{}", t.ident),
            Kind::Type,
            digest(&format!("{t:?}")),
            0,
        ),
        syn::Item::Use(u) => insert(
            out,
            format!("{prefix}use"),
            Kind::Use,
            digest(&format!("{:?}{:?}{:?}", u.attrs, u.vis, u.tree)),
            0,
        ),
        syn::Item::Macro(m) => insert(
            out,
            format!("{prefix}macro"),
            Kind::Macro,
            digest(&format!("{m:?}")),
            0,
        ),
        other => insert(
            out,
            format!("{prefix}{}", other_kind_label(other)),
            Kind::Other,
            digest(&format!("{other:?}")),
            0,
        ),
    }
}

fn collect_impl_item(prefix: &str, item: &syn::ImplItem, out: &mut BTreeMap<String, Slot>) {
    match item {
        syn::ImplItem::Fn(f) => insert(
            out,
            format!("{prefix}{}", f.sig.ident),
            Kind::Fn,
            digest(&format!("{:?}{:?}{:?}", f.attrs, f.vis, f.sig)),
            digest(&format!("{:?}", f.block)),
        ),
        syn::ImplItem::Const(c) => insert(
            out,
            format!("{prefix}{}", c.ident),
            Kind::Const,
            digest(&format!("{:?}{:?}{:?}{:?}", c.attrs, c.vis, c.ident, c.ty)),
            digest(&format!("{:?}", c.expr)),
        ),
        other => insert(
            out,
            format!("{prefix}{}", impl_item_label(other)),
            match other {
                syn::ImplItem::Type(_) => Kind::Type,
                _ => Kind::Other,
            },
            digest(&format!("{other:?}")),
            0,
        ),
    }
}

fn collect_trait_item(prefix: &str, item: &syn::TraitItem, out: &mut BTreeMap<String, Slot>) {
    match item {
        syn::TraitItem::Fn(f) => insert(
            out,
            format!("{prefix}{}", f.sig.ident),
            Kind::Fn,
            digest(&format!("{:?}{:?}", f.attrs, f.sig)),
            // 默认实现算内容：改它不影响 trait 的形状。
            digest(&format!("{:?}", f.default)),
        ),
        syn::TraitItem::Const(c) => insert(
            out,
            format!("{prefix}{}", c.ident),
            Kind::Const,
            digest(&format!("{:?}{:?}", c.attrs, c.ty)),
            digest(&format!("{:?}", c.default)),
        ),
        other => insert(
            out,
            format!("{prefix}{}", trait_item_label(other)),
            Kind::Other,
            digest(&format!("{other:?}")),
            0,
        ),
    }
}

/// 把类型写成好读的名字：`Path` 取各段 ident 拼起来，其它类型退回 `type`。
///
/// 不用 `Debug` 的输出：`Type::Path(Path { attrs: [], qself: None, … })` 拼进
/// 「函数 impl …::new」这种提示里完全没法看。
fn type_name(ty: &syn::Type) -> String {
    match ty {
        syn::Type::Path(path) => {
            let mut name = String::new();
            for segment in &path.path.segments {
                if !name.is_empty() {
                    name.push_str("::");
                }
                name.push_str(&segment.ident.to_string());
                // 泛型参数只取第一个，够用且不会太长。
                if let syn::PathArguments::AngleBracketed(args) = &segment.arguments
                    && let Some(first) = args.args.first()
                {
                    name.push('<');
                    match first {
                        syn::GenericArgument::Type(inner) => name.push_str(&type_name(inner)),
                        _ => name.push('…'),
                    }
                    name.push('>');
                }
            }
            if name.is_empty() { "type".into() } else { name }
        }
        syn::Type::Reference(reference) => format!("&{}", type_name(&reference.elem)),
        syn::Type::Slice(slice) => format!("[{}]", type_name(&slice.elem)),
        _ => "type".into(),
    }
}

fn other_kind_label(item: &syn::Item) -> String {
    match item {
        syn::Item::ExternCrate(_) => "extern crate".into(),
        syn::Item::ForeignMod(_) => "extern".into(),
        syn::Item::TraitAlias(_) => "trait alias".into(),
        syn::Item::Macro(_) => "macro".into(),
        _ => "item".into(),
    }
}

fn impl_item_label(item: &syn::ImplItem) -> String {
    match item {
        syn::ImplItem::Type(t) => t.ident.to_string(),
        _ => "item".into(),
    }
}

fn trait_item_label(item: &syn::TraitItem) -> String {
    match item {
        syn::TraitItem::Type(t) => t.ident.to_string(),
        _ => "item".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{ChangeKind, analyze, diff};

    fn verdict(old: &str, new: &str) -> (bool, bool, Vec<String>) {
        let old = analyze(old).expect("旧版本应能解析");
        let new = analyze(new).expect("新版本应能解析");
        let report = diff(&old, &new);
        let structural = report
            .structural
            .iter()
            .map(|change| format!("{} {}", change.kind.label(), change.slot.display()))
            .collect();
        (report.is_patchable(), report.needs_restart(), structural)
    }

    const BASE: &str = r#"
        const VERSION: u32 = 6;
        static TABLE: [u8; 2] = [1, 2];

        struct State {
            count: u32,
            name: String,
        }

        impl State {
            fn new() -> Self { Self { count: 0, name: String::new() } }
            fn render(&self) -> u32 { VERSION + self.count }
        }
    "#;

    /// 改函数体 ⇒ 出补丁。
    #[test]
    fn body_edit_is_patchable() {
        let new = BASE.replace("VERSION + self.count", "VERSION * self.count");
        let (patchable, restart, structural) = verdict(BASE, &new);
        assert!(patchable, "只改函数体应判可补丁");
        assert!(!restart);
        assert!(structural.is_empty(), "不该有结构变化：{structural:?}");
    }

    /// 改 const 的值 ⇒ 出补丁（VERSION 6 改 7 就是官方自检路径）。
    #[test]
    fn const_value_edit_is_patchable() {
        let new = BASE.replace("const VERSION: u32 = 6;", "const VERSION: u32 = 7;");
        let (patchable, restart, _) = verdict(BASE, &new);
        assert!(patchable, "常量值改动应判可补丁（会被内联进函数体）");
        assert!(!restart);
    }

    /// 改结构体字段 ⇒ 需重启。
    #[test]
    fn struct_field_edit_needs_restart() {
        let new = BASE.replace("count: u32,", "count: u32,\n    extra: bool,");
        let (patchable, restart, structural) = verdict(BASE, &new);
        assert!(!patchable);
        assert!(restart);
        assert!(
            structural.iter().any(|s| s.contains("结构体 State")),
            "应指出结构体变了：{structural:?}"
        );
    }

    /// 改函数签名 ⇒ 需重启。
    #[test]
    fn signature_edit_needs_restart() {
        let new = BASE.replace("fn render(&self) -> u32", "fn render(&mut self) -> u64");
        let (patchable, restart, structural) = verdict(BASE, &new);
        assert!(!patchable);
        assert!(restart);
        assert!(
            structural
                .iter()
                .any(|s| s.contains("函数") && s.contains("render")),
            "应指出签名变了：{structural:?}"
        );
    }

    /// 新增函数 ⇒ 需重启（新符号要重新链接）。
    #[test]
    fn added_function_needs_restart() {
        let new = BASE.replace(
            "fn render(&self) -> u32 { VERSION + self.count }",
            "fn render(&self) -> u32 { helper(self.count) }\n    fn helper(x: u32) -> u32 { x }",
        );
        let (patchable, restart, structural) = verdict(BASE, &new);
        assert!(!patchable);
        assert!(restart);
        assert!(
            structural
                .iter()
                .any(|s| s.contains("新增") && s.contains("helper")),
            "应报新增 helper：{structural:?}"
        );
    }

    /// 改静态变量的初值 ⇒ 需重启（内存布局/地址变了）。
    #[test]
    fn static_edit_needs_restart() {
        let new = BASE.replace("[1, 2]", "[1, 3]");
        let (patchable, restart, _) = verdict(BASE, &new);
        assert!(!patchable, "static 改动不该判可补丁");
        assert!(restart);
    }

    /// 只改注释/格式 ⇒ 静默（不打扰用户）。
    #[test]
    fn comment_only_edit_is_silent() {
        let new = BASE.replace("fn new()", "// 构造函数\n            fn new()");
        let old = analyze(BASE).expect("解析");
        let new = analyze(&new).expect("解析");
        let report = diff(&old, &new);
        assert!(report.is_silent(), "只加注释不该提示");
    }

    /// 删除函数 ⇒ 需重启。
    #[test]
    fn removed_function_needs_restart() {
        let new = BASE.replace(
            "fn new() -> Self { Self { count: 0, name: String::new() } }",
            "",
        );
        let (patchable, restart, structural) = verdict(BASE, &new);
        assert!(!patchable);
        assert!(restart);
        assert!(
            structural.iter().any(|s| s.contains("删除")),
            "应报删除：{structural:?}"
        );
    }

    /// 编辑器保存到一半（语法不完整）不应 panic，只返回解析错误。
    #[test]
    fn broken_source_reports_error() {
        assert!(analyze("fn broken( {").is_err());
    }

    /// 结构变化里 kind 必须是 Structure/Added/Removed 之一（防止误用）。
    #[test]
    fn change_kinds_are_meaningful() {
        let old = analyze(BASE).expect("解析");
        let new = analyze(&BASE.replace("count: u32,", "count: u64,")).expect("解析");
        let report = diff(&old, &new);
        assert!(
            report
                .structural
                .iter()
                .all(|c| matches!(c.kind, ChangeKind::Structure))
        );
    }
}
