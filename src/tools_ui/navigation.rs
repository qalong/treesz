//! Persistent page navigation and context-specific actions.
use super::Action;
use super::*;
use gpui_kit::assets::IconName;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Page {
    Home,
    Results,
}

impl Page {
    fn resolve(home: bool, available: bool) -> Self {
        if home || !available {
            Self::Home
        } else {
            Self::Results
        }
    }
}

fn item(
    view: &WeakEntity<TreeszApp>,
    label: impl Into<SharedString>,
    icon: IconName,
    action: impl Fn(&mut TreeszApp, &mut Window, &mut Context<TreeszApp>) + 'static,
) -> PopupMenuItem {
    let view = view.clone();
    PopupMenuItem::new(label)
        .icon(icon)
        .on_click(move |_, window, cx| {
            let _ = view.update(cx, |app, cx| action(app, window, cx));
        })
}

impl TreeszApp {
    fn results_available(&self) -> bool {
        self.root.is_some() || self.scanning || self.tools.results.is_some()
    }
    pub(crate) fn page(&self) -> Page {
        Page::resolve(self.home, self.results_available())
    }
    pub(crate) fn switch_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if page == Page::Results && !self.results_available() {
            return;
        }
        self.tools.show_network = false;
        self.edit_exclusions = false;
        self.hover_tile = None;
        self.home = page == Page::Home;
        if self.home && self.disk_task.is_none() {
            self.load_disks(cx)
        }
        cx.notify();
    }
    pub(crate) fn navigation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.page();
        let results = active == Page::Results;
        let workspace = results && self.tools.results.is_none() && self.root.is_some();
        let page_button = |page, label: &'static str, icon: IconName| {
            let selected = active == page;
            let disabled = page == Page::Results && !self.results_available();
            div()
                .id(("page", page as usize))
                .h_full()
                .px_3()
                .flex()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .border_b_2()
                .border_color(if selected {
                    accent()
                } else {
                    hsl(0., 0., 0., 0.)
                })
                .text_color(if selected {
                    accent()
                } else if disabled {
                    ink_faint()
                } else {
                    ink_soft()
                })
                .when(selected, |d| d.font_semibold().bg(panel_alt()))
                .when(!disabled, |d| {
                    d.cursor_pointer()
                        .hover(|s| s.bg(panel_alt()))
                        .on_click(cx.listener(move |app, _, _, cx| app.switch_page(page, cx)))
                })
                .child(Icon::new(icon).small())
                .child(label)
        };
        let watching = self.tools.watch_task.is_some();
        div()
            .w_full()
            .h(px(40.))
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .bg(panel_bg())
            .border_b_1()
            .border_color(line())
            .child(page_button(
                Page::Home,
                self.tr("磁盘首页", "Drives", "디스크 홈"),
                IconName::HardDrive,
            ))
            .child(page_button(
                Page::Results,
                self.tr("扫描结果", "Results", "스캔 결과"),
                IconName::ChartPie,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .when(workspace, |d| d.child(self.breadcrumbs(cx))),
            )
            .when(watching, |d| {
                d.child(
                    Button::new("live-indicator")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Activity)
                        .child(format!(
                            "{} {}",
                            self.tr("监控中", "Live", "감시 중"),
                            self.tools.watch.as_ref().map_or(0, |w| w.count)
                        ))
                        .tooltip("点击停止实时监控")
                        .on_click(cx.listener(|app, _, _, cx| app.toggle_monitor(cx))),
                )
            })
            .when(self.tools.schedule.is_some(), |d| {
                d.child(
                    Button::new("schedule-indicator")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Clock)
                        .child(self.tr("定时中", "Hourly", "예약 중"))
                        .tooltip("停止每小时报告")
                        .on_click(cx.listener(|app, _, _, cx| app.schedule(cx))),
                )
            })
            .when_some(self.tools.progress.as_ref(), |bar, (count, _)| {
                bar.child(
                    Button::new("stop-work")
                        .ghost()
                        .xsmall()
                        .child(format!(
                            "已检查 {} 次 · 取消",
                            count.load(Ordering::Relaxed)
                        ))
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.tools.stop.store(true, Ordering::Relaxed);
                            app.tools.worker = None;
                            app.tools.progress = None;
                            cx.notify()
                        })),
                )
            })
            .when(
                self.tools.worker.is_some() && self.tools.progress.is_none(),
                |bar| bar.child("处理中…"),
            )
            .when(workspace, |d| d.child(self.layout_menu(cx)))
            .child(self.tools_menu(cx))
            .when(workspace, |d| d.child(self.export_menu(cx)))
    }

    fn breadcrumbs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let root = self.root_path.as_deref().unwrap_or(Path::new(""));
        let current = self.treemap_parent.as_deref().unwrap_or(root);
        let mut ancestors: Vec<_> = current
            .ancestors()
            .take_while(|p| *p != root && p.starts_with(root))
            .take(3)
            .collect();
        ancestors.reverse();
        let short = |p: &Path| {
            p.file_name()
                .unwrap_or(p.as_os_str())
                .to_string_lossy()
                .into_owned()
        };
        let mut parts = vec![(root, short(root))];
        parts.extend(ancestors.into_iter().map(|p| (p, short(p))));
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap_1()
            .pl_2()
            .children(parts.into_iter().enumerate().map(|(i, (p, name))| {
                let path = p.to_owned();
                let active = p == current;
                div()
                    .id(("crumb", i))
                    .flex()
                    .items_center()
                    .min_w_0()
                    .gap_1()
                    .text_color(if active { ink() } else { ink_soft() })
                    .when(!active, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.text_color(accent()))
                            .on_click(
                                cx.listener(move |app, _, _, cx| app.focus_item(path.clone(), cx)),
                            )
                    })
                    .child(
                        Icon::new(if i == 0 {
                            IconName::Folder
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall()
                        .text_color(ink_faint()),
                    )
                    .child(div().min_w_0().truncate().child(name))
            }))
    }
    fn layout_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let current = (self.show_list, self.show_chart);
        let choices = [
            (
                self.tr("列表与树图", "Split view", "분할 보기"),
                IconName::Split,
                (true, true),
            ),
            (
                self.tr("仅列表", "List only", "목록만"),
                IconName::List,
                (true, false),
            ),
            (
                self.tr("仅树图", "Treemap only", "맵만"),
                IconName::ChartPie,
                (false, true),
            ),
        ];
        Button::new("layout")
            .ghost()
            .small()
            .icon(IconName::Split)
            .child(self.tr("布局", "Layout", "배치"))
            .child(Icon::new(IconName::ChevronDown).xsmall())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                for (label, icon, layout) in choices {
                    menu = menu.item(
                        item(&view, label, icon, move |app, _, cx| {
                            (app.show_list, app.show_chart) = layout;
                            app.save_settings();
                            cx.notify();
                        })
                        .checked(current == layout),
                    )
                }
                menu
            })
    }
    fn tools_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let busy = self.scanning || self.validation.is_some() || self.tools.worker.is_some();
        let results = self.page() == Page::Results && self.root.is_some();
        let local = !self.tools.external;
        let active = self.tools.watch_task.is_some();
        let can_duplicate = local && !self.allocated;
        let scan = self.tr("扫描", "Scan", "스캔");
        let network = self.tr("网络扫描", "Network scan", "네트워크 스캔");
        let exclusions = if self.config.exclusions.is_empty() {
            self.tr("排除规则", "Exclusions", "제외 규칙")
        } else {
            self.tr("排除规则 · 已启用", "Exclusions · On", "제외 규칙 · 사용")
        };
        let monitor = if active {
            self.tr("停止实时监控", "Stop watching", "감시 중지")
        } else {
            self.tr("实时监控", "Watch folder", "실시간 감시")
        };
        let analysis = self.tr("空间分析", "Analysis", "공간 분석");
        let classes = self.tr(
            "文件分类与开发空间",
            "File and project usage",
            "파일 및 개발 공간",
        );
        let duplicates = if can_duplicate {
            self.tr("查找重复文件", "Find duplicates", "중복 파일 검색")
        } else {
            self.tr(
                "重复文件 · 需本地逻辑大小",
                "Duplicates · Local logical size only",
                "중복 파일 · 로컬 논리 크기만",
            )
        };
        let snapshots = self.tr("快照与历史", "Snapshots and history", "스냅샷 및 기록");
        let save = self.tr("保存快照", "Save snapshot", "스냅샷 저장");
        let load = self.tr("打开快照", "Open snapshot", "스냅샷 열기");
        let diff = self.tr("对比快照", "Compare snapshot", "스냅샷 비교");
        let history = self.tr("扫描历史", "Scan history", "스캔 기록");
        Button::new("tools")
            .ghost()
            .small()
            .icon(IconName::LayoutGrid)
            .child(self.tr("工具", "Tools", "도구"))
            .child(Icon::new(IconName::ChevronDown).xsmall())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let run = |text, icon, action| {
                    item(&view, text, icon, move |app, w, cx| {
                        app.analyze(action, w, cx)
                    })
                    .disabled(busy)
                };
                let mut menu = menu.min_w(px(215.)).label(scan).item(
                    item(&view, network, IconName::Cloud, |app, w, cx| {
                        app.open_network(w, cx)
                    })
                    .disabled(busy),
                );
                if local {
                    menu = menu.item(
                        item(&view, exclusions, IconName::Settings2, |app, w, cx| {
                            app.toggle_exclusions(w, cx)
                        })
                        .disabled(busy),
                    );
                }
                if results {
                    if local {
                        menu = menu.item(
                            item(&view, monitor, IconName::Activity, |app, _, cx| {
                                app.toggle_monitor(cx)
                            })
                            .disabled(!active && busy),
                        );
                    }
                    menu = menu
                        .separator()
                        .label(analysis)
                        .item(run(classes, IconName::Layers, Action::Classify))
                        .item(
                            run(duplicates, IconName::Copy, Action::Duplicates)
                                .disabled(!can_duplicate || busy),
                        );
                }
                menu = menu.separator().label(snapshots).item(run(
                    load,
                    IconName::FolderOpen,
                    Action::Load,
                ));
                if results {
                    menu = menu.item(run(save, IconName::Save, Action::Save)).item(run(
                        diff,
                        IconName::Files,
                        Action::Diff,
                    ));
                }
                menu.item(run(history, IconName::Clock, Action::History))
            })
    }
    fn export_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let busy = self.scanning || self.validation.is_some() || self.tools.worker.is_some();
        let local = !self.tools.external;
        let scheduled = self.tools.schedule.is_some();
        let timer = if scheduled {
            self.tr("停止定时报告", "Stop reports", "예약 중지")
        } else {
            self.tr("每小时生成报告…", "Hourly reports…", "시간별 보고서…")
        };
        let csv = self.tr("导出表格 CSV", "Export CSV", "CSV 내보내기");
        let html = self.tr("导出报告 HTML", "Export HTML", "HTML 내보내기");
        Button::new("export")
            .ghost()
            .small()
            .icon(IconName::Download)
            .child(self.tr("导出", "Export", "내보내기"))
            .child(Icon::new(IconName::ChevronDown).xsmall())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let menu = menu
                    .min_w(px(185.))
                    .item(
                        item(&view, csv, IconName::FileDown, |app, w, cx| {
                            app.export_csv(w, cx)
                        })
                        .disabled(busy),
                    )
                    .item(
                        item(&view, html, IconName::FileText, |app, w, cx| {
                            app.analyze(Action::Report, w, cx)
                        })
                        .disabled(busy),
                    );
                if local {
                    menu.separator().item(
                        item(&view, timer, IconName::Clock, |app, _, cx| app.schedule(cx))
                            .disabled(!scheduled && busy),
                    )
                } else {
                    menu
                }
            })
    }
    pub(crate) fn open_network(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tools.show_network = true;
        self.edit_exclusions = false;
        self.focus_editor(window, cx);
        cx.notify()
    }
    // The popup restores its previous focus while dismissing. Wait until the
    // new editor is mounted before moving the caret to it.
    pub(crate) fn focus_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let Some(view) = view.upgrade() else { return };
            let app = view.read(cx);
            let input = if app.edit_exclusions {
                &app.exclusions_input
            } else if app.tools.show_network {
                &app.tools.network
            } else {
                return;
            };
            input.focus_handle(cx).focus(window, cx);
        });
    }
    pub(crate) fn close_editors(&mut self) {
        self.tools.show_network = false;
        self.edit_exclusions = false
    }
    pub(crate) fn editor_visible(&self) -> bool {
        self.tools.show_network || self.edit_exclusions
    }
    pub(crate) fn scan_network(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.scanning || self.validation.is_some() || self.tools.worker.is_some() {
            return;
        }
        let input = self.tools.network.read(cx).value().to_string();
        match Source::network(&input) {
            Ok(src) => self.start_scan(src, window, cx),
            Err(e) => {
                self.scan_error = Some(e);
                cx.notify()
            }
        }
    }
    pub(crate) fn editor(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.edit_exclusions {
            return self.exclusion_editor(cx).into_any_element();
        }
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .h(px(44.))
            .flex_shrink_0()
            .bg(panel_alt())
            .child(Icon::new(IconName::Cloud).small().text_color(accent()))
            .child("WebDAV / rclone")
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.tools.network).cleanable(true)),
            )
            .child(div().text_color(ink_soft()).child(self.tr(
                "云端列举可能计费",
                "Cloud listing may incur fees",
                "클라우드 요금 발생 가능",
            )))
            .child(
                Button::new("connect")
                    .small()
                    .primary()
                    .child(self.tr("连接扫描", "Connect", "스캔"))
                    .disabled(
                        self.scanning || self.validation.is_some() || self.tools.worker.is_some(),
                    )
                    .on_click(cx.listener(|app, _, w, cx| app.scan_network(w, cx))),
            )
            .child(
                Button::new("close-network")
                    .ghost()
                    .small()
                    .icon(IconName::X)
                    .tooltip("关闭 (Esc)")
                    .on_click(cx.listener(|app, _, _, cx| {
                        app.close_editors();
                        cx.notify()
                    })),
            )
            .into_any_element()
    }
    pub(crate) fn open_snapshot(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.analyze(Action::Load, w, cx)
    }
}

impl TreeszApp {
    pub(crate) fn filter_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let saved = self.config.saved_filter.clone();
        let view = cx.weak_entity();
        let empty = self.filter_input.read(cx).value().trim().is_empty();
        let parent = self.tools.parent_ratio;
        let save = self.tr("保存当前筛选", "Save current filter", "현재 필터 저장");
        let restore = if saved.is_empty() {
            self.tr("暂无已保存筛选", "No saved filter", "저장된 필터 없음")
                .to_owned()
        } else {
            format!(
                "{} · {}",
                self.tr("恢复", "Restore", "복원"),
                saved.chars().take(24).collect::<String>()
            )
        };
        let selector = Button::new("filters")
            .ghost()
            .xsmall()
            .icon(IconName::BookMarked)
            .child(self.tr("筛选", "Filters", "필터"))
            .child(Icon::new(IconName::ChevronDown).xsmall())
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let filter = saved.clone();
                menu.min_w(px(195.))
                    .item(
                        item(&view, save, IconName::Save, |app, _, cx| {
                            app.config.saved_filter = app.filter_input.read(cx).value().to_string();
                            app.config.save();
                            app.toast = Some("已保存当前筛选".into());
                            cx.notify()
                        })
                        .disabled(empty),
                    )
                    .item(
                        item(
                            &view,
                            restore.clone(),
                            IconName::BookMarked,
                            move |app, w, cx| {
                                app.set_filter(&filter, w, cx);
                            },
                        )
                        .disabled(saved.is_empty()),
                    )
                    .separator()
                    .label("组合示例 · 大小单位 MiB")
                    .item(item(
                        &view,
                        "ext:zip,7z min:10 days:30",
                        IconName::Search,
                        |app, w, cx| {
                            app.set_filter("ext:zip,7z min:10 days:30", w, cx);
                        },
                    ))
            });
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(36.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(line())
            .bg(panel_bg())
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.filter_input)
                        .small()
                        .prefix(Icon::new(IconName::Search).xsmall())
                        .cleanable(true),
                ),
            )
            .child(selector)
            .when(self.column_visible(ColumnId::Ratio), |d| {
                d.child(
                    Button::new("ratio")
                        .ghost()
                        .xsmall()
                        .child(if parent {
                            self.tr("占父目录", "Parent %", "상위 비율")
                        } else {
                            self.tr("占根目录", "Root %", "루트 비율")
                        })
                        .tooltip("切换占比列的计算范围")
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.tools.parent_ratio = !app.tools.parent_ratio;
                            cx.notify()
                        })),
                )
            })
            .into_any_element()
    }
    pub(crate) fn chart_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.weak_entity();
        let color = self.tools.color as usize;
        let labels = [
            self.tr("大小", "Size", "크기"),
            self.tr("类型", "Type", "유형"),
            self.tr("年龄", "Age", "기간"),
        ];
        let colors = Button::new("colors")
            .ghost()
            .xsmall()
            .icon(IconName::Palette)
            .child(labels[color])
            .child(Icon::new(IconName::ChevronDown).xsmall())
            .tooltip("树图着色方式和配色")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let mut menu = menu.min_w(px(195.)).label("着色依据");
                for (i, label) in labels.iter().enumerate() {
                    menu = menu.item(
                        item(&view, *label, IconName::ChartPie, move |app, _, cx| {
                            app.tools.color = i as u8;
                            app.tiles_cache = None;
                            cx.notify()
                        })
                        .checked(i == color),
                    )
                }
                menu = menu.separator().label("配色");
                let current = TreemapPalette::from_code(PALETTE.load(Ordering::Relaxed));
                for palette in [TreemapPalette::Deep, TreemapPalette::Cool] {
                    menu = menu.item(
                        item(
                            &view,
                            palette.label(),
                            IconName::Palette,
                            move |app, _, cx| app.set_palette(palette, cx),
                        )
                        .checked(palette == current),
                    )
                }
                menu
            });
        let turn = |next: bool| {
            Button::new(if next { "next" } else { "prev" })
                .ghost()
                .xsmall()
                .icon(if next {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronLeft
                })
                .disabled(if next {
                    self.tools.page + 1 >= self.tools.pages
                } else {
                    self.tools.page == 0
                })
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.tools.page = if next {
                        (app.tools.page + 1).min(app.tools.pages - 1)
                    } else {
                        app.tools.page.saturating_sub(1)
                    };
                    app.tiles_cache = None;
                    app.hover_tile = None;
                    cx.notify()
                }))
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(34.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(line())
            .bg(shell_bg())
            .child(Icon::new(IconName::ChartPie).xsmall().text_color(accent()))
            .child(div().flex_1().min_w_0().truncate().child(self.tr(
                "空间分布",
                "Treemap",
                "공간 분포",
            )))
            .when(self.tools.pages > 1, |bar| {
                bar.child(turn(false))
                    .child(format!("{}/{}", self.tools.page + 1, self.tools.pages))
                    .child(turn(true))
            })
            .child(colors)
            .child(
                Button::new("treemap-up")
                    .ghost()
                    .xsmall()
                    .icon(IconName::ArrowUp)
                    .disabled(
                        self.treemap_parent.is_none() || self.treemap_parent == self.root_path,
                    )
                    .tooltip("返回上级目录")
                    .on_click(cx.listener(|app, _, _, cx| app.treemap_up(cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::Page;
    use crate::{AssetSource, UiAssets};
    use gpui_kit::assets::IconName;

    #[test]
    fn navigation_icons_are_in_the_shipped_bundle() {
        let icons = [
            IconName::HardDrive,
            IconName::ChartPie,
            IconName::ArrowUp,
            IconName::ArrowRight,
            IconName::ChevronDown,
            IconName::ChevronLeft,
            IconName::ChevronRight,
            IconName::Settings2,
            IconName::Cloud,
            IconName::Activity,
            IconName::LayoutGrid,
            IconName::Download,
            IconName::FileDown,
            IconName::Files,
            IconName::Save,
            IconName::FileText,
            IconName::BookMarked,
            IconName::Star,
            IconName::Trash,
            IconName::Locate,
            IconName::Split,
            IconName::Clock,
            IconName::List,
            IconName::Layers,
            IconName::Palette,
            IconName::X,
            IconName::Folder,
            IconName::FolderOpen,
            IconName::Search,
            IconName::Copy,
        ];
        for name in icons {
            let path = name.path();
            assert!(
                UiAssets
                    .load(&path)
                    .unwrap()
                    .is_some_and(|svg| !svg.is_empty()),
                "missing {path}"
            );
        }
    }
    #[test]
    fn landing_page_and_return_to_results() {
        assert_eq!(Page::resolve(false, false), Page::Home);
        assert_eq!(Page::resolve(true, false), Page::Home);
        assert_eq!(Page::resolve(true, true), Page::Home);
        assert_eq!(Page::resolve(false, true), Page::Results);
    }
}
