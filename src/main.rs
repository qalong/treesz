// Windows GUI 程序：双击启动时不弹出黑色控制台窗口。
// 需要看日志时用 `cargo run`（dev profile 仍会显示控制台）。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod analysis;
mod config;
mod format;
mod logging;
mod scanner;
mod treemap;

use analysis::{
    AgeBucket, ExtensionStat, FileEntry, OldFilter, access_time_coverage, by_age, by_extension,
    csv_field, old_files, top_files,
};
use config::{Config, ThemeChoice, TreemapPalette};
use format::{human_count, human_size, percent, short_date};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::h_resizable;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable_panel;
use gpui_kit::base::{Disableable, GlobalState, StyledExt};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{Icon, IconName, Sizable, Theme, ThemeMode};
use gpui_kit::prelude::*;
use gpui_kit::{ClipboardItem, InteractiveElement, StatefulInteractiveElement, WeakEntity, *};
#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use scanner::{FsNode, ScanHandle};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::time::{Duration, Instant};
use treemap::{squarify, Tile, TreemapItem};

/// Beyond this many rows the DOM cost of a file list dwarfs any data work.
/// A note row is appended so the truncation is visible to the user.
const MAX_TREE_ROWS: usize = 1500;

const ROW_HEIGHT: f32 = 26.0;
const INDENT: f32 = 14.0;
/// Width of a thin drag strip drawn between table columns.
const COL_GRIP: f32 = 6.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Size,
    Name,
    Files,
    Date,
    Created,
    Accessed,
    Type,
}

impl ColumnId {
    /// Which key a header click on this column sorts by.
    fn sort_key(self) -> SortKey {
        match self {
            ColumnId::Size | ColumnId::Ratio => SortKey::Size,
            ColumnId::Count => SortKey::Files,
            ColumnId::Date => SortKey::Date,
            ColumnId::Type => SortKey::Type,
            ColumnId::Created => SortKey::Created,
            ColumnId::Accessed => SortKey::Accessed,
        }
    }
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

/// Columns of the analysis tables. The discriminant doubles as the bit in
/// `Config::col_visible`, so existing bits stay valid when new columns are
/// appended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ColumnId {
    Size,
    Ratio,
    Count,
    Date,
    Type,
    Created,
    Accessed,
}

impl ColumnId {
    fn bounds(self) -> std::ops::Range<f32> {
        match self {
            ColumnId::Size => 60.0..260.0,
            ColumnId::Ratio => 70.0..260.0,
            ColumnId::Count => 50.0..180.0,
            ColumnId::Date => 70.0..240.0,
            ColumnId::Type => 50.0..200.0,
            ColumnId::Created => 70.0..240.0,
            ColumnId::Accessed => 70.0..240.0,
        }
    }

    fn label(self) -> &'static str {
        match self {
            ColumnId::Size => "大小",
            ColumnId::Ratio => "占比",
            ColumnId::Count => "文件数",
            ColumnId::Date => "修改日期",
            ColumnId::Type => "文件类型",
            ColumnId::Created => "创建日期",
            ColumnId::Accessed => "最后访问",
        }
    }

    fn all() -> [ColumnId; 7] {
        [
            ColumnId::Size,
            ColumnId::Ratio,
            ColumnId::Count,
            ColumnId::Date,
            ColumnId::Type,
            ColumnId::Created,
            ColumnId::Accessed,
        ]
    }
}

/// Value carried by a column-header drag gesture.
struct ColumnDrag {
    column: ColumnId,
    start_width: f32,
    grab_offset: std::cell::Cell<f32>,
    /// Absolute window-space x of the grip when the drag began. Using the
    /// live grip bounds would move the reference point as the column resizes.
    start_left: std::cell::Cell<f32>,
    weak: WeakEntity<TreeszApp>,
}

/// Invisible placeholder used as the drag image (GPUI requires a rendered view).
struct ColumnDragGhost;

impl Render for ColumnDragGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

const TOP_N_STEPS: [usize; 4] = [20, 50, 100, 200];
const MIN_SIZE_STEPS_MB: [u64; 5] = [10, 50, 100, 500, 1024];
const IDLE_DAY_STEPS: [u64; 5] = [30, 90, 180, 365, 730];

/// Read by the color helpers on every render; written only when the theme
/// actually changes. Avoids threading ThemeMode through every style function.
static DARK_MODE: AtomicBool = AtomicBool::new(true);
static THEME_CHOICE: AtomicU8 = AtomicU8::new(1); // ThemeChoice::Dark
static PALETTE: AtomicU8 = AtomicU8::new(0); // TreemapPalette::Deep
static COLUMN_VISIBILITY: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0x7f);

#[derive(Clone)]
struct Row {
    path: PathBuf,
    name: String,
    size: u64,
    files: u64,
    modified: Option<std::time::SystemTime>,
    accessed: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    is_dir: bool,
    depth: usize,
    expandable: bool,
    ratio: f64,
    tone: f32,
    failed: bool,
    /// Informational row (e.g. "showing first N entries"), not a real file.
    note: bool,
}

#[derive(Clone)]
struct TreemapNodeInfo {
    name: String,
    path: PathBuf,
    size: u64,
    share: f64,
    is_dir: bool,
    tone: f32,
}

/// Hover card content for a tile that is too small to paint its own label.
#[derive(Clone)]
struct TileHint {
    path: PathBuf,
    name: String,
    size: u64,
    share: f64,
    is_dir: bool,
    /// Tile rect in relative (0..1) canvas coordinates.
    rect: (f32, f32, f32, f32),
}

/// Outcome of checking GitHub Releases for a newer version.
enum UpdateCheck {
    Checking,
    UpToDate,
    Available {
        version: String,
        download_url: String,
        /// Release asset filename, also used as the downloaded file name.
        asset_name: String,
    },
    Error(String),
}

/// Shared download counters, written on the background thread and read by the UI.
struct DownloadProgress {
    done: AtomicU64,
    total: AtomicU64,
}

#[derive(Clone)]
enum AnalysisData {
    Tree(Vec<Row>),
    Files(Vec<FileEntry>),
    Extensions(Vec<ExtensionStat>),
    Ages(Vec<AgeBucket>),
}

#[derive(Clone)]
struct ViewData {
    analysis: AnalysisData,
    tiles: Vec<(TreemapNodeInfo, Tile)>,
}

/// Inputs that affect the left-hand analysis table. Selection alone is not
/// part of this key: row highlight is read directly from `selected` at render
/// time, so clicking a file never rebuilds the table.
#[derive(Clone, PartialEq)]
struct AnalysisKey {
    root_generation: u64,
    panel_tab: PanelTab,
    filter: String,
    sort: SortKey,
    sort_desc: bool,
    top_n: usize,
    min_size_step: usize,
    idle_day_step: usize,
    use_accessed: bool,
    dist_mode: DistMode,
    expansion: u64,
}

/// The treemap only depends on the scanned tree and the chosen parent.
#[derive(Clone, PartialEq)]
struct TilesKey {
    root_generation: u64,
    treemap_parent: Option<PathBuf>,
}

struct TreeszApp {
    path_input: Entity<InputState>,
    filter_input: Entity<InputState>,
    root: Option<Arc<FsNode>>,
    root_path: Option<PathBuf>,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    treemap_parent: Option<PathBuf>,
    /// Folder navigation history for the back/forward buttons.
    nav_history: Vec<PathBuf>,
    nav_index: usize,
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
    /// Bumped whenever the root tree is replaced by a finished scan.
    root_generation: u64,
    /// Bumped whenever expanded / selection state changes the visible rows.
    view_epoch: u64,
    /// atime availability, computed once per scan instead of on every render.
    atime_coverage: (u64, u64),
    analysis_cache: Option<(AnalysisKey, AnalysisData)>,
    tiles_cache: Option<(TilesKey, Vec<(TreemapNodeInfo, Tile)>)>,
    /// Splitter state shared with gpui's ResizablePanelGroup.
    resize_state: Entity<gpui_kit::component::ResizableState>,
    show_list: bool,
    show_chart: bool,
    /// Path shown by the lightweight "properties" popup, if any.
    properties_path: Option<PathBuf>,
    /// Validation error shown as a modal card when a scan cannot start.
    scan_error: Option<String>,
    /// Result of the latest GitHub Releases check. Auto checks only show a badge.
    update_check: Option<UpdateCheck>,
    /// Whether the update modal is open (startup checks never open it).
    update_modal: bool,
    update_task: Option<Task<()>>,
    /// Timer that hides the transient "up to date" titlebar status.
    update_hide_task: Option<Task<()>>,
    download_progress: Option<Arc<DownloadProgress>>,
    download_task: Option<Task<()>>,
    download_poll_task: Option<Task<()>>,
    downloaded_path: Option<PathBuf>,
    /// Tile currently under the cursor, when its label does not fit.
    hover_tile: Option<TileHint>,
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
    config: Config,
    theme_choice: ThemeChoice,
    palette: TreemapPalette,
    system_mode: ThemeMode,
    _appearance_subscription: Subscription,
    _bounds_subscription: Subscription,
    _path_subscription: Subscription,
    _filter_subscription: Subscription,
}

impl TreeszApp {
    fn new(window: &mut Window, cx: &mut Context<Self>, config: Config) -> Self {
        let resize_state = cx.new(|_| gpui_kit::component::ResizableState::default());
        let default_path = config
            .last_path
            .as_ref()
            .filter(|path| path.is_dir())
            .map(|path| path.to_string_lossy().into_owned())
            .or_else(|| {
                std::env::var("USERPROFILE")
                    .or_else(|_| std::env::var("HOME"))
                    .ok()
            })
            .unwrap_or_else(|| {
                std::env::current_dir()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });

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

        let weak = cx.weak_entity();
        let appearance_subscription = window.observe_window_appearance(move |window, cx| {
            let mode = ThemeMode::from(window.appearance());
            let _ = weak.update(cx, move |this, cx| this.on_system_appearance_changed(mode, cx));
        });
        let bounds_subscription = cx.observe_window_bounds(window, move |this, window, _cx| {
            let bounds = window.window_bounds().get_bounds();
            let origin = bounds.origin;
            let size = bounds.size;
            this.config.window_x = origin.x.into();
            this.config.window_y = origin.y.into();
            this.config.window_w = size.width.into();
            this.config.window_h = size.height.into();
            // On macOS a zoomed window keeps `WindowBounds::Windowed`, so ask
            // the platform directly instead of inferring zoom from the bounds.
            this.config.window_maximized = window.is_maximized();
            this.config.save();
        });

        let theme_choice = config.theme;
        let palette = config.palette;
        let col_visible = config.col_visible;
        let system_mode = ThemeMode::from(window.appearance());
        let mut this = Self {
            path_input,
            filter_input,
            root: None,
            root_path: None,
            expanded: HashSet::new(),
            selected: None,
            treemap_parent: None,
            nav_history: Vec::new(),
            nav_index: 0,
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
            root_generation: 0,
            view_epoch: 0,
            atime_coverage: (0, 0),
            analysis_cache: None,
            tiles_cache: None,
            resize_state,
            show_list: config.show_list,
            show_chart: config.show_chart,
            properties_path: None,
            scan_error: None,
            update_check: None,
            update_modal: false,
            update_task: None,
            update_hide_task: None,
            download_progress: None,
            download_task: None,
            download_poll_task: None,
            downloaded_path: None,
            hover_tile: None,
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
            config,
            theme_choice,
            palette,
            system_mode,
            _appearance_subscription: appearance_subscription,
            _bounds_subscription: bounds_subscription,
            _path_subscription: path_subscription,
            _filter_subscription: filter_subscription,
        };
        this.apply_theme(cx);
        // 启动时静默检查一次：只更新标题栏角标，不弹窗打扰用户。
        this.check_update(false, cx);
        PALETTE.store(palette.to_code(), Ordering::Relaxed);
        COLUMN_VISIBILITY.store(col_visible, Ordering::Relaxed);
        this
    }

    fn on_system_appearance_changed(&mut self, mode: ThemeMode, cx: &mut Context<Self>) {
        self.system_mode = mode;
        if self.theme_choice == ThemeChoice::System {
            self.apply_theme(cx);
        }
    }

    fn apply_theme(&mut self, cx: &mut Context<Self>) {
        let mode = match self.theme_choice {
            ThemeChoice::System => self.system_mode,
            ThemeChoice::Dark => ThemeMode::Dark,
            ThemeChoice::Light => ThemeMode::Light,
        };
        DARK_MODE.store(mode.is_dark(), Ordering::Relaxed);
        THEME_CHOICE.store(self.theme_choice.to_code(), Ordering::Relaxed);
        Theme::change(mode, None, cx);
    }

    fn set_theme(&mut self, choice: ThemeChoice, cx: &mut Context<Self>) {
        self.theme_choice = choice;
        self.config.theme = choice;
        self.config.save();
        self.apply_theme(cx);
        cx.notify();
    }

    fn set_palette(&mut self, palette: TreemapPalette, cx: &mut Context<Self>) {
        self.palette = palette;
        self.config.palette = palette;
        self.config.save();
        PALETTE.store(palette.to_code(), Ordering::Relaxed);
        cx.notify();
    }

    /// Live column resize. Values persist on every rounded-pixel change so a
    /// drag never needs a separate "commit" gesture.
    fn set_column_width(&mut self, column: ColumnId, width: f32) {
        let width = width.round();
        let previous = match column {
            ColumnId::Size => &mut self.config.col_size,
            ColumnId::Ratio => &mut self.config.col_ratio,
            ColumnId::Count => &mut self.config.col_count,
            ColumnId::Date => &mut self.config.col_date,
            ColumnId::Type => &mut self.config.col_type,
            ColumnId::Created => &mut self.config.col_created,
            ColumnId::Accessed => &mut self.config.col_accessed,
        };
        if (*previous - width).abs() < 0.5 {
            return;
        }
        *previous = width;
        self.config.save();
    }

    /// Clicking a header sorts by that column; clicking it again flips direction.
    fn set_sort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        if self.sort == key {
            self.sort_desc = !self.sort_desc;
        } else {
            self.sort = key;
            self.sort_desc = key != SortKey::Name && key != SortKey::Type;
        }
        cx.notify();
    }

    fn column_visible(&self, column: ColumnId) -> bool {
        self.config.col_visible & (1u32 << column as u32) != 0
    }

    fn toggle_column(&mut self, bit: u32, cx: &mut Context<Self>) {
        if bit == 0 || bit > (1 << ColumnId::all().len()) {
            return;
        }
        self.config.col_visible ^= bit;
        if self.config.col_visible == 0 {
            self.config.col_visible = bit;
        }
        self.config.save();
        COLUMN_VISIBILITY.store(self.config.col_visible, Ordering::Relaxed);
        cx.notify();
    }

    /// Render a column plus its resize grip only when the column is enabled.
    fn col_cells(&self, cells: Vec<(ColumnId, AnyElement)>) -> Vec<AnyElement> {
        let mut out = Vec::with_capacity(cells.len() * 2);
        for (column, cell) in cells {
            if self.column_visible(column) {
                out.push(cell);
                out.push(
                    div()
                        .w(px(COL_GRIP))
                        .flex_shrink_0()
                        .into_any_element(),
                );
            }
        }
        out
    }

    /// Header version: each grip is a real drag handle for that column.
    fn header_cells(
        &self,
        cells: Vec<(ColumnId, AnyElement)>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::with_capacity(cells.len() * 2);
        for (column, cell) in cells {
            if self.column_visible(column) {
                out.push(cell);
                out.push(self.col_grip(column, cx));
            }
        }
        out
    }

    fn header_cell(
        &self,
        column: ColumnId,
        label: &'static str,
        right: bool,
        cx: &mut Context<Self>,
    ) -> (ColumnId, AnyElement) {
        let key = column.sort_key();
        let active = self.sort == key;
        let arrow = if active {
            if self.sort_desc { " ↓" } else { " ↑" }
        } else {
            ""
        };
        let cell = div()
            .id(("sort-header", column as usize))
            .w(px(self.col_width(column)))
            .h(px(24.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .when(right, |this| this.justify_end().pr_3())
            .when(!right, |this| this.px_3())
            .cursor_pointer()
            .text_color(if active { accent() } else { ink_faint() })
            .hover(|style| style.text_color(accent()))
            .child(format!("{}{}", label, arrow))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_sort(key, cx);
            }))
            .into_any_element();
        (column, cell)
    }

    fn text_cell(
        &self,
        column: ColumnId,
        text: String,
        right: bool,
        medium: bool,
        color: Hsla,
    ) -> (ColumnId, AnyElement) {
        let cell = div()
            .w(px(self.col_width(column)))
            .flex_shrink_0()
            .truncate()
            .when(right, |this| this.text_right().pr_3())
            .when(!right, |this| this.px_3())
            .when(medium, |this| this.font_medium())
            .text_color(color)
            .child(text)
            .into_any_element();
        (column, cell)
    }

    fn ratio_cell(&self, column: ColumnId, ratio: f64, tint: Hsla) -> (ColumnId, AnyElement) {
        let cell = div()
            .w(px(self.col_width(column)))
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
                            .w(relative((ratio / 100.0) as f32))
                            .rounded_full()
                            .bg(tint),
                    ),
            )
            .child(
                div()
                    .w(px(46.))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_right()
                    .text_color(ink_soft())
                    .child(format!("{:.1}%", ratio)),
            )
            .into_any_element();
        (column, cell)
    }

    fn save_settings(&mut self) {
        self.config.show_list = self.show_list;
        self.config.show_chart = self.show_chart;
        self.config.save();
    }

    /// Start a fresh scan of `text`.
    fn scan(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let raw = text.trim();
        let path = PathBuf::from(raw);

        // Validate before touching the current view so a typo in the path box
        // never wipes a scan the user already has on screen.
        let invalid = if raw.is_empty() {
            Some("请输入要扫描的目录路径。".to_string())
        } else if !path.exists() {
            Some(format!("目录不存在：{}", path.display()))
        } else if !path.is_dir() {
            Some(format!("这不是文件夹，而是一个文件：{}", path.display()))
        } else if let Err(err) = std::fs::read_dir(&path) {
            // `exists()` can still succeed on a directory we cannot enumerate
            // (e.g. protected system folders), so probe readability here.
            Some(format!("无法读取该目录（{}）：{}", err, path.display()))
        } else {
            None
        };
        if let Some(message) = invalid {
            logging::warn(format!("扫描路径无效：{} — {}", path.display(), message));
            self.scan_error = Some(message);
            cx.notify();
            return;
        }
        self.scan_error = None;
        logging::info(format!("开始扫描：{}", path.display()));

        self.config.last_path = Some(path.clone());
        self.config.save();

        self.cancel_scan(cx);
        self.revision = self.revision.wrapping_add(1);
        let revision = self.revision;
        self.analysis_cache = None;
        self.tiles_cache = None;
        self.atime_coverage = (0, 0);
        self.root = None;
        self.expanded.clear();
        self.selected = None;
        self.treemap_parent = None;
        self.hover_tile = None;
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
            // Both the tree walk and the atime coverage scan are done off the
            // UI thread. Doing coverage in the completion callback used to
            // freeze the window for hundreds of milliseconds on big trees.
            let (result, coverage) = cx
                .background_spawn(async move {
                    let tree = scanner::scan(&scan_path, &task_handle);
                    let coverage = access_time_coverage(&tree);
                    (tree, coverage)
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                if view.revision != revision {
                    return;
                }
                view.root_generation = view.root_generation.wrapping_add(1);
                view.atime_coverage = coverage;
                view.analysis_cache = None;
                view.tiles_cache = None;
                view.root = Some(Arc::new(result));
                view.root_path = Some(path.clone());
                view.nav_history = vec![path];
                view.nav_index = 0;
                view.scanning = false;
                view.scan_elapsed = view
                    .scan_started
                    .map(|started| started.elapsed())
                    .unwrap_or_default();
                if let Some(root) = &view.root {
                    logging::info(format!(
                        "扫描完成：{} · {} 文件 / {} 目录 / {} · {:.2}s · {} 项无法读取",
                        root.path.display(),
                        root.files,
                        root.dirs,
                        human_size(root.size),
                        view.scan_elapsed.as_secs_f64(),
                        view.errors
                    ));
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

    /// Mark expanded/selection state as changed so the cached view is rebuilt.
    fn touch_view(&mut self) {
        self.view_epoch = self.view_epoch.wrapping_add(1);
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

    /// Query the latest GitHub Release. A manual check opens the modal; the
    /// startup check stays silent and only drives the titlebar badge.
    fn check_update(&mut self, manual: bool, cx: &mut Context<Self>) {
        // 启动静默检查也要显示“检查中”，否则用户看不出是否正在检查。
        self.update_check = Some(UpdateCheck::Checking);
        if manual {
            self.update_modal = true;
        }
        logging::info(if manual {
            "手动检查更新…"
        } else {
            "启动检查更新…"
        });
        self.update_hide_task = None;
        cx.notify();

        self.update_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async {
                    check_latest_release(env!("CARGO_PKG_VERSION"))
                })
                .await;
            if let UpdateCheck::Error(ref err) = result {
                logging::warn(format!("检查更新失败：{}", err));
            }
            let hide_after = matches!(result, UpdateCheck::UpToDate);
            let _ = this.update(cx, |view, cx| {
                view.update_check = Some(result);
                cx.notify();
            });
            if hide_after {
                // “已是最新”只是短暂反馈，几秒后恢复默认按钮，避免长期占位。
                let _ = this.update(cx, |view, cx| {
                    view.update_hide_task = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_secs(5))
                            .await;
                        let _ = this.update(cx, |view, cx| {
                            if view.update_modal {
                                return;
                            }
                            if matches!(view.update_check, Some(UpdateCheck::UpToDate)) {
                                view.update_check = None;
                            }
                            view.update_hide_task = None;
                            cx.notify();
                        });
                    }));
                    cx.notify();
                });
            }
        }));
    }

    /// Download the release zip into the user's Downloads folder. The HTTP
    /// work runs off the UI thread; byte counters are shared via atomics.
    fn download_update(&mut self, cx: &mut Context<Self>) {
        let (version, download_url, asset_name) = match self.update_check.as_ref() {
            Some(UpdateCheck::Available { version, download_url, asset_name, .. }) => {
                (version.clone(), download_url.clone(), asset_name.clone())
            }
            _ => return,
        };
        if download_url.is_empty() {
            cx.open_url("https://github.com/qalong/treesz/releases/latest");
            return;
        }

        let progress = Arc::new(DownloadProgress {
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
        });
        self.download_progress = Some(progress.clone());
        self.downloaded_path = None;
        cx.notify();

        self.download_task = Some(cx.spawn(async move |this, cx| {
            let version = version.clone();
            let url = download_url.clone();
            let file_name = asset_name.clone();
            let counters = progress.clone();
            let result = cx
                .background_spawn(async move {
                    download_release_to_disk(&version, &file_name, &url, &counters)
                })
                .await;

            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(path) => {
                        logging::info(format!("更新包已下载：{}", path.display()));
                        view.downloaded_path = Some(path.clone());
                        view.toast = Some(format!("更新包已保存到：{}", path.display()));
                    }
                    Err(err) => {
                        logging::warn(format!("下载更新失败：{}", err));
                        view.toast = Some(err);
                    }
                }
                view.download_progress = None;
                view.download_task = None;
                cx.notify();
            });
        }));

        self.download_poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let alive = this
                    .update(cx, |view, cx| {
                        if view.download_progress.is_none() {
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        }));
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
        // Clone only the Arc: CSV generation (which may walk millions of
        // nodes) runs on a background executor, never on the UI thread.
        let root = self.root.clone();
        let panel_tab = self.panel_tab;
        let top_n = self.top_n;
        let old_filter = OldFilter {
            min_size: MIN_SIZE_STEPS_MB[self.min_size_step] * 1024 * 1024,
            idle_days: IDLE_DAY_STEPS[self.idle_day_step],
            use_accessed: self.use_accessed,
        };
        let dist_mode = self.dist_mode;
        self._dialog_task = Some(cx.spawn_in(window, async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .set_file_name("treesz-report.csv")
                .add_filter("CSV", &["csv"])
                .save_file()
                .await;
            if let Some(handle) = picked {
                let target = handle.path().to_path_buf();
                let write_target = target.clone();
                let result = cx
                    .background_spawn(async move {
                        let content = build_csv(
                            root.as_deref(),
                            panel_tab,
                            top_n,
                            &old_filter,
                            dist_mode,
                        );
                        std::fs::write(&write_target, content.as_bytes())
                    })
                    .await;
                let _ = this.update_in(cx, |view, _window, cx| {
                    view.toast = match result {
                        Ok(()) => Some(format!("已导出 {}", target.display())),
                        Err(error) => Some(format!("导出失败：{}", error)),
                    };
                    cx.notify();
                });
            }
        }));
    }

    /// Select a row. Folder selections are recorded as navigation steps so the
    /// back/forward buttons can retrace them; file selections only repaint.
    fn select(&mut self, path: PathBuf, is_dir: bool, cx: &mut Context<Self>) {
        self.selected = Some(path.clone());
        self.hover_tile = None;
        if is_dir {
            // Only expansion changes the table contents. Selecting a file just
            // repaints a row and must not rebuild a million-node analysis.
            self.touch_view();
            if self.expanded.contains(&path) {
                self.expanded.remove(&path);
            } else {
                self.expanded.insert(path.clone());
            }
            self.treemap_parent = Some(path.clone());
            self.push_nav(path);
        }
        cx.notify();
    }

    /// Append a folder to the navigation history, dropping any forward entries.
    fn push_nav(&mut self, path: PathBuf) {
        if self.nav_history.get(self.nav_index) == Some(&path) {
            return;
        }
        self.nav_history.truncate(self.nav_index + 1);
        self.nav_history.push(path);
        self.nav_index = self.nav_history.len() - 1;
    }

    fn can_go_back(&self) -> bool {
        self.nav_index > 0
    }

    fn can_go_forward(&self) -> bool {
        self.nav_index + 1 < self.nav_history.len()
    }

    fn nav_back(&mut self, cx: &mut Context<Self>) {
        if !self.can_go_back() {
            return;
        }
        self.nav_index -= 1;
        self.apply_nav(cx);
    }

    fn nav_forward(&mut self, cx: &mut Context<Self>) {
        if !self.can_go_forward() {
            return;
        }
        self.nav_index += 1;
        self.apply_nav(cx);
    }

    /// Restore the visible state from the current history entry.
    fn apply_nav(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.nav_history.get(self.nav_index).cloned() else {
            return;
        };
        self.hover_tile = None;
        self.touch_view();
        self.selected = Some(path.clone());
        self.treemap_parent = if self.root_path.as_ref() == Some(&path) {
            None
        } else {
            Some(path)
        };
        cx.notify();
    }

    fn treemap_up(&mut self, cx: &mut Context<Self>) {
        self.hover_tile = None;
        let current = self.treemap_parent.clone().or_else(|| self.root_path.clone());
        if let Some(root) = &self.root
            && let Some(current) = current
        {
            let parent = find_parent(root, &current).filter(|parent| parent != &root.path);
            if let Some(parent) = parent {
                self.treemap_parent = if parent == root.path {
                    None
                } else {
                    Some(parent.clone())
                };
                // Walking up is navigation too, so back/forward stay in sync.
                if self.nav_history.get(self.nav_index) != Some(&parent) {
                    if let Some(index) = self.nav_history.iter().rposition(|p| *p == parent) {
                        self.nav_index = index;
                    } else {
                        self.push_nav(parent);
                    }
                }
            } else {
                self.treemap_parent = None;
            }
        }
        cx.notify();
    }

    /// Return the current view, rebuilding each half only when its own input
    /// changed. Clicking a file, for example, rebuilds nothing at all.
    fn build_view_data(&mut self) -> ViewData {
        let analysis_key = AnalysisKey {
            root_generation: self.root_generation,
            panel_tab: self.panel_tab,
            filter: self.filter.clone(),
            sort: self.sort,
            sort_desc: self.sort_desc,
            top_n: self.top_n,
            min_size_step: self.min_size_step,
            idle_day_step: self.idle_day_step,
            use_accessed: self.use_accessed,
            dist_mode: self.dist_mode,
            expansion: self.view_epoch,
        };
        let analysis = match &self.analysis_cache {
            Some((key, cached)) if *key == analysis_key => cached.clone(),
            _ => {
                let computed = self.compute_analysis();
                self.analysis_cache = Some((analysis_key, computed.clone()));
                computed
            }
        };

        let tiles_key = TilesKey {
            root_generation: self.root_generation,
            treemap_parent: self.treemap_parent.clone(),
        };
        let tiles = match &self.tiles_cache {
            Some((key, cached)) if *key == tiles_key => cached.clone(),
            _ => {
                let computed = self.compute_tiles();
                self.tiles_cache = Some((tiles_key, computed.clone()));
                computed
            }
        };

        ViewData { analysis, tiles }
    }

    fn compute_analysis(&self) -> AnalysisData {
        let Some(root) = &self.root else {
            return AnalysisData::Tree(Vec::new());
        };
        let total = root.size;

        match self.panel_tab {
            PanelTab::Tree => {
                let mut rows = Vec::new();
                if self.filter.trim().is_empty() {
                    self.append_rows(root, 0, total, &mut rows);
                    if rows.len() >= MAX_TREE_ROWS {
                        rows.push(Self::note_row(MAX_TREE_ROWS));
                    }
                } else {
                    let needle = self.filter.trim().to_lowercase();
                    let mut matches: Vec<&FsNode> = Vec::new();
                    collect_matches(root, &needle, &mut matches);
                    sort_nodes(&mut matches, self.sort, self.sort_desc);
                    let truncated = matches.len() > MAX_TREE_ROWS;
                    for node in matches.into_iter().take(MAX_TREE_ROWS) {
                        rows.push(Self::make_row(node, 0, total));
                    }
                    if truncated {
                        rows.push(Self::note_row(MAX_TREE_ROWS));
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
        }
    }

    fn compute_tiles(&self) -> Vec<(TreemapNodeInfo, Tile)> {
        let Some(root) = &self.root else {
            return Vec::new();
        };
        // Hierarchical lookup: O(depth × siblings), not a full-tree DFS.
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
        children.sort_by_key(|node| std::cmp::Reverse(node.size));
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
                share: percent(node.size, parent.size.max(1)),
                is_dir: node.is_dir,
                tone: size_tone(node.size, parent.size.max(1)),
            })
            .collect();

        tiles
            .into_iter()
            .filter_map(|tile| map.get(tile.key).cloned().map(|info| (info, tile)))
            .collect()
    }

    fn append_rows(&self, node: &FsNode, depth: usize, total: u64, out: &mut Vec<Row>) {
        if out.len() >= MAX_TREE_ROWS {
            return;
        }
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
            accessed: node.accessed,
            created: node.created,
            is_dir: node.is_dir,
            depth,
            expandable: node.is_dir && !node.children.is_empty(),
            ratio: percent(node.size, total),
            tone: size_tone(node.size, total.max(1)),
            failed: node.failed,
            note: false,
        }
    }

    fn note_row(shown: usize) -> Row {
        Row {
            path: PathBuf::new(),
            name: format!("… 仅显示前 {} 项，使用过滤或收起目录缩小范围", shown),
            size: 0,
            files: 0,
            modified: None,
            accessed: None,
            created: None,
            is_dir: false,
            depth: 0,
            expandable: false,
            ratio: 0.0,
            tone: 0.0,
            failed: false,
            note: true,
        }
    }
}

/// Compact value for the "文件类型" column. Directories get their own label;
/// files use the upper-case extension, or 文件 when there is none.
fn file_type_label(name: &str, is_dir: bool) -> String {
    if is_dir {
        return "文件夹".to_string();
    }
    match Path::new(name).extension().and_then(|ext| ext.to_str()) {
        Some(ext) if !ext.is_empty() => ext.to_ascii_uppercase(),
        _ => "文件".to_string(),
    }
}

/// Case-insensitive byte comparison without allocating two lowercase Strings
/// for every comparison (the old version did that O(n log n) times).
fn cmp_name(a: &str, b: &str) -> std::cmp::Ordering {
    let a = a.as_bytes();
    let b = b.as_bytes();
    for i in 0..a.len().min(b.len()) {
        let left = a[i].to_ascii_lowercase();
        let right = b[i].to_ascii_lowercase();
        if left != right {
            return left.cmp(&right);
        }
    }
    a.len().cmp(&b.len())
}

fn contains_name(name: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let name = name.as_bytes();
    let needle = needle.as_bytes();
    if needle.len() > name.len() {
        return false;
    }
    name.windows(needle.len())
        .any(|window| window.iter().zip(needle).all(|(a, b)| a.to_ascii_lowercase() == *b))
}

fn sort_nodes(nodes: &mut Vec<&FsNode>, key: SortKey, desc: bool) {
    nodes.sort_by(|a, b| {
        let order = match key {
            SortKey::Size => a.size.cmp(&b.size),
            SortKey::Name => cmp_name(&a.name, &b.name),
            SortKey::Files => a.files.cmp(&b.files),
            SortKey::Date => a.modified.cmp(&b.modified),
            SortKey::Created => a.created.cmp(&b.created),
            SortKey::Accessed => a.accessed.cmp(&b.accessed),
            SortKey::Type => {
                let ta = file_type_label(&a.name, a.is_dir);
                let tb = file_type_label(&b.name, b.is_dir);
                cmp_name(&ta, &tb)
            }
        };
        if desc {
            order.reverse()
        } else {
            order
        }
    });
}

fn collect_matches<'a>(node: &'a FsNode, needle: &str, out: &mut Vec<&'a FsNode>) {
    if contains_name(&node.name, needle) {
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

#[allow(clippy::too_many_arguments)]
fn csv_line(
    name: &str,
    path: &str,
    kind: &str,
    size: u64,
    ratio: f64,
    modified: Option<std::time::SystemTime>,
    accessed: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
) -> String {
    format!(
        "{},{},{},{},{},{:.2},{},{},{}\n",
        csv_field(name),
        csv_field(path),
        csv_field(kind),
        size,
        csv_field(&human_size(size)),
        ratio,
        csv_field(&short_date(modified)),
        csv_field(&short_date(accessed)),
        csv_field(&short_date(created))
    )
}

/// Pure CSV generation, safe to call from a background executor.
fn build_csv(
    root: Option<&FsNode>,
    tab: PanelTab,
    top_n: usize,
    old_filter: &OldFilter,
    dist_mode: DistMode,
) -> String {
    let mut out = String::from("\u{feff}");
    let total = root.map(|node| node.size).unwrap_or(0);
    match tab {
        PanelTab::Tree | PanelTab::TopFiles | PanelTab::OldFiles => {
            out.push_str("名称,路径,类型,大小(字节),大小,占比(%),修改日期,访问日期,创建日期\n");
            let entries: Vec<FileEntry> = match tab {
                PanelTab::TopFiles => root
                    .map(|node| top_files(node, top_n, total))
                    .unwrap_or_default(),
                PanelTab::OldFiles => root
                    .map(|node| old_files(node, old_filter, total, std::time::SystemTime::now()))
                    .unwrap_or_default(),
                _ => Vec::new(),
            };
            if tab == PanelTab::Tree {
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
                            node.created,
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
                        entry.created,
                    ));
                }
            }
        }
        PanelTab::Distribution => match dist_mode {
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

/// Build the shared right-click menu for a file or directory.
fn build_file_context_menu(
    menu: PopupMenu,
    weak: WeakEntity<TreeszApp>,
    path: PathBuf,
    is_dir: bool,
) -> PopupMenu {
    let open_path = path.clone();
    let locate_path = path.clone();
    let copy_path = path.to_string_lossy().into_owned();
    let props_path = path.clone();
    let props_weak = weak.clone();
    menu.item(
        PopupMenuItem::new(if is_dir { "打开文件夹" } else { "打开文件" })
            .icon(IconName::FolderOpen)
            .on_click(move |_, _, cx| cx.open_with_system(&open_path)),
    )
    .item(
        PopupMenuItem::new("打开文件位置")
            .icon(IconName::Folder)
            .on_click(move |_, _, cx| cx.reveal_path(&locate_path)),
    )
    .separator()
    .item(
        PopupMenuItem::new("复制路径")
            .icon(IconName::Copy)
            .on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(copy_path.clone()));
            }),
    )
    .item(
        PopupMenuItem::new("属性")
            .icon(IconName::Info)
            .on_click(move |_, _, cx| {
                let _ = props_weak.update(cx, |this, cx| {
                    this.properties_path = Some(props_path.clone());
                    cx.notify();
                });
            }),
    )
}

/// Right-click menu on a table header: toggle individual data columns.
fn build_column_menu(
    menu: PopupMenu,
    weak: WeakEntity<TreeszApp>,
    columns: &[ColumnId],
) -> PopupMenu {
    let mut menu = menu;
    for column in columns {
        let bit = 1u32 << (*column as u32);
        let checked = COLUMN_VISIBILITY.load(Ordering::Relaxed) & bit != 0;
        let weak = weak.clone();
        menu = menu.item(
            PopupMenuItem::new(column.label())
                .checked(checked)
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| this.toggle_column(bit, cx));
                }),
        );
    }
    menu
}

/// Locate a node by walking path components instead of depth-first searching
/// the entire tree. With millions of files this is the difference between
/// scanning every node and scanning only the siblings of each component.
fn find_node<'a>(node: &'a FsNode, path: &Path) -> Option<&'a FsNode> {
    if node.path == path {
        return Some(node);
    }
    let relative = path.strip_prefix(&node.path).ok()?;
    let mut current = node;
    for component in relative.components() {
        let name = component.as_os_str();
        current = current
            .children
            .iter()
            .find(|child| child.path.file_name() == Some(name))?;
    }
    Some(current)
}

fn find_parent(node: &FsNode, target: &Path) -> Option<PathBuf> {
    find_node(node, target)?;
    let parent = target.parent()?;
    if parent == node.path {
        return None;
    }
    find_node(node, parent).map(|parent| parent.path.clone())
}

impl Render for TreeszApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.build_view_data();
        let analysis = view.analysis;
        let tiles = view.tiles;
        let is_empty = self.root.is_none() && !self.scanning;

        // A hidden side must not leave a fixed-width empty slot, and hiding
        // both panels must still offer an obvious way back.
        let workspace_body = if self.show_list && self.show_chart {
            h_resizable("workspace")
                .with_state(&self.resize_state)
                .child(
                    resizable_panel()
                        .size(px(900.))
                        .size_range(px(260.)..px(2400.))
                        .visible(true)
                        .child(self.render_left_panel(analysis, cx)),
                )
                .child(
                    resizable_panel()
                        .size(px(400.))
                        .size_range(px(240.)..px(1200.))
                        .visible(true)
                        .child(self.render_chart_panel(&tiles, cx, true)),
                )
                .into_any_element()
        } else if self.show_list {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(self.render_left_panel(analysis, cx))
                .into_any_element()
        } else if self.show_chart {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(self.render_chart_panel(&tiles, cx, false))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .text_color(ink_soft())
                .child(Icon::new(IconName::PanelLeft).text_color(ink_faint()))
                .child(div().child("列表和图表都已隐藏"))
                .child(
                    Button::new("restore-list")
                        .ghost()
                        .icon(IconName::PanelLeft)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_list = true;
                            this.save_settings();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("restore-chart")
                        .ghost()
                        .icon(IconName::PanelRight)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_chart = true;
                            this.save_settings();
                            cx.notify();
                        })),
                )
                .into_any_element()
        };

        // `h_resizable` is `size_full()`, so inside this column it would claim
        // the whole window height and push the status bar out of view. Give it
        // a flex slot that can shrink instead.
        let workspace = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .child(workspace_body);

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(shell_bg())
            .text_color(ink())
            .text_xs()
            // Standard mouse side buttons navigate the folder history, like a
            // browser. Attached to the root so it works anywhere in the window.
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, _, cx| this.nav_back(cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, _, cx| this.nav_forward(cx)),
            )
            // ---------- custom title bar (Zed style) ----------
            .child(self.render_title_bar(cx))
            // ---------- compact info bar ----------
            .child(self.render_infobar())
            // ---------- workspace (resizable splitter between list and chart) ----------
            .child(workspace)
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
            .when_some(self.properties_path.clone(), |this, path| {
                this.child(self.render_properties(&path, cx))
            })
            .when_some(self.scan_error.clone(), |this, message| {
                this.child(self.render_scan_error(&message, cx))
            })
            .when(self.update_modal, |this| {
                this.when_some(self.update_check.as_ref(), |this, check| {
                    this.child(self.render_update_check(check, cx))
                })
            })
    }
}

impl TreeszApp {
    fn render_chart_panel(
        &self,
        tiles: &[(TreemapNodeInfo, Tile)],
        cx: &mut Context<Self>,
        show_border: bool,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .when(show_border, |this| this.border_l_1().border_color(line()))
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
                            .child(if self.palette == TreemapPalette::Deep {
                                "越深占用越大"
                            } else {
                                "越亮占用越大"
                            }),
                    )
                    .child(
                        // Compact icon button: the hover background stays inside
                        // the 28px header instead of overlapping its bottom rule.
                        div()
                            .id("treemap-up")
                            .w(px(20.))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_sm()
                            .cursor_pointer()
                            .text_color(ink_soft())
                            .hover(|style| style.bg(panel_alt()).text_color(accent()))
                            .child(Icon::new(IconName::ArrowLeft).xsmall())
                            .on_click(cx.listener(|this, _, _, cx| this.treemap_up(cx))),
                    ),
            )
            .child(
                div()
                    .id("treemap-canvas")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .p_2()
                    .overflow_hidden()
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        // Leaving the canvas drops a hint left behind by a tile
                        // that is no longer hovered.
                        if !*hovered && this.hover_tile.take().is_some() {
                            cx.notify();
                        }
                    }))
                    .children(
                        tiles
                            .iter()
                            .map(|(info, tile)| self.render_tile(info, *tile, cx))
                            .collect::<Vec<_>>(),
                    )
                    .children(
                        self.hover_tile
                            .as_ref()
                            .map(|hint| self.render_tile_hint(hint)),
                    ),
            )
            .child(self.render_legend(tiles))
    }

    /// A lightweight properties card shown when the context-menu "属性" item is used.
    fn render_properties(&self, path: &Path, cx: &mut Context<Self>) -> impl IntoElement {
        let node = self.root.as_ref().and_then(|root| find_node(root, path));
        let name = node
            .map(|n| n.name.clone())
            .unwrap_or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        let kind = if node.map(|n| n.is_dir).unwrap_or_else(|| path.is_dir()) {
            "文件夹"
        } else {
            "文件"
        };
        let size = node.map(|n| n.size).unwrap_or(0);
        let files = node.map(|n| n.files).unwrap_or(0);
        let dirs = node.map(|n| n.dirs).unwrap_or(0);
        let modified = node.and_then(|n| n.modified).or_else(|| std::fs::metadata(path).and_then(|m| m.modified()).ok());
        let accessed = node.and_then(|n| n.accessed).or_else(|| std::fs::symlink_metadata(path).and_then(|m| m.accessed()).ok());
        let created = node.and_then(|n| n.created).or_else(|| std::fs::metadata(path).and_then(|m| m.created()).ok());

        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_3()
                .py_1()
                .child(div().w(px(72.)).flex_shrink_0().text_color(ink_faint()).child(label))
                .child(div().min_w_0().truncate().text_color(ink()).child(value))
        };

        div()
            .absolute()
            .inset_0()
            .id("props-backdrop")
            .flex()
            .items_center()
            .justify_center()
            .bg(if is_dark_theme() {
                hsl(220.0, 0.08, 0.05, 0.65)
            } else {
                hsl(220.0, 0.12, 0.82, 0.45)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.properties_path = None;
                cx.notify();
            }))
            .child(
                div()
                    .id("props-card")
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .child(
                div()
                    .w(px(460.))
                    .max_h(px(520.))
                    .overflow_y_scrollbar()
                    .rounded_md()
                    .border_1()
                    .border_color(line())
                    .bg(panel_bg())
                    .p_4()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pb_3()
                            .border_b_1()
                            .border_color(line())
                            .child(Icon::new(IconName::Info).text_color(accent()))
                            .child(div().font_medium().text_color(ink()).child("属性"))
                            .child(div().flex_1())
                            .child(div().text_color(ink_faint()).child("点击空白处关闭")),
                    )
                    .child(row("名称", name))
                    .child(row("类型", kind.to_string()))
                    .child(row("大小", human_size(size)))
                    .when(node.map(|n| n.is_dir).unwrap_or(false), |this| {
                        this.child(row("包含", format!("{} 个文件 · {} 个文件夹", human_count(files), human_count(dirs))))
                    })
                    .child(row("完整路径", path.to_string_lossy().into_owned()))
                    .child(row("创建时间", short_date(created)))
                    .child(row("修改时间", short_date(modified)))
                    .child(row("访问时间", short_date(accessed)))
                    .child(
                        div()
                            .pt_3()
                            .flex()
                            .justify_end()
                            .child(
                                Button::new("props-copy")
                                    .ghost()
                                    .icon(IconName::Copy)
                                    .on_click(cx.listener({
                                        let path = path.to_path_buf();
                                        move |_, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                path.to_string_lossy().into_owned(),
                                            ));
                                        }
                                    })),
                            ),
                    ),
                ),
            )
    }

    /// Modal card telling the user why a scan could not be started.
    fn render_scan_error(&self, message: &str, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .absolute()
            .inset_0()
            .id("scan-error-backdrop")
            .flex()
            .items_center()
            .justify_center()
            .bg(if is_dark_theme() {
                hsl(220.0, 0.08, 0.05, 0.65)
            } else {
                hsl(220.0, 0.12, 0.82, 0.45)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.scan_error = None;
                cx.notify();
            }))
            .child(
                div()
                    .id("scan-error-card")
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .w(px(420.))
                    .rounded_md()
                    .border_1()
                    .border_color(line())
                    .bg(panel_bg())
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(IconName::CircleX)
                                    .text_color(hsl(4.0, 0.72, 0.55, 1.0)),
                            )
                            .child(
                                div()
                                    .font_medium()
                                    .text_color(ink())
                                    .child("无法开始扫描"),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_color(ink_soft())
                            .child(message.to_string()),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .child(
                                Button::new("scan-error-ok")
                                    .primary()
                                    .child("知道了")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.scan_error = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }

    /// Update modal, including the in-app zip download.
    fn render_update_check(&self, check: &UpdateCheck, cx: &mut Context<Self>) -> impl IntoElement {
        let (icon, title, default_body, close_label) = match check {
            UpdateCheck::Checking => (
                IconName::RefreshCw,
                "检查更新",
                "正在查询 GitHub Releases…".to_string(),
                None,
            ),
            UpdateCheck::UpToDate => (
                IconName::CircleCheck,
                "已是最新版本",
                format!("当前版本 v{}，没有可用的更新。", env!("CARGO_PKG_VERSION")),
                Some("关闭"),
            ),
            UpdateCheck::Available { version, .. } => (
                IconName::ArrowUp,
                "发现新版本",
                format!("新版本 v{} 已发布，可直接在应用内下载更新包。", version),
                Some("关闭"),
            ),
            UpdateCheck::Error(err) => (
                IconName::CircleX,
                "检查更新失败",
                err.clone(),
                Some("关闭"),
            ),
        };

        let body = if let Some(progress) = &self.download_progress {
            let done = progress.done.load(Ordering::Relaxed);
            let total = progress.total.load(Ordering::Relaxed);
            if total > 0 {
                format!("正在下载更新包… {:.0}%", done as f32 / total as f32 * 100.0)
            } else {
                format!("正在下载更新包… {}", human_size(done))
            }
        } else if let Some(path) = &self.downloaded_path {
            format!("更新包已保存：\n{}", path.display())
        } else {
            default_body
        };

        let can_download = matches!(check, UpdateCheck::Available { .. })
            && self.download_progress.is_none();
        let downloaded_path = self.downloaded_path.clone();

        div()
            .absolute()
            .inset_0()
            .id("update-check-backdrop")
            .flex()
            .items_center()
            .justify_center()
            .bg(if is_dark_theme() {
                hsl(220.0, 0.08, 0.05, 0.65)
            } else {
                hsl(220.0, 0.12, 0.82, 0.45)
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.update_modal = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("update-check-card")
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .w(px(420.))
                    .rounded_md()
                    .border_1()
                    .border_color(line())
                    .bg(panel_bg())
                    .p_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(icon).text_color(accent()))
                            .child(div().font_medium().text_color(ink()).child(title)),
                    )
                    .child(div().min_w_0().text_color(ink_soft()).child(body))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .when(can_download, |this| {
                                this.child(
                                    Button::new("download-update")
                                        .primary()
                                        .icon(IconName::ArrowDown)
                                        .child(if self.downloaded_path.is_some() {
                                            "重新下载"
                                        } else {
                                            "下载更新"
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.download_update(cx);
                                        })),
                                )
                            })
                            .when_some(downloaded_path, |this, path| {
                                this.child(
                                    Button::new("reveal-update")
                                        .ghost()
                                        .child("打开文件夹")
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            reveal_download(&path);
                                            cx.notify();
                                        })),
                                )
                            })
                            .when_some(close_label, |this, label| {
                                this.child(
                                    Button::new("update-check-ok")
                                        .ghost()
                                        .child(label)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.update_modal = false;
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // macOS traffic lights occupy the left edge of the titlebar; other
        // platforms use the compact padding from the original design.
        let titlebar_left_padding = if cfg!(target_os = "macos") {
            px(80.)
        } else {
            px(8.)
        };
        // Theme-aware hover/active colors. GPUI's `active()` is the pressed
        // state, so the three window buttons now behave like every other
        // control in both dark and light themes.
        let control_colors = |hue: f32, danger: bool| {
            if danger {
                if is_dark_theme() {
                    (
                        hsl(hue, 0.60, 0.36, 1.0),
                        hsl(hue, 0.66, 0.44, 1.0),
                        hsl(0.0, 0.0, 1.0, 0.96),
                    )
                } else {
                    (
                        hsl(hue, 0.72, 0.90, 1.0),
                        hsl(hue, 0.76, 0.82, 1.0),
                        hsl(hue, 0.80, 0.32, 1.0),
                    )
                }
            } else if is_dark_theme() {
                (
                    hsl(hue, 0.22, 0.24, 1.0),
                    hsl(hue, 0.26, 0.32, 1.0),
                    hsl(0.0, 0.0, 1.0, 0.94),
                )
            } else {
                (
                    hsl(hue, 0.16, 0.89, 1.0),
                    hsl(hue, 0.22, 0.80, 1.0),
                    ink(),
                )
            }
        };

        let control = |id: &'static str, icon: IconName, area: WindowControlArea, hue: f32| {
            let action = match area {
                WindowControlArea::Min => 0u8,
                WindowControlArea::Max => 1,
                WindowControlArea::Close => 2,
                _ => 3,
            };
            let danger = matches!(area, WindowControlArea::Close);
            let (hover_bg, active_bg, hover_fg) = control_colors(hue, danger);
            div()
                .id(id)
                .size(px(38.))
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                .text_color(ink_soft())
                .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
                .active(move |style| style.bg(active_bg).text_color(hover_fg))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    // Keep the titlebar drag handler from starting on a button.
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    match action {
                        0 => window.minimize_window(),
                        1 => toggle_window_zoom(window),
                        2 => window.remove_window(),
                        _ => {}
                    }
                })
                .child(Icon::new(icon).small())
        };

        div()
            .w_full()
            .h(px(38.))
            .flex()
            .items_center()
            .gap_2()
            .pl(titlebar_left_padding)
            .pr(px(8.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(line())
            .bg(panel_bg())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // 输入框、按钮等控件已经消费了这次按下，不要把它变成窗口拖拽。
                    if window.default_prevented() {
                        return;
                    }
                    // Standard titlebar behavior: a double click on empty space
                    // toggles maximize/restore, even over the theme/palette
                    // buttons that sit next to the search box.
                    if event.click_count == 2 {
                        #[cfg(target_os = "macos")]
                        window.titlebar_double_click();
                        #[cfg(not(target_os = "macos"))]
                        toggle_window_zoom(window);
                        return;
                    }
                    // 标题栏上的文字不应启动文本选择（否则会吞掉拖拽后的鼠标释放）。
                    GlobalState::suppress_text_selection(cx);
                    #[cfg(windows)]
                    {
                        let _ = this;
                        start_titlebar_drag(window);
                    }
                    #[cfg(not(windows))]
                    {
                        let _ = this;
                        window.start_window_move();
                    }
                }),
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
                    .icon(IconName::Play)
                    .when(self.scanning, |b| b.primary().loading(true))
                    .when(!self.scanning, |b| b.ghost())
                    .tooltip(if self.scanning { "正在扫描…" } else { "开始扫描" })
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
            .child({
                let weak = cx.weak_entity();
                Button::new("theme")
                    .ghost()
                    .icon(match self.theme_choice {
                        ThemeChoice::System => IconName::Palette,
                        ThemeChoice::Dark => IconName::Moon,
                        ThemeChoice::Light => IconName::Sun,
                    })
                    .tooltip(format!("主题：{}", self.theme_choice.label()))
                    .dropdown_menu(move |menu, _, _| {
                        let current = ThemeChoice::from_code(THEME_CHOICE.load(Ordering::Relaxed));
                        let mut menu = menu;
                        for (choice, label, icon) in [
                            (ThemeChoice::System, "跟随系统", IconName::Palette),
                            (ThemeChoice::Dark, "深色", IconName::Moon),
                            (ThemeChoice::Light, "浅色", IconName::Sun),
                        ] {
                            let weak = weak.clone();
                            menu = menu.item(
                                PopupMenuItem::new(label)
                                    .icon(icon)
                                    .checked(current == choice)
                                    .on_click(move |_, _, cx| {
                                        let _ = weak.update(cx, |this, cx| {
                                            this.set_theme(choice, cx)
                                        });
                                    }),
                            );
                        }
                        menu
                    })
            })
            .child({
                let weak = cx.weak_entity();
                Button::new("palette")
                    .ghost()
                    .icon(IconName::ChartPie)
                    .tooltip(format!("图形配色：{}", self.palette.label()))
                    .dropdown_menu(move |menu, _, _| {
                        let current = TreemapPalette::from_code(PALETTE.load(Ordering::Relaxed));
                        let mut menu = menu;
                        for choice in [TreemapPalette::Deep, TreemapPalette::Cool] {
                            let weak = weak.clone();
                            menu = menu.item(
                                PopupMenuItem::new(choice.label())
                                    .icon(IconName::ChartPie)
                                    .checked(current == choice)
                                    .on_click(move |_, _, cx| {
                                        let _ = weak.update(cx, |this, cx| {
                                            this.set_palette(choice, cx)
                                        });
                                    }),
                            );
                        }
                        menu
                    })
            })
            .child({
                let (icon, label, tooltip, highlight) = match self.update_check.as_ref() {
                    Some(UpdateCheck::Checking) => (
                        IconName::RefreshCw,
                        "检查中…".to_string(),
                        "正在检查更新…".to_string(),
                        false,
                    ),
                    Some(UpdateCheck::UpToDate) => (
                        IconName::CircleCheck,
                        "已是最新".to_string(),
                        "已是最新版本，点击重新检查".to_string(),
                        false,
                    ),
                    Some(UpdateCheck::Available { version, .. }) => (
                        IconName::ArrowUp,
                        format!("新版本 v{}", version),
                        format!("发现新版本 v{}，点击查看", version),
                        true,
                    ),
                    Some(UpdateCheck::Error(err)) => (
                        IconName::CircleX,
                        "检查失败".to_string(),
                        format!("检查更新失败：{}", err),
                        false,
                    ),
                    None => (
                        IconName::RefreshCw,
                        "检查更新".to_string(),
                        "检查更新".to_string(),
                        false,
                    ),
                };
                let mut button = Button::new("check-update").icon(icon).child(label).tooltip(tooltip);
                button = if highlight { button.primary() } else { button.ghost() };
                button.on_click(cx.listener(|this, _, _, cx| this.check_update(true, cx)))
            })
            .child(div().flex_1().window_control_area(WindowControlArea::Drag))
            .child(
                div().w(px(160.)).child(
                    Input::new(&self.filter_input)
                        .prefix(Icon::new(IconName::Search).xsmall())
                        .cleanable(true),
                ),
            )
            .child(
                Button::new("toggle-list")
                    .ghost()
                    .icon(IconName::PanelLeft)
                    .when(self.show_list, |b| b.primary())
                    .tooltip("显示/隐藏列表")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_list = !this.show_list;
                        this.save_settings();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("toggle-chart")
                    .ghost()
                    .icon(IconName::PanelRight)
                    .when(self.show_chart, |b| b.primary())
                    .tooltip("显示/隐藏图表")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_chart = !this.show_chart;
                        this.save_settings();
                        cx.notify();
                    })),
            )
            .when_some(self.update_check.as_ref(), |this, check| match check {
                UpdateCheck::Available { version, .. } => this.child(
                    Button::new("update-badge")
                        .primary()
                        .icon(IconName::ArrowUp)
                        .child(format!("新版本 v{}", version))
                        .tooltip("发现新版本，点击查看并下载")
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.update_modal = true;
                            cx.notify();
                        })),
                ),
                _ => this,
            })
            // macOS uses AppKit's native traffic lights; drawing our own
            // buttons as well would give the window two sets of controls.
            .when(!cfg!(target_os = "macos"), |this| {
                this.child(control(
                    "win-min",
                    IconName::WindowMinimize,
                    WindowControlArea::Min,
                    220.0,
                ))
                .child(control(
                    "win-max",
                    if self.config.window_maximized {
                        IconName::WindowRestore
                    } else {
                        IconName::WindowMaximize
                    },
                    WindowControlArea::Max,
                    248.0,
                ))
                .child(control(
                    "win-close",
                    IconName::WindowClose,
                    WindowControlArea::Close,
                    0.0,
                ))
            })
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
            .child(self.render_analysis_header(cx))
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
                    .hover(|style| style.bg(panel_alt()).text_color(ink()))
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

    /// Contextual controls for the active analysis tab. Every option is drawn
    /// as its own chip so both the current choice and the alternatives stay
    /// visible, instead of hiding them behind a cycling button.
    fn render_analysis_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Action codes: 0..=3 top-N, 10..=14 minimum size, 20..=24 idle days,
        // 30/31 time basis, 40/41 distribution mode.
        let chip = |id: (&'static str, usize), label: String, selected: bool, action: u16| {
            div()
                .id(id)
                .h(px(20.))
                .px_2()
                .rounded_sm()
                .flex()
                .flex_shrink_0()
                .items_center()
                .whitespace_nowrap()
                .cursor_pointer()
                .border_1()
                .border_color(if selected { accent_dim() } else { hsl(0.0, 0.0, 1.0, 0.0) })
                .bg(if selected { accent_dim() } else { panel_alt() })
                .text_color(if selected { accent() } else { ink_soft() })
                .hover(move |style| style.text_color(accent()))
                .child(label)
                .on_click(cx.listener(move |this: &mut Self, _, _, cx| {
                    match action {
                        0..=3 => this.top_n = TOP_N_STEPS[action as usize],
                        10..=14 => this.min_size_step = (action - 10) as usize,
                        20..=24 => this.idle_day_step = (action - 20) as usize,
                        30 => this.use_accessed = true,
                        31 => this.use_accessed = false,
                        40 => this.dist_mode = DistMode::Extension,
                        41 => this.dist_mode = DistMode::Age,
                        _ => {}
                    }
                    cx.notify();
                }))
                .into_any_element()
        };

        let row = || {
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(28.))
                .px_3()
                .flex_shrink_0()
                .overflow_hidden()
        };
        let label =
            |text: &'static str| div().flex_shrink_0().text_color(ink_faint()).child(text);

        match self.panel_tab {
            PanelTab::Tree => row()
                .border_b_1()
                .border_color(line())
                .child(
                    div()
                        .truncate()
                        .text_color(ink_faint())
                        .child("点击列标题排序 · 标题栏过滤框按名称检索"),
                )
                .into_any_element(),
            PanelTab::TopFiles => row()
                .border_b_1()
                .border_color(line())
                .child(label("数量"))
                .children(TOP_N_STEPS.iter().enumerate().map(|(index, n)| {
                    chip(("top-n", index), n.to_string(), self.top_n == *n, index as u16)
                }))
                .child(div().flex_1())
                .child(
                    div()
                        .truncate()
                        .text_color(ink_faint())
                        .child("按文件大小降序"),
                )
                .into_any_element(),
            PanelTab::OldFiles => {
                let (with_atime, total) = self.atime_coverage;
                let hint = if total > 0 && with_atime * 2 < total {
                    "访问时间可能不可靠，建议改用修改时间"
                } else {
                    ""
                };
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(line())
                    .child(
                        row()
                            .child(label("文件 ≥"))
                            .children(MIN_SIZE_STEPS_MB.iter().enumerate().map(|(index, mb)| {
                                let text = if *mb >= 1024 {
                                    format!("{} GB", mb / 1024)
                                } else {
                                    format!("{} MB", mb)
                                };
                                chip(
                                    ("min-size", index),
                                    text,
                                    self.min_size_step == index,
                                    (10 + index) as u16,
                                )
                            }))
                            .child(label("闲置 ≥"))
                            .children(IDLE_DAY_STEPS.iter().enumerate().map(|(index, days)| {
                                chip(
                                    ("idle-days", index),
                                    format!("{} 天", days),
                                    self.idle_day_step == index,
                                    (20 + index) as u16,
                                )
                            })),
                    )
                    .child(
                        row()
                            .child(label("时间基准"))
                            .child(chip(
                                ("basis-accessed", 0),
                                "访问时间".to_string(),
                                self.use_accessed,
                                30,
                            ))
                            .child(chip(
                                ("basis-modified", 0),
                                "修改时间".to_string(),
                                !self.use_accessed,
                                31,
                            ))
                            .child(div().flex_1())
                            .child(div().truncate().text_color(accent()).child(hint)),
                    )
                    .into_any_element()
            }
            PanelTab::Distribution => row()
                .border_b_1()
                .border_color(line())
                .child(label("维度"))
                .child(chip(
                    ("dist-extension", 0),
                    "按文件类型".to_string(),
                    self.dist_mode == DistMode::Extension,
                    40,
                ))
                .child(chip(
                    ("dist-age", 0),
                    "按文件年龄".to_string(),
                    self.dist_mode == DistMode::Age,
                    41,
                ))
                .child(div().flex_1())
                .child(div().truncate().text_color(ink_faint()).child("按占用空间排序"))
                .into_any_element(),
        }
    }

    fn col_width(&self, column: ColumnId) -> f32 {
        match column {
            ColumnId::Size => self.config.col_size,
            ColumnId::Ratio => self.config.col_ratio,
            ColumnId::Count => self.config.col_count,
            ColumnId::Date => self.config.col_date,
            ColumnId::Type => self.config.col_type,
            ColumnId::Created => self.config.col_created,
            ColumnId::Accessed => self.config.col_accessed,
        }
    }

    /// Draggable strip at the right edge of a column header.
    fn col_grip(&self, column: ColumnId, cx: &mut Context<Self>) -> AnyElement {
        let start_width = self.col_width(column);
        let weak = cx.weak_entity();
        div()
            .id(("column-grip", column as usize))
            .w(px(COL_GRIP))
            .h_full()
            .flex_shrink_0()
            .cursor_col_resize()
            .hover(|style| style.bg(accent()))
            .on_drag(
                ColumnDrag {
                    column,
                    start_width,
                    grab_offset: std::cell::Cell::new(0.0),
                    start_left: std::cell::Cell::new(0.0),
                    weak,
                },
                |drag, offset, window, cx| {
                    let cursor_x: f32 = window.mouse_position().x.into();
                    let offset_x: f32 = offset.x.into();
                    drag.grab_offset.set(offset_x);
                    drag.start_left.set(cursor_x - offset_x);
                    cx.new(|_| ColumnDragGhost)
                },
            )
            .on_drag_move(move |event: &DragMoveEvent<ColumnDrag>, _, cx| {
                let drag = event.drag(cx);
                // All grips share one drag type; only the owning grip reacts.
                if drag.column != column {
                    return;
                }
                let range = drag.column.bounds();
                let cursor_x: f32 = event.event.position.x.into();
                let delta = cursor_x - drag.start_left.get() - drag.grab_offset.get();
                let width = (drag.start_width + delta).clamp(range.start, range.end);
                let weak = drag.weak.clone();
                let column = drag.column;
                let _ = weak.update(cx, move |this, cx| {
                    this.set_column_width(column, width);
                    cx.notify();
                });
            })
            .into_any_element()
    }

    /// Column header. Right-clicking it opens the per-table column picker.
    fn render_analysis_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let all = ColumnId::all();
        let file_cols = [
            ColumnId::Size,
            ColumnId::Ratio,
            ColumnId::Date,
            ColumnId::Type,
            ColumnId::Created,
            ColumnId::Accessed,
        ];
        let dist_cols = [ColumnId::Count, ColumnId::Size, ColumnId::Ratio];
        let columns: Vec<ColumnId> = match self.panel_tab {
            PanelTab::Tree => &all[..],
            PanelTab::TopFiles | PanelTab::OldFiles => &file_cols[..],
            PanelTab::Distribution => &dist_cols[..],
        }
        .to_vec();
        let weak = cx.weak_entity();

        let mut cells = Vec::new();
        match self.panel_tab {
            PanelTab::Tree => {
                cells.push(self.header_cell(ColumnId::Size, "大小", true, cx));
                cells.push(self.header_cell(ColumnId::Ratio, "占比", false, cx));
                cells.push(self.header_cell(ColumnId::Count, "文件", true, cx));
                cells.push(self.header_cell(ColumnId::Date, "修改日期", true, cx));
                cells.push(self.header_cell(ColumnId::Type, "类型", false, cx));
                cells.push(self.header_cell(ColumnId::Created, "创建日期", true, cx));
                cells.push(self.header_cell(ColumnId::Accessed, "最后访问", true, cx));
            }
            PanelTab::TopFiles | PanelTab::OldFiles => {
                let date_label = if self.panel_tab == PanelTab::TopFiles {
                    "修改日期"
                } else {
                    "闲置 / 日期"
                };
                cells.push(self.header_cell(ColumnId::Size, "大小", true, cx));
                cells.push(self.header_cell(ColumnId::Ratio, "占比", false, cx));
                cells.push(self.header_cell(ColumnId::Date, date_label, true, cx));
                cells.push(self.header_cell(ColumnId::Type, "类型", false, cx));
                cells.push(self.header_cell(ColumnId::Created, "创建日期", true, cx));
                cells.push(self.header_cell(ColumnId::Accessed, "最后访问", true, cx));
            }
            PanelTab::Distribution => {
                cells.push(self.header_cell(ColumnId::Count, "文件数", true, cx));
                cells.push(self.header_cell(ColumnId::Size, "占用", true, cx));
                cells.push(self.header_cell(ColumnId::Ratio, "占比", false, cx));
            }
        }

        let first = match self.panel_tab {
            PanelTab::Tree => "名称",
            PanelTab::TopFiles | PanelTab::OldFiles => "文件",
            PanelTab::Distribution => {
                if self.dist_mode == DistMode::Extension {
                    "类型"
                } else {
                    "时间段"
                }
            }
        };
        // The leading name/type column sorts too on the tree & file tables.
        let sortable_first = self.panel_tab != PanelTab::Distribution;
        let name_active = sortable_first && self.sort == SortKey::Name;
        let name_arrow = if name_active {
            if self.sort_desc { " ↓" } else { " ↑" }
        } else {
            ""
        };
        let first_cell = div()
            .id("sort-header-name")
            .flex_1()
            .min_w_0()
            .pl_3()
            .truncate()
            .when(sortable_first, |this| {
                this.cursor_pointer()
                    .text_color(if name_active { accent() } else { ink_faint() })
                    .hover(|style| style.text_color(accent()))
                    .on_click(cx.listener(|this, _, _, cx| this.set_sort(SortKey::Name, cx)))
            })
            .child(format!("{}{}", first, name_arrow));

        div()
            .id("analysis-header")
            .flex()
            .items_center()
            .h(px(24.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(line())
            .bg(shell_bg())
            .text_color(ink_faint())
            .context_menu(move |menu, _, _| {
                build_column_menu(menu, weak.clone(), &columns)
            })
            .child(first_cell)
            .children(self.header_cells(cells, cx))
            .into_any_element()
    }

    fn render_file_row(&self, entry: &FileEntry, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let path = entry.path.clone();
        let tint = tone_color(entry.tone, 0.62);
        // `idle_days` is computed by `old_files()` alongside the filter, so
        // rendering a row never walks the tree again.
        let trailing = if self.panel_tab == PanelTab::OldFiles {
            format!("{} 天 · {}", entry.idle_days, short_date(entry.modified))
        } else {
            short_date(entry.modified)
        };

        let weak = cx.weak_entity();
        let menu_path = entry.path.clone();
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
            .context_menu(move |menu, _, _| {
                build_file_context_menu(menu, weak.clone(), menu_path.clone(), false)
            })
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
            .children(self.col_cells(vec![
                self.text_cell(ColumnId::Size, human_size(entry.size), true, true, ink()),
                self.ratio_cell(ColumnId::Ratio, entry.ratio, tint),
                self.text_cell(ColumnId::Date, trailing, true, false, ink_faint()),
                self.text_cell(
                    ColumnId::Type,
                    file_type_label(&entry.name, false),
                    false,
                    false,
                    ink_soft(),
                ),
                self.text_cell(
                    ColumnId::Created,
                    short_date(entry.created),
                    true,
                    false,
                    ink_faint(),
                ),
                self.text_cell(
                    ColumnId::Accessed,
                    short_date(entry.accessed),
                    true,
                    false,
                    ink_faint(),
                ),
            ]))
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
            .children(self.col_cells(vec![
                self.text_cell(
                    ColumnId::Count,
                    human_count(stat.files),
                    true,
                    false,
                    ink_soft(),
                ),
                self.text_cell(
                    ColumnId::Size,
                    human_size(stat.bytes),
                    true,
                    true,
                    ink(),
                ),
                self.ratio_cell(ColumnId::Ratio, stat.ratio, tint),
            ]))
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
            .children(self.col_cells(vec![
                self.text_cell(
                    ColumnId::Count,
                    human_count(bucket.files),
                    true,
                    false,
                    ink_soft(),
                ),
                self.text_cell(
                    ColumnId::Size,
                    human_size(bucket.bytes),
                    true,
                    true,
                    ink(),
                ),
                self.ratio_cell(ColumnId::Ratio, bucket.ratio, tint),
            ]))
            .into_any_element()
    }

    fn render_row(&self, row: &Row, index: usize, cx: &mut Context<Self>) -> AnyElement {
        if row.note {
            return div()
                .id(("treesz-note", index))
                .h(px(ROW_HEIGHT))
                .flex()
                .items_center()
                .px_3()
                .text_color(ink_faint())
                .child(row.name.clone())
                .into_any_element();
        }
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
        let weak = cx.weak_entity();
        let menu_path = row.path.clone();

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
            .context_menu(move |menu, _, _| {
                build_file_context_menu(menu, weak.clone(), menu_path.clone(), is_dir)
            })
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
                    .text_color(ink())
                    .child(row.name.clone()),
            )
            .children(self.col_cells(vec![
                self.text_cell(ColumnId::Size, human_size(row.size), true, true, ink()),
                self.ratio_cell(ColumnId::Ratio, row.ratio, tint),
                self.text_cell(
                    ColumnId::Count,
                    if row.is_dir {
                        human_count(row.files)
                    } else {
                        "—".to_string()
                    },
                    true,
                    false,
                    ink_soft(),
                ),
                self.text_cell(
                    ColumnId::Date,
                    short_date(row.modified),
                    true,
                    false,
                    ink_faint(),
                ),
                self.text_cell(
                    ColumnId::Type,
                    file_type_label(&row.name, row.is_dir),
                    false,
                    false,
                    ink_soft(),
                ),
                self.text_cell(
                    ColumnId::Created,
                    short_date(row.created),
                    true,
                    false,
                    ink_faint(),
                ),
                self.text_cell(
                    ColumnId::Accessed,
                    short_date(row.accessed),
                    true,
                    false,
                    ink_faint(),
                ),
            ]))
            .into_any_element()
    }

    fn render_tile(
        &self,
        info: &TreemapNodeInfo,
        tile: Tile,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = info.tone.clamp(0.0, 1.0);
        let base_light = 0.30 + 0.18 * t;
        let tint = tone_color(info.tone, base_light);
        let effective_light = tone_lightness(info.tone, base_light);
        let (hover_tint, border_tint) = if deep_palette() {
            let hue = 250.0 - 75.0 * t;
            let sat = 0.52 + 0.28 * t;
            (
                hsl(hue, sat, (effective_light + 0.09).min(1.0), 1.0),
                hsl(hue, sat, (effective_light - 0.07).max(0.0), 1.0),
            )
        } else {
            (
                tone_color(info.tone, 0.40 + 0.18 * t),
                tone_color(info.tone, 0.46 + 0.16 * t),
            )
        };
        let path = info.path.clone();
        let is_dir = info.is_dir;
        let weak = cx.weak_entity();
        let menu_path = info.path.clone();
        let label = if tile.w > 0.12 && tile.h > 0.11 {
            info.name.clone()
        } else {
            String::new()
        };
        // Too small for its own label: expose the same information on hover.
        let hint = label.is_empty().then(|| TileHint {
            path: info.path.clone(),
            name: info.name.clone(),
            size: info.size,
            share: info.share,
            is_dir: info.is_dir,
            rect: (tile.x as f32, tile.y as f32, tile.w as f32, tile.h as f32),
        });
        let hint_path = info.path.clone();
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
            .on_hover(cx.listener(move |this, hovered, _, cx| {
                if *hovered {
                    if let Some(hint) = &hint
                        && this.hover_tile.as_ref().map(|shown| &shown.path) != Some(&hint.path)
                    {
                        this.hover_tile = Some(hint.clone());
                        cx.notify();
                    }
                } else if this.hover_tile.as_ref().map(|shown| &shown.path) == Some(&hint_path) {
                    this.hover_tile = None;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(path.clone());
                this.hover_tile = None;
                if is_dir {
                    this.touch_view();
                    this.treemap_parent = Some(path.clone());
                    this.expanded.insert(path.clone());
                    this.push_nav(path.clone());
                }
                cx.notify();
            }))
            .context_menu(move |menu, _, _| {
                build_file_context_menu(menu, weak.clone(), menu_path.clone(), is_dir)
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .p_2()
                    .gap_1()
                    .text_color(tile_text_color(effective_light))
                    .child(div().truncate().text_xs().font_medium().child(label))
                    .child(div().truncate().text_xs().child(detail)),
            )
            .into_any_element()
    }

    /// Hover card for a tile whose label does not fit. Kept inside the canvas
    /// by clamping to a percentage range instead of pixel math, so it also
    /// works when the chart panel is dragged narrow.
    fn render_tile_hint(&self, hint: &TileHint) -> AnyElement {
        let (x, y, _w, h) = hint.rect;
        let left = x.clamp(0.0, 0.58);
        let mut card = div()
            .absolute()
            .w(relative(0.42))
            .max_w(px(230.))
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(line())
            .bg(panel_alt())
            .text_xs()
            .child(
                div()
                    .truncate()
                    .font_medium()
                    .text_color(ink())
                    .child(hint.name.clone()),
            )
            .child(
                div()
                    .pt_1()
                    .truncate()
                    .text_color(ink_soft())
                    .child(format!(
                        "{} · {} · 占 {:.1}%",
                        if hint.is_dir { "文件夹" } else { "文件" },
                        human_size(hint.size),
                        hint.share
                    )),
            );
        card = card.left(relative(left));
        card = if y + h < 0.8 {
            card.top(relative(y + h))
        } else {
            card.bottom(px(6.))
        };
        card.into_any_element()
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

fn deep_palette() -> bool {
    PALETTE.load(Ordering::Relaxed) == TreemapPalette::Deep.to_code()
}

/// Effective lightness for the current palette. `requested` is the original
/// Cool-palette value; Deep overrides it so that larger items are darker.
fn tone_lightness(tone: f32, requested: f32) -> f32 {
    let t = tone.clamp(0.0, 1.0);
    if deep_palette() {
        (0.74 - 0.42 * t).clamp(0.28, 0.78)
    } else {
        requested
    }
}

/// Color scale for files/directories. Cool keeps the original blue→cyan
/// palette (brighter = larger); Deep keeps the same hue family but makes
/// larger items progressively darker.
fn tone_color(tone: f32, lightness: f32) -> Hsla {
    let t = tone.clamp(0.0, 1.0);
    if deep_palette() {
        hsl(250.0 - 75.0 * t, 0.52 + 0.28 * t, tone_lightness(t, lightness), 1.0)
    } else {
        hsl(255.0 - 90.0 * t, 0.48 + 0.30 * t, lightness, 1.0)
    }
}

/// Text drawn on a treemap tile must contrast with the tile's own lightness.
fn tile_text_color(background_lightness: f32) -> Hsla {
    let threshold = if is_dark_theme() { 0.58 } else { 0.68 };
    if background_lightness < threshold {
        hsl(0.0, 0.0, 1.0, 0.96)
    } else {
        hsl(220.0, 0.24, 0.12, 0.96)
    }
}

#[inline]
fn is_dark_theme() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

/// Downloads folder used by the in-app updater, with a safe fallback.
fn download_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let downloads = base.join("Downloads");
    if std::fs::create_dir_all(&downloads).is_ok() {
        downloads
    } else {
        base
    }
}

/// Fetch a release zip into Downloads, reporting byte progress via `progress`.
/// Writes to a `.part` file first so a failed download never looks complete.
fn download_release_to_disk(
    version: &str,
    asset_name: &str,
    url: &str,
    progress: &DownloadProgress,
) -> Result<PathBuf, String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("treesz/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|err| format!("无法创建下载客户端：{}", err))?;
    let mut response = client
        .get(url)
        .send()
        .map_err(|err| format!("下载失败：{}", err))?;
    if !response.status().is_success() {
        return Err(format!("下载失败：HTTP {}", response.status()));
    }
    progress
        .total
        .store(response.content_length().unwrap_or(0), Ordering::Relaxed);

    let dir = download_dir();
    let file_name = safe_asset_filename(asset_name, version);
    let dest = dir.join(&file_name);
    let temp = dir.join(format!("{file_name}.part"));
    let mut file = std::fs::File::create(&temp)
        .map_err(|err| format!("无法创建下载文件：{}", err))?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|err| format!("下载中断：{}", err))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read])
            .map_err(|err| format!("写入下载文件失败：{}", err))?;
        progress.done.fetch_add(read as u64, Ordering::Relaxed);
    }
    file.flush().map_err(|err| format!("写入下载文件失败：{}", err))?;
    drop(file);
    if dest.exists() {
        let _ = std::fs::remove_file(&dest);
    }
    std::fs::rename(&temp, &dest).map_err(|err| format!("保存下载文件失败：{}", err))?;
    Ok(dest)
}

/// Open the folder containing a downloaded update package.
fn reveal_download(path: &Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = path;
    }
}

/// GitHub Releases API fields we care about.
#[derive(serde::Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// Release zip suffix for the platform the binary was built for.
fn release_asset_suffix() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-arm64.zip"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x64.zip"
    }
    #[cfg(all(windows, target_arch = "aarch64"))]
    {
        "windows-arm64.zip"
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        "windows-x64.zip"
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        "portable.zip"
    }
    #[cfg(all(windows, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
    {
        "windows-portable.zip"
    }
}

/// Pick the asset matching this OS and CPU, falling back to any zip so an
/// older release without platform-specific packages still works.
fn pick_release_asset(assets: &[GithubAsset]) -> Option<&GithubAsset> {
    assets
        .iter()
        .find(|asset| asset.name.ends_with(release_asset_suffix()))
        .or_else(|| assets.iter().find(|asset| asset.name.ends_with(".zip")))
}

/// Keep only a plain zip filename from the release API before writing to disk.
fn safe_asset_filename(asset_name: &str, version: &str) -> String {
    Path::new(asset_name)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".zip"))
        .unwrap_or_else(|| format!("treesz-v{}-{}", version, release_asset_suffix()))
}

#[derive(serde::Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

/// Compare two `vX.Y.Z`-style versions numerically. Returns true when
/// `latest` is newer than `current`.
fn version_is_newer(latest: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .trim_start_matches(['v', 'V'])
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    };
    let latest = parse(latest);
    let current = parse(current);
    for i in 0..latest.len().max(current.len()) {
        let a = *latest.get(i).unwrap_or(&0);
        let b = *current.get(i).unwrap_or(&0);
        if a != b {
            return a > b;
        }
    }
    false
}

/// Fetch the latest stable release from GitHub and compare with the running
/// version. Runs on a background thread (blocking HTTP) so the UI never stalls.
fn check_latest_release(current: &str) -> UpdateCheck {
    const API: &str = "https://api.github.com/repos/qalong/treesz/releases/latest";
    let client = match reqwest::blocking::Client::builder()
        .user_agent(concat!("treesz/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(10))
        .build()
    {
        Ok(client) => client,
        Err(err) => return UpdateCheck::Error(format!("无法创建网络客户端：{}", err)),
    };

    let response = match client.get(API).send() {
        Ok(response) => response,
        Err(err) => return UpdateCheck::Error(format!("网络请求失败：{}", err)),
    };
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        // No published release yet — the repo exists but nothing to update to.
        return UpdateCheck::UpToDate;
    }
    if !response.status().is_success() {
        return UpdateCheck::Error(format!("GitHub 返回状态 {}；稍后再试（API 限流？）", response.status()));
    }
    let release: GithubRelease = match response.json() {
        Ok(release) => release,
        Err(err) => return UpdateCheck::Error(format!("解析发布信息失败：{}", err)),
    };
    if release.draft || release.prerelease {
        return UpdateCheck::UpToDate;
    }
    if version_is_newer(&release.tag_name, current) {
        let asset = pick_release_asset(&release.assets);
        UpdateCheck::Available {
            version: release.tag_name.trim_start_matches('v').to_string(),
            download_url: asset.map(|asset| asset.browser_download_url.clone()).unwrap_or_default(),
            asset_name: asset.map(|asset| asset.name.clone()).unwrap_or_default(),
        }
    } else {
        UpdateCheck::UpToDate
    }
}

fn accent() -> Hsla {
    if is_dark_theme() {
        hsl(248.0, 0.80, 0.72, 1.0)
    } else {
        hsl(248.0, 0.70, 0.48, 1.0)
    }
}

fn accent_dim() -> Hsla {
    if is_dark_theme() {
        hsl(248.0, 0.42, 0.26, 1.0)
    } else {
        hsl(248.0, 0.30, 0.90, 1.0)
    }
}

fn shell_bg() -> Hsla {
    if is_dark_theme() {
        hsl(220.0, 0.08, 0.09, 1.0)
    } else {
        hsl(220.0, 0.14, 0.96, 1.0)
    }
}

fn panel_bg() -> Hsla {
    if is_dark_theme() {
        hsl(220.0, 0.07, 0.12, 1.0)
    } else {
        hsl(220.0, 0.12, 0.99, 1.0)
    }
}

fn panel_alt() -> Hsla {
    if is_dark_theme() {
        hsl(220.0, 0.07, 0.16, 1.0)
    } else {
        hsl(220.0, 0.12, 0.93, 1.0)
    }
}

fn line() -> Hsla {
    if is_dark_theme() {
        hsl(220.0, 0.06, 0.22, 1.0)
    } else {
        hsl(220.0, 0.12, 0.84, 1.0)
    }
}

fn ink() -> Hsla {
    if is_dark_theme() {
        hsl(220.0, 0.10, 0.90, 1.0)
    } else {
        hsl(220.0, 0.16, 0.14, 1.0)
    }
}

fn ink_soft() -> Hsla {
    if is_dark_theme() {
        hsl(220.0, 0.06, 0.62, 1.0)
    } else {
        hsl(220.0, 0.10, 0.36, 1.0)
    }
}

fn ink_faint() -> Hsla {
    if is_dark_theme() {
        hsl(220.0, 0.05, 0.44, 1.0)
    } else {
        hsl(220.0, 0.08, 0.52, 1.0)
    }
}

// gpui-fast 0.1.19 里 WindowControlArea::Drag 的 hitbox 没有进入快速合成路径的
// hit test，Windows 永远不会把标题栏识别为 HTCAPTION，系统原生拖动因此失效。
// 改为在鼠标按下后启动后台线程轮询鼠标并直接 SetWindowPos 移动窗口，
// 不依赖 DefWindowProc / 模态循环，也不受 GPUI 消息循环影响。
#[cfg(windows)]
mod win32 {
    #[derive(Clone, Copy)]
    #[repr(C)]
    pub struct Point {
        pub x: i32,
        pub y: i32,
    }
    #[derive(Clone, Copy)]
    #[repr(C)]
    pub struct Rect {
        pub left: i32,
        pub top: i32,
        pub right: i32,
        pub bottom: i32,
    }
    unsafe extern "system" {
        pub fn GetCursorPos(point: *mut Point) -> i32;
        pub fn GetWindowRect(hwnd: *mut std::ffi::c_void, rect: *mut Rect) -> i32;
        pub fn GetAsyncKeyState(key: i32) -> i16;
        pub fn IsZoomed(hwnd: *mut std::ffi::c_void) -> i32;
        pub fn ShowWindow(hwnd: *mut std::ffi::c_void, cmd: i32) -> i32;
        pub fn ShowWindowAsync(hwnd: *mut std::ffi::c_void, cmd: i32) -> i32;
        pub fn SetWindowPos(
            hwnd: *mut std::ffi::c_void,
            after: *mut std::ffi::c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        pub fn Sleep(ms: u32);
    }
    pub const VK_LBUTTON: i32 = 0x01;
    pub const SW_RESTORE: i32 = 9;
    pub const SW_MAXIMIZE: i32 = 3;
    pub const SWP_NOSIZE: u32 = 0x0001;
    pub const SWP_NOZORDER: u32 = 0x0004;
    pub const SWP_NOACTIVATE: u32 = 0x0010;
}

#[cfg(windows)]
static DRAGGING: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
fn window_hwnd(window: &mut Window) -> Option<*mut std::ffi::c_void> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return None;
    };
    Some(win.hwnd.get() as *mut std::ffi::c_void)
}

/// `zoom_window()` in GPUI only issues SW_MAXIMIZE, so it can never restore a
/// maximized window. Toggle explicitly via Win32, matching native behavior.
#[cfg(windows)]
fn toggle_window_zoom(window: &mut Window) {
    if let Some(hwnd) = window_hwnd(window) {
        unsafe {
            let restore = win32::IsZoomed(hwnd) != 0;
            win32::ShowWindowAsync(hwnd, if restore { win32::SW_RESTORE } else { win32::SW_MAXIMIZE });
        }
    }
}

#[cfg(not(windows))]
fn toggle_window_zoom(window: &mut Window) {
    window.zoom_window();
}

/// Begin a Win32 titlebar drag.
///
/// A plain click must NOT change the window state: restoring a maximized
/// window is deferred until the cursor actually moves, so clicking the
/// titlebar no longer un-maximizes it. The maximized state is synced back to
/// the app automatically by `observe_window_bounds` when the restore happens.
#[cfg(windows)]
fn start_titlebar_drag(window: &mut Window) {
    use win32::*;

    // Ignore repeated mouse-downs while a drag thread is already polling.
    if DRAGGING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let Some(hwnd) = window_hwnd(window) else {
        DRAGGING.store(false, Ordering::Release);
        return;
    };

    unsafe {
        let mut cursor = Point { x: 0, y: 0 };
        if GetCursorPos(&mut cursor) == 0 {
            DRAGGING.store(false, Ordering::Release);
            return;
        }
        let start_cursor = (cursor.x, cursor.y);
        let hwnd_value = hwnd as isize;
        std::thread::spawn(move || {
            let hwnd = hwnd_value as *mut std::ffi::c_void;
            let mut start_window = (0, 0);
            let mut restored = false;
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

                if !restored {
                    // First real movement: now (and only now) restore a
                    // maximized window and anchor its restored position under
                    // the cursor, preserving the click point on the titlebar.
                    restored = true;
                    let mut rect = Rect {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    };
                    if GetWindowRect(hwnd, &mut rect) == 0 {
                        break;
                    }
                    if IsZoomed(hwnd) != 0 {
                        let old_rect = rect;
                        ShowWindow(hwnd, SW_RESTORE);
                        if GetWindowRect(hwnd, &mut rect) == 0 {
                            break;
                        }
                        let rel_x = (start_cursor.0 - old_rect.left)
                            .clamp(0, rect.right - rect.left);
                        let rel_y = (start_cursor.1 - old_rect.top)
                            .clamp(0, rect.bottom - rect.top);
                        start_window = (start_cursor.0 - rel_x, start_cursor.1 - rel_y);
                    } else {
                        start_window = (rect.left, rect.top);
                    }
                }

                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    start_window.0 + dx,
                    start_window.1 + dy,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            DRAGGING.store(false, Ordering::Release);
        });
    }
}

fn main() {
    logging::init();
    logging::info(format!("启动 TreeSZ v{}", env!("CARGO_PKG_VERSION")));
    application()
        // On macOS GPUI keeps the process alive after the last window closes.
        // TreeSZ is a single-window app, so closing it should quit the app.
        .with_quit_mode(QuitMode::LastWindowClosed)
        .with_assets(assets::Assets)
        .run(|cx| {
            init(cx);
            let config = Config::load();
            let saved_bounds = Bounds {
                origin: point(px(config.window_x), px(config.window_y)),
                size: size(px(config.window_w), px(config.window_h)),
            };
            // macOS has no persisted "zoomed" bounds; restore via zoom after
            // the window exists. Windows keeps its native maximized state.
            #[cfg(target_os = "macos")]
            let window_bounds = WindowBounds::Windowed(saved_bounds);
            #[cfg(not(target_os = "macos"))]
            let window_bounds = if config.window_maximized {
                WindowBounds::Maximized(saved_bounds)
            } else {
                WindowBounds::Windowed(saved_bounds)
            };
            let restore_maximized = config.window_maximized;
            // Keep AppKit's standard red/yellow/green buttons on macOS.
            #[cfg(target_os = "macos")]
            let traffic_light_position = Some(point(px(9.), px(9.)));
            #[cfg(not(target_os = "macos"))]
            let traffic_light_position = None;
            let mut options = WindowOptions {
                window_bounds: Some(window_bounds),
                titlebar: Some(TitlebarOptions {
                    title: None,
                    appears_transparent: true,
                    traffic_light_position,
                }),
                ..Default::default()
            };
            #[cfg(target_os = "macos")]
            {
                // We draw and move our own titlebar content; let AppKit know
                // so it doesn't also claim the area as a system drag region.
                options.app_owns_titlebar_drag = true;
            }
            open_window(options, cx, |window, cx| {
                #[cfg(target_os = "macos")]
                if restore_maximized {
                    window.zoom_window();
                }
                window.set_window_title("TreeSZ · 目录空间分析");
                cx.new(|cx| TreeszApp::new(window, cx, config))
            })
            .expect("Failed to open window");
        });
    logging::info("退出 TreeSZ");
}

#[cfg(test)]
mod update_tests {
    // gpui_kit::prelude exports a `test` macro; import only what we need so
    // `#[test]` keeps referring to Rust's built-in attribute.
    use crate::{GithubAsset, pick_release_asset, release_asset_suffix, safe_asset_filename};

    fn asset(name: &str) -> GithubAsset {
        GithubAsset {
            name: name.to_string(),
            browser_download_url: format!("https://example.com/{name}"),
        }
    }

    #[test]
    fn picks_matching_platform_zip() {
        let suffix = release_asset_suffix();
        let assets = vec![
            asset("treesz-v9.9.9-windows-x64.zip"),
            asset("treesz-v9.9.9-macos-arm64.zip"),
            asset(&format!("treesz-v9.9.9-{suffix}")),
        ];
        let picked = pick_release_asset(&assets).expect("release zip");
        assert!(picked.name.ends_with(suffix));
        assert_eq!(safe_asset_filename(&picked.name, "9.9.9"), picked.name);
    }

    #[test]
    fn falls_back_to_any_zip() {
        let assets = vec![asset("treesz-legacy.zip"), asset("source.tar.gz")];
        let picked = pick_release_asset(&assets).expect("legacy zip");
        assert_eq!(picked.name, "treesz-legacy.zip");
    }

    #[test]
    fn sanitizes_asset_filename() {
        let fallback = safe_asset_filename("../../evil.txt", "1.2.3");
        assert_eq!(fallback, format!("treesz-v1.2.3-{}", release_asset_suffix()));
        assert_eq!(
            safe_asset_filename("treesz-v1.2.3-macos-arm64.zip", "1.2.3"),
            "treesz-v1.2.3-macos-arm64.zip"
        );
    }
}

