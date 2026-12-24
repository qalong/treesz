use super::*;

impl TreeszApp {
    pub(super) fn load_disks(&mut self, cx: &mut Context<Self>) {
        self.disk_task = Some(cx.spawn(async move |this, cx| {
            let disks = cx.background_spawn(async { volumes::list() }).await;
            let _ = this.update(cx, |view, cx| {
                view.disk_task = None;
                view.disks = disks;
                cx.notify();
            });
        }));
    }

    fn open_root(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.scanning || self.validation.is_some() {
            return;
        }
        let text = path.to_string_lossy().into_owned();
        self.path_input
            .update(cx, |input, cx| input.set_value(text.clone(), window, cx));
        self.scan(text, window, cx);
    }

    pub(super) fn toggle_favorite(&mut self, path: &Path, cx: &mut Context<Self>) {
        let mut config = self.config.clone();
        if config.favorites.iter().any(|p| p == path) {
            config.favorites.retain(|p| p != path);
        } else {
            config.favorites.insert(0, path.to_owned());
        }
        match config.try_save() {
            Ok(()) => {
                self.config = config;
                let notice = if self.config.favorites.iter().any(|p| p == path) {
                    self.tr("已添加到首页收藏", "Added to favorites", "즐겨찾기에 추가했습니다")
                } else {
                    self.tr("已取消收藏", "Removed from favorites", "즐겨찾기에서 제거했습니다")
                };
                self.toast = Some(notice.into());
            }
            Err(e) => self.toast = Some(format!("保存收藏失败：{e}")),
        }
        cx.notify();
    }

    fn location_rows(&self, favorite: bool, cx: &mut Context<Self>) -> AnyElement {
        let paths = if favorite {
            &self.config.favorites
        } else {
            &self.config.recent
        };
        let prefix = if favorite { "pinned" } else { "recent" };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(36.))
                    .text_sm()
                    .font_medium()
                    .child(if favorite {
                        self.tr("收藏目录", "Favorites", "즐겨찾기")
                    } else {
                        self.tr("最近扫描", "Recent scans", "최근 스캔")
                    })
                    .child(div().flex_1())
                    .when(!favorite && !paths.is_empty(), |el| {
                        el.child(
                            Button::new("clear-history")
                                .ghost()
                                .xsmall()
                                .child(self.tr("清空记录", "Clear", "기록 삭제"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let mut config = this.config.clone();
                                    config.recent.clear();
                                    config.last_path = None;
                                    match config.try_save() {
                                        Ok(()) => this.config = config,
                                        Err(e) => this.toast = Some(format!("清空记录失败：{e}")),
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(paths.is_empty(), |el| {
                el.child(div().text_color(ink_faint()).py_3().child(if favorite {
                    "从最近扫描中选择「收藏」即可固定目录。"
                } else {
                    "扫描完成后，这里会保留最近 8 个目录。"
                }))
            })
            .children(paths.iter().enumerate().map(|(i, path)| {
                let pinned = self.config.favorites.contains(path);
                let scan = path.clone();
                let pin = path.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(40.))
                    .rounded_md()
                    .bg(panel_bg())
                    .child(Icon::new(IconName::Folder).small().text_color(accent()))
                    .child(
                        div()
                            .id((prefix, i))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .cursor_pointer()
                            .hover(|el| el.text_color(accent()))
                            .child(path.to_string_lossy().into_owned())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_root(&scan, window, cx)
                            })),
                    )
                    .child(
                        Button::new((if favorite { "unpin" } else { "pin" }, i))
                            .ghost()
                            .xsmall()
                            .child(if pinned { "取消收藏" } else { "收藏" })
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.toggle_favorite(&pin, cx)),
                            ),
                    )
            }))
            .into_any_element()
    }

    pub(super) fn render_home(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut content = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .max_w(px(1080.))
            .mx_auto()
            .p_6()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_xl().font_medium().child(self.tr(
                        "磁盘空间",
                        "Disk usage",
                        "디스크 공간",
                    )))
                    .child(div().flex_1())
                    .child(
                        Button::new("disk-refresh")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .tooltip("重新读取容量")
                            .disabled(self.disk_task.is_some())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_disks(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("home-network")
                            .ghost()
                            .small()
                            .icon(assets::IconName::Cloud)
                            .child(self.tr("网络扫描", "Network", "네트워크"))
                            .disabled(self.scanning || self.validation.is_some())
                            .on_click(cx.listener(|app, _, w, cx| app.open_network(w, cx))),
                    )
                    .child(
                        Button::new("home-snapshot")
                            .ghost()
                            .small()
                            .icon(IconName::FolderOpen)
                            .child(self.tr("打开快照", "Open snapshot", "스냅샷 열기"))
                            .disabled(self.scanning || self.validation.is_some())
                            .on_click(cx.listener(|app, _, w, cx| app.open_snapshot(w, cx))),
                    )
                    .child(
                        Button::new("home-folder")
                            .primary()
                            .small()
                            .icon(IconName::Folder)
                            .disabled(self.scanning || self.validation.is_some())
                            .child(self.tr("选择目录", "Choose folder", "폴더 선택"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_folder(window, cx)),
                            ),
                    ),
            )
            .child(div().text_color(ink_soft()).child(self.tr(
                "选择本地磁盘扫描全部文件，或指定目录缩小范围。",
                "Scan a local drive or choose a folder.",
                "로컬 드라이브 또는 폴더를 선택하세요.",
            )));
        if let Some(root) = &self.root {
            content = content.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(line())
                    .bg(panel_bg())
                    .child(Icon::new(IconName::ChartPie).small().text_color(accent()))
                    .child(div().text_color(accent()).font_medium().child(self.tr(
                        "当前结果",
                        "Current scan",
                        "현재 결과",
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(root.path.display().to_string()),
                    )
                    .child(div().text_color(ink_soft()).child(format!(
                        "{} · {} {}",
                        human_size(root.size),
                        human_count(root.files),
                        self.tr("个文件", "files", "파일")
                    )))
                    .child(
                        Button::new("resume")
                            .small()
                            .ghost()
                            .child(self.tr("返回结果", "Resume", "결과 보기"))
                            .icon(IconName::ArrowRight)
                            .tooltip("保留已有结果，不重新扫描 (Ctrl+2)")
                            .on_click(
                                cx.listener(|app, _, _, cx| app.switch_page(Page::Results, cx)),
                            ),
                    ),
            );
        }
        match &self.disks {
            _ if self.disk_task.is_some() => content = content.child("正在读取磁盘容量…"),
            Err(error) => content = content.child(format!("无法读取本地磁盘：{error}")),
            Ok(disks) if disks.is_empty() => {
                content = content.child("未发现可用磁盘，请选择目录。")
            }
            Ok(disks) => {
                for (i, disk) in disks.iter().enumerate() {
                    let ratio = percent(disk.used, disk.total);
                    let color = if ratio >= 90. {
                        hsl(5., 0.78, 0.60, 1.)
                    } else if ratio >= 75. {
                        hsl(36., 0.82, 0.53, 1.)
                    } else {
                        accent()
                    };
                    let path = disk.path.clone();
                    content = content.child(
                        div()
                            .rounded_lg()
                            .border_1()
                            .border_color(line())
                            .bg(panel_bg())
                            .p_4()
                            .flex()
                            .items_center()
                            .gap_4()
                            .child(Icon::new(IconName::HardDrive).text_color(color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_medium()
                                                    .text_sm()
                                                    .child(
                                                        disk.path.to_string_lossy().into_owned(),
                                                    ),
                                            )
                                            .child(div().text_color(ink_soft()).child(format!(
                                                "已用 {}  /  共 {}",
                                                human_size(disk.used),
                                                human_size(disk.total)
                                            )))
                                            .child(
                                                div()
                                                    .w(px(62.))
                                                    .text_right()
                                                    .text_color(color)
                                                    .child(format!("{ratio:.1}%")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .rounded_full()
                                            .overflow_hidden()
                                            .bg(panel_alt())
                                            .h(px(6.))
                                            .w_full()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .bg(color)
                                                    .w(relative((ratio / 100.) as f32)),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(112.))
                                    .text_right()
                                    .child(format!("可用 {}", human_size(disk.available))),
                            )
                            .child(
                                Button::new(("scan-volume", i))
                                    .small()
                                    .child(self.tr("扫描", "Scan", "스캔"))
                                    .disabled(self.scanning || self.validation.is_some())
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_root(&path, window, cx)
                                    })),
                            ),
                    );
                }
            }
        }
        content = content.child(
            div()
                .flex()
                .items_start()
                .gap_4()
                .mt_3()
                .child(self.location_rows(true, cx))
                .child(self.location_rows(false, cx)),
        );
        div()
            .size_full()
            .bg(shell_bg())
            .overflow_y_scrollbar()
            .child(content)
            .into_any_element()
    }
}
