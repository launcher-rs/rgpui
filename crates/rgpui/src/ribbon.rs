//! Ribbon 功能区 —— 数据驱动的套件风格功能区。
//!
//! 命令项按 **命令 id** 绑定到 [`CommandRegistry`](crate::CommandRegistry)：
//! 标签/描述/快捷键/禁用原因与悬停提示从注册表和 [`CommandStatus`](crate::CommandStatus)
//! 同源读取，点击与按键提示均经 [`App::dispatch_command_ref`](crate::App::dispatch_command_ref)
//! 校验状态后派发。因此同一个功能区既可驱动 UI，也可被快捷键、命令面板、CLI、MCP 复用。
//!
//! ## 结构
//!
//! `Ribbon`（[`RibbonState`] 实体 + 若干 [`RibbonTab`]）
//!  → `RibbonTab`（上下文选项卡可选 + 若干 [`RibbonGroup`]）
//!  → `RibbonGroup`（若干 [`RibbonItem`]）
//!  → [`RibbonItem`]：大按钮 / 小按钮 / 切换按钮 / 下拉按钮 / 分裂按钮 / 库 / 组合框 / 分隔符。
//!
//! 选项卡条右侧带折叠开关（展开态朝上、折叠态朝下）；折叠态下点击选项卡会自动展开
//! 并切换。
//!
//! ## 用法
//!
//! ```ignore
//! use rgpui::ribbon::{Ribbon, RibbonItem, RibbonGroup, RibbonTab, RibbonState};
//!
//! let state = cx.new(RibbonState::new);
//! // 父视图应 observe(state) 以便切换选项卡时重绘。
//!
//! Ribbon::new(&state, vec![
//!     RibbonTab::new("home", "开始").group(
//!         RibbonGroup::new("剪贴板")
//!             .item(RibbonItem::button("app::Paste").label("粘贴").large())
//!             .item(RibbonItem::button("app::Cut").label("剪切"))
//!             .item(RibbonItem::button("app::Copy").label("复制")),
//!     ),
//! ])
//! ```
//!
//! 下拉按钮依赖菜单系统（弹出菜单），应用需调用 [`rgpui::init_all`](crate::init_all)
//! 或 [`rgpui::menu::init`](crate::menu::init) 完成初始化。
//!
//! ## 按键提示（KeyTips）
//!
//! 调用 [`rgpui::init_all`](crate::init_all) 或 [`init`] 后，在功能区获得焦点时按下
//! `Alt` / `F10` 会进入按键提示模式：先显示各选项卡的提示键，选定选项卡后显示其中
//! 命令的提示键，命中即派发命令。提示键可经 [`CommandDescriptor::with_keytip`]
//! (crate::CommandDescriptor::with_keytip) 统一登记，也可在选项卡/按钮上逐个覆盖，
//! 未指定时退化为从标签首个 ASCII 字母派生。
//!
//! ```ignore
//! use rgpui::ribbon::{Ribbon, RibbonGroup, RibbonItem, RibbonState, RibbonTab};
//!
//! let state = cx.new(|cx| RibbonState::new(cx));
//! cx.observe(&state, |_, _, cx| cx.notify()).detach();
//!
//! Ribbon::new(&state, vec![
//!     RibbonTab::new("home", "开始")
//!         .keytip("H")
//!         .group(RibbonGroup::new("剪贴板").item(RibbonItem::button("app::Paste"))),
//! ])
//! ```

use std::rc::Rc;

use crate::keytips::{
    KeyTip, KeyTipMatch, KeyTipScope, derive_keytip, keytip_visible, resolve_key,
};
use crate::menu::{ContextMenuExt as _, PopupMenu};
use crate::util::FluentBuilder as _;
use crate::{
    ActiveTheme as _, AnyView, App, CommandRef, CommandRegistry, Context, DropdownMenu as _,
    Entity, FocusHandle, Hsla, Icon, IconName, InteractiveElement as _, IntoElement, KeyBinding,
    ParentElement, RenderOnce, SharedString, Sizable as _, StatefulInteractiveElement as _, Styled,
    Tooltip, Window, div, h_flex, px, v_flex,
};

actions!(ribbon, [ToggleKeyTips]);

/// 初始化功能区的按键提示快捷键（`Alt` / `F10`）。
///
/// 已包含在 [`rgpui::init_all`](crate::init_all) 中；单独使用功能区时可自行调用。
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("alt", ToggleKeyTips, Some("Ribbon")),
        KeyBinding::new("f10", ToggleKeyTips, Some("Ribbon")),
    ]);
}

/// 功能区状态：当前激活的选项卡索引、折叠态与按键提示状态。
pub struct RibbonState {
    active_tab: usize,
    collapsed: bool,
    keytip_scope: KeyTipScope,
    keytip_pending: String,
    focus_handle: FocusHandle,
    /// 上一次的选项卡 id 序列，用于识别上下文选项卡出现/消失带来的索引变化。
    tab_ids: Vec<SharedString>,
    /// 用户最后激活的常驻选项卡 id；上下文选项卡退出后回落到它。
    pinned_tab_id: Option<SharedString>,
}

impl RibbonState {
    /// 创建状态（默认选中第 0 个选项卡、展开、按键提示未激活）。
    pub fn new(cx: &mut crate::Context<Self>) -> Self {
        Self {
            active_tab: 0,
            collapsed: false,
            keytip_scope: KeyTipScope::Hidden,
            keytip_pending: String::new(),
            focus_handle: cx.focus_handle(),
            tab_ids: Vec::new(),
            pinned_tab_id: None,
        }
    }

    /// 用户最后激活的常驻选项卡 id（不含上下文选项卡）。
    pub fn pinned_tab_id(&self) -> Option<&SharedString> {
        self.pinned_tab_id.as_ref()
    }

    /// 同步当前选项卡列表：上下文选项卡消失或前插时，回落到此前选中的常驻选项卡。
    ///
    /// 由 `Ribbon::render` 调用；只有标签 id 序列或激活项发生变化时才 `cx.notify()`。
    pub fn sync_tabs(&mut self, tabs: &[RibbonTab], cx: &mut crate::Context<Self>) {
        let ids: Vec<SharedString> = tabs.iter().map(|tab| tab.id.clone()).collect();
        if ids != self.tab_ids {
            // 首次同步只建立基线；后续列表变化才需要校正激活索引。
            if !self.tab_ids.is_empty() {
                let before = self.tab_ids.get(self.active_tab).cloned();
                let after = ids.get(self.active_tab).cloned();
                if before != after {
                    if let Some(ix) = self
                        .pinned_tab_id
                        .as_ref()
                        .and_then(|pinned| ids.iter().position(|id| id == pinned))
                    {
                        if ix != self.active_tab {
                            self.active_tab = ix;
                            cx.notify();
                        }
                    }
                }
                if self.active_tab >= ids.len() {
                    self.active_tab = 0;
                    cx.notify();
                }
            }
            self.tab_ids = ids;
        }
        if let Some(tab) = tabs.get(self.active_tab) {
            if tab.context.is_none() {
                self.pinned_tab_id = Some(tab.id.clone());
            }
        }
    }

    /// 当前激活的选项卡索引。
    pub fn active_tab(&self) -> usize {
        self.active_tab
    }

    /// 切换激活选项卡并通知订阅者。
    pub fn set_active_tab(&mut self, index: usize, cx: &mut crate::Context<Self>) {
        if self.active_tab != index {
            self.active_tab = index;
            cx.notify();
        }
    }

    /// 点击选项卡：切换激活项，并在折叠态下顺带展开功能区（Office 行为）。
    pub fn activate_tab(&mut self, index: usize, cx: &mut crate::Context<Self>) {
        if self.active_tab == index && !self.collapsed {
            return;
        }
        self.active_tab = index;
        self.collapsed = false;
        cx.notify();
    }

    /// 功能区是否处于折叠态（仅显示选项卡条）。
    pub fn is_collapsed(&self) -> bool {
        self.collapsed
    }

    /// 设置折叠态并通知订阅者。
    pub fn set_collapsed(&mut self, collapsed: bool, cx: &mut crate::Context<Self>) {
        if self.collapsed != collapsed {
            self.collapsed = collapsed;
            cx.notify();
        }
    }

    /// 在展开 / 折叠之间切换。
    pub fn toggle_collapsed(&mut self, cx: &mut crate::Context<Self>) {
        self.set_collapsed(!self.collapsed, cx);
    }

    /// 功能区根节点的焦点句柄（按键提示需要焦点才能接收按键）。
    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// 当前按键提示层级。
    pub fn keytip_scope(&self) -> KeyTipScope {
        self.keytip_scope
    }

    /// 已输入但尚未定位到唯一候选的按键前缀（用于显示）。
    pub fn keytip_pending(&self) -> &str {
        &self.keytip_pending
    }

    /// 进入按键提示模式（显示选项卡提示）并聚焦功能区根节点。
    pub fn show_keytips(&mut self, window: &mut Window, cx: &mut crate::Context<Self>) {
        self.keytip_scope = KeyTipScope::Tabs;
        self.keytip_pending.clear();
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// 退出按键提示模式。
    pub fn hide_keytips(&mut self, cx: &mut crate::Context<Self>) {
        if self.keytip_scope != KeyTipScope::Hidden {
            self.keytip_scope = KeyTipScope::Hidden;
            self.keytip_pending.clear();
            cx.notify();
        }
    }

    /// 切换按键提示模式。
    pub fn toggle_keytips(&mut self, window: &mut Window, cx: &mut crate::Context<Self>) {
        if self.keytip_scope == KeyTipScope::Hidden {
            self.show_keytips(window, cx);
        } else {
            self.hide_keytips(cx);
        }
    }

    /// 在按键提示模式下处理一次按键。
    ///
    /// `tab_keytips` 按选项卡顺序排列（空串表示该选项卡无提示），
    /// `control_commands` 是当前选项卡内可执行项的 `(提示键, 命令 id)`（按展示顺序）。
    /// 通常由 [`Ribbon`] 的根节点按键监听调用，应用无需直接调用。
    pub fn handle_key(
        &mut self,
        key: &str,
        tab_keytips: &[SharedString],
        control_commands: &[(SharedString, SharedString)],
        cx: &mut crate::Context<Self>,
    ) {
        if self.keytip_scope == KeyTipScope::Hidden {
            return;
        }
        if key == "escape" {
            self.hide_keytips(cx);
            return;
        }

        match self.keytip_scope {
            KeyTipScope::Hidden => {}
            KeyTipScope::Tabs => {
                let prefix = std::mem::take(&mut self.keytip_pending);
                match resolve_key(&prefix, key, tab_keytips) {
                    KeyTipMatch::Match(index) => {
                        self.active_tab = index;
                        self.keytip_scope = KeyTipScope::Controls;
                        self.keytip_pending.clear();
                        cx.notify();
                    }
                    KeyTipMatch::Pending => {
                        self.keytip_pending = format!("{prefix}{key}").to_ascii_uppercase();
                        cx.notify();
                    }
                    KeyTipMatch::None => {
                        self.keytip_pending.clear();
                        cx.notify();
                    }
                }
            }
            KeyTipScope::Controls => {
                let prefix = std::mem::take(&mut self.keytip_pending);
                let keys: Vec<&str> = control_commands
                    .iter()
                    .map(|(keytip, _)| keytip.as_ref())
                    .collect();

                match resolve_key(&prefix, key, &keys) {
                    KeyTipMatch::Match(index) => {
                        let command = control_commands[index].1.clone();
                        self.hide_keytips(cx);
                        let cmd = CommandRef::plain(command.clone());
                        if let Err(error) = cx.dispatch_command_ref(&cmd) {
                            log::warn!("ribbon：派发命令 `{command}` 失败：{error}");
                        }
                    }
                    KeyTipMatch::Pending => {
                        self.keytip_pending = format!("{prefix}{key}").to_ascii_uppercase();
                        cx.notify();
                    }
                    KeyTipMatch::None => {
                        // 命中不到命令时，回退尝试切换到其它选项卡（功能区常见行为）。
                        if let KeyTipMatch::Match(index) = resolve_key("", key, tab_keytips) {
                            self.active_tab = index;
                        }
                        self.keytip_pending.clear();
                        cx.notify();
                    }
                }
            }
        }
    }
}

impl RibbonState {
    /// 从按键提示解析出的命令 id 列表构造控制项（按键提示 → 当前选项卡命令）。
    fn control_commands(tab: Option<&RibbonTab>) -> Vec<(SharedString, SharedString)> {
        let Some(tab) = tab else {
            return Vec::new();
        };

        let mut commands: Vec<(SharedString, SharedString)> = Vec::new();
        for group in &tab.groups {
            for item in &group.items {
                match item {
                    RibbonItem::Button(button) => {
                        if let Some(keytip) =
                            item_keytip(&button.command, &button.label, &button.keytip)
                        {
                            commands.push((keytip, button.command.clone()));
                        }
                    }
                    RibbonItem::Toggle(toggle) => {
                        if let Some(keytip) =
                            item_keytip(&toggle.command, &toggle.label, &toggle.keytip)
                        {
                            commands.push((keytip, toggle.command.clone()));
                        }
                    }
                    // 下拉按钮的提示键激活其默认（首项）命令，与分裂按钮的行为一致。
                    RibbonItem::Dropdown(dropdown) => {
                        if let (Some(keytip), Some(default)) =
                            (dropdown_keytip(dropdown), dropdown.items.first())
                        {
                            commands.push((keytip, default.command.clone()));
                        }
                    }
                    // 分裂按钮的提示键激活主命令。
                    RibbonItem::Split(split) => {
                        if let Some(keytip) =
                            item_keytip(&split.command, &split.label, &split.keytip)
                        {
                            commands.push((keytip, split.command.clone()));
                        }
                    }
                    // 库的提示键激活首个库项。
                    RibbonItem::Gallery(gallery) => {
                        if let (Some(keytip), Some(first)) =
                            (gallery_keytip(gallery), gallery.items.first())
                        {
                            commands.push((keytip, first.command.clone()));
                        }
                    }
                    // 组合框的提示键激活当前选中项（无选中时取首项）。
                    RibbonItem::ComboBox(combo) => {
                        if let Some(keytip) = combo_keytip(combo) {
                            let selected = combo
                                .selected
                                .and_then(|ix| combo.items.get(ix))
                                .or_else(|| combo.items.first());
                            if let Some(item) = selected {
                                commands.push((keytip, item.command.clone()));
                            }
                        }
                    }
                    RibbonItem::Separator => {}
                }
            }
            if let (Some(keytip), Some(command)) =
                (&group.dialog_launcher_keytip, &group.dialog_launcher)
            {
                commands.push((keytip.clone(), command.clone()));
            }
        }
        commands
    }
}

/// 上下文选项卡的视觉上下文（如「图片工具 · 格式」）。
pub struct RibbonContext {
    label: SharedString,
    color: Hsla,
}

impl RibbonContext {
    /// 创建上下文（`label` 为工具名，`color` 为强调色）。
    pub fn new(label: impl Into<SharedString>, color: impl Into<Hsla>) -> Self {
        Self {
            label: label.into(),
            color: color.into(),
        }
    }
}

/// 一个功能区选项卡。
pub struct RibbonTab {
    id: SharedString,
    label: SharedString,
    groups: Vec<RibbonGroup>,
    context: Option<RibbonContext>,
    keytip: Option<SharedString>,
}

impl RibbonTab {
    /// 创建选项卡（`id` 需全局唯一，用于元素 id）。
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            groups: Vec::new(),
            context: None,
            keytip: None,
        }
    }

    /// 追加一个分组。
    pub fn group(mut self, group: RibbonGroup) -> Self {
        self.groups.push(group);
        self
    }

    /// 标记为上下文选项卡（带强调色）。
    pub fn context(mut self, context: RibbonContext) -> Self {
        self.context = Some(context);
        self
    }

    /// 设置按键提示（KeyTips）。
    pub fn keytip(mut self, keytip: impl Into<SharedString>) -> Self {
        self.keytip = Some(keytip.into());
        self
    }
}

/// 选项卡内的一个分组，底部显示分组名与可选的对话框启动器。
pub struct RibbonGroup {
    label: SharedString,
    items: Vec<RibbonItem>,
    dialog_launcher: Option<SharedString>,
    dialog_launcher_keytip: Option<SharedString>,
}

impl RibbonGroup {
    /// 创建分组。
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            items: Vec::new(),
            dialog_launcher: None,
            dialog_launcher_keytip: None,
        }
    }

    /// 追加一个命令项。
    pub fn item(mut self, item: impl Into<RibbonItem>) -> Self {
        self.items.push(item.into());
        self
    }

    /// 在分组右下角显示对话框启动器，点击时经 [`crate::CommandRegistry::status`] 校验后
    /// 派发 `command`（例如打开字体/段落详细设置对话框）。
    pub fn dialog_launcher(mut self, command: impl Into<SharedString>) -> Self {
        self.dialog_launcher = Some(command.into());
        self
    }

    /// 覆盖对话框启动器的按键提示（默认不参与 Alt KeyTips，避免与组内项冲突）。
    pub fn dialog_launcher_keytip(mut self, keytip: impl Into<SharedString>) -> Self {
        self.dialog_launcher_keytip = Some(keytip.into());
        self
    }
}

/// 功能区中的一个命令项。
pub enum RibbonItem {
    /// 普通按钮描述符（大/小由 `large` 决定）。
    Button(RibbonButton),
    /// 切换按钮。
    Toggle(RibbonToggle),
    /// 下拉按钮。
    Dropdown(RibbonDropdown),
    /// 分裂按钮（主命令 + 下拉附加项）。
    Split(RibbonSplitButton),
    /// 库（弹出网格供选择）。
    Gallery(RibbonGallery),
    /// 组合框（当前值 + 下拉选项列表）。
    ComboBox(RibbonComboBox),
    /// 分组内分隔符。
    Separator,
}

impl RibbonItem {
    /// 创建普通按钮（默认小按钮）。
    pub fn button(command: impl Into<SharedString>) -> RibbonButton {
        RibbonButton::new(command)
    }

    /// 创建切换按钮。
    pub fn toggle(command: impl Into<SharedString>) -> RibbonToggle {
        RibbonToggle::new(command)
    }

    /// 创建下拉按钮。
    pub fn dropdown(label: impl Into<SharedString>) -> RibbonDropdown {
        RibbonDropdown::new(label)
    }

    /// 创建分裂按钮（绑定主命令）。
    pub fn split(command: impl Into<SharedString>) -> RibbonSplitButton {
        RibbonSplitButton::new(command)
    }

    /// 创建库（`label` 为触发按钮文案）。
    pub fn gallery(label: impl Into<SharedString>) -> RibbonGallery {
        RibbonGallery::new(label)
    }

    /// 创建组合框（`id` 为稳定元素 id）。
    pub fn combobox(id: impl Into<SharedString>) -> RibbonComboBox {
        RibbonComboBox::new(id)
    }

    /// 创建分隔符。
    pub fn separator() -> Self {
        RibbonItem::Separator
    }
}

/// 普通按钮。
pub struct RibbonButton {
    command: SharedString,
    label: Option<SharedString>,
    icon: Option<IconName>,
    large: bool,
    disabled: bool,
    keytip: Option<SharedString>,
}

impl RibbonButton {
    /// 创建按钮，绑定命令 id。
    pub fn new(command: impl Into<SharedString>) -> Self {
        Self {
            command: command.into(),
            label: None,
            icon: None,
            large: false,
            disabled: false,
            keytip: None,
        }
    }

    /// 置灰按钮：仍占位展示，但不响应悬停与点击。
    ///
    /// 用于“功能已列出、尚未实现”的骨架；实现后去掉此调用即可。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 覆盖显示标签（默认取注册表标签）。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 设置图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 渲染为大按钮。
    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }

    /// 覆盖按键提示（默认取注册表提示或从标签派生）。
    pub fn keytip(mut self, keytip: impl Into<SharedString>) -> Self {
        self.keytip = Some(keytip.into());
        self
    }
}

impl From<RibbonButton> for RibbonItem {
    fn from(value: RibbonButton) -> Self {
        RibbonItem::Button(value)
    }
}

/// 切换按钮（`checked` 状态由调用方提供）。
pub struct RibbonToggle {
    command: SharedString,
    label: Option<SharedString>,
    icon: Option<IconName>,
    checked: bool,
    disabled: bool,
    keytip: Option<SharedString>,
}

impl RibbonToggle {
    /// 创建切换按钮，绑定命令 id。
    pub fn new(command: impl Into<SharedString>) -> Self {
        Self {
            command: command.into(),
            label: None,
            icon: None,
            checked: false,
            disabled: false,
            keytip: None,
        }
    }

    /// 置灰切换按钮：仍展示选中态，但不响应悬停与点击。
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 覆盖显示标签。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 设置图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 设置选中状态。
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// 覆盖按键提示（默认取注册表提示或从标签派生）。
    pub fn keytip(mut self, keytip: impl Into<SharedString>) -> Self {
        self.keytip = Some(keytip.into());
        self
    }
}

impl From<RibbonToggle> for RibbonItem {
    fn from(value: RibbonToggle) -> Self {
        RibbonItem::Toggle(value)
    }
}

/// 下拉按钮的一项。
pub struct RibbonDropdownItem {
    command: SharedString,
    label: Option<SharedString>,
    params: Option<serde_json::Value>,
    checked: bool,
}

impl RibbonDropdownItem {
    /// 创建下拉项，绑定命令 id。
    pub fn new(command: impl Into<SharedString>) -> Self {
        Self {
            command: command.into(),
            label: None,
            params: None,
            checked: false,
        }
    }

    /// 覆盖显示标签。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 附加命令参数（JSON），派发时作为动作的构造参数。
    ///
    /// 用于「同一个命令 + 不同取值」的菜单：例如字体列表里每一项都派发
    /// `rujian::SetFontFamily`，只是 `{"family": "宋体"}` 不同，
    /// 这样几百个字体不必各注册一个命令 id。
    pub fn params(mut self, params: serde_json::Value) -> Self {
        self.params = Some(params);
        self
    }

    /// 是否在菜单里显示勾选标记（当前生效项）。
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
}

/// 下拉按钮。
pub struct RibbonDropdown {
    label: SharedString,
    icon: Option<IconName>,
    items: Vec<RibbonDropdownItem>,
    large: bool,
    keytip: Option<SharedString>,
}

impl RibbonDropdown {
    /// 创建下拉按钮。
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            items: Vec::new(),
            large: false,
            keytip: None,
        }
    }

    /// 设置图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 渲染为大按钮。
    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }

    /// 追加一个下拉项。
    pub fn item(mut self, item: RibbonDropdownItem) -> Self {
        self.items.push(item);
        self
    }

    /// 覆盖按键提示（默认从标签派生，命中时执行首个下拉项）。
    pub fn keytip(mut self, keytip: impl Into<SharedString>) -> Self {
        self.keytip = Some(keytip.into());
        self
    }
}

impl From<RibbonDropdown> for RibbonItem {
    fn from(value: RibbonDropdown) -> Self {
        RibbonItem::Dropdown(value)
    }
}

/// 分裂按钮：主区域派发主命令，右侧（或下方）下拉箭头展开附加项。
///
/// 与 Office 的「分裂按钮 / 拆分按钮」一致：直接点击走常用命令，点箭头取更多
/// 变体；两者共用同一个命令 id 绑定与派发链路。
pub struct RibbonSplitButton {
    command: SharedString,
    label: Option<SharedString>,
    icon: Option<IconName>,
    large: bool,
    keytip: Option<SharedString>,
    items: Vec<RibbonDropdownItem>,
}

impl RibbonSplitButton {
    /// 创建分裂按钮，绑定主命令 id。
    pub fn new(command: impl Into<SharedString>) -> Self {
        Self {
            command: command.into(),
            label: None,
            icon: None,
            large: false,
            keytip: None,
            items: Vec::new(),
        }
    }

    /// 覆盖显示标签（默认取注册表标签）。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 设置图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 渲染为大按钮。
    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }

    /// 追加一个下拉附加项。
    pub fn item(mut self, item: RibbonDropdownItem) -> Self {
        self.items.push(item);
        self
    }

    /// 覆盖按键提示（默认取注册表提示或从标签派生，命中时执行主命令）。
    pub fn keytip(mut self, keytip: impl Into<SharedString>) -> Self {
        self.keytip = Some(keytip.into());
        self
    }
}

impl From<RibbonSplitButton> for RibbonItem {
    fn from(value: RibbonSplitButton) -> Self {
        RibbonItem::Split(value)
    }
}

/// 库项悬停回调：参数为绑定的命令 id 与是否进入悬停。
pub type RibbonGalleryHover = Rc<dyn Fn(&SharedString, bool, &mut Window, &mut App)>;

/// 库项的文字排版样式，用于按真实字体/字号/字重呈现预览（如样式库）。
#[derive(Clone, Debug)]
pub struct RibbonGalleryTextStyle {
    /// 字号（px）。
    pub font_size: f32,
    /// 是否粗体。
    pub bold: bool,
    /// 是否斜体。
    pub italic: bool,
    /// 字体族；为空时沿用主题默认字体。
    pub font_family: Option<SharedString>,
    /// 文字颜色；为空时沿用主题前景色。
    pub color: Option<Hsla>,
}

impl RibbonGalleryTextStyle {
    /// 创建指定字号的文字排版样式。
    pub fn new(font_size: f32) -> Self {
        Self {
            font_size,
            bold: false,
            italic: false,
            font_family: None,
            color: None,
        }
    }

    /// 设为粗体。
    pub fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    /// 设为斜体。
    pub fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    /// 指定字体族。
    pub fn font_family(mut self, family: impl Into<SharedString>) -> Self {
        self.font_family = Some(family.into());
        self
    }

    /// 指定文字颜色。
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

/// 库中的一项（图标 + 标签，可标记选中）。
pub struct RibbonGalleryItem {
    command: SharedString,
    label: Option<SharedString>,
    icon: Option<IconName>,
    selected: bool,
    on_hover: Option<RibbonGalleryHover>,
    text_style: Option<RibbonGalleryTextStyle>,
}

impl RibbonGalleryItem {
    /// 创建库项，绑定命令 id。
    pub fn new(command: impl Into<SharedString>) -> Self {
        Self {
            command: command.into(),
            label: None,
            icon: None,
            selected: false,
            on_hover: None,
            text_style: None,
        }
    }

    /// 覆盖显示标签。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// 设置图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 标记为当前选中项（绘制强调边框）。
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// 悬停进入/离开时调用，供宿主实现实时预览（如样式画廊预览段落样式）。
    pub fn on_hover(
        mut self,
        handler: impl Fn(&SharedString, bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_hover = Some(Rc::new(handler));
        self
    }

    /// 设置库项标签的排版样式，用于按真实外观呈现样式预览。
    pub fn text_style(mut self, style: RibbonGalleryTextStyle) -> Self {
        self.text_style = Some(style);
        self
    }
}

/// 库：触发按钮展开一个图标网格，点击任一项派发其命令。
///
/// 对应 Office 的「库 / Gallery」（如样式库、形状库）。网格以弹出菜单承载，
/// 点击单元格后自动关闭弹出层。
pub struct RibbonGallery {
    label: SharedString,
    icon: Option<IconName>,
    items: Vec<RibbonGalleryItem>,
    columns: usize,
    large: bool,
    keytip: Option<SharedString>,
    tile_width: f32,
    menu_width: f32,
}

impl RibbonGallery {
    /// 创建库（`label` 为触发按钮文案）。
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            icon: None,
            items: Vec::new(),
            columns: 4,
            large: false,
            keytip: None,
            tile_width: 72.0,
            menu_width: 320.0,
        }
    }

    /// 设置触发按钮图标。
    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 追加一个库项。
    pub fn item(mut self, item: RibbonGalleryItem) -> Self {
        self.items.push(item);
        self
    }

    /// 设置网格列数（默认 4）。
    pub fn columns(mut self, columns: usize) -> Self {
        self.columns = columns.max(1);
        self
    }

    /// 渲染为大按钮（默认小按钮）。
    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }

    /// 覆盖按键提示（默认从标签派生，命中时执行首个库项）。
    pub fn keytip(mut self, keytip: impl Into<SharedString>) -> Self {
        self.keytip = Some(keytip.into());
        self
    }

    /// 设置网格单元格宽度（默认 72px）；展示真实样式预览时可调宽以免截断。
    pub fn tile_width(mut self, width: f32) -> Self {
        self.tile_width = width.max(48.0);
        self
    }

    /// 设置弹出菜单最大宽度（默认 320px），需与列数 × 单元格宽度匹配。
    pub fn menu_width(mut self, width: f32) -> Self {
        self.menu_width = width.max(160.0);
        self
    }
}

impl From<RibbonGallery> for RibbonItem {
    fn from(value: RibbonGallery) -> Self {
        RibbonItem::Gallery(value)
    }
}

/// 组合框中的一项。
pub struct RibbonComboBoxItem {
    command: SharedString,
    label: Option<SharedString>,
}

impl RibbonComboBoxItem {
    /// 创建组合框项，绑定命令 id。
    pub fn new(command: impl Into<SharedString>) -> Self {
        Self {
            command: command.into(),
            label: None,
        }
    }

    /// 覆盖显示标签。
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }
}

/// 组合框：展示当前值，下拉选择后派发对应命令。
///
/// 对应 Office 的字号 / 样式组合框。当前为「只读下拉」形态：每一项绑定命令 id，
/// 选中即派发，显示文本取选中项标签（或占位符）。
pub struct RibbonComboBox {
    id: SharedString,
    placeholder: SharedString,
    selected: Option<usize>,
    items: Vec<RibbonComboBoxItem>,
    width: Option<f32>,
    large: bool,
    keytip: Option<SharedString>,
}

impl RibbonComboBox {
    /// 创建组合框（`id` 需在当前功能区范围内唯一）。
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            placeholder: SharedString::from("请选择"),
            selected: None,
            items: Vec::new(),
            width: None,
            large: false,
            keytip: None,
        }
    }

    /// 追加一个选项。
    pub fn item(mut self, item: RibbonComboBoxItem) -> Self {
        self.items.push(item);
        self
    }

    /// 设置选中项索引。
    pub fn selected(mut self, index: usize) -> Self {
        self.selected = Some(index);
        self
    }

    /// 设置无选中时的占位文本。
    pub fn placeholder(mut self, text: impl Into<SharedString>) -> Self {
        self.placeholder = text.into();
        self
    }

    /// 设置固定宽度（像素）。
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// 渲染为大按钮（默认小按钮）。
    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }

    /// 覆盖按键提示（默认从选中项标签派生，命中时执行选中项命令）。
    pub fn keytip(mut self, keytip: impl Into<SharedString>) -> Self {
        self.keytip = Some(keytip.into());
        self
    }
}

impl From<RibbonComboBox> for RibbonItem {
    fn from(value: RibbonComboBox) -> Self {
        RibbonItem::ComboBox(value)
    }
}

/// 功能区控件的右键菜单构建器，参数为控件绑定的命令 id。
///
/// 宿主可在菜单里提供「加入 / 移出快速访问工具栏」等操作；返回空菜单时不显示菜单。
pub type RibbonItemContextMenu =
    Rc<dyn Fn(&SharedString, PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// 功能区元素。
#[derive(IntoElement)]
pub struct Ribbon {
    state: Entity<RibbonState>,
    tabs: Vec<RibbonTab>,
    item_context_menu: Option<RibbonItemContextMenu>,
}

impl Ribbon {
    /// 创建功能区（`state` 建议由父视图 `observe`，切换选项卡/折叠时重绘）。
    pub fn new(state: &Entity<RibbonState>, tabs: Vec<RibbonTab>) -> Self {
        Self {
            state: state.clone(),
            tabs,
            item_context_menu: None,
        }
    }

    /// 为绑定命令的控件（按钮、切换按钮、分裂按钮）挂载右键菜单。
    pub fn on_item_context_menu(
        mut self,
        builder: impl Fn(&SharedString, PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu
        + 'static,
    ) -> Self {
        self.item_context_menu = Some(Rc::new(builder));
        self
    }
}

impl RenderOnce for Ribbon {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tabs = self.tabs;
        let state = self.state;
        let item_context_menu = self.item_context_menu;
        // 上下文选项卡随选区出现/消失，渲染前先按 id 校正激活索引。
        state.update(cx, |ribbon_state, cx| ribbon_state.sync_tabs(&tabs, cx));
        let theme = cx.theme();
        let (active_tab, collapsed, scope, pending, focus_handle) = {
            let state = state.read(cx);
            (
                state.active_tab(),
                state.is_collapsed(),
                state.keytip_scope(),
                state.keytip_pending().to_string(),
                state.focus_handle().clone(),
            )
        };
        let show_tab_keytips = scope == KeyTipScope::Tabs;
        let show_control_keytips = scope == KeyTipScope::Controls;

        let tab_keytips: Vec<SharedString> = tabs.iter().map(tab_keytip).collect();
        let control_commands = RibbonState::control_commands(tabs.get(active_tab));

        let tab_strip = h_flex()
            .w_full()
            .items_center()
            .gap(px(1.0))
            .px(px(6.0))
            .pt(px(2.0))
            .border_b_1()
            .border_color(theme.border)
            .children(tabs.iter().enumerate().map(|(index, tab)| {
                render_tab(
                    tab,
                    index,
                    active_tab,
                    &state,
                    show_tab_keytips,
                    &pending,
                    cx,
                )
            }))
            // 选项卡条右侧的折叠开关（展开时朝上、折叠时朝下）。
            .child(render_collapse_toggle(&state, collapsed, cx));

        let mut ribbon = v_flex().w_full().bg(theme.background).child(tab_strip);

        if !collapsed {
            if let Some(tab) = tabs.get(active_tab) {
                let body = h_flex()
                    .w_full()
                    .items_stretch()
                    .px(px(3.0))
                    .py(px(1.0))
                    .children(tab.groups.iter().enumerate().map(|(index, group)| {
                        let is_last = index + 1 == tab.groups.len();
                        render_group(
                            group,
                            is_last,
                            show_control_keytips,
                            &pending,
                            item_context_menu.as_ref(),
                            cx,
                        )
                    }));
                ribbon = ribbon.child(body);
            }
        }

        let state_for_action = state.clone();
        let state_for_keys = state;
        let tab_keytips_for_keys = tab_keytips;
        let control_commands_for_keys = control_commands;

        ribbon
            .track_focus(&focus_handle)
            .key_context("Ribbon")
            .on_action(move |_: &ToggleKeyTips, window, cx| {
                state_for_action.update(cx, |state, cx| state.toggle_keytips(window, cx));
            })
            .on_key_down(move |event, _window, cx| {
                let key = event.keystroke.key.to_ascii_lowercase();
                state_for_keys.update(cx, |state, cx| {
                    state.handle_key(&key, &tab_keytips_for_keys, &control_commands_for_keys, cx);
                });
            })
    }
}

/// 渲染一个选项卡按钮。
fn render_tab(
    tab: &RibbonTab,
    index: usize,
    active_tab: usize,
    state: &Entity<RibbonState>,
    show_keytips: bool,
    pending: &str,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let is_active = index == active_tab;
    let state = state.clone();
    let accent = tab
        .context
        .as_ref()
        .map(|context| context.color)
        .unwrap_or(theme.accent_foreground);
    let label = tab
        .context
        .as_ref()
        .map(|context| format!("{} · {}", context.label, tab.label))
        .unwrap_or_else(|| tab.label.to_string());
    let badge = keytip_badge(
        &tab_keytip(tab),
        pending,
        show_keytips,
        tab.context.as_ref().map(|c| c.color),
    );

    div()
        .id(SharedString::from(format!("ribbon-tab-{}", tab.id)))
        .flex()
        .items_center()
        .gap(px(4.0))
        .px(px(7.0))
        .py(px(2.0))
        .rounded_md()
        .text_size(px(12.0))
        .cursor_pointer()
        .when(is_active, |this| {
            this.bg(theme.background)
                .text_color(theme.foreground)
                .border_b_1()
                .border_color(accent)
        })
        .when(!is_active, |this| {
            this.text_color(theme.muted_foreground)
                .hover(|style| style.bg(theme.muted).text_color(theme.foreground))
        })
        .child(label)
        .when_some(badge, |this, badge| this.child(badge))
        .on_click(move |_event, _window, cx| {
            state.update(cx, |state, cx| state.activate_tab(index, cx));
        })
}

/// 渲染选项卡条右侧的折叠开关：展开态显示朝上箭头（点击折叠），
/// 折叠态显示朝下箭头（点击展开）。
fn render_collapse_toggle(
    state: &Entity<RibbonState>,
    collapsed: bool,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let state = state.clone();
    let icon = if collapsed {
        IconName::ChevronDown
    } else {
        IconName::ChevronUp
    };
    h_flex()
        .ml_auto()
        .id("ribbon-collapse-toggle")
        .items_center()
        .justify_center()
        .size(px(20.0))
        .rounded_md()
        .cursor_pointer()
        .text_color(theme.muted_foreground)
        .hover(|style| style.bg(theme.muted).text_color(theme.foreground))
        .child(Icon::new(icon).with_size(px(12.0)))
        .on_click(move |_event, _window, cx| {
            state.update(cx, |state, cx| state.toggle_collapsed(cx));
        })
}

/// 渲染一个分组（内容区 + 底部标签）。
fn render_group(
    group: &RibbonGroup,
    is_last: bool,
    show_keytips: bool,
    pending: &str,
    item_context_menu: Option<&RibbonItemContextMenu>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();

    let content = v_flex()
        .flex_1()
        .justify_between()
        .items_center()
        .px(px(3.0))
        .pt(px(1.0))
        .child(
            h_flex()
                .flex_1()
                .items_start()
                .gap(px(2.0))
                .children(render_group_items(
                    &group.items,
                    show_keytips,
                    pending,
                    item_context_menu,
                    cx,
                )),
        )
        .child({
            let footer = div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(9.0))
                        .text_color(theme.muted_foreground)
                        .child(group.label.clone()),
                );
            match group.dialog_launcher.clone() {
                Some(command) => {
                    let status = crate::CommandRegistry::status(&command);
                    let badge = show_keytips
                        .then(|| group.dialog_launcher_keytip.as_deref())
                        .flatten()
                        .and_then(|keytip| keytip_badge(keytip, pending, true, None));
                    footer.child(
                        h_flex()
                            .id(SharedString::from(format!("ribbon-launcher-{command}")))
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(1.0))
                            .px(px(2.0))
                            .rounded(px(2.0))
                            .text_size(px(10.0))
                            .text_color(if status.enabled {
                                theme.muted_foreground
                            } else {
                                theme.border
                            })
                            .when(status.enabled, |this| {
                                this.cursor_pointer().hover(|style| {
                                    style.bg(theme.muted).text_color(theme.foreground)
                                })
                            })
                            .when_some(
                                status.enabled.then(|| {
                                    let command = command.clone();
                                    move |_event: &crate::ClickEvent,
                                          _window: &mut Window,
                                          cx: &mut App| {
                                        let cmd = crate::CommandRef::plain(command.clone());
                                        if let Err(error) = cx.dispatch_command_ref(&cmd) {
                                            log::warn!("ribbon：派发对话框启动器命令失败：{error}");
                                        }
                                    }
                                }),
                                |this, handler| this.on_click(handler),
                            )
                            .tooltip(command_tooltip(&command, None))
                            .when_some(badge, |this, badge| this.child(badge))
                            .child("↘"),
                    )
                }
                None => footer,
            }
        });

    div()
        .flex()
        .when(!is_last, |this| {
            this.border_r_1().border_color(theme.border).pr(px(3.0))
        })
        .child(content)
}

/// 每列最多叠放的小件数量。
const COLUMN_ROWS: usize = 3;

/// 把当前累积的小件竖列收进横向序列。
fn flush_column(elements: &mut Vec<crate::AnyElement>, small_column: &mut Vec<crate::AnyElement>) {
    if !small_column.is_empty() {
        let column = v_flex()
            .items_start()
            .gap(px(1.0))
            .children(std::mem::take(small_column));
        elements.push(column.into_any_element());
    }
}

/// 追加一个小件，满 [`COLUMN_ROWS`] 个就换下一列。
fn push_small(
    elements: &mut Vec<crate::AnyElement>,
    small_column: &mut Vec<crate::AnyElement>,
    element: crate::AnyElement,
) {
    small_column.push(element);
    if small_column.len() >= COLUMN_ROWS {
        flush_column(elements, small_column);
    }
}

/// 将分组项目排列为横向序列，小尺寸控件聚成每列最多 3 个的竖列。
///
/// 一列竖放 3 个「小件」（普通按钮、切换、下拉、组合框）而不是各占一列：
/// 功能区的高度本来就被大按钮撑到 3 行，单行控件独占一列会留下大片空白，
/// 也让整条功能区长得多。只有大按钮、库和分隔线才独占一列。
fn render_group_items(
    items: &[RibbonItem],
    show_keytips: bool,
    pending: &str,
    menu_builder: Option<&RibbonItemContextMenu>,
    cx: &App,
) -> Vec<crate::AnyElement> {
    let mut elements: Vec<crate::AnyElement> = Vec::new();
    let mut small_column: Vec<crate::AnyElement> = Vec::new();

    for item in items {
        let element: crate::AnyElement = match item {
            RibbonItem::Button(button) if !button.large => {
                render_small_button(button, show_keytips, pending, cx)
            }
            RibbonItem::Button(button) => {
                render_large_button(button, show_keytips, pending, cx).into_any_element()
            }
            RibbonItem::Toggle(toggle) => {
                render_toggle(toggle, show_keytips, pending, cx).into_any_element()
            }
            RibbonItem::Dropdown(dropdown) => {
                render_dropdown(dropdown, show_keytips, pending, cx).into_any_element()
            }
            RibbonItem::Split(split) => {
                render_split(split, show_keytips, pending, cx).into_any_element()
            }
            RibbonItem::Gallery(gallery) => {
                render_gallery(gallery, show_keytips, pending, cx).into_any_element()
            }
            RibbonItem::ComboBox(combo) => {
                render_combo(combo, show_keytips, pending, cx).into_any_element()
            }
            RibbonItem::Separator => {
                let theme = cx.theme();
                div()
                    .w(px(1.0))
                    .h(px(44.0))
                    .mx(px(2.0))
                    .bg(theme.border)
                    .into_any_element()
            }
        };
        let element = with_item_context_menu(element, item_command(item), menu_builder);
        match item {
            RibbonItem::Separator => {
                flush_column(&mut elements, &mut small_column);
                elements.push(element);
            }
            RibbonItem::Button(button) if button.large => {
                flush_column(&mut elements, &mut small_column);
                elements.push(element);
            }
            RibbonItem::Split(_) | RibbonItem::Gallery(_) => {
                flush_column(&mut elements, &mut small_column);
                elements.push(element);
            }
            _ => push_small(&mut elements, &mut small_column, element),
        }
    }
    flush_column(&mut elements, &mut small_column);

    elements
}

/// 绑定了单一命令的控件才提供右键菜单（下拉、库、组合框没有单一命令）。
fn item_command(item: &RibbonItem) -> Option<&SharedString> {
    match item {
        RibbonItem::Button(button) => Some(&button.command),
        RibbonItem::Toggle(toggle) => Some(&toggle.command),
        RibbonItem::Split(split) => Some(&split.command),
        _ => None,
    }
}

/// 给命令控件挂载由宿主提供的右键菜单。
fn with_item_context_menu(
    element: crate::AnyElement,
    command: Option<&SharedString>,
    builder: Option<&RibbonItemContextMenu>,
) -> crate::AnyElement {
    let (Some(command), Some(builder)) = (command, builder) else {
        return element;
    };
    let command = command.clone();
    let builder = builder.clone();
    div()
        .id(format!("ribbon-item-menu-{command}"))
        .child(element)
        .context_menu(move |menu, window, cx| builder(&command, menu, window, cx))
        .into_any_element()
}

/// 从注册表解析命令标签（未登记时回退为命令 id）。
fn command_label(command: &SharedString, override_label: &Option<SharedString>) -> SharedString {
    if let Some(label) = override_label {
        return label.clone();
    }
    CommandRegistry::global()
        .get(command)
        .map(|descriptor| descriptor.label().clone())
        .unwrap_or_else(|| command.clone())
}

/// 提示内容在渲染时按命令注册表与当前状态求值，悬停时只负责展示，
/// 避免状态切换后悬停回调读到过期的上下文。
#[derive(Clone)]
struct CommandTip {
    label: SharedString,
    description: Option<SharedString>,
    keystrokes: Vec<SharedString>,
    disabled_reason: Option<SharedString>,
}

fn command_tip(command: &str, override_label: Option<&SharedString>) -> CommandTip {
    let descriptor = CommandRegistry::global().get(command);
    CommandTip {
        label: command_label(&SharedString::from(command), &override_label.cloned()),
        description: descriptor.and_then(|item| item.description().cloned()),
        keystrokes: descriptor
            .map(|item| item.default_keystrokes().iter().take(2).cloned().collect())
            .unwrap_or_default(),
        disabled_reason: CommandRegistry::status(command).disabled_reason,
    }
}

/// 供单测读取的同源提示文本（换行分隔各部分）。
#[cfg(test)]
fn command_tip_text(command: &str, override_label: Option<&SharedString>) -> String {
    let tip = command_tip(command, override_label);
    let mut lines = vec![tip.label.to_string()];
    if let Some(description) = tip.description {
        lines.push(description.to_string());
    }
    if !tip.keystrokes.is_empty() {
        lines.push(tip.keystrokes.join(" / "));
    }
    if let Some(reason) = tip.disabled_reason {
        lines.push(format!("不可用：{reason}"));
    }
    lines.join("\n")
}

/// 构建与 QAT / 命令面板同源的命令提示浮层。
fn command_tooltip(
    command: &str,
    override_label: Option<&SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let tip = command_tip(command, override_label);
    move |window, cx| {
        let muted = cx.theme().muted_foreground;
        let tip = tip.clone();
        Tooltip::element(move |_, _| {
            let mut content = v_flex().gap(px(2.0)).max_w(px(280.0)).child(
                div()
                    .text_size(px(12.0))
                    .font_weight(crate::FontWeight::BOLD)
                    .child(tip.label.clone()),
            );
            if let Some(description) = tip.description.clone() {
                content = content.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(muted)
                        .child(description),
                );
            }
            if !tip.keystrokes.is_empty() {
                content = content.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(muted)
                        .child(tip.keystrokes.join(" / ")),
                );
            }
            if let Some(reason) = tip.disabled_reason.clone() {
                content = content.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(muted)
                        .child(format!("不可用：{reason}")),
                );
            }
            content
        })
        .build(window, cx)
    }
}

/// 派发命令的回调：先经 [`CommandRegistry::status`] 校验，再走 [`CommandRef`]
/// 透传参数，与 QAT / 命令面板 / 自动化入口同源（吞掉错误，仅记日志）。
fn dispatch(
    command: &SharedString,
) -> impl Fn(&crate::ClickEvent, &mut Window, &mut App) + 'static {
    dispatch_with_params(command, None)
}

fn dispatch_with_params(
    command: &SharedString,
    params: Option<serde_json::Value>,
) -> impl Fn(&crate::ClickEvent, &mut Window, &mut App) + 'static {
    let command = command.clone();
    move |_event, _window, cx| {
        let cmd = CommandRef::new(command.clone(), params.clone());
        if let Err(error) = cx.dispatch_command_ref(&cmd) {
            log::warn!("ribbon：派发命令 `{command}` 失败：{error}");
        }
    }
}

/// 选项卡的按键提示（显式覆盖优先，其次从标签派生）。
fn tab_keytip(tab: &RibbonTab) -> SharedString {
    tab.keytip
        .clone()
        .or_else(|| derive_keytip(&tab.label))
        .unwrap_or_default()
}

/// 命令项的按键提示：显式覆盖 > 注册表登记 > 从标签派生。
fn item_keytip(
    command: &SharedString,
    label: &Option<SharedString>,
    override_keytip: &Option<SharedString>,
) -> Option<SharedString> {
    if let Some(keytip) = override_keytip {
        return Some(keytip.clone());
    }
    if let Some(descriptor) = crate::CommandRegistry::global().get(command) {
        if let Some(keytip) = descriptor.keytip() {
            return Some(keytip.clone());
        }
    }
    derive_keytip(&command_label(command, label))
}

/// 下拉按钮的按键提示（显式覆盖优先，其次从标签派生）。
fn dropdown_keytip(dropdown: &RibbonDropdown) -> Option<SharedString> {
    dropdown
        .keytip
        .clone()
        .or_else(|| derive_keytip(&dropdown.label))
}

/// 库的按键提示（显式覆盖优先，其次从触发按钮标签派生）。
fn gallery_keytip(gallery: &RibbonGallery) -> Option<SharedString> {
    gallery
        .keytip
        .clone()
        .or_else(|| derive_keytip(&gallery.label))
}

/// 组合框的按键提示：显式覆盖 > 当前项注册表提示 > 从当前项标签派生。
fn combo_keytip(combo: &RibbonComboBox) -> Option<SharedString> {
    if let Some(keytip) = &combo.keytip {
        return Some(keytip.clone());
    }
    let current = combo
        .selected
        .and_then(|ix| combo.items.get(ix))
        .or_else(|| combo.items.first())?;
    if let Some(descriptor) = crate::CommandRegistry::global().get(&current.command) {
        if let Some(keytip) = descriptor.keytip() {
            return Some(keytip.clone());
        }
    }
    derive_keytip(&command_label(&current.command, &current.label))
}

/// 在按键提示模式下，为匹配当前前缀的提示生成徽标。
fn keytip_badge(keytip: &str, pending: &str, active: bool, color: Option<Hsla>) -> Option<KeyTip> {
    if active && keytip_visible(keytip, pending) {
        let badge = KeyTip::new(keytip.to_string());
        Some(match color {
            Some(color) => badge.color(color),
            None => badge,
        })
    } else {
        None
    }
}

/// 渲染一个小按钮（图标 + 标签横排）。
fn render_small_button(
    button: &RibbonButton,
    show_keytips: bool,
    pending: &str,
    cx: &App,
) -> crate::AnyElement {
    let theme = cx.theme();
    let label = command_label(&button.command, &button.label);
    let foreground = if button.disabled {
        theme.muted_foreground
    } else {
        theme.foreground
    };
    let badge = item_keytip(&button.command, &button.label, &button.keytip)
        .and_then(|keytip| keytip_badge(&keytip, pending, show_keytips, None));
    let mut element = h_flex()
        .id(button.command.clone())
        .items_center()
        .gap(px(2.0))
        .px(px(3.0))
        .py(px(1.0))
        .rounded_md()
        .text_size(px(11.0))
        .text_color(foreground)
        .when(!button.disabled, |this| {
            this.cursor_pointer().hover(|style| style.bg(theme.muted))
        })
        .when(button.disabled, |this| this.cursor_default());

    if let Some(icon) = button.icon.clone() {
        element = element.child(Icon::new(icon).with_size(px(11.0)).text_color(foreground));
    }

    element
        .child(label)
        .tooltip(command_tooltip(&button.command, button.label.as_ref()))
        .when_some(badge, |this, badge| this.child(badge))
        .when(!button.disabled, |this| {
            this.on_click(dispatch(&button.command))
        })
        .into_any_element()
}

/// 渲染一个大按钮（图标在上、标签在下）。
fn render_large_button(
    button: &RibbonButton,
    show_keytips: bool,
    pending: &str,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let label = command_label(&button.command, &button.label);
    let foreground = if button.disabled {
        theme.muted_foreground
    } else {
        theme.foreground
    };
    let badge = item_keytip(&button.command, &button.label, &button.keytip)
        .and_then(|keytip| keytip_badge(&keytip, pending, show_keytips, None));
    let mut element = v_flex()
        .id(button.command.clone())
        .w(px(52.0))
        .items_center()
        .justify_start()
        .gap(px(1.0))
        .px(px(2.0))
        .py(px(2.0))
        .rounded_md()
        .text_color(foreground)
        .when(!button.disabled, |this| {
            this.cursor_pointer().hover(|style| style.bg(theme.muted))
        })
        .when(button.disabled, |this| this.cursor_default());

    if let Some(icon) = button.icon.clone() {
        element = element.child(Icon::new(icon).with_size(px(16.0)).text_color(foreground));
    }

    element
        .child(div().text_size(px(9.0)).text_center().child(label))
        .tooltip(command_tooltip(&button.command, button.label.as_ref()))
        .when_some(badge, |this, badge| this.child(badge))
        .when(!button.disabled, |this| {
            this.on_click(dispatch(&button.command))
        })
}

/// 渲染一个切换按钮。
fn render_toggle(
    toggle: &RibbonToggle,
    show_keytips: bool,
    pending: &str,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let label = command_label(&toggle.command, &toggle.label);
    let foreground = if toggle.disabled {
        theme.muted_foreground
    } else {
        theme.foreground
    };
    let badge = item_keytip(&toggle.command, &toggle.label, &toggle.keytip)
        .and_then(|keytip| keytip_badge(&keytip, pending, show_keytips, None));
    let mut element = h_flex()
        .id(toggle.command.clone())
        .items_center()
        .justify_center()
        .gap(px(2.0))
        .px(px(3.0))
        .py(px(1.0))
        .rounded_md()
        .text_size(px(11.0))
        .text_color(foreground)
        .when(toggle.checked, |this| this.bg(theme.accent))
        .when(!toggle.disabled, |this| this.cursor_pointer())
        .when(toggle.disabled, |this| this.cursor_default())
        .when(!toggle.checked && !toggle.disabled, |this| {
            this.hover(|style| style.bg(theme.muted))
        });

    if let Some(icon) = toggle.icon.clone() {
        element = element.child(Icon::new(icon).with_size(px(11.0)).text_color(foreground));
    }

    element
        .child(label)
        .tooltip(command_tooltip(&toggle.command, toggle.label.as_ref()))
        .when_some(badge, |this, badge| this.child(badge))
        .when(!toggle.disabled, |this| {
            this.on_click(dispatch(&toggle.command))
        })
}

/// 渲染一个下拉按钮（触发按钮 + 弹出菜单，菜单项按 id 派发）。
fn render_dropdown(
    dropdown: &RibbonDropdown,
    show_keytips: bool,
    pending: &str,
    _cx: &App,
) -> impl IntoElement {
    let label = dropdown.label.clone();
    let badge = dropdown_keytip(dropdown)
        .and_then(|keytip| keytip_badge(&keytip, pending, show_keytips, None));
    let items: Vec<(SharedString, SharedString, Option<serde_json::Value>, bool)> = dropdown
        .items
        .iter()
        .map(|item| {
            (
                item.command.clone(),
                command_label(&item.command, &item.label),
                item.params.clone(),
                item.checked,
            )
        })
        .collect();
    // 字体之类的长列表超过一屏时给出滚动条，否则底部项点不到。
    let scrollable = items.len() > 12;

    let mut trigger = crate::Button::new(SharedString::from(format!(
        "ribbon-dropdown-{}",
        dropdown.label
    )))
    .label(label.clone())
    .tooltip(label)
    // 与下方的小件同高（22px 一档），否则下拉会把整列撑胖。
    .xsmall()
    // 小尺寸后边框很淡，补一个下三角，让人看得出这里是下拉而不是普通标签。
    .dropdown_caret(true);

    if let Some(icon) = dropdown.icon.clone() {
        trigger = trigger.icon(icon);
    }

    let trigger = trigger.dropdown_menu(move |menu, _window, _cx| {
        let mut menu = menu.scrollable(scrollable);
        for (command, label, params, checked) in &items {
            let command = command.clone();
            let params = params.clone();
            menu = menu.item(
                crate::PopupMenuItem::new(label.clone())
                    .checked(*checked)
                    .on_click(move |_event, _window, cx| {
                        let _ = cx.dispatch_command_ref(&CommandRef::new(
                            command.clone(),
                            params.clone(),
                        ));
                    }),
            );
        }
        menu
    });

    h_flex()
        .items_center()
        .gap(px(4.0))
        .child(trigger)
        .when_some(badge, |this, badge| this.child(badge))
}

/// 渲染一个分裂按钮：主区域派发主命令 + 右侧下拉箭头展开附加项。
fn render_split(
    split: &RibbonSplitButton,
    show_keytips: bool,
    pending: &str,
    cx: &App,
) -> impl IntoElement {
    // 主区域直接复用普通按钮的渲染（含大/小与按键提示徽标）。
    let main_button = RibbonButton {
        command: split.command.clone(),
        label: split.label.clone(),
        icon: split.icon.clone(),
        large: split.large,
        disabled: false,
        keytip: split.keytip.clone(),
    };
    let main = if split.large {
        render_large_button(&main_button, show_keytips, pending, cx).into_any_element()
    } else {
        render_small_button(&main_button, show_keytips, pending, cx)
    };

    let items: Vec<(SharedString, SharedString, Option<serde_json::Value>, bool)> = split
        .items
        .iter()
        .map(|item| {
            (
                item.command.clone(),
                command_label(&item.command, &item.label),
                item.params.clone(),
                item.checked,
            )
        })
        .collect();
    let scrollable = items.len() > 12;

    let caret = crate::Button::new(SharedString::from(format!(
        "ribbon-split-{}-caret",
        split.command
    )))
    .compact()
    .icon(IconName::ChevronDown)
    .tooltip("更多选项")
    .dropdown_menu(move |menu, _window, _cx| {
        let mut menu = menu.scrollable(scrollable);
        for (command, label, params, checked) in &items {
            let command = command.clone();
            let params = params.clone();
            menu = menu.item(
                crate::PopupMenuItem::new(label.clone())
                    .checked(*checked)
                    .on_click(move |_event, _window, cx| {
                        let _ = cx.dispatch_command_ref(&CommandRef::new(
                            command.clone(),
                            params.clone(),
                        ));
                    }),
            );
        }
        menu
    });

    h_flex()
        .items_center()
        .gap(px(1.0))
        .child(main)
        .child(caret)
}

/// 渲染一个库：触发按钮展开图标网格，点击单元格派发其命令。
fn render_gallery(
    gallery: &RibbonGallery,
    show_keytips: bool,
    pending: &str,
    _cx: &App,
) -> impl IntoElement {
    let label = gallery.label.clone();
    let badge = gallery_keytip(gallery)
        .and_then(|keytip| keytip_badge(&keytip, pending, show_keytips, None));
    let columns = gallery.columns;
    let tile_width = gallery.tile_width;
    let menu_width = gallery.menu_width;
    let items: std::rc::Rc<Vec<GalleryEntry>> = std::rc::Rc::new(
        gallery
            .items
            .iter()
            .map(|item| GalleryEntry {
                command: item.command.clone(),
                label: command_label(&item.command, &item.label),
                icon: item.icon.clone(),
                selected: item.selected,
                on_hover: item.on_hover.clone(),
                text_style: item.text_style.clone(),
            })
            .collect(),
    );

    let mut trigger = crate::Button::new(SharedString::from(format!(
        "ribbon-gallery-{}",
        gallery.label
    )))
    .label(label.clone())
    .tooltip(label);

    if let Some(icon) = gallery.icon.clone() {
        trigger = trigger.icon(icon);
    }

    let trigger = trigger.dropdown_menu(move |menu, _window, _cx| {
        let items = items.clone();
        menu.max_w(px(menu_width))
            .item(crate::PopupMenuItem::element(move |_window, cx| {
                gallery_grid(&items, columns, tile_width, cx)
            }))
    });

    h_flex()
        .items_center()
        .gap(px(4.0))
        .child(trigger)
        .when_some(badge, |this, badge| this.child(badge))
}

/// 库网格中的一项（渲染用的展开数据）。
struct GalleryEntry {
    command: SharedString,
    label: SharedString,
    icon: Option<IconName>,
    selected: bool,
    on_hover: Option<RibbonGalleryHover>,
    text_style: Option<RibbonGalleryTextStyle>,
}

/// 构建库的图标网格（点击单元格派发对应命令，并冒泡到弹出项以关闭弹层）。
fn gallery_grid(
    items: &[GalleryEntry],
    columns: usize,
    tile_width: f32,
    cx: &App,
) -> crate::AnyElement {
    let theme = cx.theme();
    let mut grid = v_flex().gap(px(4.0));

    for chunk in items.chunks(columns.max(1)) {
        let mut row = h_flex().gap(px(4.0));
        for entry in chunk {
            let command = entry.command.clone();
            let mut cell = v_flex()
                .id(entry.command.clone())
                .w(px(tile_width))
                .items_center()
                .gap(px(2.0))
                .p(px(4.0))
                .rounded_md()
                .cursor_pointer()
                .when(entry.selected, |this| {
                    this.border_1().border_color(theme.accent)
                })
                .hover(|style| style.bg(theme.muted));
            if let Some(icon) = entry.icon.clone() {
                cell = cell.child(Icon::new(icon).with_size(px(20.0)));
            }
            let mut label = div()
                .text_size(px(10.0))
                .text_center()
                .child(entry.label.clone());
            if let Some(style) = entry.text_style.clone() {
                label = label.text_size(px(style.font_size));
                if style.bold {
                    label = label.font_weight(crate::FontWeight::BOLD);
                }
                if style.italic {
                    label = label.italic();
                }
                if let Some(family) = style.font_family {
                    label = label.font_family(family);
                }
                if let Some(color) = style.color {
                    label = label.text_color(color);
                }
            }
            cell = cell.child(label);
            let hover_command = entry.command.clone();
            cell = cell.when_some(entry.on_hover.clone(), |this, on_hover| {
                this.on_hover(move |hovered, window, cx| {
                    on_hover(&hover_command, *hovered, window, cx);
                })
            });
            row = row.child(
                cell.tooltip(command_tooltip(&command, Some(&entry.label)))
                    .on_click(move |_event, _window, cx| {
                        let _ = cx.dispatch_command_ref(&CommandRef::plain(command.clone()));
                    }),
            );
        }
        grid = grid.child(row);
    }

    grid.into_any_element()
}

/// 渲染一个组合框：展示当前值，下拉选择后派发对应命令。
fn render_combo(
    combo: &RibbonComboBox,
    show_keytips: bool,
    pending: &str,
    _cx: &App,
) -> impl IntoElement {
    let current = combo
        .selected
        .and_then(|ix| combo.items.get(ix))
        .map(|item| command_label(&item.command, &item.label))
        .unwrap_or_else(|| combo.placeholder.clone());
    let badge =
        combo_keytip(combo).and_then(|keytip| keytip_badge(&keytip, pending, show_keytips, None));
    let selected = combo.selected;
    let items: Vec<(SharedString, SharedString)> = combo
        .items
        .iter()
        .map(|item| {
            (
                item.command.clone(),
                command_label(&item.command, &item.label),
            )
        })
        .collect();

    let mut trigger = crate::Button::new(SharedString::from(format!("ribbon-combo-{}", combo.id)))
        .label(current)
        .tooltip("选择选项")
        .icon(IconName::ChevronsUpDown);

    if let Some(width) = combo.width {
        trigger = trigger.w(px(width));
    }

    let trigger = trigger.dropdown_menu(move |menu, _window, _cx| {
        let mut menu = menu;
        for (index, (command, label)) in items.iter().enumerate() {
            let command = command.clone();
            menu = menu.item(
                crate::PopupMenuItem::new(label.clone())
                    .checked(selected == Some(index))
                    .on_click(move |_event, _window, cx| {
                        let _ = cx.dispatch_command_ref(&CommandRef::plain(command.clone()));
                    }),
            );
        }
        menu
    });

    h_flex()
        .items_center()
        .gap(px(4.0))
        .child(trigger)
        .when_some(badge, |this, badge| this.child(badge))
}

#[cfg(test)]
mod tests {
    // 注：不能 `use super::*`——本模块的 glob 会把 `crate::test` 带进来遮蔽内置 `#[test]`。
    use super::{
        Ribbon, RibbonComboBox, RibbonComboBoxItem, RibbonGallery, RibbonGalleryItem,
        RibbonGalleryTextStyle, RibbonGroup, RibbonItem, RibbonSplitButton, RibbonState, RibbonTab,
        command_label, command_tip_text,
    };
    use crate::keytips::KeyTipScope;
    use crate::{
        AppContext as _, CommandRegistry, CommandStatus, Context, Entity, IntoElement, Render,
        SharedString, Window,
    };

    /// 供按键提示测试使用的、登记了提示键的命令。
    fn demo_save() -> crate::CommandDescriptor {
        crate::CommandDescriptor::new("rgpui_test::RibbonSave", "保存")
            .with_category("测试")
            .with_description("保存当前文档")
            .with_keystroke("Ctrl+S")
            .with_keytip("S")
    }

    crate::register_command!(demo_save);

    /// 测试宿主视图：持有一个 [`RibbonState`] 实体并渲染功能区。
    struct Probe {
        state: Entity<RibbonState>,
    }

    impl Render for Probe {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            Ribbon::new(
                &self.state,
                vec![
                    RibbonTab::new("home", "开始").keytip("H").group(
                        RibbonGroup::new("剪贴板")
                            .item(
                                RibbonItem::button("rgpui_test::Open")
                                    .label("打开")
                                    .keytip("O"),
                            )
                            .item(
                                RibbonItem::split("rgpui_test::RibbonSave")
                                    .label("保存")
                                    .keytip("S")
                                    .item(super::RibbonDropdownItem::new("rgpui_test::Quit")),
                            )
                            .item(
                                RibbonItem::gallery("样式")
                                    .keytip("Y")
                                    .columns(2)
                                    .item(RibbonGalleryItem::new("rgpui_test::Open").selected(true))
                                    .item(RibbonGalleryItem::new("rgpui_test::Quit")),
                            )
                            .item(
                                RibbonItem::combobox("size")
                                    .selected(0)
                                    .placeholder("字号")
                                    .item(RibbonComboBoxItem::new("rgpui_test::Open")),
                            )
                            .item(RibbonItem::separator()),
                    ),
                    RibbonTab::new("insert", "插入").keytip("N").group(
                        RibbonGroup::new("插入").item(RibbonItem::button("rgpui_test::Quit")),
                    ),
                ],
            )
        }
    }

    /// 类似 [`Probe`]，但只用于按键提示状态测试。
    fn probe_tabs() -> Vec<RibbonTab> {
        vec![
            RibbonTab::new("home", "开始").keytip("H").group(
                RibbonGroup::new("剪贴板").item(
                    RibbonItem::button("rgpui_test::Open")
                        .label("打开")
                        .keytip("O"),
                ),
            ),
            RibbonTab::new("insert", "插入").keytip("N").group(
                RibbonGroup::new("插入").item(RibbonItem::button("rgpui_test::Quit").keytip("Q")),
            ),
        ]
    }

    /// 状态默认选中第 0 个选项卡。
    #[rgpui::test]
    fn state_defaults_to_first_tab(cx: &mut crate::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let state = cx.new(|cx| RibbonState::new(cx));
            Probe { state }
        });
        let state = view.read_with(cx, |probe, _| probe.state.clone());
        assert_eq!(state.read_with(cx, |state, _| state.active_tab()), 0);
    }

    /// 上下文选项卡消失后回落到此前选中的常驻选项卡，而不是跳回第一个。
    #[rgpui::test]
    fn context_tab_removal_falls_back_to_pinned_tab(cx: &mut crate::TestAppContext) {
        use super::RibbonContext;
        use crate::rgb;

        // 空宿主只持有状态，不渲染 Ribbon，避免测试宿主自身的固定标签列表干扰同步。
        struct StateProbe {
            state: Entity<RibbonState>,
        }
        impl Render for StateProbe {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                crate::div()
            }
        }

        let base = || {
            vec![
                RibbonTab::new("home", "开始"),
                RibbonTab::new("insert", "插入"),
                RibbonTab::new("review", "审阅"),
            ]
        };
        let with_context = || {
            let mut tabs = base();
            tabs.push(
                RibbonTab::new("picture-format", "图片格式")
                    .context(RibbonContext::new("图片工具", rgb(0x2e7d32))),
            );
            tabs
        };

        let (view, cx) = cx.add_window_view(|_window, cx| StateProbe {
            state: cx.new(|cx| RibbonState::new(cx)),
        });
        let state = view.read_with(cx, |probe, _| probe.state.clone());

        // 用户手动选中「审阅」，随后选区出现图片上下文选项卡。
        state.update(cx, |state, cx| state.set_active_tab(2, cx));
        state.update(cx, |state, cx| state.sync_tabs(&base(), cx));
        state.update(cx, |state, cx| state.sync_tabs(&with_context(), cx));
        assert_eq!(state.read_with(cx, |state, _| state.active_tab()), 2);

        // 点击上下文选项卡后取消选区：应回到「审阅」而非「开始」。
        state.update(cx, |state, cx| state.set_active_tab(3, cx));
        state.update(cx, |state, cx| state.sync_tabs(&base(), cx));
        assert_eq!(state.read_with(cx, |state, _| state.active_tab()), 2);
        assert_eq!(
            state.read_with(cx, |state, _| state.pinned_tab_id().cloned()),
            Some(SharedString::from("review"))
        );
    }

    /// 选项卡提示键：显式覆盖优先，否则从标签派生。
    #[test]
    fn tab_keytip_derives_from_label() {
        assert_eq!(
            super::tab_keytip(&RibbonTab::new("x", "Home")).as_ref(),
            "H"
        );
        assert_eq!(
            super::tab_keytip(&RibbonTab::new("x", "主页").keytip("Z")).as_ref(),
            "Z"
        );
    }

    /// 命令项提示键优先取注册表登记值，显式覆盖优先级最高。
    #[test]
    fn item_keytip_prefers_registry_then_override() {
        let command = SharedString::from("rgpui_test::RibbonSave");
        let from_registry = super::item_keytip(&command, &None, &None);
        assert_eq!(from_registry.as_deref(), Some("S"));

        let overridden = super::item_keytip(&command, &None, &Some(SharedString::from("X")));
        assert_eq!(overridden.as_deref(), Some("X"));
    }

    /// 显式标签优先于注册表标签。
    #[test]
    fn command_label_prefers_override() {
        let command = SharedString::from("rgpui_test::Open");
        let label = command_label(&command, &Some(SharedString::from("自定义")));
        assert_eq!(label.as_ref(), "自定义");
    }

    /// 未显式指定时从命令注册表读取标签。
    #[test]
    fn command_label_falls_back_to_registry() {
        let command = SharedString::from("rgpui_test::Open");
        let label = command_label(&command, &None);
        assert_eq!(label.as_ref(), "打开");
    }

    /// 未登记的命令回退为命令 id。
    #[test]
    fn command_label_falls_back_to_id() {
        let command = SharedString::from("rgpui_test::Missing");
        let label = command_label(&command, &None);
        assert_eq!(label, command);
    }

    /// 功能区零交互代码可绘制，切换选项卡后可重绘。
    #[rgpui::test]
    fn renders_and_switches_tabs(cx: &mut crate::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let state = cx.new(|cx| RibbonState::new(cx));
            cx.observe(&state, |_, _, cx| cx.notify()).detach();
            Probe { state }
        });

        cx.update(|window, cx| {
            _ = window.draw(cx);
        });

        let state = view.read_with(cx, |probe, _| probe.state.clone());
        state.update(cx, |state, cx| state.set_active_tab(1, cx));
        assert_eq!(state.read_with(cx, |state, _| state.active_tab()), 1);

        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    /// 挂载右键菜单构建器与库项悬停回调后，功能区渲染保持稳定。
    #[rgpui::test]
    fn renders_with_item_context_menu_and_gallery_hover(cx: &mut crate::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        let hovered = Rc::new(Cell::new(0));
        let hovered_for_item = hovered.clone();
        let (_view, cx) =
            cx.add_window_view(|_window, cx| {
                let state = cx.new(|cx| RibbonState::new(cx));
                cx.observe(&state, |_, _, cx| cx.notify()).detach();
                struct MenuProbe {
                    state: Entity<RibbonState>,
                    hovered: Rc<Cell<usize>>,
                }
                impl Render for MenuProbe {
                    fn render(
                        &mut self,
                        _window: &mut Window,
                        _cx: &mut Context<Self>,
                    ) -> impl IntoElement {
                        let hovered = self.hovered.clone();
                        Ribbon::new(
                            &self.state,
                            vec![RibbonTab::new("home", "开始").group(
                                RibbonGroup::new("样式").item(RibbonItem::gallery("样式").item(
                                    RibbonGalleryItem::new("rgpui_test::RibbonSave").on_hover(
                                        move |_, _, _, _| {
                                            hovered.set(hovered.get() + 1);
                                        },
                                    ),
                                )),
                            )],
                        )
                        .on_item_context_menu(|command, menu, _, _| {
                            menu.item(crate::PopupMenuItem::new(command.to_string()))
                        })
                    }
                }
                MenuProbe {
                    state,
                    hovered: hovered_for_item,
                }
            });
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
        assert_eq!(hovered.get(), 0);
    }

    /// 样式库支持按真实排版渲染文字预览，并自定义单元格/菜单宽度。
    #[rgpui::test]
    fn gallery_text_style_and_tile_width_render(cx: &mut crate::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let state = cx.new(|cx| RibbonState::new(cx));
            cx.observe(&state, |_, _, cx| cx.notify()).detach();
            struct GalleryProbe {
                state: Entity<RibbonState>,
            }
            impl Render for GalleryProbe {
                fn render(
                    &mut self,
                    _window: &mut Window,
                    _cx: &mut Context<Self>,
                ) -> impl IntoElement {
                    Ribbon::new(
                        &self.state,
                        vec![
                            RibbonTab::new("home", "开始").group(
                                RibbonGroup::new("样式").item(
                                    RibbonItem::gallery("样式")
                                        .columns(3)
                                        .tile_width(112.0)
                                        .menu_width(360.0)
                                        .item(
                                            RibbonGalleryItem::new("rgpui_test::Heading1")
                                                .label("标题 1")
                                                .text_style(
                                                    RibbonGalleryTextStyle::new(17.0)
                                                        .bold()
                                                        .font_family("宋体")
                                                        .color(crate::Hsla::default()),
                                                ),
                                        ),
                                ),
                            ),
                        ],
                    )
                }
            }
            GalleryProbe { state }
        });
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
        let state = view.read_with(cx, |probe, _| probe.state.clone());
        assert_eq!(state.read_with(cx, |state, _| state.active_tab()), 0);
    }

    /// 分组对话框启动器可参与按键提示，并随功能区稳定渲染。
    #[rgpui::test]
    fn dialog_launcher_registered_and_rendered(cx: &mut crate::TestAppContext) {
        let tab = RibbonTab::new("home", "开始").group(
            RibbonGroup::new("字体")
                .item(RibbonItem::button("rgpui_test::RibbonSave").label("加粗"))
                .dialog_launcher("rgpui_test::Open")
                .dialog_launcher_keytip("Z"),
        );
        let controls = RibbonState::control_commands(Some(&tab));
        assert!(controls.contains(&(
            SharedString::from("Z"),
            SharedString::from("rgpui_test::Open")
        )));

        let (view, cx) = cx.add_window_view(|_window, cx| {
            let state = cx.new(|cx| RibbonState::new(cx));
            cx.observe(&state, |_, _, cx| cx.notify()).detach();
            struct LauncherProbe {
                state: Entity<RibbonState>,
            }
            impl Render for LauncherProbe {
                fn render(
                    &mut self,
                    _window: &mut Window,
                    _cx: &mut Context<Self>,
                ) -> impl IntoElement {
                    Ribbon::new(
                        &self.state,
                        vec![
                            RibbonTab::new("home", "开始").group(
                                RibbonGroup::new("字体")
                                    .item(
                                        RibbonItem::button("rgpui_test::RibbonSave").label("加粗"),
                                    )
                                    .dialog_launcher("rgpui_test::Open")
                                    .dialog_launcher_keytip("Z"),
                            ),
                        ],
                    )
                }
            }
            LauncherProbe { state }
        });
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
        let state = view.read_with(cx, |probe, _| probe.state.clone());
        assert_eq!(state.read_with(cx, |state, _| state.active_tab()), 0);
    }

    /// 按键提示：默认隐藏，`Alt`/`F10` 进入选项层，逐层按键选择选项卡并派发命令。
    #[rgpui::test]
    fn keytip_flow_selects_tab_and_dispatches(cx: &mut crate::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let state = cx.new(|cx| RibbonState::new(cx));
            cx.observe(&state, |_, _, cx| cx.notify()).detach();
            Probe { state }
        });
        let state = view.read_with(cx, |probe, _| probe.state.clone());
        assert_eq!(
            state.read_with(cx, |state, _| state.keytip_scope()),
            KeyTipScope::Hidden
        );

        // 进入按键提示模式 -> 选项卡层。
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.show_keytips(window, cx));
        });
        assert_eq!(
            state.read_with(cx, |state, _| state.keytip_scope()),
            KeyTipScope::Tabs
        );

        let tabs = probe_tabs();
        let tab_keytips: Vec<SharedString> = tabs.iter().map(super::tab_keytip).collect();
        let controls = RibbonState::control_commands(tabs.first());

        // 按 H -> 切到「开始」并进入其命令层。
        state.update(cx, |state, cx| {
            state.handle_key("h", &tab_keytips, &controls, cx);
        });
        assert_eq!(state.read_with(cx, |state, _| state.active_tab()), 0);
        assert_eq!(
            state.read_with(cx, |state, _| state.keytip_scope()),
            KeyTipScope::Controls
        );

        // 按 O -> 命中「打开」，退出按键提示模式。
        state.update(cx, |state, cx| {
            state.handle_key("o", &tab_keytips, &controls, cx);
        });
        assert_eq!(
            state.read_with(cx, |state, _| state.keytip_scope()),
            KeyTipScope::Hidden
        );

        // 命中不到的按键保持等待，Esc 退出。
        cx.update(|window, cx| {
            state.update(cx, |state, cx| state.show_keytips(window, cx));
        });
        state.update(cx, |state, cx| {
            state.handle_key("escape", &tab_keytips, &controls, cx);
        });
        assert_eq!(
            state.read_with(cx, |state, _| state.keytip_scope()),
            KeyTipScope::Hidden
        );
    }

    /// 折叠态默认关闭；切换后生效；折叠态下点击选项卡会展开并切换。
    #[rgpui::test]
    fn collapse_toggles_and_tab_click_expands(cx: &mut crate::TestAppContext) {
        let (view, cx) = cx.add_window_view(|_window, cx| {
            let state = cx.new(|cx| RibbonState::new(cx));
            cx.observe(&state, |_, _, cx| cx.notify()).detach();
            Probe { state }
        });
        let state = view.read_with(cx, |probe, _| probe.state.clone());

        assert!(!state.read_with(cx, |state, _| state.is_collapsed()));
        state.update(cx, |state, cx| state.toggle_collapsed(cx));
        assert!(state.read_with(cx, |state, _| state.is_collapsed()));

        // 折叠态下点击（激活）第二个选项卡：切换并展开。
        state.update(cx, |state, cx| state.activate_tab(1, cx));
        assert_eq!(state.read_with(cx, |state, _| state.active_tab()), 1);
        assert!(!state.read_with(cx, |state, _| state.is_collapsed()));

        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    /// 分裂 / 库 / 组合框均参与按键提示导航，命中其默认命令。
    #[test]
    fn control_commands_include_split_gallery_combo() {
        let tabs = [RibbonTab::new("home", "开始").group(
            RibbonGroup::new("组")
                .item(
                    RibbonItem::split("rgpui_test::RibbonSave")
                        .label("保存")
                        .keytip("S")
                        .item(super::RibbonDropdownItem::new("rgpui_test::Quit")),
                )
                .item(
                    RibbonItem::gallery("样式")
                        .keytip("Y")
                        .item(RibbonGalleryItem::new("rgpui_test::Open")),
                )
                .item(
                    RibbonItem::combobox("size")
                        .keytip("Z")
                        .selected(1)
                        .item(RibbonComboBoxItem::new("rgpui_test::Open"))
                        .item(RibbonComboBoxItem::new("rgpui_test::Quit")),
                ),
        )];
        let controls = RibbonState::control_commands(tabs.first());

        // 分裂按钮命中主命令、库命中首项、组合框命中当前选中项。
        assert!(controls.contains(&(
            SharedString::from("S"),
            SharedString::from("rgpui_test::RibbonSave")
        )));
        assert!(controls.contains(&(
            SharedString::from("Y"),
            SharedString::from("rgpui_test::Open")
        )));
        assert!(controls.contains(&(
            SharedString::from("Z"),
            SharedString::from("rgpui_test::Quit")
        )));
    }

    /// 库 / 组合框的提示键：显式覆盖优先，其次从标签派生。
    #[test]
    fn gallery_and_combo_keytip_fallback() {
        let gallery = RibbonGallery::new("Styles").item(RibbonGalleryItem::new("rgpui_test::Open"));
        assert_eq!(super::gallery_keytip(&gallery).as_deref(), Some("S"));

        // 组合框优先取当前项注册表提示（demo_save 登记了 "S"）。
        let combo = RibbonComboBox::new("size")
            .selected(0)
            .item(RibbonComboBoxItem::new("rgpui_test::RibbonSave"));
        assert_eq!(super::combo_keytip(&combo).as_deref(), Some("S"));

        // 显式覆盖优先级最高。
        let combo = combo.keytip("K");
        assert_eq!(super::combo_keytip(&combo).as_deref(), Some("K"));
    }

    /// 分裂按钮由主按钮与下拉箭头组成，且携带附加项。
    #[test]
    fn split_button_builders() {
        let split = RibbonSplitButton::new("rgpui_test::RibbonSave")
            .label("保存")
            .large()
            .item(super::RibbonDropdownItem::new("rgpui_test::Quit"));
        assert!(split.large);
        assert_eq!(split.items.len(), 1);
        let item: RibbonItem = split.into();
        assert!(matches!(item, RibbonItem::Split(_)));
    }

    /// 控件提示与命令注册表、状态提供者同源：展示描述、默认快捷键与禁用原因。
    #[test]
    fn command_tip_follows_registry_and_status() {
        let _ = CommandRegistry::set_status_provider(std::sync::Arc::new(|id: &str| {
            if id == "rgpui_test::RibbonSave" {
                CommandStatus::disabled("请先打开文档")
            } else {
                CommandStatus::ENABLED
            }
        }));
        let tip = command_tip_text("rgpui_test::RibbonSave", None);
        assert!(tip.contains("保存"), "{tip}");
        assert!(tip.contains("保存当前文档"), "{tip}");
        assert!(tip.contains("Ctrl+S"), "{tip}");
        assert!(tip.contains("不可用：请先打开文档"), "{tip}");

        let overridden = command_tip_text(
            "rgpui_test::RibbonSave",
            Some(&SharedString::from("另存为")),
        );
        assert!(overridden.starts_with("另存为"), "{overridden}");
        assert!(overridden.contains("Ctrl+S"), "{overridden}");
    }
}
