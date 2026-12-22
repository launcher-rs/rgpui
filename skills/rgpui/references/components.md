# 扩展组件（Components）

**目录：** [概述](#概述) · [导入与初始化](#导入与初始化) · [选择类](#选择类) · [日期/颜色/命令](#日期颜色命令) · [布局与导览](#布局与导览) · [数据展示](#数据展示) · [输入类](#输入类) · [反馈/动画](#反馈动画) · [feature 门控组件](#feature-门控组件) · [最佳实践](#最佳实践)

## 概述

扩展组件库位于 `crates/rgpui/src/components/`，原独立 `rgpui-ui` crate 并入核心
（`components/mod.rs:1-8`）。`pub mod components;`（`rgpui.rs:246`）→ 可用
`rgpui::components::X`，多数经 `pub use components::*`（`rgpui.rs:525`）也在 crate 根；
**prelude 含 `pub use crate::components::*`**（`prelude.rs:21`），故多数可直接用。

约 60 个组件。feature 门控：`charts`（图表，`mod.rs:86-87`/`167-168`）、
`effects`（aurora/confetti/marquee/particle_emitter/ripple/shimmer/pulse_indicator）、
`qr-code`、`dom-backend`（dom_svg）、`screen-capture`（吸管 `eyedropper`，非 components
目录，见「日期/颜色/命令」）。

## 导入与初始化

`components::init(cx)`（`mod.rs:171`）注册 inline_edit / otp_input / image_viewer /
tree 的快捷键。由统一 `init.rs:30` 调用。

## 选择类

**Select**（`select.rs:11`）：`new(Vec<SharedString>)`（`:30`）、`id`（`:42`）、
`selected(Option<usize>)`（`:48`）、`placeholder`（`:54`）、`on_change`（`:60`），`impl Styled`。
下拉（DropdownMenu）里 `match_trigger_width(true)` 对齐宽度。

**Combobox**（`combobox.rs:14`）：`new(window, cx)`（`:37`）、`items(Vec<SharedString>)`（`:73`）、
`multiple(bool)`（`:81`）、`on_change`（`:87`）、`input() -> &Entity<InputState>`（`:96`）、
`selected() -> &[usize]`（`:101`），`impl Render`（`:143`）。

**SegmentedNav**（`segmented_nav.rs:105`）：`new(id, Entity<SegmentedNavState>)`（`:124`）、
`item(id, label)`（`:137`）、`size(SegmentedNavSize)`（`:146`）、`duration(Duration)`（`:152`）、
`on_change`（`:158`）。状态 `SegmentedNavState::new(active)`（`:72`）。

**NavigationMenu**（`navigation_menu.rs:71`）：`new()`（`:90`）、`orientation(...)`（`:103`）、
`item(NavigationMenuItem<T>)`（`:109`）/`items`（`:115`）、`selected_id(T)`（`:121`）、
`expanded_ids(Vec<T>)`（`:127`）、`on_change`（`:133`）、`on_toggle`（`:142`）。
`NavigationMenuItem<T>`（`:20`）：`new(id, label)`（`:35`）、`with_icon`（`:46`）、
`disabled`（`:52`）、`with_children`（`:58`）。

**TagInput**（`tag_input.rs:147`）：`new(Entity<TagInputState>)`（`:164`）、`placeholder`（`:176`）、
`disabled`（`:182`）、`suggestions`（`:188`）、`on_change`（`:194`）。
状态 `TagInputState`（`:9`）：`new`（`:20`）、`with_tags`（`:30`）、`tags`（`:44`）、
`set_tags`（`:49`）、`add_tag`（`:55`）、`remove_tag`（`:74`）、`clear_tags`（`:90`）、
`set_max_tags`（`:120`）。

## 日期/颜色/命令

**DatePicker**（`date_picker.rs:32`，状态实体，`impl Render` `:207`，经
`cx.new(|cx| DatePickerState::new(cx))` 创建后直接嵌入实体）：构建 `new(cx)`（`:51`）、
`select(NaiveDate)`（`:65`，预填选中并切月）、`on_change`（`:73`）、
`on_close`（`:82`，`Esc` 关闭回调，弹窗由父组件隐藏）；读取 `selected() -> Option<NaiveDate>`
（`:91`）、`active_day() -> NaiveDate`（`:96`）；`focus(window, cx)`（`:101`，弹窗打开后
调用即可纯键盘操作）。键盘：方向键 ±1 / ±7 天、`Home` / `End` 周首周末、`PageUp` /
`PageDown` 换月（日期钳制）、`Enter` / `Space` 选中、`Esc` 关闭。无障碍：面板
`Role::Grid`（`key_context("DatePicker")`）、日期格 `Role::GridCell` + `aria_selected`，
活动日经 `aria_active_descendant` 报告；活动日描边、选中日填充。

**ColorPickerState**（`color_picker.rs:18`，状态实体，`impl Render` `:305`，经
`cx.new(|cx| ColorPickerState::new(window, cx))` 创建后**直接嵌入实体**；没有独立的
`ColorPicker` 元素类型）。构建：`new(window, cx)`（`:49`）、`color(Hsla)`（`:114`）、
`on_change`（`:120`，`Fn(Hsla, &mut Window, &mut App) + Send + Sync + 'static`）、
`show_palette(bool)`（`:129`，是否显示主题色板与最近颜色，默认开）、
`recent_limit(usize)`（`:135`，最小 1，默认 `RECENT_COLORS_LIMIT` = 12）。
读写：`color_value() -> Hsla`（`:141`）、`recents() -> &[Hsla]`（`:146`，最新在前）、
`push_recent(color, cx) -> bool`（`:151`，去重置顶 + 截断，返回列表是否变化）、
`clear_recents(cx)`（`:160`）、`set_color(color, window, cx)`（`:187`，直接应用颜色：
同步三滑块与 hex 并触发 `on_change`，颜色以传入值为准不受滑块步长量化）、
`begin_eyedropper(cx)`（`:171`，启动吸管，`screen-capture` feature 门控；取回的色经
`pending_pick` 在下一次 render 应用）。最近颜色记录时机：点色板色块、hex 输入框回车、
或应用显式 `push_recent`。示例：`cargo run -p showcase --bin creative_gallery -- color_picker`。

**ColorPalette**（`color_palette.rs:75`，`#[derive(IntoElement)]` 色块自动换行网格，
无 feature 门控；可作取色器快捷色板，也可独立用于「选一个预设色」）：
`new(id)`（`:92`，id 在父级内唯一）、`colors(impl IntoIterator<Item = Hsla>)`（`:104`）、
`selected(Option<Hsla>)`（`:110`，同色色块加描边）、`swatch_size(f32)`（`:116`，边长像素
最小 6，默认 `SWATCH_SIZE` = 16）、`gap(f32)`（`:122`，非负，默认 `SWATCH_GAP` = 4）、
`on_select(F)`（`:128`，`Fn(Hsla, &mut Window, &mut App) + 'static`）、
`on_select_arc(Arc<dyn Fn(Hsla, &mut Window, &mut App) + 'static>)`（`:137`，多色板共享
同一回调）。色板构建器：`theme_palette(cx: &App) -> Vec<Hsla>`（`:41`，主题主色/语义色/
命名色共 18 项）、`color_name_palette(scale) -> Vec<Hsla>`（`:66`，指定色阶
50–950 的全部命名色，非法色阶回退 500）；最近颜色维护为纯函数
`push_recent(&mut Vec<Hsla>, Hsla, limit) -> bool`（`:28`，已存在先移除再置顶、截断到
limit，已在首位且未超限返回 `false`），上限常量 `RECENT_COLORS_LIMIT = 12`（`:19`）。

**吸管（屏幕取色）**（`screen-capture` feature 门控：`pub mod eyedropper;` `rgpui.rs:315`，
`Cargo.toml` `screen-capture = ["scap"]`）：`open_eyedropper(cx, on_result)`
（`eyedropper.rs:70`）抓主屏**首帧**打开全屏冻结 Overlay（十字线 + 9×9 放大镜 +
HEX/RGB 信息条；启动推流取首帧即停流，全程内存不落盘），左键确认、右键/`Esc` 取消；
`EyedropperResult`（`:55`）为 `Picked(Hsla)` / `Cancelled` / `Failed(SharedString)`
（不支持环境 / 无捕获源 / 推流启动失败 / 首帧超时 / 开窗失败等中文原因），回调在主线程
`App` 上下文恰好触发一次。`ColorPickerState::begin_eyedropper` 即其接线。

**CommandPalette**（`command_palette.rs:220`）：`new(window, cx, Vec<Command>)`（`:235`）、
`on_close`（`:264`）。`CommandPaletteState`（`:130`）：`new(commands)`（`:145`）、
`update_search(String)`（`:158`）、`select_previous`/`select_next`（`:179`/`:186`）、
`execute_selected(window, cx) -> bool`（`:193`）、`filtered_commands()`（`:208`）、
`selected_index()`（`:213`）。`Command`（`:17`）：`new(id, name)`（`:38`）、`description`（`:56`）、
`icon`（`:64`）、`category`（`:70`）、`shortcut`（`:76`）、`on_select`（`:82`）。

## 布局与导览

**SplitPane**（`split_pane.rs`）：`SplitPane::new(Entity<SplitPaneState>)`（`:309`）、
`show_collapse_buttons(bool)`、`on_resize`；状态 `SplitPaneState::new(cx)`（`:80`）；
键盘 `focus(window, cx)`（`:240`）与 `on_key_down`（`:246`）：分隔条可 Tab 聚焦，
沿分隔方向的方向键按 1%（`Shift` 10%）调整、`Home` / `End` 到最小 / 最大、
`Enter` / `Space` 折叠或展开第一个面板（折叠后焦点落在展开按钮上，键盘不中断）。
分隔条无障碍为 `Role::Splitter` + `aria_numeric_value`（百分比）/ min / max /
`aria_orientation`。
枚举 `SplitDirection`（`:15`）、`SplitPaneEvent`（`:25`）、`CollapsiblePane`（`:45`）。
`impl EventEmitter<SplitPaneEvent>`（`:280`）。

**Resizable**（`resizable.rs`）：`ResizablePanelGroup`（`:285`）：`axis(Axis)`（`:308`）、
`group(ResizablePanelGroup)`（`:329`）；`ResizablePanel`（`:394`）：`child`（`:429`）、
`visible(bool)`（`:435`）、`size`（`:441`）、`size_range`（`:447`）、`min_size`/`max_size`（`:453`/`:459`）。
状态 `ResizableState::new(cx)`（`:58`）：`insert_panel`（`:69`）、`remove_panel`（`:92`）、
`sizes`（`:112`）、`total_size`（`:117`）。`ResizablePanelEvent`（`:31`）。

**DockArea**（`dock.rs:321`）：`new(Entity<DockAreaState>)`（`:328`）。状态
`DockAreaState`（`:97`）：`new`（`:108`）、`add_panel`（`:120`）、`remove_panel`（`:137`）、
`move_panel`（`:159`）、`set_active`（`:169`）、`set_visible`（`:181`）、`is_visible`（`:194`）、
`set_left_width`/`set_right_width`/`set_bottom_height`（`:201`/`:207`/`:213`）、
`layout_json()`（`:240`）、`restore_layout(json, cx)`（`:270`）。
`DockPanel::new(...)`（`:74`）、`closable(bool)`（`:90`）。`DockPosition`（`:14`）。

**Sidebar**（`sidebar.rs:94`）：`new()`（`:118`）。`SidebarSection::new(title, Vec<SidebarItem>)`（`:77`）。
`SidebarItem::new(id, label)`（`:28`）。

**ViewRouter**（`view_router.rs:182`）：`new(id, Entity<ViewRouterState>)`（`:195`）、
`transition(PageTransition)`（`:205`）。状态（`:48`）：`new`（`:67`）、`push`（`:80`）、
`pop`（`:97`）、`replace`（`:108`）、`current_id`（`:155`）、`can_go_back`（`:160`）、
`depth`（`:165`）。`PageTransition`（`:10`）。

**BottomSheet**（`bottom_sheet.rs:37`）：`new()`（`:62`）、`size(BottomSheetSize)`（`:78`）、
`height`（`:84`）、`title`（`:91`）、`description`（`:97`）、`content`（`:103`）、
`actions`（`:109`）、`show_drag_handle`（`:115`）、`close_on_backdrop_click`（`:121`）、
`on_close`（`:127`）。

**BottomNav**（`bottom_nav.rs`）：`BottomNavItem::new(id, icon, label)`、`badge(...)`；
`BottomNav::new(id)`、`items(...)`、`selected(...)`、`on_select(fn(&SharedString, &mut Window, &mut App))`。
用于移动端主导航（底部标签栏）。

**AppShell**（`app_shell.rs`）：一份目的地数据按窗口档位切底栏 / rail / 抽屉；
`new(id)`、`destinations(...)`、`selected(...)`、`on_select(...)`、`top_bar(...)`、`title(...)`、
`content(...)`、`fab(...)`、`overlay(...)`、`size_class(WindowSizeClass)`。
默认用 `WindowSizeClass::from_window(window)`；`size_class(WindowSizeClass::Compact)` 可显式锁定手机形态
（Android 横屏/分屏仍保留 `BottomNav`，不切到 `NavRail`）。档位解析见
`layout/size_class.rs` 的 `WindowSizeClass::resolve(override, actual)`。

**Fab**（`fab.rs`）：`Fab::new(id, icon)`、`label(...)`、`size(FabSize::{Sm,Md,Lg})`、
`on_click(fn(&ClickEvent, &mut Window, &mut App))`。Material 风格悬浮操作按钮。

**ListTile**（`list_tile.rs`）：`ListTile::new(id, title)`、`subtitle(...)`、`leading_icon(...)`、
`trailing_text(...)`、`trailing_icon(...)`、`on_click(fn(&ClickEvent, &mut Window, &mut App))`、
`disabled(bool)`。移动端设置/列表行。

**Settings 骨架**（`settings.rs`，桌面端设置页三级结构）：
`SettingsList::new()`（`:24`）、`section(impl IntoElement)`、`gap(Pixels)`、`max_width(Pixels)`；
`SettingsSection::new(id, title)`（`:91`）、`description`、`row(impl IntoElement)`、`footer`（行间自动
插 1px 分隔线，`Role::Group` + 标题作 `aria_label`）；`SettingsRow::new(id, title)`（`:193`）、
`description`、`control(impl IntoElement)`、`on_click(fn(&ClickEvent, &mut Window, &mut App))`、
`disabled(bool)`。带 `on_click` 的行是 Tab 停靠点，支持 Enter/Space 与 `Click` 无障碍动作；
行内控件自己消费事件，不会冒泡成整行点击。

**Blocks 区块组合**（`blocks.rs`，页面级排版，不引入新交互）：
`PageHeader::new(id, title)`（`:22`）、`description`、`action(impl IntoElement)`、`level(usize)`
（标题按 `Role::Heading` + `aria_level` 暴露，默认 2 级）；
`FeatureGrid::new(id)`（`:215`）、`item`、`columns(usize)`、`gap`；`FeatureItem::new(id, title)`（`:127`）、
`description`、`icon(IconName)`；`Callout::new(id, body)`（`:310`）、`severity(CalloutSeverity)`、
`title`、`action`、`announce(bool)`（默认不设 `aria-live`，`announce(true)` 才播报：
`Danger` 用 `Assertive`、其余 `Polite`）。`CalloutSeverity`（`:273`）：`Info`/`Success`/`Warning`/`Danger`。

**DrawerNavigation**（`drawer_navigation.rs`）、**AppMenu**（`components/app_menu.rs`，
`AppMenuBar::new()` `:13`，与 `menu::AppMenuBar` 区分）、**Tree**（`rgpui::tree`，见下）。

## 数据展示

**Tree**（`pub mod tree;` `rgpui.rs:260`）：自由函数 `tree(state, render_item)`（`tree.rs:57`）、
`Tree::new(state, render_item)`（`:574`）。`TreeState::new(cx)`（`:236`）、
`TreeItem::new(id, label)`（`:150`）、`TreeEvent`（`:127`）、`TreeEntry`（`:83`）。
初始化 `tree::init(cx)`（`:26`）。

**StatusBar**（`status_bar.rs:103`）：`new()`（`:111`）。`StatusBarItem::new(label)`（`:41`）。

**Steps**（`steps.rs:34`）：`new(Vec<StepItem>, current)`（`:45`）。`StepItem::new(title)`（`:18`）。

**Timeline**（`timeline.rs:46`）：`new(Vec<TimelineItem>)`（`:55`）。
`TimelineItem::new(time, title)`（`:22`）。

**DescriptionList**（`description_list.rs:112`）：`new()`（`:131`）、`vertical()`（`:144`）、
`horizontal()`（`:149`）、`label_width`（`:154`）、`columns(usize)`（`:172`）、
`item`（`:178`）、`child`/`children`（`:193`/`:199`）、`separator()`（`:209`）。

**GroupBox**（`group_box.rs:43`）：`new()`（`:64`）、`title`（`:84`）、`footer`（`:102`）。
`GroupBoxVariant`（`:10`）。

**EmptyState**（`empty_state.rs:58`）：`new(id, title)`（`:85`）、`icon`（`:99`）、
`description`（`:105`）、`action`（`:111`）、`secondary_action`（`:121`）、`size`（`:131`）。

**ImageViewer**（`image_viewer.rs:214`）：`new(Entity<ImageViewerState>, cx)`（`:237`）、
`on_close`（`:252`）、`close_on_backdrop_click`（`:258`）、`close_on_escape`（`:264`）、
`show_controls`（`:270`）、`show_counter`（`:276`）、`show_thumbnails`（`:282`）。
状态（`:77`）：`new(Vec<ImageItem>)`（`:100`）、`go_to`/`next`/`prev`（`:122`/`:130`/`:138`）、
`zoom_in`/`zoom_out`/`reset_zoom`（`:146`/`:151`/`:156`）、`set_zoom`（`:162`）、
`toggle_thumbnails`（`:167`）。`ImageItem::new(src)`（`:34`）。

**SearchPanelState**（`search_panel.rs:444`）：`new(window, cx)`（`:479`）、
`search_only(window, cx)`（`:541`）、`on_navigate`（`:585`）、`on_replace`（`:594`）、
`on_replace_all`（`:603`）、`on_close`（`:612`）、`set_source(String, cx)`（`:637`）、
`attach_editor(&Entity<InputState>, cx)`（`:656`）、`set_highlight_colors`（`:693`）、
`focus_search_input`（`:706`）、`set_show_replace`（`:721`）、`search_input()`（`:762`）、
`state()`（`:767`）。配套 `SearchState`（`:40`）、`SearchOptions`（`:17`）、
`SearchMatch`（`:28`）、`SearchHighlight`（`:301`）。

**MermaidDiagram**（`mermaid.rs:552`）：`new(source)`（`:559`）。
**SVGRenderer**（`svg_renderer.rs:412`）：`new()`（`:431`）、`path_data`（`:444`）、`view_box`（`:450`）、`fill`（`:456`）、`no_fill`（`:462`）、`stroke`（`:468`）、`stroke_width`（`:474`）、`glow`（`:483`）、`glow_style`（`:489`）、`glow_intensity`（`:495`）。配套 `SvgGlow`（`:153`）：`new`（`:164`）、`with_intensity`（`:173`）。
**Sparkline**（`sparkline.rs:182`）：`new(Vec<f64>)`（`:209`）。
**Waveform**（`waveform.rs:18`）：`new()`（`:37`）。
**NumberTicker**（`number_ticker.rs:11`）：`new(id, value: i64)`（`:23`）。
**Countdown**（`countdown.rs:343`）：`new(id, Entity<CountdownState>)`（`:355`）。
**Carousel**（`carousel.rs:158`）：`new(Entity<CarouselState>)`（`:168`）、`arrows`（`:179`）、
`dots`（`:185`）。状态（`:12`）：`new`（`:31`）、`autoplay(Duration)`（`:44`）、`looping`（`:50`）、
`next`/`prev`/`go_to`（`:70`/`:83`/`:96`）。
**Rate**（`rate.rs:10`）：`new()`（`:31`）。
**Pagination**（`pagination.rs:11`）：`new(current, total)`（`:29`）。
**Clipboard**（`clipboard.rs:12`）：`new(id)`（`:31`）。

## 输入类

**OTPInput**（`otp_input.rs:344`）：`new(&Entity<OTPState>)`（`:367`）、`size(OTPInputSize)`（`:382`）、
`disabled`（`:388`）、`masked`（`:394`）、`separator`（`:400`）、`separator_position`（`:406`）、
`on_change`（`:412`）、`on_complete`（`:421`）。状态 `OTPState`（`:76`）：`new(cx, digit_count)`（`:97`）、
`digit_count`（`:113`）、`masked`（`:121`）、`value`（`:127`）、`is_complete`（`:132`）、
`set_value`（`:137`）、`clear`（`:156`）、`set_state(OTPInputState)`（`:164`）、`set_error`/`set_success`（`:170`/`:176`）。
`OTPInputEvent`（`:40`）、`OTPInputSize`（`:53`）、`OTPInputState`（`:65`）。
action：`OTPBackspace`/`OTPDelete`/`OTPLeft`/`OTPRight`/`OTPHome`/`OTPEnd`/`OTPPaste`/`OTPEscape`。

**InlineEdit**（`inline_edit.rs:808`）：`new(Entity<InlineEditState>)`（`:827`）、`placeholder`（`:840`）、
`disabled`（`:846`）、`trigger(InlineEditTrigger)`（`:852`）、`on_save`（`:858`）、`on_cancel`（`:867`）。
状态 `InlineEditState`（`:39`）：`new(cx)`（`:64`）、`with_value`（`:80`）、`value`（`:97`）、
`set_value`（`:102`）、`is_editing`（`:109`）、`start_editing`（`:114`）、`save`（`:127`）、`cancel`（`:138`）。
`InlineEditBlurBehavior`（`:30`）。

**HotkeyInput**（`hotkey_input.rs:209`）：`new(Entity<HotkeyInputState>)`（`:226`）、`placeholder`（`:238`）、
`recording_text`（`:244`）、`disabled`（`:250`）、`on_change`（`:256`）。
状态（`:109`）：`new(cx)`（`:120`）、`with_hotkey`（`:129`）、`hotkey`（`:138`）、
`set_hotkey`（`:143`）、`start_recording`（`:155`）、`stop_recording`（`:161`）、`clear`（`:167`）。
`HotkeyValue`（`:9`）：`new(key, Modifiers)`（`:18`）、`from_keystroke`（`:26`）、`format_display`（`:47`）。

**Stepper**（`stepper.rs:16`）：`new(value: f64)`（`:31`）、`step(f64)`、`range(min, max)`、
`precision(usize)`、`disabled(bool)`、`id(impl Into<SharedString>)`、
`on_change(fn(f64, &mut Window, &mut App))`（`:76`）。无状态：值由父持有，回调只回传按 `step`
增减并钳制到 `[min, max]` 的新值。两个按钮各为 `Role::SpinButton`、各自是 Tab 停靠点，
Enter/Space 可激活；边界与禁用时不回调。

**SpeechInput**（`speech.rs`）：`new(&Entity<SpeechState>)`、`label`、`on_start/on_stop/on_cancel`。
只做按钮 + 状态机 + 文本呈现，录音/识别由外部回调接入后写回状态。状态 `SpeechState`：
`start` → `set_interim` → `stop` → `commit(text)`，另有 `fail` / `cancel` / `reset`；
阶段 `SpeechPhase::{Idle, Listening, Processing, Error}`。按钮带 `Role::Button` +
`aria_toggled`（聆听中为 True），Enter/Space 切换、Esc 取消，聆听时显示 `PulseIndicator`。

**TouchSelection**（`touch_selection.rs`，移动端文本选择手柄）：`new(&Entity<TouchSelectionState>)`、
`start_at` / `end_at` / `menu_at`(Point)、`show_menu(bool)`、`on_handle_drag(handle, point)`、
`on_action(action)`。两个手柄是 `Role::Slider` 且可拖动/可聚焦，回调把新指针位置交给宿主
按文本布局换算偏移；浮动菜单为 `Role::Menu`，四项 `Copy/Cut/Paste/SelectAll`（`Role::MenuItem`），
无选择时菜单不出现。状态 `TouchSelectionState`：`set_text_len` / `select` / `select_all` /
`clear` / `range`（规范化并钳制到文本长度）/ `begin_drag` / `end_drag`；
`SelectionHandle::{Start, End}`、`TouchSelectionAction::{Copy, Cut, Paste, SelectAll}`。

**音频控件族**（`knob.rs` / `fader.rs` / `level_meter.rs` / `mixer.rs`）：

- `Knob`（`knob.rs:158`）：`new(&Entity<KnobState>)`（`:168`）、`label`、`size(Pixels)`、`disabled`。
  状态 `KnobState`（`:19`）：`new()`（`:30`）、`min`/`max`/`step`/`default_value`、`set_value(v, cx)`、
  `value`/`fraction`。垂直拖动 180px 覆盖全量程；方向键、PageUp/PageDown、Home/End；
  `Role::Slider` + 数值/范围/步长与增减无障碍动作。
- `Fader`（`fader.rs:204`）：`new(&Entity<FaderState>)`（`:216`）、`orientation(FaderOrientation)`、
  `length`、`thickness`、`label`、`disabled`。状态 `FaderState`（`:38`）：`new()`（`:49`）、
  `set_value`、`set_fraction(0..=1, cx)`、`value`/`fraction`。拖动按「轨道长度覆盖全量程」换算
  （比 Knob 更适合长行程细调）；竖向向上增大、横向向右增大；同样支持方向键与 `Role::Slider`
  （含 `aria_orientation`）。
- `LevelMeter`（`level_meter.rs:121`）：`new(Entity<LevelMeterState>)`（`:135`，**按值**传）、
  `orientation(LevelMeterOrientation)`、`segments(usize)`、`size(width, height)`、`label`、
  `show_peak`、`show_clip`。状态（`:20`）：`set_level(f32, cx)`（>1.0 置粘滞削波）、
  `decay(elapsed, cx)`（宿主按帧推进峰值回落，保持期内不动）、`clear_clip`、`level`/`peak`/`is_clipping`。
  `Role::Meter` + `aria_value`（百分比）+ `aria_orientation`。
- `Mixer`（`mixer.rs:324`）：`new()`（`:333`）、`channel(&Entity<MixerChannelState>)`、`gap`、
  `fader_length`；`MixerChannel::new(&Entity<MixerChannelState>)`（`:158`）、`fader_length`、`dimmed(bool)`。
  状态 `MixerChannelState::new(name, cx)`（`:24`，内部 `cx.new` 出推子/旋钮/电平表三个子状态）：
  `gain_db(cx)`/`set_gain_db`（-60..=6 dB，步长 0.5）、`pan(cx)`/`set_pan`（-100..=100）、
  `set_level`、`is_muted`/`set_muted`/`toggle_mute`、`is_soloed`/`set_soloed`/`toggle_solo`、
  `fader()`/`pan_control()`/`meter()` 取子状态。只要有通道独奏，其余通道压暗；静音时推子禁用、
  名字转灰；M/S 按钮带 `aria_toggled` 与 Enter/Space。演示：`media_gallery -- audio_console`。

## 反馈/动画

**InfiniteScroll**（`infinite_scroll.rs:92`）：`new(Entity<InfiniteScrollState>)`（`:114`）、
`threshold(f32)`（`:137`）、`on_load_more`（`:143`）。状态（`:22`）：`set_loading`（`:55`）、
`set_loaded`（`:60`）、`set_error`（`:67`）、`set_end_reached`（`:72`）。`LoadingState`（`:8`）。

**SortableList**（`sortable_list.rs:92`）：`on_reorder`（`:124`）、`direction(Axis)`（`:133`）、
`gap`（`:139`）、`on_move_request(from, to)`、`keyboard_reorder(bool)`、`item_label(fn(usize) -> SharedString)`。
状态 `SortableListState<T>`（`:50`）：`controlled(bool)` 后拖拽与 Alt+方向键只发 `from`/`to`
（`on_move_request`），由父组件决定是否应用新顺序；非受控模式仍自行改序并回传整表。
键盘重排需 `keyboard_reorder(true)`，条目为 Tab 停靠点并带 `Role::ListItem`。

**LiveRegion**（`live_region.rs:96`）：`new(Entity<LiveRegionState>)`（`:103`）、`visible(bool)`。
状态（`:27`）：`announce(message, cx)`（`:46`）、`set_mode(LiveRegionMode, cx)`（`:53`）、
`clear(cx)`（`:61`）、`message`/`mode`/`revision`/`element_id`。礼貌模式为 `Status` + `Polite`、
紧急模式为 `Alert` + `Assertive`；默认视觉隐藏（1×1、透明）但仍进无障碍树。
`LiveRegionMode`（`:18`）：`Polite`/`Assertive`。

**DragDrop**（`drag_drop.rs`）：`Draggable<T>::new(id, DragData<T>)`（`:141`）、
`DropZone<T>::new(id)`（`:250`）。`DragData<T>::new(data)`（`:42`）、`DropZoneStyle`（`:218`）。

**AnimatedXxx**：`AnimatedCollapsible`、`AnimatedCounter`、`AnimatedList`、`AnimatedPresence`、
`AnimatedProgress`、`AnimatedSwitch`、`AnimatedText`（各 `components/animated_*.rs`）。
**LayoutTransition**（`layout_transition.rs:26`）：`new(id)`（`:45`），`LayoutAnimation`（`:10`）。
**TypeWriter**（`type_writer.rs:129`）：`new(id, Entity<TypeWriterState>)`（`:139`）；
状态 `new(text)`（`:20`）。**TextReveal**（`text_reveal.rs:20`）：`new(id, text)`（`:35`），
`RevealMode`（`:9`）。**Spotlight**（`spotlight.rs:20`）：`new(id, Entity<SpotlightState>)`（`:39`）、
`color`（`:52`）、`size`（`:58`）、`intensity`（`:64`）。**CanvasComponent**（`canvas_component.rs:13`）：
`new(id)`（`:26`）。**NotificationCenter**（`notification_center.rs`）：`NotificationCenterState`（`:133`）：
`new(cx)`（`:142`）、`add`（`:150`）、`remove`（`:156`）、`mark_read`（`:162`）；
`NotificationItem`（`:54`）、`NotificationVariant`（`:9`）。

## feature 门控组件

| feature | 组件 | 位置 |
|---------|------|------|
| `charts` | 图表 11 个（`charts` 子模块） | `components/charts/` |
| `effects` | `Aurora`、`Confetti`、`Marquee`、`ParticleEmitter`、`Ripple`、`Shimmer`、`PulseIndicator` | `components/{aurora,confetti,marquee,particle_emitter,ripple,shimmer,pulse_indicator}.rs` |
| `qr-code` | `QrCode` | `components/qr_code.rs` |
| `dom-backend` | `dom_svg`（内部） | `components/dom_svg.rs` |
| `screen-capture` | 吸管 `open_eyedropper`/`EyedropperResult`（`ColorPickerState::begin_eyedropper` 接线） | `eyedropper.rs` |

启用示例：`cargo run -p showcase --features charts,effects,qr-code --bin visual_gallery -- charts|effects|qr_code`。

## 最佳实践

- **多数组件在 prelude**（`components::*`）；个别未 glob 的用 `rgpui::components::X`。
- **状态式组件用实体**：`cx.new(|cx| XxxState::new(...))`，元素持 `&Entity<...>`。
- **feature 门控组件**（charts/effects/qr-code）需在依赖开对应 feature。
- **区分同名**：`components::AppMenuBar`（纯应用内）vs `menu::AppMenuBar`（读
  `GlobalState`）；`components::NotificationCenterState` vs `menu::Notification`。
- **图表/特效独立参考**：见 `feature-components.md`。
