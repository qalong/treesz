mod analysis;
mod format;
mod scanner;
mod treemap;

use analysis::{
    AgeBucket, ExtensionStat, FileEntry, OldFilter, access_time_coverage, by_age, by_extension,
    csv_field, old_files, top_files,
};
use format::{human_count, human_size, percent, short_date};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::base::{Disableable, GlobalState, StyledExt};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{Icon, IconName, Sizable, Theme, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::{InteractiveElement, StatefulInteractiveElement, *};
#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use scanner::{FsNode, ScanHandle};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use treemap::{squarify, Tile, TreemapItem};

const ROW_HEIGHT: f32 = 26.0;
const INDENT: f32 = 14.0;
const SIZE_W: f32 = 104.0;
const PERCENT_W: f32 = 120.0;
const COUNT_W: f32 = 72.0;
const DATE_W: f32 = 88.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Size,
    Name,
    Files,
    Date,
}

/// Which analysis view occupies the left panel.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PanelTab {
    Tree,
    TopFiles,
    OldFiles,
    Distribution,
}

impl PanelTab {
    fn label(&self) -> &'static str {
        match self {
            PanelTab::Tree => "目录",
            PanelTab::TopFiles => "大文件",
            PanelTab::OldFiles => "老文件",
            PanelTab::Distribution => "分布",
        }
    }

    fn icon(&self) -> IconName {
        match self {
            PanelTab::Tree => IconName::FolderClosed,
            PanelTab::TopFiles => IconName::ArrowUp,
            PanelTab::OldFiles => IconName::Calendar,
            PanelTab::Distribution => IconName::ChartPie,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DistMode {
    Extension,
    Age,
}

const TOP_N_STEPS: [usize; 4] = [20, 50, 100, 200];
const MIN_SIZE_STEPS_MB: [u64; 5] = [10, 50, 100, 500, 1024];
const IDLE_DAY_STEPS: [u64; 5] = [30, 90, 180, 365, 730];

#[derive(Clone)]
struct Row {
    path: PathBuf,
    name: String,
    size: u64,
    files: u64,
    modified: Option<std::time::SystemTime>,
    is_dir: bool,
    depth: usize,
    expandable: bool,
    ratio: f64,
    tone: f32,
    failed: bool,
}

#[derive(Clone)]
struct TreemapNodeInfo {
    name: String,
    path: PathBuf,
    size: u64,
    is_dir: bool,
    tone: f32,
}

enum AnalysisData {
    Tree(Vec<Row>),
    Files(Vec<FileEntry>),
    Extensions(Vec<ExtensionStat>),
    Ages(Vec<AgeBucket>),
}

struct ViewData {
    analysis: AnalysisData,
    tiles: Vec<(TreemapNodeInfo, Tile)>,
}

struct TreeszApp {
    path_input: Entity<InputState>,
    filter_input: Entity<InputState>,
    root: Option<FsNode>,
    root_path: Option<PathBuf>,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    treemap_parent: Option<PathBuf>,
    filter: String,
    sort: SortKey,
    sort_desc: bool,
    scanning: bool,
    scan_handle: Option<ScanHandle>,
    scan_started: Option<Instant>,
    scan_elapsed: Duration,
    progress: u64,
    progress_bytes: u64,
    errors: u64,
    revision: u64,
    toast: Option<String>,
    scan_task: Option<Task<()>>,
    progress_task: Option<Task<()>>,
    _dialog_task: Option<Task<()>>,
    panel_tab: PanelTab,
    top_n: usize,
    min_size_step: usize,
    idle_day_step: usize,
    use_accessed: bool,
    dist_mode: DistMode,
    _path_subscription: Subscription,
    _filter_subscription: Subscription,
}

impl TreeszApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let default_path = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap_or_else(|_| std::env::current_dir().unwrap_or_default().to_string_lossy().into_owned());

        let path_input = cx.new(|cx| InputState::new(window, cx).default_value(default_path));
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("按名称过滤…")
        });

        let path_subscription = cx.subscribe_in(&path_input, window, |this, input, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let text = input.read(cx).value().to_string();
                this.scan(text, window, cx);
            }
        });
        let filter_subscription = cx.subscribe_in(&filter_input, window, |this, input, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter = input.read(cx).value().to_string();
                cx.notify();
            }
        });

        Self {
            path_input,
            filter_input,
            root: None,
            root_path: None,
            expanded: HashSet::new(),
            selected: None,
            treemap_parent: None,
            filter: String::new(),
            sort: SortKey::Size,
            sort_desc: true,
            scanning: false,
            scan_handle: None,
            scan_started: None,
            scan_elapsed: Duration::ZERO,
            progress: 0,
            progress_bytes: 0,
            errors: 0,
            revision: 0,
            toast: None,
            scan_task: None,
            progress_task: None,
            _dialog_task: None,
            panel_tab: PanelTab::Tree,
            top_n: TOP_N_STEPS[1],
            min_size_step: 2,
            idle_day_step: 2,
            use_accessed: true,
            dist_mode: DistMode::Extension,
            _path_subscription: path_subscription,
            _filter_subscription: filter_subscription,
        }
    }

    /// Start a fresh scan of `text`.
    fn scan(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let path = PathBuf::from(text.trim());
        if !path.is_dir() {
            self.toast = Some(format!("路径无效或不是文件夹：{}", path.display()));
            cx.notify();
            return;
        }

        self.cancel_scan(cx);
        self.revision = self.revision.wrapping_add(1);
        let revision = self.revision;
        self.root = None;
        self.expanded.clear();
        self.selected = None;
        self.treemap_parent = None;
        self.filter.clear();
        self.filter_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.scanning = true;
        self.progress = 0;
        self.progress_bytes = 0;
        self.errors = 0;
        self.scan_started = Some(Instant::now());
        self.scan_elapsed = Duration::ZERO;
        self.toast = None;

        let handle = ScanHandle::new();
        self.scan_handle = Some(handle.clone());

        let scan_path = path.clone();
        let task_handle = handle.clone();
        self.scan_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { scanner::scan(&scan_path, &task_handle) })
                .await;

            let _ = this.update(cx, |view, cx| {
                if view.revision != revision {
                    return;
                }
                view.root = Some(result);
                view.root_path = Some(path);
                view.scanning = false;
                view.scan_elapsed = view
                    .scan_started
                    .map(|started| started.elapsed())
                    .unwrap_or_default();
                if let Some(root) = &view.root {
                    view.expanded.insert(root.path.clone());
                }
                view.scan_handle = None;
                cx.notify();
            });
        }));

        self.progress_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let active = this
                    .update(cx, |view, cx| {
                        if !view.scanning {
                            return false;
                        }
                        if let Some(handle) = &view.scan_handle {
                            view.progress = handle.scanned();
                            view.progress_bytes = handle.bytes();
                            view.errors = handle.errors();
                        }
                        view.scan_elapsed = view
                            .scan_started
                            .map(|started| started.elapsed())
                            .unwrap_or_default();
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
            }
        }));

        cx.notify();
    }

    fn cancel_scan(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = &self.scan_handle {
            handle.cancel();
        }
        self.scan_task = None;
        self.progress_task = None;
        self.scan_handle = None;
        self.scanning = false;
        cx.notify();
    }

    fn pick_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._dialog_task = Some(cx.spawn_in(window, async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new().pick_folder().await;
            if let Some(folder) = picked {
                let path = folder.path().to_path_buf();
                let _ = this.update_in(cx, |view, window, cx| {
                    view.path_input.update(cx, |input, cx| {
                        input.set_value(path.to_string_lossy().to_string(), window, cx);
                    });
                    view.scan(path.to_string_lossy().to_string(), window, cx);
                });
            }
        }));
    }

    /// Export the currently visible analysis table to CSV.
    fn export_csv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.root.is_none() {
            self.toast = Some("请先扫描目录再导出".to_string());
            cx.notify();
            return;
        }
        let content = self.build_csv();
        self._dialog_task = Some(cx.spawn_in(window, async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .set_file_name("treesz-report.csv")
                .add_filter("CSV", &["csv"])
                .save_file()
                .await;
            if let Some(handle) = picked {
                let result = std::fs::write(handle.path(), content.as_bytes());
                let _ = this.update_in(cx, |view, _window, cx| {
                    view.toast = match result {
                        Ok(()) => Some(format!("已导出 {}", handle.path().display())),
                        Err(error) => Some(format!("导出失败：{}", error)),
                    };
                    cx.notify();
                });
            }
        }));
    }

    fn build_csv(&self) -> String {
        let mut out = String::from("\u{feff}");
        let root = self.root.as_ref();
        let total = root.map(|node| node.size).unwrap_or(0);
        match self.panel_tab {
            PanelTab::Tree | PanelTab::TopFiles | PanelTab::OldFiles => {
                out.push_str("名称,路径,类型,大小(字节),大小,占比(%),修改日期,访问日期\n");
                let entries: Vec<FileEntry> = match self.panel_tab {
                    PanelTab::TopFiles => root
                        .map(|node| top_files(node, self.top_n, total))
                        .unwrap_or_default(),
                    PanelTab::OldFiles => {
                        let filter = OldFilter {
                            min_size: MIN_SIZE_STEPS_MB[self.min_size_step] * 1024 * 1024,
                            idle_days: IDLE_DAY_STEPS[self.idle_day_step],
                            use_accessed: self.use_accessed,
                        };
                        root.map(|node| {
                            old_files(node, &filter, total, std::time::SystemTime::now())
                        })
                        .unwrap_or_default()
                    }
                    _ => Vec::new(),
                };
                if self.panel_tab == PanelTab::Tree {
                    if let Some(root) = root {
                        let mut rows: Vec<&FsNode> = Vec::new();
                        collect_all(root, &mut rows);
                        for node in rows {
                            out.push_str(&csv_line(
                                &node.name,
                                &node.path.to_string_lossy(),
                                if node.is_dir { "目录" } else { "文件" },
                                node.size,
                                percent(node.size, total),
                                node.modified,
                                node.accessed,
                            ));
                        }
                    }
                } else {
                    for entry in entries {
                        out.push_str(&csv_line(
                            &entry.name,
                            &entry.path.to_string_lossy(),
                            "文件",
                            entry.size,
                            entry.ratio,
                            entry.modified,
                            entry.accessed,
                        ));
                    }
                }
            }
            PanelTab::Distribution => match self.dist_mode {
                DistMode::Extension => {
                    out.push_str("类型,文件数,占用(字节),占用,占比(%),平均大小(字节)\n");
                    if let Some(root) = root {
                        for stat in by_extension(root, total) {
                            out.push_str(&format!(
                                "{},{},{},{},{:.2},{}\n",
                                csv_field(&stat.ext),
                                stat.files,
                                stat.bytes,
                                csv_field(&human_size(stat.bytes)),
                                stat.ratio,
                                stat.avg
                            ));
                        }
                    }
                }
                DistMode::Age => {
                    out.push_str("时间段,文件数,占用(字节),占用,占比(%)\n");
                    if let Some(root) = root {
                        for bucket in by_age(root, total, std::time::SystemTime::now()) {
                            out.push_str(&format!(
                                "{},{},{},{},{:.2}\n",
                                csv_field(bucket.label),
                                bucket.files,
                                bucket.bytes,
                                csv_field(&human_size(bucket.bytes)),
                                bucket.ratio
                            ));
                        }
                    }
                }
            },
        }
        out
    }

    fn select(&mut self, path: PathBuf, is_dir: bool, cx: &mut Context<Self>) {
        self.selected = Some(path.clone());
        if is_dir {
            if self.expanded.contains(&path) {
                self.expanded.remove(&path);
            } else {
                self.expanded.insert(path.clone());
            }
            self.treemap_parent = Some(path);
        }
        cx.notify();
    }

    fn treemap_up(&mut self, cx: &mut Context<Self>) {
        let current = self.treemap_parent.clone().or_else(|| self.root_path.clone());
        if let Some(root) = &self.root {
            if let Some(current) = current {
                if let Some(parent) = find_parent(root, &current) {
                    self.treemap_parent = if parent == root.path {
                        None
                    } else {
                        Some(parent)
                    };
                } else {
                    self.treemap_parent = None;
                }
            }
        }
        cx.notify();
    }

    fn build_view_data(&self) -> ViewData {
        let Some(root) = &self.root else {
            return ViewData {
                analysis: AnalysisData::Tree(Vec::new()),
                tiles: Vec::new(),
            };
        };
        let total = root.size;

        let analysis = match self.panel_tab {
            PanelTab::Tree => {
                let mut rows = Vec::new();
                if self.filter.trim().is_empty() {
                    self.append_rows(root, 0, total, &mut rows);
                } else {
                    let needle = self.filter.trim().to_lowercase();
                    let mut matches: Vec<&FsNode> = Vec::new();
                    collect_matches(root, &needle, &mut matches);
                    sort_nodes(&mut matches, self.sort, self.sort_desc);
                    for node in matches.into_iter().take(800) {
                        rows.push(Self::make_row(node, 0, total));
                    }
                }
                AnalysisData::Tree(rows)
            }
            PanelTab::TopFiles => AnalysisData::Files(top_files(root, self.top_n, total)),
            PanelTab::OldFiles => {
                let filter = OldFilter {
                    min_size: MIN_SIZE_STEPS_MB[self.min_size_step] * 1024 * 1024,
                    idle_days: IDLE_DAY_STEPS[self.idle_day_step],
                    use_accessed: self.use_accessed,
                };
                AnalysisData::Files(old_files(root, &filter, total, std::time::SystemTime::now()))
            }
            PanelTab::Distribution => match self.dist_mode {
                DistMode::Extension => AnalysisData::Extensions(by_extension(root, total)),
                DistMode::Age => AnalysisData::Ages(by_age(
                    root,
                    total,
                    std::time::SystemTime::now(),
                )),
            },
        };

        let parent = self
            .treemap_parent
            .as_deref()
            .and_then(|path| find_node(root, path))
            .unwrap_or(root);

        let mut children: Vec<&FsNode> = parent
            .children
            .iter()
            .filter(|node| node.size > 0)
            .collect();
        children.sort_by(|a, b| b.size.cmp(&a.size));
        children.truncate(48);

        let items: Vec<TreemapItem> = children
            .iter()
            .enumerate()
            .map(|(key, node)| TreemapItem {
                key,
                value: node.size,
            })
            .collect();
        let tiles = squarify(&items);
        let map: Vec<TreemapNodeInfo> = children
            .iter()
            .map(|node| TreemapNodeInfo {
                name: node.name.clone(),
                path: node.path.clone(),
                size: node.size,
                is_dir: node.is_dir,
                tone: size_tone(node.size, parent.size.max(1)),
            })
            .collect();

        ViewData {
            analysis,
            tiles: tiles
                .into_iter()
                .filter_map(|tile| map.get(tile.key).cloned().map(|info| (info, tile)))
                .collect(),
        }
    }

    fn append_rows(&self, node: &FsNode, depth: usize, total: u64, out: &mut Vec<Row>) {
        out.push(Self::make_row(node, depth, total));
        if !node.is_dir || !self.expanded.contains(&node.path) {
            return;
        }
        let mut children: Vec<&FsNode> = node.children.iter().collect();
        sort_nodes(&mut children, self.sort, self.sort_desc);
        for child in children {
            self.append_rows(child, depth + 1, total, out);
        }
    }

    fn make_row(node: &FsNode, depth: usize, total: u64) -> Row {
        Row {
            path: node.path.clone(),
            name: node.name.clone(),
            size: node.size,
            files: node.files,
            modified: node.modified,
            is_dir: node.is_dir,
            depth,
            expandable: node.is_dir && !node.children.is_empty(),
            ratio: percent(node.size, total),
            tone: size_tone(node.size, total.max(1)),
            failed: node.failed,
        }
    }
}

fn sort_nodes(nodes: &mut Vec<&FsNode>, key: SortKey, desc: bool) {
    nodes.sort_by(|a, b| {
        let order = match key {
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortKey::Files => a.files.cmp(&b.files),
            SortKey::Date => a.modified.cmp(&b.modified),
        };
        if desc {
            order.reverse()
        } else {
            order
        }
    });
}

fn collect_matches<'a>(node: &'a FsNode, needle: &str, out: &mut Vec<&'a FsNode>) {
    if node.name.to_lowercase().contains(needle) {
        out.push(node);
    }
    for child in &node.children {
        collect_matches(child, needle, out);
    }
}

fn collect_all<'a>(node: &'a FsNode, out: &mut Vec<&'a FsNode>) {
    out.push(node);
    for child in &node.children {
        collect_all(child, out);
    }
}

fn csv_line(
    name: &str,
    path: &str,
    kind: &str,
    size: u64,
    ratio: f64,
    modified: Option<std::time::SystemTime>,
    accessed: Option<std::time::SystemTime>,
) -> String {
    format!(
        "{},{},{},{},{},{:.2},{},{}\n",
        csv_field(name),
        csv_field(path),
        csv_field(kind),
        size,
        csv_field(&human_size(size)),
        ratio,
        csv_field(&short_date(modified)),
        csv_field(&short_date(accessed))
    )
}

fn find_node<'a>(node: &'a FsNode, path: &Path) -> Option<&'a FsNode> {
    if node.path == path {
        return Some(node);
    }
    for child in &node.children {
        if let Some(found) = find_node(child, path) {
            return Some(found);
        }
    }
    None
}

fn find_parent(node: &FsNode, target: &Path) -> Option<PathBuf> {
    for child in &node.children {
        if child.path == target {
            return Some(node.path.clone());
        }
        if let Some(found) = find_parent(child, target) {
            return Some(found);
        }
    }
    None
}

impl Render for TreeszApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.build_view_data();
        let analysis = view.analysis;
        let tiles = view.tiles;
        let is_empty = self.root.is_none() && !self.scanning;

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(shell_bg())
            .text_color(ink())
            .text_xs()
            // ---------- custom title bar (Zed style) ----------
            .child(self.render_title_bar(cx))
            // ---------- compact info bar ----------
            .child(self.render_infobar())
            // ---------- workspace ----------
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_left_panel(analysis, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .w(px(400.))
                            .flex_shrink_0()
                            .border_l_1()
                            .border_color(line())
                            .bg(panel_bg())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .h(px(28.))
                                    .px_3()
                                    .flex_shrink_0()
                                    .border_b_1()
                                    .border_color(line())
                                    .child(Icon::new(IconName::ChartPie).xsmall().text_color(accent()))
                                    .child("空间分布")
                                    .child(div().flex_1())
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(ink_faint())
                                            .child("越亮占用越大"),
                                    )
                                    .child(
                                        Button::new("up")
                                            .ghost()
                                            .icon(IconName::ArrowLeft)
                                            .on_click(cx.listener(|this, _, _, cx| this.treemap_up(cx))),
                                    ),
                            )
                            .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .p_2()
                                    .overflow_hidden()
                                    .children(
                                        tiles
                                            .iter()
                                            .map(|(info, tile)| self.render_tile(info, *tile, cx))
                                            .collect::<Vec<_>>(),
                                    ),
                            )
                            .child(self.render_legend(&tiles)),
                    ),
            )
            // ---------- status bar ----------
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(24.))
                    .px_3()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(line())
                    .bg(panel_bg())
                    .text_xs()
                    .child(
                        div()
                            .w(px(6.))
                            .h(px(6.))
                            .rounded_full()
                            .bg(if self.scanning {
                                hsl(190.0, 0.9, 0.6, 1.0)
                            } else {
                                accent()
                            }),
                    )
                    .child(self.status_text())
                    .child(div().flex_1())
                    .child(match &self.toast {
                        Some(text) => div().text_color(accent()).child(text.clone()),
                        None => div().child(""),
                    }),
            )
            .when(is_empty, |this| {
                this.child(
                    div()
                        .absolute()
                        .left(relative(0.20))
                        .top(relative(0.40))
                        .w(relative(0.50))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(IconName::HardDrive).text_color(ink_faint()))
                        .child(div().child("开始分析磁盘空间"))
                        .child(
                            div()
                                .text_color(ink_soft())
                                .child("输入路径，或选择目录后扫描。"),
                        ),
                )
            })
    }
}

impl TreeszApp {
    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let control = |id: &'static str, icon: IconName, area: WindowControlArea, hover_hue: f32| {
            let action = match area {
                WindowControlArea::Min => 0u8,
                WindowControlArea::Max => 1,
                WindowControlArea::Close => 2,
                _ => 3,
            };
            div()
                .id(id)
                .w(px(36.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .hover(move |style| style.bg(hsl(hover_hue, 0.22, 0.24, 1.0)))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    match action {
                        0 => window.minimize_window(),
                        1 => window.zoom_window(),
                        2 => window.remove_window(),
                        _ => {}
                    }
                })
                .child(Icon::new(icon).xsmall().text_color(ink_soft()))
        };

        div()
            .w_full()
            .h(px(38.))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(line())
            .bg(panel_bg())
            .on_mouse_down(
                MouseButton::Left,
                |_, window, cx| {
                    // 输入框、按钮等控件已经消费了这次按下，不要把它变成窗口拖拽。
                    if window.default_prevented() {
                        return;
                    }
                    // 标题栏上的文字不应启动文本选择（否则会吞掉拖拽后的鼠标释放）。
                    GlobalState::suppress_text_selection(cx);
                    #[cfg(windows)]
                    start_titlebar_drag(window);
                    #[cfg(not(windows))]
                    window.start_window_move();
                },
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .w(px(18.))
                            .h(px(18.))
                            .rounded_sm()
                            .bg(accent())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(hsl(0.0, 0.0, 1.0, 1.0))
                            .text_xs()
                            .font_semibold()
                            .child("T"),
                    )
                    .child(div().font_medium().text_color(ink()).child("treesz")),
            )
            .child(
                div().w(px(340.)).child(
                    Input::new(&self.path_input)
                        .prefix(Icon::new(IconName::Folder).xsmall()),
                ),
            )
            .child(
                Button::new("browse")
                    .ghost()
                    .icon(IconName::FolderOpen)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_folder(window, cx))),
            )
            .child(
                Button::new("scan")
                    .primary()
                    .icon(IconName::Play)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let text = this.path_input.read(cx).value().to_string();
                        this.scan(text, window, cx);
                    })),
            )
            .child(
                Button::new("stop")
                    .ghost()
                    .icon(IconName::Square)
                    .disabled(!self.scanning)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_scan(cx))),
            )
            .child(
                Button::new("refresh")
                    .ghost()
                    .icon(IconName::RefreshCw)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(path) = this.root_path.clone() {
                            this.scan(path.to_string_lossy().to_string(), window, cx);
                        }
                    })),
            )
            .child(
                Button::new("export-csv")
                    .ghost()
                    .icon(IconName::FileText)
                    .on_click(cx.listener(|this, _, window, cx| this.export_csv(window, cx))),
            )
            .child(div().flex_1().window_control_area(WindowControlArea::Drag))
            .child(
                div().w(px(160.)).child(
                    Input::new(&self.filter_input)
                        .prefix(Icon::new(IconName::Search).xsmall())
                        .cleanable(true),
                ),
            )
            .child(control("win-min", IconName::WindowMinimize, WindowControlArea::Min, 220.0))
            .child(
                control(
                    "win-max",
                    IconName::WindowMaximize,
                    WindowControlArea::Max,
                    248.0,
                ),
            )
            .child(control("win-close", IconName::WindowClose, WindowControlArea::Close, 0.0))
    }

    fn render_infobar(&self) -> impl IntoElement {
        let (total, files, dirs) = match &self.root {
            Some(root) => (root.size, root.files, root.dirs),
            None => (0, 0, 0),
        };
        let metric = |label: &'static str, value: String, color: Hsla| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_color(ink_faint()).child(label))
                .child(div().font_medium().text_color(color).child(value))
        };
        let sep = || div().w(px(1.)).h(px(11.)).bg(line());

        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(26.))
            .px_3()
            .flex_shrink_0()
            .border_b_1()
            .border_color(line())
            .bg(shell_bg())
            .child(metric("占用", human_size(total), accent()))
            .child(sep())
            .child(metric("文件", human_count(files), ink()))
            .child(sep())
            .child(metric("文件夹", human_count(dirs), ink()))
            .child(sep())
            .child(metric(
                "用时",
                format!("{:.2}s", self.scan_elapsed.as_secs_f64()),
                ink_soft(),
            ))
            .child(div().flex_1())
            .child(
                div()
                    .truncate()
                    .text_color(ink_faint())
                    .child(
                        self.root_path
                            .as_ref()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    ),
            )
    }

    /// Left panel: tab strip, optional controls, column header and the active table.
    fn render_left_panel(&self, analysis: AnalysisData, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match analysis {
            AnalysisData::Tree(rows) => div()
                .flex()
                .flex_col()
                .children(
                    rows.iter()
                        .enumerate()
                        .map(|(index, row)| self.render_row(row, index, cx))
                        .collect::<Vec<_>>(),
                )
                .into_any_element(),
            AnalysisData::Files(entries) => div()
                .flex()
                .flex_col()
                .children(
                    entries
                        .iter()
                        .enumerate()
                        .map(|(index, entry)| self.render_file_row(entry, index, cx))
                        .collect::<Vec<_>>(),
                )
                .into_any_element(),
            AnalysisData::Extensions(stats) => div()
                .flex()
                .flex_col()
                .children(
                    stats
                        .iter()
                        .enumerate()
                        .map(|(index, stat)| self.render_extension_row(stat, index, cx))
                        .collect::<Vec<_>>(),
                )
                .into_any_element(),
            AnalysisData::Ages(buckets) => div()
                .flex()
                .flex_col()
                .children(
                    buckets
                        .iter()
                        .enumerate()
                        .map(|(index, bucket)| self.render_age_row(bucket, index, cx))
                        .collect::<Vec<_>>(),
                )
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .bg(panel_bg())
            .child(self.render_tab_strip(cx))
            .child(self.render_analysis_controls(cx))
            .child(self.render_analysis_header())
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .size_full()
                            .overflow_y_scrollbar()
                            .child(body),
                    ),
            )
    }

    fn render_tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = [
            PanelTab::Tree,
            PanelTab::TopFiles,
            PanelTab::OldFiles,
            PanelTab::Distribution,
        ];
        div()
            .flex()
            .items_center()
            .h(px(30.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(line())
            .bg(shell_bg())
            .children(tabs.into_iter().map(|tab| {
                let active = self.panel_tab == tab;
                div()
                    .id(("panel-tab", tab as usize))
                    .h_full()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_1()
                    .border_b_2()
                    .border_color(if active { accent() } else { hsl(0.0, 0.0, 1.0, 0.0) })
                    .bg(if active { panel_bg() } else { shell_bg() })
                    .text_color(if active { accent() } else { ink_faint() })
                    .child(Icon::new(tab.icon()).xsmall())
                    .child(tab.label())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.panel_tab = tab;
                        cx.notify();
                    }))
            }))
            .child(div().flex_1())
            .child(
                div()
                    .px_3()
                    .text_xs()
                    .text_color(ink_faint())
                    .child(match self.panel_tab {
                        PanelTab::Tree => "目录树",
                        PanelTab::TopFiles => "占用最大的文件",
                        PanelTab::OldFiles => "可清理候选",
                        PanelTab::Distribution => match self.dist_mode {
                            DistMode::Extension => "按扩展名",
                            DistMode::Age => "按修改时间",
                        },
                    }),
            )
    }

    /// Contextual controls for the active analysis tab.
    fn render_analysis_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chip = |id: &'static str, label: String, action: usize| {
            div()
                .id(id)
                .h(px(20.))
                .px_2()
                .rounded_sm()
                .flex()
                .items_center()
                .gap_1()
                .bg(panel_alt())
                .text_color(ink_soft())
                .hover(|style| style.text_color(accent()))
                .child(label)
                .on_click(cx.listener(move |this: &mut Self, _, _, cx| {
                    match action {
                        0 => {
                            this.top_n = TOP_N_STEPS
                                .iter()
                                .position(|n| *n == this.top_n)
                                .map(|i| (i + 1) % TOP_N_STEPS.len())
                                .map(|i| TOP_N_STEPS[i])
                                .unwrap_or(TOP_N_STEPS[0]);
                        }
                        1 => this.min_size_step = (this.min_size_step + 1) % MIN_SIZE_STEPS_MB.len(),
                        2 => this.idle_day_step = (this.idle_day_step + 1) % IDLE_DAY_STEPS.len(),
                        3 => this.use_accessed = !this.use_accessed,
                        4 => {
                            this.dist_mode = match this.dist_mode {
                                DistMode::Extension => DistMode::Age,
                                DistMode::Age => DistMode::Extension,
                            };
                        }
                        _ => {}
                    }
                    cx.notify();
                }))
                .into_any_element()
        };

        let row = div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.))
            .px_3()
            .flex_shrink_0()
            .border_b_1()
            .border_color(line());

        match self.panel_tab {
            PanelTab::Tree => row
                .child(div().text_color(ink_faint()).child("排序"))
                .child(self.sort_chip(SortKey::Size, "大小", IconName::ArrowDown, cx))
                .child(self.sort_chip(SortKey::Name, "名称", IconName::SortAscending, cx))
                .child(self.sort_chip(SortKey::Files, "文件", IconName::FileText, cx))
                .child(self.sort_chip(SortKey::Date, "日期", IconName::Calendar, cx))
                .child(div().flex_1())
                .child(div().truncate().text_color(ink_faint()).child("标题栏过滤框按名称检索")),
            PanelTab::TopFiles => row
                .child(div().text_color(ink_faint()).child("数量"))
                .child(chip("top-n", format!("TOP {}", self.top_n), 0))
                .child(div().flex_1())
                .child(
                    div()
                        .truncate()
                        .text_color(ink_faint())
                        .child("点击切换 20 / 50 / 100 / 200"),
                ),
            PanelTab::OldFiles => {
                let (with_atime, total) = self
                    .root
                    .as_ref()
                    .map(access_time_coverage)
                    .unwrap_or((0, 0));
                let hint = if total > 0 && with_atime * 2 < total {
                    "访问时间可能不可靠 (建议切到修改时间)"
                } else {
                    ""
                };
                row.child(div().text_color(ink_faint()).child("大于"))
                    .child(chip(
                        "min-size",
                        format!("{} MB", MIN_SIZE_STEPS_MB[self.min_size_step]),
                        1,
                    ))
                    .child(div().text_color(ink_faint()).child("闲置超过"))
                    .child(chip(
                        "idle-days",
                        format!("{} 天", IDLE_DAY_STEPS[self.idle_day_step]),
                        2,
                    ))
                    .child(chip(
                        "time-basis",
                        if self.use_accessed { "按访问时间" } else { "按修改时间" }.to_string(),
                        3,
                    ))
                    .child(div().flex_1())
                    .child(div().truncate().text_color(accent()).child(hint))
            }
            PanelTab::Distribution => row
                .child(chip(
                    "dist-mode",
                    match self.dist_mode {
                        DistMode::Extension => "按文件类型".to_string(),
                        DistMode::Age => "按文件年龄".to_string(),
                    },
                    4,
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .truncate()
                        .text_color(ink_faint())
                        .child("按占用空间排序"),
                ),
        }
    }

    fn render_analysis_header(&self) -> impl IntoElement {
        let col = |label: &'static str, width: f32, right: bool| {
            div()
                .w(px(width))
                .flex_shrink_0()
                .when(right, |this| this.text_right().pr_3())
                .when(!right, |this| this.px_3())
                .child(label)
        };
        let header = div()
            .flex()
            .items_center()
            .h(px(24.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(line())
            .bg(shell_bg())
            .text_color(ink_faint());

        match self.panel_tab {
            PanelTab::Tree => self.render_column_header().into_any_element(),
            PanelTab::TopFiles | PanelTab::OldFiles => header
                .child(div().flex_1().min_w_0().pl_3().child("文件"))
                .child(col("大小", SIZE_W, true))
                .child(col("占比", PERCENT_W, false))
                .child(col(
                    if self.panel_tab == PanelTab::TopFiles {
                        "修改日期"
                    } else {
                        "闲置 / 日期"
                    },
                    150.0,
                    true,
                ))
                .into_any_element(),
            PanelTab::Distribution => header
                .child(div().flex_1().min_w_0().pl_3().child(
                    if self.dist_mode == DistMode::Extension {
                        "类型"
                    } else {
                        "时间段"
                    },
                ))
                .child(col("文件数", COUNT_W, true))
                .child(col("占用", SIZE_W, true))
                .child(col("占比", PERCENT_W, false))
                .into_any_element(),
        }
    }

    fn render_file_row(&self, entry: &FileEntry, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let path = entry.path.clone();
        let tint = tone_color(entry.tone, 0.62);
        let idle = self
            .root
            .as_ref()
            .and_then(|root| find_node(root, &entry.path))
            .and_then(|node| {
                let stamp = if self.use_accessed {
                    node.accessed.or(node.modified)
                } else {
                    node.modified
                };
                stamp.and_then(|time| std::time::SystemTime::now().duration_since(time).ok())
            })
            .map(|duration| format!("{} 天", duration.as_secs() / 86_400))
            .unwrap_or_else(|| "—".to_string());
        let trailing = if self.panel_tab == PanelTab::OldFiles {
            format!("{} · {}", idle, short_date(entry.modified))
        } else {
            short_date(entry.modified)
        };

        div()
            .id(("analysis-file-row", index))
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .bg(panel_bg())
            .hover(|style| style.bg(panel_alt()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(path.clone());
                cx.notify();
            }))
            .child(
                div()
                    .w(px(16.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(Icon::new(IconName::FileText).xsmall().text_color(tint)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .truncate()
                    .child(entry.name.clone()),
            )
            .child(
                div()
                    .w(px(SIZE_W))
                    .flex_shrink_0()
                    .pr_3()
                    .text_right()
                    .font_medium()
                    .child(human_size(entry.size)),
            )
            .child(
                div()
                    .w(px(PERCENT_W))
                    .flex_shrink_0()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .h(px(4.))
                            .flex_1()
                            .rounded_full()
                            .bg(panel_alt())
                            .child(
                                div()
                                    .h_full()
                                    .w(relative((entry.ratio / 100.0) as f32))
                                    .rounded_full()
                                    .bg(tint),
                            ),
                    )
                    .child(
                        div()
                            .w(px(38.))
                            .text_right()
                            .text_color(ink_soft())
                            .child(format!("{:.1}%", entry.ratio)),
                    ),
            )
            .child(
                div()
                    .w(px(150.))
                    .flex_shrink_0()
                    .pr_3()
                    .text_right()
                    .text_color(ink_faint())
                    .child(trailing),
            )
            .into_any_element()
    }

    fn render_extension_row(&self, stat: &ExtensionStat, index: usize, _cx: &mut Context<Self>) -> AnyElement {
        let tint = tone_color(stat.tone, 0.62);
        div()
            .id(("extension-row", index))
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .bg(panel_bg())
            .hover(|style| style.bg(panel_alt()))
            .child(
                div()
                    .w(px(18.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w(px(8.))
                            .h(px(8.))
                            .rounded_sm()
                            .bg(tint),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .truncate()
                    .child(format!(".{}", stat.ext)),
            )
            .child(
                div()
                    .w(px(COUNT_W))
                    .flex_shrink_0()
                    .pr_3()
                    .text_right()
                    .text_color(ink_soft())
                    .child(human_count(stat.files)),
            )
            .child(
                div()
                    .w(px(SIZE_W))
                    .flex_shrink_0()
                    .pr_3()
                    .text_right()
                    .font_medium()
                    .child(human_size(stat.bytes)),
            )
            .child(
                div()
                    .w(px(PERCENT_W))
                    .flex_shrink_0()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .h(px(4.))
                            .flex_1()
                            .rounded_full()
                            .bg(panel_alt())
                            .child(
                                div()
                                    .h_full()
                                    .w(relative((stat.ratio / 100.0) as f32))
                                    .rounded_full()
                                    .bg(tint),
                            ),
                    )
                    .child(
                        div()
                            .w(px(38.))
                            .text_right()
                            .text_color(ink_soft())
                            .child(format!("{:.1}%", stat.ratio)),
                    ),
            )
            .into_any_element()
    }

    fn render_age_row(&self, bucket: &AgeBucket, index: usize, _cx: &mut Context<Self>) -> AnyElement {
        let tint = tone_color(bucket.tone, 0.62);
        div()
            .id(("age-row", index))
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .bg(panel_bg())
            .hover(|style| style.bg(panel_alt()))
            .child(
                div()
                    .w(px(18.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(div().w(px(8.)).h(px(8.)).rounded_sm().bg(tint)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .truncate()
                    .child(bucket.label),
            )
            .child(
                div()
                    .w(px(COUNT_W))
                    .flex_shrink_0()
                    .pr_3()
                    .text_right()
                    .text_color(ink_soft())
                    .child(human_count(bucket.files)),
            )
            .child(
                div()
                    .w(px(SIZE_W))
                    .flex_shrink_0()
                    .pr_3()
                    .text_right()
                    .font_medium()
                    .child(human_size(bucket.bytes)),
            )
            .child(
                div()
                    .w(px(PERCENT_W))
                    .flex_shrink_0()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .h(px(4.))
                            .flex_1()
                            .rounded_full()
                            .bg(panel_alt())
                            .child(
                                div()
                                    .h_full()
                                    .w(relative((bucket.ratio / 100.0) as f32))
                                    .rounded_full()
                                    .bg(tint),
                            ),
                    )
                    .child(
                        div()
                            .w(px(38.))
                            .text_right()
                            .text_color(ink_soft())
                            .child(format!("{:.1}%", bucket.ratio)),
                    ),
            )
            .into_any_element()
    }

    fn sort_chip(
        &self,
        key: SortKey,
        label: &'static str,
        icon: IconName,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = self.sort == key;
        div()
            .id(("sort-chip", key as usize))
            .h(px(20.))
            .px_2()
            .rounded_sm()
            .flex()
            .items_center()
            .gap_1()
            .bg(if active { panel_alt() } else { panel_bg() })
            .text_color(if active { accent() } else { ink_soft() })
            .child(Icon::new(icon).xsmall())
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.sort = key;
                this.sort_desc = key != SortKey::Name;
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_column_header(&self) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .h(px(24.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(line())
            .bg(shell_bg())
            .text_color(ink_faint())
            .child(div().flex_1().min_w_0().pl_3().child("名称"))
            .child(div().w(px(SIZE_W)).pr_3().text_right().child("大小"))
            .child(div().w(px(PERCENT_W)).px_3().child("占比"))
            .child(div().w(px(COUNT_W)).pr_3().text_right().child("文件"))
            .child(div().w(px(DATE_W)).pr_3().text_right().child("修改日期"))
    }

    fn render_row(&self, row: &Row, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let selected = self
            .selected
            .as_deref()
            .map(|path| path == row.path.as_path())
            .unwrap_or(false);
        let tint = if row.failed {
            hsl(215.0, 0.10, 0.48, 1.0)
        } else {
            tone_color(row.tone, 0.62)
        };
        let icon = if row.is_dir {
            IconName::Folder
        } else {
            IconName::FileText
        };
        let indent = INDENT * row.depth as f32 + 8.0;
        let path = row.path.clone();
        let is_dir = row.is_dir;
        let expanded = self.expanded.contains(&row.path);

        div()
            .id(("treesz-row", index))
            .h(px(ROW_HEIGHT))
            .flex()
            .items_center()
            .bg(if selected {
                accent_dim()
            } else {
                panel_bg()
            })
            .hover(|style| style.bg(panel_alt()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select(path.clone(), is_dir, cx);
            }))
            .child(
                div()
                    .w(px(2.))
                    .h_full()
                    .flex_shrink_0()
                    .bg(if selected { accent() } else { hsl(0.0, 0.0, 1.0, 0.0) }),
            )
            .child(
                div()
                    .w(px(indent))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .text_color(ink_faint())
                    .child(if row.expandable {
                        if expanded { "▾" } else { "▸" }
                    } else {
                        ""
                    }),
            )
            .child(
                div()
                    .w(px(16.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(Icon::new(icon).xsmall().text_color(tint)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .truncate()
                    .text_color(if selected { ink() } else { ink() })
                    .child(row.name.clone()),
            )
            .child(
                div()
                    .w(px(SIZE_W))
                    .flex_shrink_0()
                    .pr_3()
                    .text_right()
                    .font_medium()
                    .child(human_size(row.size)),
            )
            .child(
                div()
                    .w(px(PERCENT_W))
                    .flex_shrink_0()
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .h(px(4.))
                            .flex_1()
                            .rounded_full()
                            .bg(panel_alt())
                            .child(
                                div()
                                    .h_full()
                                    .w(relative((row.ratio / 100.0) as f32))
                                    .rounded_full()
                                    .bg(tint),
                            ),
                    )
                    .child(
                        div()
                            .w(px(38.))
                            .text_right()
                            .text_color(ink_soft())
                            .child(format!("{:.1}%", row.ratio)),
                    ),
            )
            .child(
                div()
                    .w(px(COUNT_W))
                    .flex_shrink_0()
                    .pr_3()
                    .text_right()
                    .text_color(ink_soft())
                    .child(if row.is_dir {
                        human_count(row.files)
                    } else {
                        "—".to_string()
                    }),
            )
            .child(
                div()
                    .w(px(DATE_W))
                    .flex_shrink_0()
                    .pr_3()
                    .text_right()
                    .text_color(ink_faint())
                    .child(short_date(row.modified)),
            )
            .into_any_element()
    }

    fn render_tile(
        &self,
        info: &TreemapNodeInfo,
        tile: Tile,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tint = tone_color(info.tone, 0.30 + 0.18 * info.tone);
        let border_tint = tone_color(info.tone, 0.46 + 0.16 * info.tone);
        let hover_tint = tone_color(info.tone, 0.40 + 0.18 * info.tone);
        let path = info.path.clone();
        let is_dir = info.is_dir;
        let label = if tile.w > 0.12 && tile.h > 0.11 {
            info.name.clone()
        } else {
            String::new()
        };
        let detail = if tile.w > 0.18 && tile.h > 0.18 {
            human_size(info.size)
        } else {
            String::new()
        };

        div()
            .absolute()
            .left(relative(tile.x as f32))
            .top(relative(tile.y as f32))
            .w(relative(tile.w as f32))
            .h(relative(tile.h as f32))
            .bg(tint)
            .border_1()
            .border_color(border_tint)
            .hover(move |style| style.bg(hover_tint))
            .id(("treesz-tile", tile.key))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(path.clone());
                if is_dir {
                    this.treemap_parent = Some(path.clone());
                    this.expanded.insert(path.clone());
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .p_2()
                    .gap_1()
                    .text_color(hsl(0.0, 0.0, 1.0, 0.95))
                    .child(div().truncate().text_xs().font_medium().child(label))
                    .child(div().truncate().text_xs().child(detail)),
            )
            .into_any_element()
    }

    fn render_legend(&self, tiles: &[(TreemapNodeInfo, Tile)]) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(26.))
            .px_3()
            .flex_shrink_0()
            .border_t_1()
            .border_color(line())
            .child(div().text_color(ink_faint()).child("TOP 5"))
            .children(
                tiles
                    .iter()
                    .take(5)
                    .map(|(info, _)| {
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .min_w_0()
                            .child(
                                div()
                                    .w(px(6.))
                                    .h(px(6.))
                                    .flex_shrink_0()
                                    .bg(tone_color(info.tone, 0.62)),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_color(ink_soft())
                                    .child(info.name.clone()),
                            )
                    })
                    .collect::<Vec<_>>(),
            )
    }

    fn status_text(&self) -> impl IntoElement {
        let text = if self.scanning {
            format!(
                "正在扫描 · {:.1}s · 已读取 {} 项 ({})",
                self.scan_elapsed.as_secs_f64(),
                human_count(self.progress),
                human_size(self.progress_bytes)
            )
        } else if let Some(root) = &self.root {
            format!(
                "完成 · {} · {} 个文件 · {} 个文件夹 · {:.2}s{}",
                human_size(root.size),
                human_count(root.files),
                human_count(root.dirs),
                self.scan_elapsed.as_secs_f64(),
                if self.errors > 0 {
                    format!(" · {} 项无法读取", self.errors)
                } else {
                    String::new()
                }
            )
        } else {
            "就绪 — 等待选择目录".to_string()
        };
        div().text_color(ink_soft()).child(text)
    }
}

/// GPUI 的 hsla 色相参数是 0..1，这里用更直觉的角度制（0..360）。
fn hsl(h_deg: f32, s: f32, l: f32, a: f32) -> Hsla {
    hsla(h_deg / 360.0, s, l, a)
}

/// 体积色调：0 = 小（深蓝紫），1 = 大（青绿）。对数刻度让小目录也有区分度。
fn size_tone(size: u64, total: u64) -> f32 {
    if size == 0 || total == 0 {
        return 0.0;
    }
    let ratio = (size as f64 / total as f64).clamp(0.0, 1.0);
    (1.0 + ratio.log10() / 5.0).clamp(0.0, 1.0) as f32
}

/// 冷色科技色阶：蓝紫(255°) → 蓝(210°) → 青(180°) → 青绿(165°)，无红橙色。
fn tone_color(tone: f32, lightness: f32) -> Hsla {
    let t = tone.clamp(0.0, 1.0);
    hsl(255.0 - 90.0 * t, 0.48 + 0.30 * t, lightness, 1.0)
}

fn accent() -> Hsla {
    hsl(248.0, 0.80, 0.72, 1.0)
}

fn accent_dim() -> Hsla {
    hsl(248.0, 0.42, 0.26, 1.0)
}

fn shell_bg() -> Hsla {
    hsl(220.0, 0.08, 0.09, 1.0)
}

fn panel_bg() -> Hsla {
    hsl(220.0, 0.07, 0.12, 1.0)
}

fn panel_alt() -> Hsla {
    hsl(220.0, 0.07, 0.16, 1.0)
}

fn line() -> Hsla {
    hsl(220.0, 0.06, 0.22, 1.0)
}

fn ink() -> Hsla {
    hsl(220.0, 0.10, 0.90, 1.0)
}

fn ink_soft() -> Hsla {
    hsl(220.0, 0.06, 0.62, 1.0)
}

fn ink_faint() -> Hsla {
    hsl(220.0, 0.05, 0.44, 1.0)
}

// gpui-fast 0.1.19 里 WindowControlArea::Drag 的 hitbox 没有进入快速合成路径的
// hit test，Windows 永远不会把标题栏识别为 HTCAPTION，系统原生拖动因此失效。
// 改为在鼠标按下后启动后台线程轮询鼠标并直接 SetWindowPos 移动窗口，
// 不依赖 DefWindowProc / 模态循环，也不受 GPUI 消息循环影响。
#[cfg(windows)]
fn start_titlebar_drag(window: &mut Window) {
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    unsafe extern "system" {
        fn GetCursorPos(point: *mut Point) -> i32;
        fn GetWindowRect(hwnd: *mut std::ffi::c_void, rect: *mut Rect) -> i32;
        fn GetAsyncKeyState(key: i32) -> i16;
        fn SetWindowPos(
            hwnd: *mut std::ffi::c_void,
            after: *mut std::ffi::c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn Sleep(ms: u32);
    }
    const VK_LBUTTON: i32 = 0x01;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return;
    };
    // HWND 转成 isize 跨线程传递（原始指针不实现 Send）。
    let hwnd = win.hwnd.get() as isize;

    unsafe {
        let mut cursor = Point { x: 0, y: 0 };
        if GetCursorPos(&mut cursor) == 0 {
            return;
        }
        let mut rect = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd as *mut std::ffi::c_void, &mut rect) == 0 {
            return;
        }
        let start_cursor = (cursor.x, cursor.y);
        let start_window = (rect.left, rect.top);

        std::thread::spawn(move || {
            let hwnd_ptr = hwnd as *mut std::ffi::c_void;
            loop {
                Sleep(8);
                // 最高位为 1 表示按键当前被按下。
                if GetAsyncKeyState(VK_LBUTTON) >= 0 {
                    break;
                }
                let mut cur = Point { x: 0, y: 0 };
                if GetCursorPos(&mut cur) == 0 {
                    continue;
                }
                let dx = cur.x - start_cursor.0;
                let dy = cur.y - start_cursor.1;
                if dx == 0 && dy == 0 {
                    continue;
                }
                SetWindowPos(
                    hwnd_ptr,
                    std::ptr::null_mut(),
                    start_window.0 + dx,
                    start_window.1 + dy,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        });
    }
}

fn main() {
    application()
        .with_assets(assets::Assets)
        .run(|cx| {
            init(cx);
            Theme::update(cx, |theme| {
                theme.mode = ThemeMode::Dark;
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(80.0), px(60.0)),
                    size: size(px(1440.0), px(900.0)),
                })),
                titlebar: Some(TitlebarOptions {
                    title: None,
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                ..Default::default()
            };
            open_window(options, cx, |window, cx| {
                window.set_window_title("TreeSZ · 目录空间分析");
                cx.new(|cx| TreeszApp::new(window, cx))
            })
            .expect("Failed to open window");
        });
}
