use super::*;
use gpui_kit::assets::IconName;

pub(super) enum Removal {
    Confirm(recycle::Request),
    Working,
    Failed(String),
}

#[derive(Clone, Copy)]
enum Action {
    Locate,
    Refresh,
    Favorite,
    Properties,
    Recycle,
}

impl TreeszApp {
    fn file_actions_busy(&self) -> bool {
        self.scanning || self.validation.is_some() || self.tools.busy() || self.removal.is_some()
    }

    pub(super) fn file_menu(
        &self,
        path: PathBuf,
        is_dir: bool,
        cx: &Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let weak = cx.weak_entity();
        let generation = self.root_generation;
        move |menu, _, cx| {
            let Some(entity) = weak.upgrade() else {
                return menu;
            };
            let app = entity.read(cx);
            let Some(root) = app
                .root
                .as_deref()
                .filter(|_| app.root_generation == generation)
            else {
                return menu;
            };
            let local = !app.tools.external;
            let busy = app.file_actions_busy();
            let action = |label: &'static str, icon: IconName, kind: Action| {
                let weak = weak.clone();
                let path = path.clone();
                PopupMenuItem::new(label)
                    .icon(icon)
                    .on_click(move |_, w, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            if app.root_generation != generation {
                                app.toast = Some("结果已更新，请重新选择项目".into());
                                cx.notify();
                                return;
                            }
                            app.run_file_action(kind, &path, w, cx)
                        });
                    })
            };
            let mut menu = menu.min_w(px(190.));
            if local {
                let refresh = if is_dir {
                    app.tr("刷新此文件夹", "Refresh folder", "이 폴더 새로 고침")
                } else {
                    app.tr(
                        "刷新所在文件夹",
                        "Refresh containing folder",
                        "상위 폴더 새로 고침",
                    )
                };
                menu =
                    menu.item(action(refresh, IconName::RefreshCw, Action::Refresh).disabled(busy));
            }
            menu = menu.item(action(
                app.tr("在目录树中定位", "Show in tree", "폴더 트리에서 보기"),
                IconName::Locate,
                Action::Locate,
            ));
            if local {
                let open = path.clone();
                let reveal = path.clone();
                let label = if is_dir {
                    app.tr("打开文件夹", "Open folder", "폴더 열기")
                } else {
                    app.tr("打开文件", "Open file", "파일 열기")
                };
                menu = menu
                    .separator()
                    .item(
                        PopupMenuItem::new(label)
                            .icon(IconName::FolderOpen)
                            .on_click(move |_, _, cx| cx.open_with_system(&open)),
                    )
                    .item(
                        PopupMenuItem::new(app.tr(
                            "打开所在位置",
                            "Show in file manager",
                            "파일 위치 열기",
                        ))
                        .icon(IconName::Folder)
                        .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                    );
                if is_dir {
                    let label = if app.config.favorites.contains(&path) {
                        app.tr("取消收藏", "Remove favorite", "즐겨찾기 해제")
                    } else {
                        app.tr("收藏此文件夹", "Add to favorites", "즐겨찾기 추가")
                    };
                    menu = menu.item(action(label, IconName::Star, Action::Favorite));
                }
            }
            let full = path.to_string_lossy().into_owned();
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned();
            menu = menu
                .separator()
                .item(
                    PopupMenuItem::new(app.tr("复制路径", "Copy path", "경로 복사"))
                        .icon(IconName::Copy)
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(full.clone()))
                        }),
                )
                .item(
                    PopupMenuItem::new(app.tr("复制名称", "Copy name", "이름 복사"))
                        .icon(IconName::FileText)
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(name.clone()))
                        }),
                );
            if local {
                menu = menu.item(action(
                    app.tr("属性", "Properties", "속성"),
                    IconName::Info,
                    Action::Properties,
                ));
                if recycle::eligible(&root.path, &path) {
                    menu = menu.separator().item(
                        action(
                            app.tr("删除到回收站…", "Move to trash…", "휴지통으로 이동…"),
                            IconName::Trash,
                            Action::Recycle,
                        )
                        .disabled(busy),
                    );
                }
            }
            menu
        }
    }

    fn run_file_action(
        &mut self,
        action: Action,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.removal.is_some() || (self.tools.external && !matches!(action, Action::Locate)) {
            return;
        }
        let Some(root) = self.root.as_deref() else {
            return;
        };
        let Some(node) = find_node(root, path) else {
            return;
        };
        match action {
            Action::Refresh if !self.file_actions_busy() => {
                self.refresh_from(false, None, Some(path.to_owned()), cx)
            }
            Action::Favorite if node.is_dir => {
                self.toggle_favorite(path, cx);
            }
            Action::Locate => {
                self.panel_tab = PanelTab::Tree;
                self.show_list = true;
                self.set_filter("", window, cx);
                self.focus_item(path.to_owned(), cx);
            }
            Action::Properties => {
                self.properties_path = Some(path.to_owned());
                self.details = None;
                let path = path.to_owned();
                self.details_task = Some(cx.spawn(async move |this, cx| {
                    let data = cx
                        .background_spawn(async move { properties::inspect(&path) })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.details = Some(data);
                        cx.notify();
                    });
                }));
            }
            Action::Recycle if !self.file_actions_busy() => {
                self.hover_tile = None;
                self.removal = Some(match recycle::Request::new(root, path, self.allocated) {
                    Some(request) => Removal::Confirm(request),
                    None => Removal::Failed("无法确认项目状态，请刷新后重试".into()),
                });
            }
            _ => return,
        }
        cx.notify();
    }

    pub(super) fn dismiss_removal(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.removal, Some(Removal::Working)) {
            self.removal = None;
            cx.notify();
        }
    }

    fn confirm_removal(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.removal, Some(Removal::Confirm(_))) {
            return;
        }
        let Some(Removal::Confirm(request)) = self.removal.replace(Removal::Working) else {
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { request.execute() }).await;
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(parent) => {
                        app.removal = None;
                        app.refresh_from(false, None, Some(parent), cx);
                        app.toast = Some(
                            app.tr(
                                "已移至回收站，正在更新目录",
                                "Moved to trash, refreshing folder…",
                                "휴지통으로 이동했습니다. 폴더 새로 고치는 중…",
                            )
                            .into(),
                        );
                    }
                    Err(error) => app.removal = Some(Removal::Failed(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn removal_dialog(&self, state: &Removal, cx: &mut Context<Self>) -> AnyElement {
        let (title, text) = match state {
            Removal::Confirm(r) => {
                let title = if r.is_dir {
                    self.tr(
                        "将文件夹及其内容移至回收站？",
                        "Move folder and contents to trash?",
                        "폴더와 내용을 휴지통으로 이동할까요?",
                    )
                } else {
                    self.tr(
                        "将文件移至回收站？",
                        "Move file to trash?",
                        "파일을 휴지통으로 이동할까요?",
                    )
                };
                let size = human_size(r.size);
                let files = human_count(r.files);
                let summary = match (r.is_dir, self.config.language) {
                    (true, 1) => format!(
                        "Scanned {size} · {files} files. All contents, including filtered and excluded items, will move to the trash."
                    ),
                    (true, 2) => format!(
                        "스캔 결과 {size} · 파일 {files}개. 필터로 숨기거나 제외한 항목도 모두 휴지통으로 이동합니다."
                    ),
                    (true, _) => format!(
                        "扫描统计 {size} · {files} 个文件。整个文件夹都会移至回收站，包括筛选隐藏或扫描时排除的项目。"
                    ),
                    (false, _) => format!(
                        "{} {size}",
                        self.tr("扫描大小", "Scanned size", "스캔 크기")
                    ),
                };
                (title, format!("{}\n\n{summary}", r.path.display()))
            }
            Removal::Working => (
                self.tr("正在移至回收站…", "Moving to trash…", "휴지통으로 이동 중…"),
                String::new(),
            ),
            Removal::Failed(e) => (
                self.tr(
                    "回收站操作未完成",
                    "Move to trash failed",
                    "휴지통 이동 실패",
                ),
                e.clone(),
            ),
        };
        let confirm = matches!(state, Removal::Confirm(_));
        div()
            .absolute()
            .inset_0()
            .id("recycle-overlay")
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsl(220., 0.08, 0.05, 0.62))
            .child(
                div()
                    .w(px(490.))
                    .max_w(relative(0.92))
                    .rounded_lg()
                    .p_5()
                    .bg(panel_bg())
                    .border_1()
                    .border_color(line())
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .font_semibold()
                            .child(
                                Icon::new(IconName::Trash)
                                    .small()
                                    .text_color(hsl(4., 0.75, 0.56, 1.)),
                            )
                            .child(title),
                    )
                    .when(!text.is_empty(), |card| {
                        card.child(
                            div()
                                .max_h(px(174.))
                                .text_color(ink_soft())
                                .child(text)
                                .overflow_y_scrollbar(),
                        )
                    })
                    .when(!matches!(state, Removal::Working), |card| {
                        card.child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("cancel-recycle")
                                        .small()
                                        .child(if confirm {
                                            self.tr("取消", "Cancel", "취소")
                                        } else {
                                            self.tr("关闭", "Close", "닫기")
                                        })
                                        .on_click(
                                            cx.listener(|app, _, _, cx| app.dismiss_removal(cx)),
                                        ),
                                )
                                .when(confirm, |bar| {
                                    bar.child(
                                        Button::new("confirm-recycle")
                                            .small()
                                            .danger()
                                            .child(self.tr(
                                                "移至回收站",
                                                "Move to trash",
                                                "휴지통으로 이동",
                                            ))
                                            .on_click(
                                                cx.listener(|app, _, _, cx| {
                                                    app.confirm_removal(cx)
                                                }),
                                            ),
                                    )
                                }),
                        )
                    }),
            )
            .into_any_element()
    }
}
