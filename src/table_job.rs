use super::*;

pub(super) struct Pending {
    key: AnalysisKey,
    cancelled: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl TreeszApp {
    fn analysis_key(&self, cx: &Context<Self>) -> AnalysisKey {
        let tree = self.panel_tab == PanelTab::Tree;
        let filter = if tree {
            self.filter_input.read(cx).value().trim().to_owned()
        } else {
            String::new()
        };
        AnalysisKey {
            parent_ratio: self.tools.parent_ratio,
            expansion: if tree && filter.is_empty() {
                self.view_epoch
            } else {
                0
            },
            filter,
            root_generation: self.root_generation,
            panel_tab: self.panel_tab,
            sort: self.sort,
            sort_desc: self.sort_desc,
            top_n: self.top_n,
            min_size_step: self.min_size_step,
            idle_day_step: self.idle_day_step,
            use_accessed: self.use_accessed,
            dist_mode: self.dist_mode,
        }
    }

    pub(super) fn table_data(&mut self, cx: &mut Context<Self>) -> Arc<AnalysisData> {
        let key = self.analysis_key(cx);
        if let Some((cached, data)) = &self.analysis_cache
            && *cached == key
        {
            self.pending = None;
            return data.clone();
        }
        let empty = || Arc::new(AnalysisData::Tree(Vec::new()));
        let Some(root) = self.root.clone() else {
            return empty();
        };
        if self.pending.as_ref().is_some_and(|job| job.key == key) {
            return empty();
        }
        self.pending = None;
        self.analysis_cache = None;
        let expanded = if key.panel_tab == PanelTab::Tree && key.filter.is_empty() {
            self.expanded.clone()
        } else {
            HashSet::new()
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let request = key.clone();
        let task = cx.spawn(async move |this, cx| {
            if !request.filter.is_empty() {
                cx.background_executor()
                    .timer(Duration::from_millis(220))
                    .await;
            }
            let worker = request.clone();
            let flag = stop.clone();
            let result = cx
                .background_spawn(async move { worker.compute(&root, &expanded, &flag) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                if request.is_current(&view.analysis_key(cx), &stop) {
                    view.analysis_cache = Some((request, Arc::new(result)));
                }
                view.pending = None;
                cx.notify();
            });
        });
        self.pending = Some(Pending {
            key,
            cancelled,
            _task: task,
        });
        empty()
    }
}

impl AnalysisKey {
    fn is_current(&self, current: &Self, stop: &AtomicBool) -> bool {
        self == current && !stop.load(Ordering::Relaxed)
    }

    fn compute(
        &self,
        root: &FsNode,
        expanded: &HashSet<PathBuf>,
        stop: &AtomicBool,
    ) -> AnalysisData {
        if stop.load(Ordering::Relaxed) {
            return AnalysisData::Tree(Vec::new());
        }
        let total = root.size;

        match self.panel_tab {
            PanelTab::Tree => {
                let mut rows = Vec::new();
                if self.filter.trim().is_empty() {
                    self.append_rows(root, 0, total, &mut rows, expanded, stop);
                } else {
                    let mut matches: Vec<&FsNode> = Vec::new();
                    let query = crate::insights::Query::parse(&self.filter);
                    let mut totals = std::collections::HashMap::new();
                    collect_matches(
                        root,
                        &query,
                        &mut matches,
                        stop,
                        &mut totals,
                        self.parent_ratio,
                    );
                    if stop.load(Ordering::Relaxed) {
                        return AnalysisData::Tree(rows);
                    }
                    sort_nodes(&mut matches, self.sort, self.sort_desc);
                    for node in matches {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let base = if self.parent_ratio {
                            node.path
                                .parent()
                                .and_then(|p| totals.get(p))
                                .copied()
                                .unwrap_or(total)
                        } else {
                            total
                        };
                        rows.push(TreeszApp::make_row(node, 0, base));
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
                AnalysisData::Files(old_files(
                    root,
                    &filter,
                    total,
                    std::time::SystemTime::now(),
                ))
            }
            PanelTab::Distribution => match self.dist_mode {
                DistMode::Extension => AnalysisData::Extensions(by_extension(root, total)),
                DistMode::Age => {
                    AnalysisData::Ages(by_age(root, total, std::time::SystemTime::now()))
                }
            },
        }
    }

    fn append_rows(
        &self,
        node: &FsNode,
        depth: usize,
        total: u64,
        out: &mut Vec<Row>,
        expanded: &HashSet<PathBuf>,
        stop: &AtomicBool,
    ) {
        out.push(TreeszApp::make_row(node, depth, total));
        if !node.is_dir || !expanded.contains(&node.path) {
            return;
        }
        let mut children: Vec<&FsNode> = node.children.iter().collect();
        sort_nodes(&mut children, self.sort, self.sort_desc);
        for child in children {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            self.append_rows(
                child,
                depth + 1,
                if self.parent_ratio { node.size } else { total },
                out,
                expanded,
                stop,
            );
        }
    }
}
fn collect_matches<'a>(
    node: &'a FsNode,
    needle: &crate::insights::Query,
    out: &mut Vec<&'a FsNode>,
    stop: &AtomicBool,
    totals: &mut std::collections::HashMap<&'a Path, u64>,
    parent_ratio: bool,
) {
    if parent_ratio && node.is_dir {
        totals.insert(&node.path, node.size);
    }
    if needle.matches(node) {
        out.push(node);
    }
    for child in node.children.iter() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        collect_matches(child, needle, out, stop, totals, parent_ratio);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AnalysisData, AnalysisKey, AtomicBool, DistMode, HashSet, Ordering, PanelTab, Path,
        ScanHandle, SortKey, cmp_name, scanner,
    };

    fn key() -> AnalysisKey {
        AnalysisKey {
            parent_ratio: false,
            root_generation: 1,
            panel_tab: PanelTab::Tree,
            filter: ".rs".into(),
            sort: SortKey::Name,
            sort_desc: false,
            top_n: 3,
            min_size_step: 0,
            idle_day_step: 0,
            use_accessed: false,
            dist_mode: DistMode::Extension,
            expansion: 0,
        }
    }

    #[test]
    fn rejects_stale_results_and_cancelled_repeats() {
        let old = key();
        let stop = AtomicBool::new(false);
        assert!(old.is_current(&key(), &stop));
        for changed in [
            AnalysisKey {
                root_generation: 2,
                ..key()
            },
            AnalysisKey {
                panel_tab: PanelTab::TopFiles,
                ..key()
            },
            AnalysisKey {
                filter: "abc".into(),
                ..key()
            },
            AnalysisKey {
                sort_desc: true,
                ..key()
            },
        ] {
            assert!(!old.is_current(&changed, &stop));
        }
        stop.store(true, Ordering::Relaxed);
        assert!(!old.is_current(&key(), &stop));
    }

    #[test]
    fn search_sorts_and_honours_cancellation() {
        let root = scanner::scan(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &ScanHandle::new(),
        );
        let stop = AtomicBool::new(false);
        let expanded = HashSet::new();
        let AnalysisData::Tree(rows) = key().compute(&root, &expanded, &stop) else {
            panic!()
        };
        assert!(rows.len() >= 4);
        assert!(rows.iter().all(|r| r.name.contains(".rs")));
        assert!(
            rows.windows(2)
                .all(|pair| !cmp_name(&pair[0].name, &pair[1].name).is_gt())
        );
        let top = AnalysisKey {
            panel_tab: PanelTab::TopFiles,
            ..key()
        };
        assert!(
            matches!(top.compute(&root,&expanded,&stop),AnalysisData::Files(files) if files.len()==3)
        );
        stop.store(true, Ordering::Relaxed);
        assert!(
            matches!(key().compute(&root,&expanded,&stop),AnalysisData::Tree(rows) if rows.is_empty())
        );
    }
}

#[cfg(test)]
mod table_layout_tests {
    use crate::{COL_GRIP, ColumnId, NAME_MIN, PanelTab};

    #[test]
    fn default_tree_fits_narrow_split_with_readable_names() {
        let width = PanelTab::Tree.table_min(0x1f, |_| 200.);
        assert!(width <= 900. * 900. / 1300.);
        assert!(width - NAME_MIN + crate::INDENT * 4. + 42. + 80. <= 623.);
        assert_eq!(
            PanelTab::Tree.table_min(0x7f, |_| 200.),
            width + 2. * (94. + COL_GRIP)
        );
    }

    #[test]
    fn table_width_only_counts_visible_columns_on_current_tab() {
        let count = 1 << ColumnId::Count as u32;
        let created = 1 << ColumnId::Created as u32;
        let selected = count | created;
        assert_eq!(
            PanelTab::TopFiles.table_min(selected, |_| 80.),
            NAME_MIN + 80. + COL_GRIP
        );
        assert_eq!(
            PanelTab::Distribution.table_min(selected, |_| 80.),
            NAME_MIN + 58. + COL_GRIP
        );
        assert_eq!(PanelTab::Tree.table_min(0, |_| 100.), NAME_MIN);
    }

    #[test]
    fn compression_respects_manually_narrowed_columns() {
        for &col in PanelTab::Tree.columns() {
            let min = col.bounds().start;
            let max = col.bounds().end;
            assert_eq!(col.compact(PanelTab::Tree, min), min);
            assert!(col.compact(PanelTab::Tree, max) < max);
        }
    }
}
