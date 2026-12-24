use super::*;
mod navigation;
use insights::Report;
pub(crate) use navigation::Page;
use snapshot::Meta;

pub(super) struct Tools {
    pub external: bool,
    pub results: Option<Arc<Report>>,
    pub rules: String,
    pub page: usize,
    pub pages: usize,
    pub color: u8,
    pub parent_ratio: bool,
    pub scroll_selection: bool,
    pub(super) network: Entity<InputState>,
    show_network: bool,
    watch: Option<monitor::Monitor>,
    watch_task: Option<Task<()>>,
    worker: Option<Task<()>>,
    progress: Option<(Arc<AtomicU64>, Task<()>)>,
    schedule: Option<Task<()>>,
    scheduled_output: Option<PathBuf>,
    stop: Arc<AtomicBool>,
}
impl Tools {
    pub(super) fn busy(&self) -> bool {
        self.worker.is_some()
    }
    pub fn new(window: &mut Window, cx: &mut Context<TreeszApp>) -> Self {
        Self {
            external: false,
            results: None,
            rules: String::new(),
            page: 0,
            pages: 1,
            color: 0,
            parent_ratio: false,
            scroll_selection: false,
            network: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("https://host/dav/  或  rclone://连接名/目录")
            }),
            show_network: false,
            watch: None,
            watch_task: None,
            worker: None,
            progress: None,
            schedule: None,
            scheduled_output: None,
            stop: Arc::default(),
        }
    }
    pub fn reset(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.worker = None;
        self.progress = None;
        self.schedule = None;
        self.scheduled_output = None;
        self.results = None;
        self.show_network = false;
        self.watch = None;
        self.watch_task = None;
        self.page = 0;
        self.scroll_selection = false;
    }
}
impl Drop for TreeszApp {
    fn drop(&mut self) {
        if let Some(h) = &self.scan_handle {
            h.cancel()
        }
        self.tools.stop.store(true, Ordering::Relaxed);
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Save,
    Load,
    Diff,
    Report,
    Duplicates,
    Classify,
    History,
}
enum Outcome {
    Report(Report),
    Loaded(Meta, Arc<FsNode>, (u64, u64)),
    Saved(PathBuf),
}

impl TreeszApp {
    pub(super) fn tr(&self, zh: &'static str, en: &'static str, ko: &'static str) -> &'static str {
        [zh, en, ko][self.config.language]
    }
    fn meta(&self) -> Option<Meta> {
        Some(Meta::new(
            self.root.as_ref()?,
            &self.tools.rules,
            self.allocated,
            self.errors,
        ))
    }
    pub(super) fn record_history(&self) {
        if let Some(meta) = self.meta() {
            std::thread::spawn(move || {
                if let Err(e) = meta.history() {
                    logging::warn(format!("历史记录写入失败 {e}"))
                }
            });
        }
    }
    pub(super) fn stop_monitor(&mut self) {
        self.tools.watch = None;
        self.tools.watch_task = None;
    }
    fn toggle_monitor(&mut self, cx: &mut Context<Self>) {
        if self.tools.watch_task.is_some() {
            self.stop_monitor();
            self.toast = Some("已停止监控".into());
            cx.notify();
            return;
        }
        if self.tools.external || self.scanning {
            return;
        }
        let Some(path) = self.root_path.clone() else {
            return;
        };
        self.tools.watch_task = Some(cx.spawn(async move |this, cx| {
            let watch = cx
                .background_spawn(async move { monitor::Monitor::start(&path) })
                .await;
            let ok = this.update(cx, |view, cx| {
                cx.notify();
                match watch {
                    Ok(w) => {
                        view.tools.watch = Some(w);
                        view.refresh_snapshot(true, None, cx);
                        true
                    }
                    Err(err) => {
                        view.stop_monitor();
                        view.scan_error = Some(format!("无法启动监控 {err}"));
                        false
                    }
                }
            });
            if !ok.unwrap_or(false) {
                return;
            }
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                if !this
                    .update(cx, |view, cx| {
                        let idle = view.removal.is_none() && !view.scanning
                            && view.validation.is_none()
                            && view.tools.worker.is_none()
                            && view.scan_error.is_none();
                        let Some(w) = view.tools.watch.as_mut() else {
                            return false;
                        };
                        match w.poll(idle) {
                            Ok(Some(monitor::Scope::All)) => view.refresh_snapshot(true, None, cx),
                            Ok(Some(monitor::Scope::Folder(path))) => {
                                view.refresh_from(false, None, Some(path), cx)
                            }
                            Err(e) => {
                                view.stop_monitor();
                                view.scan_error = Some(format!("监控中断 {e}"));
                                cx.notify();
                                return false;
                            }
                            _ => {}
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        }));
        cx.notify();
    }
    pub(super) fn cancel_schedule(&mut self) {
        self.tools.schedule = None;
        self.tools.scheduled_output = None;
    }
    fn schedule(&mut self, cx: &mut Context<Self>) {
        if self.tools.schedule.is_some() {
            self.cancel_schedule();
            cx.notify();
            return;
        }
        if self.tools.external || self.root.is_none() {
            return;
        }
        self.tools.schedule = Some(cx.spawn(async move |this, cx| {
            let Some(dir) = rfd::AsyncFileDialog::new()
                .set_title("选择定时报告目录 · 仅在本次运行期间每小时生成")
                .pick_folder()
                .await
            else {
                let _ = this.update(cx, |view, cx| {
                    view.cancel_schedule();
                    cx.notify()
                });
                return;
            };
            let folder = dir.path().to_owned();
            let _ = this.update(cx, |view, cx| {
                view.toast = Some(format!("每小时生成报告 · {}", folder.display()));
                cx.notify()
            });
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(3600))
                    .await;
                loop {
                    let started = this.update(cx, |view, cx| {
                        if view.scanning
                            || view.removal.is_some()
                            || view.validation.is_some()
                            || view.tools.worker.is_some()
                            || view.scan_error.is_some()
                        {
                            return false;
                        }
                        view.tools.scheduled_output = Some(folder.clone());
                        view.refresh_snapshot(true, None, cx);
                        true
                    });
                    match started {
                        Err(_) => return,
                        Ok(true) => break,
                        Ok(false) => cx.background_executor().timer(Duration::from_secs(5)).await,
                    }
                }
            }
        }));
        cx.notify();
    }
    pub(super) fn scheduled_report(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.tools.scheduled_output.take() else {
            return;
        };
        let Some(root) = self.root.clone() else {
            return;
        };
        let lang = self.config.language;
        let allocated = self.allocated;
        let errors = self.errors;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    insights::scheduled_html(&dir, &root, lang, allocated, errors)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(file) => view.toast = Some(format!("定时报告 · {}", file.display())),
                    Err(err) => {
                        view.cancel_schedule();
                        view.scan_error = Some(format!("已停止定时报告 {err}"))
                    }
                }
                cx.notify()
            });
        })
        .detach();
    }
    fn analyze(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.removal.is_some() || self.tools.worker.is_some() || self.scanning || self.validation.is_some() {
            return;
        }
        let root = self.root.clone();
        let meta = self.meta();
        let lang = self.config.language;
        self.tools.stop = Arc::default();
        let stop = self.tools.stop.clone();
        let progress = Arc::new(AtomicU64::new(0));
        if action == Action::Duplicates {
            self.tools.progress = Some((
                progress.clone(),
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(300))
                            .await;
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                }),
            ));
        }
        let generation = self.root_generation;
        self.tools.worker = Some(cx.spawn_in(window, async move |this, cx| {
            let dialog = rfd::AsyncFileDialog::new();
            let file = match action {
                Action::Save => {
                    dialog
                        .add_filter("TreeSZ", &["treesz"])
                        .set_file_name(format!(
                            "scan-{}.treesz",
                            chrono::Local::now().format("%Y%m%d-%H%M%S")
                        ))
                        .save_file()
                        .await
                }
                Action::Load | Action::Diff => {
                    dialog.add_filter("TreeSZ", &["treesz"]).pick_file().await
                }
                Action::Report => {
                    dialog
                        .add_filter("HTML", &["html"])
                        .set_file_name("treesz.html")
                        .save_file()
                        .await
                }
                _ => None,
            }
            .map(|f| f.path().to_owned());
            let result = cx
                .background_spawn(async move {
                    if matches!(
                        action,
                        Action::Load | Action::Diff | Action::Report | Action::Save
                    ) && file.is_none()
                    {
                        return Ok(None);
                    }
                    if action == Action::History {
                        return snapshot::history().map(|r| Some(Outcome::Report(r)));
                    }
                    if action == Action::Load {
                        let (m, t) = snapshot::load(file.as_ref().unwrap())?;
                        let coverage = access_time_coverage(&t);
                        return Ok(Some(Outcome::Loaded(m, t, coverage)));
                    }
                    let (Some(root), Some(meta)) = (root, meta) else {
                        return Err("请先扫描目录".to_string());
                    };
                    let out = match action {
                        Action::Duplicates => {
                            Outcome::Report(insights::duplicate_progress(&root, &stop, &progress)?)
                        }
                        Action::Classify => Outcome::Report(insights::classify(&root)),
                        Action::Diff => Outcome::Report(snapshot::diff(
                            &snapshot::load(file.as_ref().unwrap())?,
                            &meta,
                            &root,
                        )?),
                        Action::Save | Action::Report => {
                            let path = file.unwrap();
                            if action == Action::Save {
                                snapshot::save(&path, &meta, &root)?
                            } else {
                                insights::html(&path, &root, lang, meta.allocated, meta.errors)
                                    .map_err(|e| e.to_string())?
                            }
                            Outcome::Saved(path)
                        }
                        _ => unreachable!(),
                    };
                    Ok::<_, String>(Some(out))
                })
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.tools.worker = None;
                view.tools.progress = None;
                cx.notify();
                if view.root_generation != generation || view.tools.stop.load(Ordering::Relaxed) {
                    return;
                }
                match result {
                    Err(e) => view.scan_error = Some(e),
                    Ok(Some(Outcome::Report(r))) => {
                        view.home = false;
                        view.close_editors();
                        view.tools.results = Some(Arc::new(r));
                    }
                    Ok(Some(Outcome::Saved(p))) => {
                        view.toast = Some(format!("已保存 {}", p.display()))
                    }
                    Ok(Some(Outcome::Loaded(m, t, coverage))) => {
                        view.tools.reset();
                        view.tools.external = true;
                        view.properties_path = None;
                        view.details_task = None;
                        view.tools.rules = m.rules;
                        view.edit_exclusions = false;
                        view.home = false;
                        view.errors = m.errors;
                        view.issues.clear();
                        view.allocated = m.allocated;
                        view.root_path = Some(t.path.clone());
                        view.selected = None;
                        view.treemap_parent = None;
                        view.hover_tile = None;
                        view.nav_history = vec![t.path.clone()];
                        view.nav_index = 0;
                        view.expanded = HashSet::from([t.path.clone()]);
                        view.panel_tab = PanelTab::Tree;
                        view.scan_elapsed = Duration::ZERO;
                        view.set_filter("", window, cx);
                        view.root = Some(t);
                        view.atime_coverage = coverage;
                        view.root_generation += 1;
                        view.duplicates = 0;
                        view.toast = Some(format!("离线快照 · {}", m.time));
                    }
                    _ => {}
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn focus_item(&mut self, p: PathBuf, cx: &mut Context<Self>) {
        let Some(root) = &self.root else { return };
        let Some(n) = find_node(root, &p) else { return };
        let dir = if n.is_dir {
            p.clone()
        } else {
            p.parent().unwrap_or(&root.path).to_owned()
        };
        for path in dir.ancestors().take_while(|s| s.starts_with(&root.path)) {
            self.expanded.insert(path.to_owned());
        }
        self.tools.results = None;
        self.home = false;
        self.tools.page = 0;
        self.tiles_cache = None;
        self.hover_tile = None;
        self.selected = Some(p);
        self.tools.scroll_selection = true;
        self.treemap_parent = Some(dir.clone());
        self.push_nav(dir);
        self.touch_view();
        cx.notify();
    }
    pub(super) fn result_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let report = self.tools.results.clone().unwrap();
        let changes: Vec<_> = report
            .rows
            .iter()
            .filter(|r| r.delta != 0 && !r.directory)
            .take(80)
            .collect();
        let map = squarify(
            &changes
                .iter()
                .enumerate()
                .map(|(key, row)| TreemapItem {
                    key,
                    value: row.delta.unsigned_abs() as u64,
                })
                .collect::<Vec<_>>(),
        );
        let header = div()
            .flex()
            .items_center()
            .px_3()
            .h(px(38.))
            .gap_3()
            .child(
                Button::new("dismiss-result")
                    .ghost()
                    .xsmall()
                    .child(self.tr("返回", "Back", "뒤로"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tools.results = None;
                        if this.root.is_none() {
                            this.switch_page(Page::Home, cx)
                        }
                        cx.notify()
                    })),
            )
            .child(report.title.clone());
        let graph = div()
            .relative()
            .w_full()
            .h(px(if map.is_empty() { 0. } else { 135. }))
            .children(map.into_iter().map(|tile| {
                let r = changes[tile.key];
                let hint = format!("{}  {}", r.label, r.value);
                div()
                    .absolute()
                    .left(relative(tile.x as f32))
                    .top(relative(tile.y as f32))
                    .w(relative(tile.w as f32))
                    .h(relative(tile.h as f32))
                    .bg(if r.delta > 0 {
                        rgb(0x128265)
                    } else {
                        rgb(0xbf485e)
                    })
                    .border_1()
                    .border_color(panel_bg())
                    .overflow_hidden()
                    .text_color(rgb(0xffffff))
                    .id(("change", tile.key))
                    .child(hint)
            }));
        let list = uniform_list(
            "analysis-results",
            report.rows.len(),
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| {
                        let r = &report.rows[i];
                        let path = r.path.clone();
                        div()
                            .id(("result", i))
                            .w_full()
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .gap_3()
                            .px_3()
                            .hover(|s| s.bg(panel_alt()))
                            .child(div().flex_1().min_w_0().truncate().child(r.label.clone()))
                            .child(
                                div()
                                    .w(px(270.))
                                    .flex_shrink_0()
                                    .text_right()
                                    .text_color(accent())
                                    .child(r.value.clone()),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(p) = &path {
                                    this.focus_item(p.clone(), cx)
                                }
                            }))
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .bg(panel_bg())
            .child(header)
            .child(graph)
            .child(div().w_full().flex_1().min_h_0().child(list))
            .into_any_element()
    }
}
