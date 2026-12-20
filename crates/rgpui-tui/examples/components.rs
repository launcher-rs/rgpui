//! 直接用 rgpui 内建 List / DataTable 组件跑在 TUI 后端上，检验组件层兼容性。
//!
//!   RGPUI_TUI_MODE=text cargo run --example components
//!   RGPUI_TUI_AUTO_QUIT_MS=1200 cargo run --example components   # 自动退出验收
//!
//! 内建组件自带焦点、滚动跟随、键盘导航与选中高亮；这里只负责提供数据与订阅事件。
//! q/Esc/Ctrl+C 退出。

use std::time::Duration;

use rgpui::list::{List, ListDelegate, ListEvent, ListItem, ListState};
use rgpui::table::{Column, DataTable, TableDelegate, TableEvent, TableState};
use rgpui::{
    App, AppContext as _, Context, Entity, FocusHandle, IndexPath, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, SharedString, Styled, Window, div, px, rgb,
};
use rgpui_tui::{application, detected_render_mode};

struct ListData {
    items: Vec<SharedString>,
}

impl ListDelegate for ListData {
    type Item = ListItem;

    fn items_count(&self, _section: usize, _cx: &App) -> usize {
        self.items.len()
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> Option<Self::Item> {
        Some(ListItem::new(ix).child(self.items[ix.row].clone()))
    }

    fn set_selected_index(
        &mut self,
        _ix: Option<IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
    }
}

struct TableData {
    rows: Vec<[String; 3]>,
}

impl TableDelegate for TableData {
    fn columns_count(&self, _cx: &App) -> usize {
        3
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> Column {
        match col_ix {
            0 => Column::new("name", "Name").width(px(180.0)),
            1 => Column::new("lang", "Language").width(px(120.0)),
            _ => Column::new("note", "Note").width(px(180.0)),
        }
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        _cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        div().child(SharedString::from(self.rows[row_ix][col_ix].clone()))
    }
}

struct ComponentsApp {
    focus: FocusHandle,
    list: Entity<ListState<ListData>>,
    table: Entity<TableState<TableData>>,
    status: SharedString,
}

impl ComponentsApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        if let Ok(ms) = std::env::var("RGPUI_TUI_AUTO_QUIT_MS")
            && let Ok(ms) = ms.parse::<u64>()
        {
            cx.spawn(async move |_, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(ms))
                    .await;
                cx.update(|app| app.quit());
            })
            .detach();
        }

        let items: Vec<SharedString> = (0..40)
            .map(|i| format!("List item {i:02} — selectable + auto scroll").into())
            .collect();
        let list = cx.new(|cx| {
            let mut state = ListState::new(ListData { items }, window, cx);
            state = state.selectable(true);
            state
        });
        cx.subscribe(&list, |this, _list, event: &ListEvent, cx| {
            this.status = match event {
                ListEvent::Select(ix) => format!("LIST SELECT {:?}", ix).into(),
                ListEvent::Confirm(ix) => format!("LIST CONFIRM {:?}", ix).into(),
                ListEvent::Cancel => "LIST CANCEL".into(),
            };
            cx.notify();
        })
        .detach();

        let rows: Vec<[String; 3]> = [
            ["Ada Lovelace", "Rust", "first programmer"],
            ["Grace Hopper", "COBOL", "compiler pioneer"],
            ["Linus Torvalds", "C", "Linux kernel"],
            ["Barbara Liskov", "CLU", "substitution principle"],
            ["Dennis Ritchie", "C", "Unix"],
            ["Ken Thompson", "Go", "UTF-8"],
            ["Margaret Hamilton", "APL", "Apollo guidance"],
            ["Alan Turing", "Assembly", "computability"],
        ]
        .into_iter()
        .map(|row| row.map(str::to_string))
        .collect();
        let table = cx.new(|cx| TableState::new(TableData { rows }, window, cx));
        cx.subscribe(&table, |this, _table, event: &TableEvent, cx| {
            this.status = match event {
                TableEvent::SelectRow(row) => format!("TABLE ROW {row}").into(),
                TableEvent::SelectColumn(col) => format!("TABLE COL {col}").into(),
                TableEvent::DoubleClickedRow(row) => format!("TABLE DOUBLE CLICK {row}").into(),
                _ => "TABLE EVENT".into(),
            };
            cx.notify();
        })
        .detach();

        Self {
            focus: cx.focus_handle(),
            list,
            table,
            status: "READY".into(),
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "q" | "escape" => cx.quit(),
            _ => {}
        }
    }
}

impl Render for ComponentsApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus.clone();
        let status = self.status.clone();
        let mode = format!("{:?}", detected_render_mode());
        let list = self.list.clone();
        let table = self.table.clone();

        div()
            .size_full()
            .bg(rgb(0x020617))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(8.0))
            .track_focus(&focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(0x93c5fd))
                    .child(SharedString::from("rgpui 内建组件在 TUI 后端上的兼容性")),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(0xe2e8f0))
                                    .child(SharedString::from("List（↑↓ 选择，Enter 确认）")),
                            )
                            .child(List::new(&list).flex_1()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(rgb(0xe2e8f0))
                                    .child(SharedString::from("DataTable（↑↓ 选择行）")),
                            )
                            .child(DataTable::new(&table).stripe(true).bordered(false)),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x93c5fd))
                    .child(SharedString::from(format!(
                        "{status} | mode={mode} | q/Esc quit"
                    ))),
            )
    }
}

fn main() {
    application().run(|cx: &mut App| {
        rgpui::list::init(cx);
        rgpui::table::init(cx);
        if let Err(error) = cx.open_window(Default::default(), |window, cx| {
            cx.new(|cx| ComponentsApp::new(window, cx))
        }) {
            eprintln!("建窗失败：{error:?}");
        }
    });
}
