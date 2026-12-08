//! 移动端基础能力实验室：用真实 rgpui API 覆盖文件/网络/权限/剪贴板/链接/系统信息等场景。
//!
//! 目标不是业务流程，而是把移动端常用基础能力放进一个可点击、可观察日志的示例里。

use rgpui::components::bottom_nav::{BottomNav, BottomNavItem};
use rgpui::components::fab::Fab;
use rgpui::components::list_tile::ListTile;
use rgpui::input_ui::{Input, InputState};
use rgpui::{
    App, BatteryStatus, ClipboardItem, Context, ElementId, Entity, FontWeight, IconName,
    ImagePickOptions, ImagePickSource, NetworkStatus, PathPromptOptions, PermissionStatus,
    PermissionType, Render, Rgba, ScrollableElement, SharedString, Window, div, prelude::*, px,
    rgb,
};
use rgpui_platform::target_platform;

/// 实验室页面。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LabPage {
    /// 系统与基础能力。
    System,
    /// 文件能力。
    Files,
    /// 权限与设备。
    Permissions,
    /// 网络与链接。
    Network,
}

impl LabPage {
    /// 页面标题。
    fn title(self) -> &'static str {
        match self {
            Self::System => "系统",
            Self::Files => "文件",
            Self::Permissions => "权限",
            Self::Network => "网络",
        }
    }
}

/// 移动端实验室视图。
pub struct MobileLab {
    /// 当前页面。
    page: LabPage,
    /// 日志行。
    logs: Vec<String>,
    /// URL 输入框。
    url_input: Entity<InputState>,
    /// 文本输入框（剪贴板/文件写入测试）。
    text_input: Entity<InputState>,
    /// 点击计数（冒烟）。
    tap_count: u32,
    /// 最近选择的目录（用于列目录/保存）。
    picked_dir: Option<std::path::PathBuf>,
    /// 最近选择的文件（用于读取探针）。
    picked_file: Option<std::path::PathBuf>,
}

impl MobileLab {
    /// 追加日志（保留最近 40 条）。
    fn push_log(&mut self, line: impl Into<String>) {
        self.logs.push(line.into());
        if self.logs.len() > 40 {
            let drain = self.logs.len() - 40;
            self.logs.drain(0..drain);
        }
    }

    /// 记录并刷新。
    fn log(&mut self, line: impl Into<String>, cx: &mut Context<Self>) {
        let line = line.into();
        log::info!("{line}");
        self.push_log(line);
        cx.notify();
    }

    /// 复制日志到剪贴板。
    fn copy_logs(&mut self, cx: &mut Context<Self>) {
        let text = self.logs.join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.log("日志已复制到剪贴板", cx);
    }

    /// 清空日志。
    fn clear_logs(&mut self, cx: &mut Context<Self>) {
        self.logs.clear();
        self.push_log("日志已清空".to_string());
        cx.notify();
    }

    /// 渲染顶部标题。
    fn render_header(&self, window_info: &str) -> impl IntoElement {
        let platform = target_platform();
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .px(px(16.0))
            .py(px(14.0))
            .bg(rgb(0x111827))
            .text_color(rgb(0xffffff))
            .child(
                div()
                    .text_size(px(22.0))
                    .font_weight(FontWeight::BOLD)
                    .child("rgpui Mobile Lab"),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(0x9ca3af))
                    .child(format!("平台: {} | 页面: {}", platform, self.page.title())),
            )
            .child(
                div()
                    .text_size(px(10.0))
                    .text_color(rgb(0x6ee7b7))
                    .child(window_info.to_string()),
            )
    }

    /// 渲染日志面板。
    fn render_logs(&self) -> impl IntoElement {
        let mut col = div().flex().flex_col().gap(px(4.0));
        if self.logs.is_empty() {
            col = col.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(0x9ca3af))
                    .child("暂无日志，点击上方按钮开始测试。"),
            );
        } else {
            for line in self.logs.iter().cloned() {
                col = col.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(0xd1d5db))
                        .child(line),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .bg(rgb(0x0f172a))
            .border_1()
            .border_color(rgb(0x334155))
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(0x93c5fd))
                    .child("日志（可滚动）"),
            )
            .child(
                div()
                    .id("mobile-lab-log-scroll")
                    .max_h(px(220.0))
                    .overflow_y_scrollbar()
                    .child(col),
            )
    }

    /// 渲染系统页。
    fn render_system(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let battery = cx.battery_status();
        let battery_text = battery_line(&battery);
        let network = cx.network_status();
        let network_text = network_line(network);
        let tap_count = self.tap_count;
        let text_input = self.text_input.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                ListTile::new("sys-platform", format!("平台: {}", target_platform()))
                    .subtitle("运行时平台分支（desktop/android/ios）")
                    .leading_icon(IconName::Info),
            )
            .child(
                ListTile::new("sys-battery", battery_text)
                    .subtitle("App::battery_status()")
                    .leading_icon(IconName::Battery),
            )
            .child(
                ListTile::new("sys-network", network_text)
                    .subtitle("App::network_status()（点击刷新日志）")
                    .leading_icon(IconName::Globe)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let status = cx.network_status();
                        this.log(format!("网络状态: {:?}", status), cx);
                    })),
            )
            .child(
                ListTile::new("sys-tap", format!("点击计数: {tap_count}"))
                    .subtitle("基础点击/触摸冒烟")
                    .leading_icon(IconName::CircleCheck)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tap_count += 1;
                        cx.vibrate(20);
                        this.log(format!("tap_count={}", this.tap_count), cx);
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(rgb(0x111827))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgb(0xffffff))
                            .child("剪贴板 / 文本"),
                    )
                    .child(Input::new(&text_input).w_full().text_color(rgb(0x111111)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .flex_wrap()
                            .child(action_button(
                                "sys-copy",
                                "复制",
                                rgb(0x2563eb),
                                cx.listener(|this, _, _, cx| {
                                    let text = this.text_input.read(cx).value().to_string();
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                    this.log(
                                        format!("已复制到剪贴板: {} chars", text.chars().count()),
                                        cx,
                                    );
                                }),
                            ))
                            .child(action_button(
                                "sys-paste",
                                "读取",
                                rgb(0x059669),
                                cx.listener(|this, _, _, cx| match cx.read_from_clipboard() {
                                    Some(item) => {
                                        let text = item.text().unwrap_or_default();
                                        this.log(
                                            format!("剪贴板文本: {} chars", text.chars().count()),
                                            cx,
                                        );
                                    }
                                    None => this.log("剪贴板为空或不可用", cx),
                                }),
                            ))
                            .child(action_button(
                                "sys-keyboard",
                                "显示键盘",
                                rgb(0x7c3aed),
                                cx.listener(|this, _, _, cx| {
                                    show_keyboard();
                                    this.log("已请求显示软键盘（移动端）", cx);
                                }),
                            ))
                            .child(action_button(
                                "sys-hide-keyboard",
                                "收起键盘",
                                rgb(0x6b7280),
                                cx.listener(|this, _, _, cx| {
                                    hide_keyboard();
                                    this.log("已请求收起软键盘（移动端）", cx);
                                }),
                            ))
                            .child(action_button(
                                "sys-kbd-height",
                                "键盘高度",
                                rgb(0x0f766e),
                                cx.listener(|this, _, _, cx| {
                                    let h = keyboard_height_dp();
                                    this.log(format!("keyboard_height={h:.1}dp"), cx);
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .flex_wrap()
                            .child(action_button(
                                "sys-appearance",
                                "外观/路径",
                                rgb(0x334155),
                                cx.listener(|this, _, _, cx| {
                                    let appearance = cx.window_appearance();
                                    let app_path = cx
                                        .app_path()
                                        .map(|p| p.display().to_string())
                                        .unwrap_or_else(|e| format!("err:{e}"));
                                    this.log(
                                        format!("appearance={appearance:?} app_path={app_path}"),
                                        cx,
                                    );
                                }),
                            ))
                            .child(action_button(
                                "sys-chrome-dark",
                                "深色系统栏",
                                rgb(0x111827),
                                cx.listener(|this, _, _, cx| {
                                    apply_system_chrome(false);
                                    this.log("已请求深色系统栏（Android）", cx);
                                }),
                            ))
                            .child(action_button(
                                "sys-chrome-light",
                                "浅色系统栏",
                                rgb(0xd1d5db),
                                cx.listener(|this, _, _, cx| {
                                    apply_system_chrome(true);
                                    this.log("已请求浅色系统栏（Android）", cx);
                                }),
                            )),
                    ),
            )
    }

    /// 渲染文件页。
    fn render_files(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let text_input = self.text_input.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.0))
                    .flex_wrap()
                    .child(action_button(
                        "file-pick",
                        "选文件",
                        rgb(0x2563eb),
                        cx.listener(|_this, _, _, cx| {
                            let rx = cx.prompt_for_paths(PathPromptOptions {
                                files: true,
                                directories: false,
                                multiple: true,
                                prompt: None,
                            });
                            cx.spawn(async move |this, cx| {
                                let Ok(result) = rx.await else {
                                    return;
                                };
                                match result {
                                    Ok(Some(paths)) => {
                                        let names: Vec<String> = paths
                                            .iter()
                                            .map(|p| p.path().display().to_string())
                                            .collect();
                                        let first = paths.first().map(|p| p.path().to_path_buf());
                                        this.update(cx, |this, cx| {
                                            this.picked_file = first;
                                            this.log(
                                                format!(
                                                    "选中文件({}): {}",
                                                    names.len(),
                                                    names.join(", ")
                                                ),
                                                cx,
                                            )
                                        })
                                        .ok();
                                    }
                                    Ok(None) => {
                                        this.update(cx, |this, cx| this.log("取消选文件", cx)).ok();
                                    }
                                    Err(err) => {
                                        this.update(cx, |this, cx| {
                                            this.log(format!("选文件失败: {err:#}"), cx)
                                        })
                                        .ok();
                                    }
                                }
                            })
                            .detach();
                        }),
                    ))
                    .child(action_button(
                        "file-pick-dir",
                        "选目录",
                        rgb(0x0ea5e9),
                        cx.listener(|_this, _, _, cx| {
                            let rx = cx.prompt_for_paths(PathPromptOptions {
                                files: false,
                                directories: true,
                                multiple: false,
                                prompt: None,
                            });
                            cx.spawn(async move |this, cx| {
                                let Ok(result) = rx.await else {
                                    return;
                                };
                                match result {
                                    Ok(Some(paths)) => {
                                        let Some(dir) = paths.first() else {
                                            return;
                                        };
                                        let dir = dir.path().to_path_buf();
                                        let _ = this.update(cx, |this, cx| {
                                            this.picked_dir = Some(dir.clone());
                                            this.log(format!("已选目录: {}", dir.display()), cx);
                                        });
                                    }
                                    Ok(None) => {
                                        this.update(cx, |this, cx| this.log("取消选目录", cx)).ok();
                                    }
                                    Err(err) => {
                                        this.update(cx, |this, cx| {
                                            this.log(format!("选目录失败: {err:#}"), cx)
                                        })
                                        .ok();
                                    }
                                }
                            })
                            .detach();
                        }),
                    ))
                    .child(action_button(
                        "file-list",
                        "列目录",
                        rgb(0x059669),
                        cx.listener(|this, _, _, cx| {
                            let dir = this.picked_dir.clone().unwrap_or_else(app_writable_dir);
                            let rx = cx.list_directory(&dir);
                            cx.spawn(
                                |this: rgpui::WeakEntity<MobileLab>, cx: &mut rgpui::AsyncApp| {
                                    let mut cx = cx.clone();
                                    async move {
                                        match rx.await {
                                            Ok(Ok(entries)) => {
                                                let preview = entries
                                                    .iter()
                                                    .take(8)
                                                    .map(|e| {
                                                        if e.is_dir {
                                                            format!("{}/", e.name)
                                                        } else {
                                                            e.name.clone()
                                                        }
                                                    })
                                                    .collect::<Vec<_>>()
                                                    .join(", ");
                                                this.update(&mut cx, |this, cx| {
                                                    this.log(
                                                        format!(
                                                            "目录条目 {} @ {}: {}",
                                                            entries.len(),
                                                            dir.display(),
                                                            preview
                                                        ),
                                                        cx,
                                                    )
                                                })
                                                .ok();
                                            }
                                            Ok(Err(err)) => {
                                                this.update(&mut cx, |this, cx| {
                                                    this.log(format!("列目录失败: {err:#}"), cx)
                                                })
                                                .ok();
                                            }
                                            Err(err) => {
                                                this.update(&mut cx, |this, cx| {
                                                    this.log(format!("列目录通道失败: {err}"), cx)
                                                })
                                                .ok();
                                            }
                                        }
                                    }
                                },
                            )
                            .detach();
                        }),
                    ))
                    .child(action_button(
                        "file-write-read",
                        "写读探针",
                        rgb(0xd97706),
                        cx.listener(|this, _, _, cx| {
                            let content = this.text_input.read(cx).value().to_string();
                            let content = if content.is_empty() {
                                "rgpui mobile lab probe".to_string()
                            } else {
                                content
                            };
                            let path = app_writable_dir().join("rgpui-mobile-lab-probe.txt");
                            cx.spawn(
                                |this: rgpui::WeakEntity<MobileLab>, cx: &mut rgpui::AsyncApp| {
                                    let mut cx = cx.clone();
                                    async move {
                                        let write = cx
                                            .write_file(&path, content.clone().into_bytes())
                                            .await;
                                        let read = cx.read_file(&path).await;
                                        let msg = match (write, read) {
                                            (Ok(Ok(())), Ok(Ok(bytes))) => format!(
                                                "写读成功: {} bytes @ {}",
                                                bytes.len(),
                                                path.display()
                                            ),
                                            (Ok(Err(e)), _) => format!("写入失败: {e:#}"),
                                            (_, Ok(Err(e))) => format!("读取失败: {e:#}"),
                                            (Err(e), _) | (_, Err(e)) => format!("通道失败: {e}"),
                                        };
                                        this.update(&mut cx, |this, cx| this.log(msg, cx)).ok();
                                    }
                                },
                            )
                            .detach();
                        }),
                    ))
                    .child(action_button(
                        "file-save-as",
                        "保存文本",
                        rgb(0x7c3aed),
                        cx.listener(|this, _, _, cx| {
                            let content = this.text_input.read(cx).value().to_string();
                            let dir = this.picked_dir.clone().unwrap_or_else(app_writable_dir);
                            let rx = cx.prompt_for_new_path(&dir, Some("rgpui-mobile-lab.txt"));
                            cx.spawn(
                                |this: rgpui::WeakEntity<MobileLab>, cx: &mut rgpui::AsyncApp| {
                                    let mut cx = cx.clone();
                                    async move {
                                        let Ok(result) = rx.await else {
                                            return;
                                        };
                                        match result {
                                            Ok(Some(save)) => {
                                                let path = save.path().to_path_buf();
                                                match cx
                                                    .write_file(&path, content.into_bytes())
                                                    .await
                                                {
                                                    Ok(Ok(())) => match save.commit() {
                                                        Ok(()) => {
                                                            this.update(&mut cx, |this, cx| {
                                                                this.log(
                                                                    format!(
                                                                        "保存成功: {}",
                                                                        path.display()
                                                                    ),
                                                                    cx,
                                                                )
                                                            })
                                                            .ok();
                                                        }
                                                        Err(err) => {
                                                            this.update(&mut cx, |this, cx| {
                                                                this.log(
                                                                    format!(
                                                                        "保存提交失败: {err:#}"
                                                                    ),
                                                                    cx,
                                                                )
                                                            })
                                                            .ok();
                                                        }
                                                    },
                                                    Ok(Err(err)) => {
                                                        this.update(&mut cx, |this, cx| {
                                                            this.log(
                                                                format!("保存写入失败: {err:#}"),
                                                                cx,
                                                            )
                                                        })
                                                        .ok();
                                                    }
                                                    Err(err) => {
                                                        this.update(&mut cx, |this, cx| {
                                                            this.log(
                                                                format!("保存通道失败: {err}"),
                                                                cx,
                                                            )
                                                        })
                                                        .ok();
                                                    }
                                                }
                                            }
                                            Ok(None) => {
                                                this.update(&mut cx, |this, cx| {
                                                    this.log("取消保存", cx)
                                                })
                                                .ok();
                                            }
                                            Err(err) => {
                                                this.update(&mut cx, |this, cx| {
                                                    this.log(format!("保存对话框失败: {err:#}"), cx)
                                                })
                                                .ok();
                                            }
                                        }
                                    }
                                },
                            )
                            .detach();
                        }),
                    ))
                    .child(action_button(
                        "file-read-picked",
                        "读选中文件",
                        rgb(0x334155),
                        cx.listener(|this, _, _, cx| {
                            let Some(path) = this.picked_file.clone() else {
                                this.log("请先选择文件", cx);
                                return;
                            };
                            cx.spawn(
                                |this: rgpui::WeakEntity<MobileLab>, cx: &mut rgpui::AsyncApp| {
                                    let mut cx = cx.clone();
                                    async move {
                                        match cx.read_file(&path).await {
                                            Ok(Ok(bytes)) => {
                                                let preview = String::from_utf8_lossy(
                                                    &bytes[..bytes.len().min(120)],
                                                )
                                                .to_string();
                                                this.update(&mut cx, |this, cx| {
                                                    this.log(
                                                        format!(
                                                            "读取文件 {} bytes: {}{}",
                                                            bytes.len(),
                                                            preview.replace('\n', "\\n"),
                                                            if bytes.len() > 120 {
                                                                "..."
                                                            } else {
                                                                ""
                                                            }
                                                        ),
                                                        cx,
                                                    )
                                                })
                                                .ok();
                                            }
                                            Ok(Err(err)) => {
                                                this.update(&mut cx, |this, cx| {
                                                    this.log(format!("读取文件失败: {err:#}"), cx)
                                                })
                                                .ok();
                                            }
                                            Err(err) => {
                                                this.update(&mut cx, |this, cx| {
                                                    this.log(format!("读取文件通道失败: {err}"), cx)
                                                })
                                                .ok();
                                            }
                                        }
                                    }
                                },
                            )
                            .detach();
                        }),
                    ))
                    .child(action_button(
                        "file-open-system",
                        "系统打开",
                        rgb(0x0f766e),
                        cx.listener(|this, _, _, cx| {
                            let Some(path) = this.picked_file.clone() else {
                                this.log("请先选择文件", cx);
                                return;
                            };
                            cx.open_with_system(&path);
                            this.log(format!("已请求系统打开: {}", path.display()), cx);
                        }),
                    ))
                    .child(action_button(
                        "file-reveal",
                        "定位文件",
                        rgb(0x475569),
                        cx.listener(|this, _, _, cx| {
                            let Some(path) =
                                this.picked_file.clone().or_else(|| this.picked_dir.clone())
                            else {
                                this.log("请先选择文件或目录", cx);
                                return;
                            };
                            cx.reveal_path(&path);
                            this.log(format!("已请求定位: {}", path.display()), cx);
                        }),
                    ))
                    .child(action_button(
                        "file-pick-image",
                        "选图",
                        rgb(0x16a34a),
                        cx.listener(|_this, _, _, cx| {
                            let rx = cx.prompt_for_images(ImagePickOptions {
                                source: ImagePickSource::Gallery,
                                multiple: false,
                                front_camera: false,
                            });
                            cx.spawn(async move |this, cx| {
                                let Ok(result) = rx.await else {
                                    return;
                                };
                                match result {
                                    Ok(Some(paths)) => {
                                        let names: Vec<String> = paths
                                            .iter()
                                            .map(|p| p.path().display().to_string())
                                            .collect();
                                        let first = paths.first().map(|p| p.path().to_path_buf());
                                        this.update(cx, |this, cx| {
                                            this.picked_file = first;
                                            this.log(
                                                format!(
                                                    "选图({}): {}",
                                                    names.len(),
                                                    names.join(", ")
                                                ),
                                                cx,
                                            );
                                        })
                                        .ok();
                                    }
                                    Ok(None) => {
                                        this.update(cx, |this, cx| this.log("取消选图", cx)).ok();
                                    }
                                    Err(err) => {
                                        this.update(cx, |this, cx| {
                                            this.log(format!("选图失败: {err:#}"), cx)
                                        })
                                        .ok();
                                    }
                                }
                            })
                            .detach();
                        }),
                    ))
                    .child(action_button(
                        "file-capture-photo",
                        "拍照",
                        rgb(0xdc2626),
                        cx.listener(|_this, _, _, cx| {
                            let rx = cx.prompt_for_images(ImagePickOptions {
                                source: ImagePickSource::Camera,
                                multiple: false,
                                front_camera: false,
                            });
                            cx.spawn(async move |this, cx| {
                                let Ok(result) = rx.await else {
                                    return;
                                };
                                match result {
                                    Ok(Some(paths)) => {
                                        let names: Vec<String> = paths
                                            .iter()
                                            .map(|p| p.path().display().to_string())
                                            .collect();
                                        let first = paths.first().map(|p| p.path().to_path_buf());
                                        this.update(cx, |this, cx| {
                                            this.picked_file = first;
                                            this.log(
                                                format!(
                                                    "拍照结果({}): {}",
                                                    names.len(),
                                                    names.join(", ")
                                                ),
                                                cx,
                                            );
                                        })
                                        .ok();
                                    }
                                    Ok(None) => {
                                        this.update(cx, |this, cx| this.log("取消拍照", cx)).ok();
                                    }
                                    Err(err) => {
                                        this.update(cx, |this, cx| {
                                            this.log(format!("拍照失败: {err:#}"), cx)
                                        })
                                        .ok();
                                    }
                                }
                            })
                            .detach();
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(rgb(0x111827))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(rgb(0xffffff))
                            .child("写入内容（用于写读探针）"),
                    )
                    .child(Input::new(&text_input).w_full().text_color(rgb(0x111111)))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(0x9ca3af))
                            .child("探针文件写入系统临时目录；Android 上也可测试 SAF 路径能力。"),
                    ),
            )
    }

    /// 渲染权限页。
    fn render_permissions(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let perms = [
            ("perm-notification", "通知", PermissionType::Notification),
            ("perm-camera", "相机", PermissionType::Camera),
            ("perm-microphone", "麦克风", PermissionType::Microphone),
            ("perm-location", "定位", PermissionType::Location),
            ("perm-photo", "相册/媒体库", PermissionType::PhotoLibrary),
            (
                "perm-accessibility",
                "辅助功能",
                PermissionType::Accessibility,
            ),
            ("perm-screen", "录屏/截屏", PermissionType::ScreenCapture),
            ("perm-input", "输入监控", PermissionType::InputMonitoring),
        ];
        let mut col = div().flex().flex_col().gap(px(10.0));
        for (id, label, perm) in perms {
            let raw_status = check_permission_status(cx, perm);
            let status = match (perm, raw_status) {
                (
                    PermissionType::Accessibility
                    | PermissionType::InputMonitoring
                    | PermissionType::ScreenCapture,
                    _,
                ) => raw_status,
                (_, PermissionStatus::Unavailable) => PermissionStatus::NotDetermined,
                _ => raw_status,
            };
            let status_text = permission_text(status);
            log::info!("perm {:?} = {:?} -> {}", label, raw_status, status_text);
            let id_check = format!("{id}-check");
            let id_req = format!("{id}-req");
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(rgb(0x111827))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .text_color(rgb(0xffffff))
                            .child(label.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(0x9ca3af))
                            .child(format!("当前状态: {status_text}")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .child(action_button(
                                id_check,
                                "检查",
                                rgb(0x2563eb),
                                cx.listener(move |this, _, _, cx| {
                                    let status = check_permission_status(cx, perm);
                                    this.log(
                                        format!("{label} 权限: {}", permission_text(status)),
                                        cx,
                                    );
                                }),
                            ))
                            .child(action_button(
                                id_req,
                                "请求",
                                rgb(0xd97706),
                                cx.listener(move |this, _, _, cx| {
                                    let before = check_permission_status(cx, perm);
                                    this.log(
                                        format!("{label} 正在请求权限（当前: {}）...", permission_text(before)),
                                        cx,
                                    );
                                    let label = label.to_string();
                                    cx.spawn(
                                        move |this: rgpui::WeakEntity<MobileLab>, cx: &mut rgpui::AsyncApp| {
                                            let mut cx = cx.clone();
                                            async move {
                                                let (tx, rx) = std::sync::mpsc::channel::<PermissionStatus>();
                                                std::thread::spawn(move || {
                                                    // 在独立线程中执行阻塞式系统权限请求。
                                                    let status = request_permission_blocking(perm);
                                                    let _ = tx.send(status);
                                                });
                                                let status = loop {
                                                    match rx.try_recv() {
                                                        Ok(s) => break s,
                                                        Err(std::sync::mpsc::TryRecvError::Empty) => {
                                                            cx.background_executor()
                                                                .timer(std::time::Duration::from_millis(250))
                                                                .await;
                                                        }
                                                        Err(_) => break PermissionStatus::NotDetermined,
                                                    }
                                                };
                                                this.update(&mut cx, |this, cx| {
                                                    this.log(
                                                        format!("{label} 权限请求结果: {}", permission_text(status)),
                                                        cx,
                                                    );
                                                })
                                                .ok();
                                            }
                                        },
                                    )
                                    .detach();
                                }),
                            )),
                    ),
            );
        }
        col = col.child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.0))
                .flex_wrap()
                .child(action_button(
                    "perm-notify-send",
                    "发通知",
                    rgb(0x7c3aed),
                    cx.listener(|this, _, _, cx| {
                        match cx.show_notification("rgpui Mobile Lab", "这是一条测试通知") {
                            Ok(()) => this.log("通知已请求发送", cx),
                            Err(err) => this.log(format!("通知发送失败: {err:#}"), cx),
                        }
                    }),
                ))
                .child(action_button(
                    "perm-vibrate",
                    "振动",
                    rgb(0x059669),
                    cx.listener(|this, _, _, cx| {
                        cx.vibrate(30);
                        this.log("已请求振动 30ms", cx);
                    }),
                )),
        );
        col
    }

    /// 渲染网络页。
    fn render_network(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let url_input = self.url_input.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div().flex().flex_col().gap(px(8.0)).p(px(12.0)).rounded(px(10.0)).bg(rgb(0x111827))
                    .child(div().text_size(px(13.0)).text_color(rgb(0xffffff)).child("链接 / 外部应用"))
                    .child(Input::new(&url_input).w_full().text_color(rgb(0x111111)))
                    .child(div().flex().flex_row().gap(px(8.0)).flex_wrap()
                        .child(action_button("net-open-url", "打开链接", rgb(0x2563eb), cx.listener(|this, _, _, cx| {
                            let url = this.url_input.read(cx).value().to_string();
                            let url = if url.trim().is_empty() { "https://example.com".to_string() } else { url };
                            cx.open_url(&url);
                            this.log(format!("已调用 open_url: {url}"), cx);
                        })))
                        .child(action_button("net-open-mail", "mailto", rgb(0x059669), cx.listener(|this, _, _, cx| {
                            let url = "mailto:test@example.com?subject=rgpui%20mobile%20lab";
                            cx.open_url(url);
                            this.log(format!("已调用 open_url: {url}"), cx);
                        })))
                        .child(action_button("net-copy-url", "复制链接", rgb(0x7c3aed), cx.listener(|this, _, _, cx| {
                            let url = this.url_input.read(cx).value().to_string();
                            let url = if url.trim().is_empty() { "https://example.com".to_string() } else { url };
                            cx.write_to_clipboard(rgpui::ClipboardItem::new_string(url.clone()));
                            this.log(format!("已复制到剪贴板: {url}"), cx);
                        })))
                        .child(action_button("net-read-clipboard", "读剪贴板", rgb(0x334155), cx.listener(|this, _, _, cx| {
                            match cx.read_from_clipboard() {
                                Some(item) => {
                                    let text = item.text().unwrap_or_default().to_string();
                                    let preview: String = text.chars().take(120).collect();
                                    this.log(format!("剪贴板({} chars): {}", text.chars().count(), preview), cx);
                                }
                                None => this.log("剪贴板为空/不可用".to_string(), cx),
                            }
                        }))))
            )
            .child(
                div().flex().flex_col().gap(px(8.0)).p(px(12.0)).rounded(px(10.0)).bg(rgb(0x111827))
                    .child(div().text_size(px(13.0)).text_color(rgb(0xffffff)).child("网络说明"))
                    .child(div().text_size(px(12.0)).text_color(rgb(0x9ca3af)).child("本示例聚焦 rgpui 基础平台能力；HTTP 请求可在启用 reqwest/tokio 的业务示例中验证。这里先验证打开链接/外部应用链路与剪贴板。"))
            )
    }
}

impl Render for MobileLab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page;
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let bounds = window.bounds();
        let keyboard_h = keyboard_height_dp();
        let insets = window.safe_area_insets();
        let window_info = format!(
            "viewport={:.0}x{:.0} scale={:.2} kb={:.0}dp insets=T{:.0}B{:.0}L{:.0}R{:.0} bounds=({:.0},{:.0},{:.0},{:.0})",
            f32::from(viewport.width),
            f32::from(viewport.height),
            scale,
            keyboard_h,
            f32::from(insets.top),
            f32::from(insets.bottom),
            f32::from(insets.left),
            f32::from(insets.right),
            f32::from(bounds.origin.x),
            f32::from(bounds.origin.y),
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        );
        let content = match page {
            LabPage::System => self.render_system(cx).into_any_element(),
            LabPage::Files => self.render_files(cx).into_any_element(),
            LabPage::Permissions => self.render_permissions(cx).into_any_element(),
            LabPage::Network => self.render_network(cx).into_any_element(),
        };

        // dp 阈值避免误判（键盘收起时应为 0）。
        let keyboard_visible = keyboard_height_dp() > 120.0;
        let nav = BottomNav::new("mobile-lab-nav")
            .items([
                BottomNavItem::new("system", IconName::Info, "系统"),
                BottomNavItem::new("files", IconName::Folder, "文件"),
                BottomNavItem::new("permissions", IconName::Settings, "权限"),
                BottomNavItem::new("network", IconName::Globe, "网络"),
            ])
            .selected(match page {
                LabPage::System => "system",
                LabPage::Files => "files",
                LabPage::Permissions => "permissions",
                LabPage::Network => "network",
            })
            .on_select(cx.listener(|this, id: &rgpui::SharedString, _, cx| {
                this.page = match id.as_ref() {
                    "files" => LabPage::Files,
                    "permissions" => LabPage::Permissions,
                    "network" => LabPage::Network,
                    _ => LabPage::System,
                };
                if this.page == LabPage::Network {
                    // 自动冒烟：验证剪贴板写入链路（读取在部分 Android 环境可能受限）。
                    let probe = format!(
                        "rgpui-clipboard-probe-{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis()
                    );
                    cx.write_to_clipboard(rgpui::ClipboardItem::new_string(probe.clone()));
                    this.log(
                        format!("剪贴板写入冒烟已执行: {} chars", probe.chars().count()),
                        cx,
                    );
                }
                cx.notify();
            }));

        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(rgb(0x0b1220))
            .text_color(rgb(0xffffff))
            .on_key_down(
                cx.listener(|this, event: &rgpui::KeyDownEvent, _window, cx| {
                    // Android 返回键会映射为 Escape：键盘未弹出时，非首页先返回系统页并消费事件。
                    if event.keystroke.key.as_str() == "escape" && keyboard_height_dp() <= 120.0 {
                        if this.page != LabPage::System {
                            this.page = LabPage::System;
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }
                }),
            )
            .child(self.render_header(&window_info))
            .child(
                div()
                    .id("mobile-lab-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scrollbar()
                    .p(px(12.0))
                    .gap(px(12.0))
                    .child(content)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .child(action_button(
                                "logs-copy",
                                "复制日志",
                                rgb(0x2563eb),
                                cx.listener(|this, _, _, cx| this.copy_logs(cx)),
                            ))
                            .child(action_button(
                                "logs-clear",
                                "清空日志",
                                rgb(0x64748b),
                                cx.listener(|this, _, _, cx| this.clear_logs(cx)),
                            )),
                    )
                    .child(self.render_logs()),
            );
        // 键盘弹出时隐藏底部导航/FAB，避免被键盘顶起占用空间。
        if !keyboard_visible {
            root = root
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .px(px(16.0))
                        .py(px(8.0))
                        .child(
                            Fab::new("mobile-lab-fab", IconName::Plus).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.log("FAB 点击：可用于快速新建/测试动作", cx);
                                },
                            )),
                        ),
                )
                .child(nav);
        }
        root
    }
}

/// 渲染简单操作按钮。
fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    color: Rgba,
    on_click: impl Fn(&rgpui::MouseUpEvent, &mut Window, &mut App) + Send + Sync + 'static,
) -> impl IntoElement {
    div()
        .id(id.into())
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .bg(color)
        .text_color(rgb(0xffffff))
        .text_size(px(13.0))
        .cursor_pointer()
        .child(label.into())
        // 用 mouse_up 触发，避免移动端触摸轻微位移被识别为拖拽后 click 丢失。
        .on_mouse_up(rgpui::MouseButton::Left, move |event, window, cx| {
            on_click(event, window, cx)
        })
}

/// 电池状态展示文本。
fn battery_line(battery: &BatteryStatus) -> String {
    match battery.level_percent {
        Some(percent) => {
            let state = if battery.charging {
                "充电中"
            } else {
                "未充电"
            };
            format!("电池: {percent}%（{state}）")
        }
        None => "电池: --".to_string(),
    }
}

/// 网络状态展示文本。
fn network_line(status: NetworkStatus) -> String {
    let text = match status {
        NetworkStatus::Connected => "已连接",
        NetworkStatus::ConnectedBelowRequired => "已连接（受限）",
        NetworkStatus::Disconnected => "未连接",
    };
    format!("网络: {text}")
}

/// 应用可写目录（Android 上避免 /data/local/tmp 权限问题）。
fn app_writable_dir() -> std::path::PathBuf {
    #[cfg(target_os = "android")]
    {
        std::path::PathBuf::from("/data/data/com.example.mobilelab.debug/cache")
    }
    #[cfg(not(target_os = "android"))]
    {
        std::env::temp_dir()
    }
}

/// 权限状态文本。
fn permission_text(status: PermissionStatus) -> &'static str {
    match status {
        PermissionStatus::Granted => "已授权",
        PermissionStatus::Denied => "已拒绝",
        PermissionStatus::NotDetermined => "未决定/未知",
        PermissionStatus::Unavailable => "不可用",
    }
}

/// 查询权限状态（Android 走 rgpui-android 直接 JNI，绕开平台层链接缓存问题）。
fn check_permission_status(cx: &App, perm: PermissionType) -> PermissionStatus {
    #[cfg(target_os = "android")]
    {
        let _ = cx;
        use rgpui_android::permissions::{self, AndroidPermission as P};
        let ap = match perm {
            PermissionType::Notification => P::Notification,
            PermissionType::Camera => P::Camera,
            PermissionType::Microphone => P::Microphone,
            PermissionType::Location => P::LocationWhenInUse,
            PermissionType::PhotoLibrary => P::Photos,
            PermissionType::ScreenCapture
            | PermissionType::Accessibility
            | PermissionType::InputMonitoring => return PermissionStatus::Unavailable,
        };
        // 在后台线程执行 JNI：render 主线程上的 Activity jobject 在该 JNI 上下文下会抛异常。
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(permissions::check_permission(ap));
        });
        return match rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(Ok(s)) if s.is_granted() => PermissionStatus::Granted,
            Ok(Ok(_)) => PermissionStatus::Denied,
            Ok(Err(err)) => {
                log::warn!("perm check error for {:?}: {}", perm, err);
                PermissionStatus::NotDetermined
            }
            Err(_) => PermissionStatus::NotDetermined,
        };
    }
    #[cfg(not(target_os = "android"))]
    {
        cx.check_permission(perm)
    }
}

/// 发起权限请求并返回请求后的状态（阻塞当前线程；应在后台线程调用）。
fn request_permission_blocking(perm: PermissionType) -> PermissionStatus {
    #[cfg(target_os = "android")]
    {
        use rgpui_android::permissions::{self, AndroidPermission as P};
        let ap = match perm {
            PermissionType::Notification => P::Notification,
            PermissionType::Camera => P::Camera,
            PermissionType::Microphone => P::Microphone,
            PermissionType::Location => P::LocationWhenInUse,
            PermissionType::PhotoLibrary => P::Photos,
            _ => return PermissionStatus::Unavailable,
        };
        let _ = permissions::request_permission(ap);
        return match permissions::check_permission(ap) {
            Ok(s) if s.is_granted() => PermissionStatus::Granted,
            Ok(_) => PermissionStatus::Denied,
            Err(_) => PermissionStatus::NotDetermined,
        };
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = perm;
        PermissionStatus::Unavailable
    }
}

/// 打开主窗口（桌面与移动端共用）。
pub fn open_main_window(cx: &mut App) {
    let _keys = cx.observe_keystrokes(|event, _, _| {
        log::info!(
            "keystroke: key={} modifiers={:?}",
            event.keystroke.key,
            event.keystroke.modifiers
        );
    });
    _keys.detach();

    cx.open_window(rgpui::WindowOptions::default(), |window, cx| {
        let url_input = cx.new(|cx| InputState::new(window, cx).placeholder("https://example.com"));
        let text_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入文本（剪贴板/文件探针）"));
        cx.new(|_cx| MobileLab {
            page: LabPage::System,
            logs: vec!["MobileLab 已启动（可观察键盘/IME/文件/权限等基础能力）".to_string()],
            url_input,
            text_input,
            tap_count: 0,
            picked_dir: None,
            picked_file: None,
        })
    })
    .expect("打开主窗口失败");
    cx.activate(true);
}

/// 弹出软键盘（仅 Android 真机；桌面端为空操作）。
fn show_keyboard() {
    #[cfg(target_os = "android")]
    rgpui_android::show_keyboard();
}

/// 收起软键盘（仅 Android 真机；桌面端为空操作）。
fn hide_keyboard() {
    #[cfg(target_os = "android")]
    rgpui_android::hide_keyboard();
}

/// 读取当前软键盘高度（dp，未展开为 0）。
fn keyboard_height_dp() -> f32 {
    #[cfg(target_os = "android")]
    {
        return rgpui_android::keyboard_height();
    }
    #[cfg(not(target_os = "android"))]
    {
        0.0
    }
}

/// 设置系统栏样式（仅 Android 真机）。
fn apply_system_chrome(light: bool) {
    #[cfg(target_os = "android")]
    {
        let style = if light {
            rgpui_android::SystemChromeStyle {
                status_bar_color: Some(0xF3F4F6),
                status_bar_style: rgpui_android::StatusBarContentStyle::Dark,
                navigation_bar_color: Some(0xF3F4F6),
            }
        } else {
            rgpui_android::SystemChromeStyle {
                status_bar_color: Some(0x101418),
                status_bar_style: rgpui_android::StatusBarContentStyle::Light,
                navigation_bar_color: Some(0x101418),
            }
        };
        rgpui_android::set_system_chrome(&style);
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = light;
    }
}

// ── Android 入口 ─────────────────────────────────────────────────────────────

/// Android 原生入口：初始化平台并运行 rgpui 应用。
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    use rgpui::Application;
    use rgpui_android::bridge::{init_platform, install_panic_hook, shared_platform};

    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("mobile_lab"),
    );
    install_panic_hook();
    log::info!("mobile_lab: android_main entered");

    // 热更新接入：补丁在 devserver 回调线程装载，注册跨线程帧请求让下一帧可见。
    #[cfg(debug_assertions)]
    rgpui::hot_reload::set_redraw_hook(rgpui_android::request_frame_from_any_thread);

    // ASLR 锚点必须先于 connect() 就位（握手时 devtools 会读取 aslr_reference）。
    #[cfg(debug_assertions)]
    {
        let anchor = rgpui_android::aslr_anchor::ensure_aslr_anchor();
        if anchor == 0 {
            log::warn!("mobile_lab: ASLR 锚点为 0，热补丁会被 devserver 拒绝");
        }
    }

    let _platform = init_platform(&app);
    let Some(shared) = shared_platform() else {
        log::error!("mobile_lab: 全局平台未就绪");
        return;
    };
    Application::with_platform(shared.into_rc()).run(|cx| {
        // 连接 devserver（地址来自 RGPUI_DEVSERVER_ADDR / 设备上的 devserver.addr）。
        rgpui::hot_reload::connect();
        open_main_window(cx);
    });
}

// ── iOS 入口（占位） ─────────────────────────────────────────────────────────

/// iOS 宿主注册入口（占位）。
#[cfg(target_os = "ios")]
#[unsafe(no_mangle)]
pub extern "C" fn rgpui_ios_register_app() {
    log::info!("mobile_lab: iOS 入口占位");
}
