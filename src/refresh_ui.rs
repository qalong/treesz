use super::*;

impl TreeszApp {
    pub(super) fn toggle_exclusions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.removal.is_some() || self.tools.external || self.scanning || self.validation.is_some() {
            return;
        }
        let open = !self.edit_exclusions;
        self.close_editors();
        self.edit_exclusions = open;
        let saved = self.config.exclusions.clone();
        self.exclusions_input
            .update(cx, |input, cx| input.set_value(saved, window, cx));
        if open {
            self.focus_editor(window, cx);
        }
        cx.notify();
    }
    pub(super) fn refresh_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.scanning || self.validation.is_some();
        let full = self.allocated || self.errors > 0;
        div()
            .flex()
            .items_center()
            .gap_1()
            .when(!full, |bar| {
                bar.child(
                    Button::new("refresh-selected")
                        .ghost()
                        .xsmall()
                        .child(self.tr("刷新所选", "Refresh selection", "선택 새로고침"))
                        .tooltip("刷新所选目录或文件的父目录 (F5)")
                        .disabled(busy)
                        .on_click(
                            cx.listener(|app, _, _, cx| app.refresh_snapshot(false, None, cx)),
                        ),
                )
            })
            .child(
                Button::new("refresh-all")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .child(self.tr("刷新全部", "Refresh all", "전체 새로고침"))
                    .tooltip("重新扫描根目录，保留展开和选择 (Ctrl+F5)")
                    .disabled(busy)
                    .on_click(cx.listener(|app, _, _, cx| app.refresh_snapshot(true, None, cx))),
            )
    }

    pub(super) fn exclusion_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .h(px(36.))
            .flex_shrink_0()
            .bg(shell_bg())
            .child("排除规则 · 分号分隔")
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.exclusions_input).cleanable(true)),
            )
            .child(
                Button::new("apply-rules")
                    .primary()
                    .xsmall()
                    .child(if self.root.is_some() {
                        "保存并重扫当前结果"
                    } else {
                        "保存"
                    })
                    .disabled(self.scanning || self.validation.is_some())
                    .on_click(cx.listener(|this, _, _, cx| {
                        let rules = this.exclusions_input.read(cx).value().trim().to_owned();
                        this.refresh_snapshot(true, Some(rules), cx);
                    })),
            )
            .child(
                Button::new("close-rules")
                    .ghost()
                    .xsmall()
                    .child("收起")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.edit_exclusions = false;
                        cx.notify();
                    })),
            )
    }

    fn persist_rules(&mut self, value: String) -> bool {
        let mut updated = self.config.clone();
        updated.exclusions = value;
        if let Err(e) = updated.try_save() {
            self.scan_error = Some(format!("无法保存排除规则：{e}"));
            return false;
        }
        self.config = updated;
        self.edit_exclusions = false;
        true
    }

    pub(super) fn refresh_snapshot(
        &mut self,
        full: bool,
        change: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.refresh_from(full, change, None, cx);
    }
    pub(super) fn refresh_from(
        &mut self,
        full: bool,
        change: Option<String>,
        changed: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.removal.is_some() || self.tools.external || self.scanning || self.validation.is_some() {
            return;
        }
        let rules =
            match exclusions::Rules::parse(change.as_deref().unwrap_or(&self.config.exclusions)) {
                Ok(rules) => rules,
                Err(error) => {
                    self.scan_error = Some(error);
                    cx.notify();
                    return;
                }
            };
        let Some(previous) = self.root.clone() else {
            if let Some(value) = change
                && self.persist_rules(value)
            {
                self.toast = Some("已保存排除规则".into());
            }
            cx.notify();
            return;
        };
        let target = refresh::target(
            &previous,
            changed
                .as_deref()
                .or(self.selected.as_deref())
                .or(self.treemap_parent.as_deref()),
            full || change.is_some() || self.allocated || self.errors > 0,
        );
        let local = target != previous.path;
        let mut handle = ScanHandle::new();
        handle.rules = Arc::new(rules);
        if self.allocated {
            handle.allocation = Some(Arc::default());
        }
        self.scanning = true;
        self.scan_started = Some(Instant::now());
        self.progress = 0;
        self.progress_bytes = 0;
        self.toast = None;
        self.scan_handle = Some(handle.clone());
        self.revision = self.revision.wrapping_add(1);
        let revision = self.revision;
        logging::info(format!("开始刷新：{}", target.display()));
        self.scan_task = Some(cx.spawn(async move |this, cx| {
            let worker = handle.clone();
            let result = cx
                .background_spawn(async move {
                    let result = refresh::rebuild(&previous, &target, &worker);
                    let result = if changed.is_some()
                        && local
                        && result.is_err()
                        && !worker.is_cancelled()
                    {
                        refresh::rebuild(&previous, &previous.path, &worker)
                    } else {
                        result
                    };
                    result.map(|tree| {
                        let coverage = access_time_coverage(&tree);
                        (tree, coverage)
                    })
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.revision != revision || handle.is_cancelled() {
                    return;
                }
                view.scanning = false;
                view.scan_handle = None;
                view.progress_task = None;
                cx.notify();
                let (tree, coverage) = match result {
                    Ok(data) => data,
                    Err(err) => {
                        logging::warn(format!("刷新失败：{err}"));
                        view.stop_monitor();
                        view.cancel_schedule();
                        view.scan_error = Some(err);
                        return;
                    }
                };
                if let Some(value) = change
                    && !view.persist_rules(value)
                {
                    return;
                }
                view.tools.rules = view.config.exclusions.clone();
                view.tools.results = None;
                view.tools.page = 0;
                view.scan_elapsed = view.scan_started.map(|t| t.elapsed()).unwrap_or_default();
                view.pending = None;
                view.root_generation = view.root_generation.wrapping_add(1);
                view.analysis_cache = None;
                view.tiles_cache = None;
                view.hover_tile = None;
                view.atime_coverage = coverage;
                view.duplicates = handle.duplicates.load(Ordering::Relaxed);
                view.errors = handle.errors();
                view.issues = handle.take_issues();
                view.reconcile_paths(&tree);
                view.root = Some(Arc::new(tree));
                view.record_history();
                view.scheduled_report(cx);
                view.toast = Some(
                    if local {
                        "已刷新所选目录"
                    } else {
                        "已刷新全部"
                    }
                    .into(),
                );
                logging::info(format!(
                    "刷新完成：读取 {} 项，异常 {} 项",
                    handle.scanned(),
                    view.errors
                ));
            });
        }));
        self.watch_scan(cx);
    }

    fn reconcile_paths(&mut self, tree: &FsNode) {
        let directory = |path: &PathBuf| find_node(tree, path).is_some_and(|node| node.is_dir);
        self.expanded.retain(directory);
        self.selected = self
            .selected
            .take()
            .filter(|p| find_node(tree, p).is_some());
        self.properties_path = self
            .properties_path
            .take()
            .filter(|p| find_node(tree, p).is_some());
        self.treemap_parent = self.treemap_parent.take().filter(directory);
        let current = self.nav_history.get(self.nav_index).cloned();
        self.nav_history.retain(directory);
        if self.nav_history.is_empty() {
            self.nav_history.push(tree.path.clone());
        }
        self.nav_index = self
            .nav_history
            .iter()
            .position(|p| Some(p) == current.as_ref())
            .unwrap_or(0);
    }
}
