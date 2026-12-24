use crate::{
    analysis::all_files,
    format::human_size,
    scanner::FsNode,
    treemap::{TreemapItem, squarify},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};
pub struct Line {
    pub label: String,
    pub value: String,
    pub path: Option<PathBuf>,
    pub delta: i128,
    pub directory: bool,
}
pub struct Report {
    pub title: String,
    pub rows: Vec<Line>,
}

fn category(n: &FsNode) -> &'static str {
    if n.is_dir {
        return "目录";
    }
    match n
        .path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" | "jpeg" | "jpg" | "bmp" | "svg" | "gif" | "webp" | "heic" | "raw" => "图片",
        "mkv" | "mp4" | "avi" | "mov" | "mp3" | "wav" | "flac" | "webm" => "音视频",
        "doc" | "docx" | "ppt" | "pptx" | "txt" | "pdf" | "xls" | "xlsx" | "csv" | "md" => "文档",
        "gz" | "zip" | "7z" | "rar" | "tar" | "xz" | "iso" => "压缩包",
        "rs" | "java" | "html" | "css" | "js" | "py" | "cpp" | "c" | "h" | "ts" | "vue" | "go"
        | "cs" => "代码",
        "dll" | "exe" | "dmg" | "so" | "msi" | "apk" => "程序",
        _ => "其他",
    }
}
fn dev(n: &str) -> Option<&'static str> {
    match n {
        "node_modules" | ".pnpm-store" | ".npm" => Some("Node 依赖"),
        ".gradle" | ".m2" => Some("Java 缓存"),
        ".venv" | "venv" | "__pycache__" => Some("Python 环境"),
        "target" | "build" | "dist" | "out" => Some("构建产物"),
        ".git" => Some("Git 数据"),
        ".cargo" | ".rustup" => Some("Rust 环境"),
        _ => None,
    }
}
fn age(n: &FsNode) -> Option<u64> {
    Some(
        SystemTime::now()
            .duration_since(n.modified?)
            .unwrap_or_default()
            .as_secs()
            / 86400,
    )
}
pub fn tone(n: &FsNode, mode: u8, total: u64) -> f32 {
    match mode {
        1 => match category(n) {
            "图片" => 0.1,
            "音视频" => 0.25,
            "文档" => 0.4,
            "压缩包" => 0.55,
            "代码" => 0.7,
            "程序" => 0.85,
            "目录" => 1.,
            _ => 0.,
        },
        2 => age(n).map_or(0., |a| match a {
            0..=7 => 1.,
            8..=30 => 0.8,
            31..=90 => 0.6,
            91..=365 => 0.4,
            _ => 0.2,
        }),
        _ => crate::size_tone(n.size, total.max(1)),
    }
}
pub struct Query<'a> {
    terms: Vec<&'a str>,
    names: Vec<Result<regex::Regex, regex::Error>>,
}
impl<'a> Query<'a> {
    pub fn parse(s: &'a str) -> Self {
        let parts: Vec<_> = s.split_whitespace().collect();
        let terms = if parts.iter().any(|p| p.contains(':')) {
            parts
        } else {
            vec![s]
        };
        let mut names = vec![];
        let terms = terms
            .into_iter()
            .filter(|term| {
                let pattern = if let Some(p) = term.strip_prefix("re:") {
                    p.to_owned()
                } else if !term.contains(':') && term.contains(['*', '?']) {
                    format!(
                        "^{}$",
                        regex::escape(term).replace(r"\*", ".*").replace(r"\?", ".")
                    )
                } else {
                    return true;
                };
                names.push(
                    regex::RegexBuilder::new(&pattern)
                        .case_insensitive(true)
                        .size_limit(1024 * 1024)
                        .build(),
                );
                false
            })
            .collect();
        Self { terms, names }
    }
    pub fn matches(&self, n: &FsNode) -> bool {
        self.names
            .iter()
            .all(|pattern| pattern.as_ref().is_ok_and(|re| re.is_match(&n.name)))
            && self.terms.iter().all(|term| match term.split_once(':') {
                Some(("min", v)) => v
                    .parse::<u64>()
                    .is_ok_and(|m| n.size >= m.saturating_mul(1048576)),
                Some(("max", v)) => v
                    .parse::<u64>()
                    .is_ok_and(|m| n.size <= m.saturating_mul(1048576)),
                Some((kind @ ("from" | "to"), v)) => {
                    n.modified.is_some() && v.len() == 10 && {
                        let day = crate::short_date(n.modified);
                        day != "—"
                            && if kind == "from" {
                                day.as_str() >= v
                            } else {
                                day.as_str() <= v
                            }
                    }
                }
                Some(("days", v)) => v
                    .parse::<u64>()
                    .is_ok_and(|d| age(n).is_some_and(|a| a >= d)),
                Some(("ext", v)) => {
                    !n.is_dir
                        && n.path
                            .extension()
                            .and_then(|s| s.to_str())
                            .is_some_and(|s| v.split(',').any(|t| s.eq_ignore_ascii_case(t)))
                }
                Some(("type", v)) => category(n) == v,
                Some(("path", v)) => crate::contains_name(&n.path.to_string_lossy(), v),
                _ => crate::contains_name(&n.name, term),
            })
    }
}
pub fn classify(root: &FsNode) -> Report {
    fn visit(
        n: &FsNode,
        cats: &mut HashMap<&'static str, (u64, u64)>,
        rows: &mut Vec<Line>,
        inside: bool,
    ) {
        if !n.is_dir {
            let entry = cats.entry(category(n)).or_default();
            entry.0 += 1;
            entry.1 = entry.1.saturating_add(n.size);
            return;
        }
        let group = dev(&n.name);
        if !inside && let Some(label) = group {
            rows.push(Line {
                label: format!("{label} · {}", n.path.display()),
                value: human_size(n.size),
                path: Some(n.path.clone()),
                delta: n.size as i128,
                directory: true,
            });
        }
        for child in n.children.iter() {
            visit(child, cats, rows, inside || group.is_some())
        }
    }
    let mut cats = HashMap::new();
    let mut rows = vec![];
    visit(root, &mut cats, &mut rows, false);
    let bytes = rows
        .iter()
        .map(|r| r.delta as u64)
        .fold(0u64, u64::saturating_add);
    rows.sort_by_key(|r| std::cmp::Reverse(r.delta));
    let mut all: Vec<_> = cats
        .into_iter()
        .map(|(k, (count, size))| Line {
            label: format!("文件分类 · {k} · {count} 个"),
            value: human_size(size),
            path: None,
            delta: size as i128,
            directory: true,
        })
        .collect();
    all.sort_by_key(|r| std::cmp::Reverse(r.delta));
    all.extend(rows);
    Report {
        title: format!(
            "文件分类 / 开发目录估算 {} · 按目录名识别，嵌套只计一次",
            human_size(bytes)
        ),
        rows: all,
    }
}
fn verify(n: &FsNode) -> io::Result<()> {
    let m = fs::symlink_metadata(&n.path)?;
    if !m.is_file() || m.len() != n.size || m.modified().ok() != n.modified {
        return Err(io::Error::other("扫描后内容已变化"));
    }
    Ok(())
}
fn digest(n: &FsNode, sample: bool, cancel: &AtomicBool) -> io::Result<[u8; 32]> {
    verify(n)?;
    let mut f = File::open(&n.path)?.take(if sample { 8192 } else { u64::MAX });
    let mut hash = Sha256::new();
    let mut buf = vec![0; 65536];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("已取消"));
        }
        let len = f.read(&mut buf)?;
        if len == 0 {
            break;
        }
        hash.update(&buf[..len]);
    }
    verify(n)?;
    Ok(hash.finalize().into())
}
fn equal(a: &FsNode, b: &FsNode, cancel: &AtomicBool) -> io::Result<bool> {
    verify(a)?;
    verify(b)?;
    let mut f = File::open(&a.path)?;
    let mut g = File::open(&b.path)?;
    let mut x = vec![0; 65536];
    let mut y = x.clone();
    let mut left = a.size;
    while left > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::other("已取消"));
        }
        let len = left.min(x.len() as u64) as usize;
        f.read_exact(&mut x[..len])?;
        g.read_exact(&mut y[..len])?;
        if x[..len] != y[..len] {
            return Ok(false);
        }
        left -= len as u64;
    }
    verify(a)?;
    verify(b)?;
    Ok(true)
}
#[cfg(test)]
pub fn duplicates(root: &FsNode, cancel: &AtomicBool) -> Result<Report, String> {
    duplicate_progress(root, cancel, &Default::default())
}
pub fn duplicate_progress(
    root: &FsNode,
    cancel: &AtomicBool,
    progress: &std::sync::atomic::AtomicU64,
) -> Result<Report, String> {
    let check = || {
        if cancel.load(Ordering::Relaxed) {
            Err("已取消")
        } else {
            Ok(())
        }
    };
    let mut sizes = HashMap::new();
    let mut skip = 0;
    let mut links = HashSet::new();
    for n in all_files(root) {
        check()?;
        if n.size > 0 {
            sizes.entry(n.size).or_insert_with(Vec::new).push(n);
        }
    }
    let mut groups: Vec<_> = sizes.into_values().filter(|v| v.len() > 1).collect();
    for sample in [true, false] {
        let mut next = vec![];
        for group in groups {
            let mut hashes = HashMap::new();
            for n in group {
                check()?;
                progress.fetch_add(1, Ordering::Relaxed);
                if sample {
                    match fs::symlink_metadata(&n.path)
                        .and_then(|m| crate::allocation::link_id(&n.path, &m))
                    {
                        Ok(Some(id)) => {
                            if !links.insert(id) {
                                skip += 1;
                                continue;
                            }
                        }
                        Err(_) => {
                            skip += 1;
                            continue;
                        }
                        _ => {}
                    }
                }
                if let Ok(hash) = digest(n, sample, cancel) {
                    hashes.entry(hash).or_insert_with(Vec::new).push(n)
                } else {
                    skip += 1
                }
            }
            next.extend(hashes.into_values().filter(|v| v.len() > 1))
        }
        groups = next;
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g[0].size.saturating_mul(g.len() as u64 - 1)));
    let mut rows = vec![];
    let mut bytes = 0u64;
    let mut count = 0;
    for group in groups {
        let first = group[0];
        let mut confirmed = vec![first];
        for n in &group[1..] {
            check()?;
            if equal(first, n, cancel).unwrap_or(false) {
                confirmed.push(n)
            } else {
                skip += 1
            }
        }
        if confirmed.len() < 2 {
            continue;
        }
        count += 1;
        bytes = bytes.saturating_add(first.size.saturating_mul(confirmed.len() as u64 - 1));
        for n in confirmed {
            rows.push(Line {
                label: format!("第 {count} 组 · {}", n.path.display()),
                value: human_size(n.size),
                path: Some(n.path.clone()),
                delta: 0,
                directory: false,
            })
        }
    }
    check()?;
    Ok(Report {
        title: format!(
            "{count} 组重复文件 · 重复逻辑大小 {} · 已跳过 {skip} 个硬链接或异常项",
            human_size(bytes)
        ),
        rows,
    })
}
fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
pub fn scheduled_html(
    dir: &Path,
    root: &FsNode,
    lang: usize,
    allocated: bool,
    errors: u64,
) -> io::Result<PathBuf> {
    let dest = dir.join(format!(
        "TreeSZ-{}-{}.html",
        chrono::Local::now().format("%Y%m%d-%H%M%S-%f"),
        std::process::id()
    ));
    let tmp = tempfile::NamedTempFile::new_in(dir)?;
    write_html(tmp.as_file(), root, lang, allocated, errors)?;
    tmp.persist_noclobber(&dest)?;
    Ok(dest)
}
pub fn html(
    path: &Path,
    root: &FsNode,
    lang: usize,
    allocated: bool,
    errors: u64,
) -> io::Result<()> {
    let tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    write_html(tmp.as_file(), root, lang, allocated, errors)?;
    tmp.persist(path)?;
    Ok(())
}
fn write_html(
    file: &File,
    root: &FsNode,
    lang: usize,
    allocated: bool,
    errors: u64,
) -> io::Result<()> {
    let mut out = io::BufWriter::new(file);
    let mut children: Vec<_> = root.children.iter().collect();
    children.sort_by_key(|c| std::cmp::Reverse(c.size));
    let items: Vec<_> = children
        .iter()
        .enumerate()
        .filter(|(_, n)| n.size > 0)
        .take(100)
        .map(|(key, n)| TreemapItem { key, value: n.size })
        .collect();
    let labels = [
        [
            "名称",
            "大小",
            "文件数",
            "异常",
            "磁盘占用",
            "逻辑大小",
            "前 100 项",
        ],
        [
            "Name",
            "Size",
            "Files",
            "Errors",
            "Allocated",
            "Logical",
            "Top 100",
        ],
        [
            "이름",
            "크기",
            "파일 수",
            "오류",
            "디스크 할당",
            "논리 크기",
            "상위 100개",
        ],
    ][lang];
    writeln!(
        out,
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>TreeSZ</title><style>body{{font:15px system-ui;margin:4% auto;width:92%;max-width:1050px;color:#203350;overflow-wrap:anywhere}}table,svg{{width:100%}}th,td{{text-align:right;padding:9px;border-bottom:1px solid #dde5f0}}td:first-child,th:first-child{{text-align:left}}text{{fill:white}}</style><h1>TreeSZ · {}</h1><p>{} {} · {} {} · {} {} · {}</p><svg viewBox='0 0 1000 360'>",
        escape(&root.path.display().to_string()),
        labels[if allocated { 4 } else { 5 }],
        human_size(root.size),
        labels[2],
        root.files,
        labels[3],
        errors,
        labels[6]
    )?;
    for t in squarify(&items) {
        let n = children[t.key];
        let name = escape(&n.name);
        writeln!(
            out,
            "<svg x='{}' y='{}' width='{}' height='{}'><title>{name} · {}</title><rect width='100%' height='100%' fill='hsl({},52%,42%)' stroke='white'/><text x='7' y='22'>{name}</text></svg>",
            t.x * 1000.,
            t.y * 360.,
            t.w * 1000.,
            t.h * 360.,
            human_size(n.size),
            190 + t.key * 17 % 80
        )?;
    }
    writeln!(
        out,
        "</svg><table><tr><th>{}</th><th>{}</th><th>{}</th></tr>",
        labels[0], labels[1], labels[2]
    )?;
    for n in children {
        writeln!(
            out,
            "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape(&n.name),
            human_size(n.size),
            n.files
        )?
    }
    writeln!(out, "</table>")?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        scanner::{ScanHandle, scan},
        snapshot::{self, Meta},
    };
    struct Fixture(PathBuf);
    impl Fixture {
        fn new(tag: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("treesz-test-{tag}-{}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn groups_confirmed_files_with_identical_prefixes() {
        let d = Fixture::new("dup");
        let dir = &d.0;
        let data = vec![1; 15000];
        fs::write(dir.join("a"), &data).unwrap();
        fs::write(dir.join("b"), &data).unwrap();

        let mut changed = data;
        changed[14999] = 9;
        fs::write(dir.join("c"), changed).unwrap();
        let root = scan(dir, &ScanHandle::new());
        let found = duplicates(&root, &AtomicBool::new(false)).unwrap();
        assert_eq!(found.rows.len(), 2);
        assert!(
            !found
                .rows
                .iter()
                .any(|r| r.path.as_ref().unwrap().ends_with("c"))
        );
        assert!(duplicates(&root, &AtomicBool::new(true)).is_err());
    }
    #[test]
    fn combined_query_classification_html() {
        let d = Fixture::new("report");
        let sub = d.0.join("target/node_modules");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("test.RS"), vec![0; 1048576]).unwrap();
        let root = scan(&d.0, &ScanHandle::new());
        let item = all_files(&root).next().unwrap();
        assert!(Query::parse("type:代码 ext:rs,js path:target min:1 max:1 days:0").matches(item));
        assert!(!Query::parse("ext:rs min:2").matches(item));
        assert!(Query::parse("t?st.* from:2000-01-01 to:2099-01-01").matches(item));
        assert!(Query::parse(r"re:^test\.[A-Z]+$").matches(item));
        assert!(!Query::parse("re:[").matches(item));
        assert_eq!(classify(&root).rows.len(), 2);
        assert_eq!(escape("<script>&\"'"), "&lt;script&gt;&amp;&quot;&#39;");
        let report = scheduled_html(&d.0, &root, 0, false, 0).unwrap();
        assert!(report.is_file());
        let out = d.0.join("report.html");
        for lang in 0..3 {
            html(&out, &root, lang, false, 0).unwrap();
            let text = fs::read_to_string(&out).unwrap();
            assert!(
                text.contains("<svg") && text.contains("</table>") && !text.contains("<script")
            );
        }
    }
    #[test]
    fn snapshots_preserve_structure_and_reject_ambiguous_changes() {
        let d = Fixture::new("snap");
        let input = d.0.join("folder");
        fs::create_dir(&input).unwrap();
        fs::write(input.join("a"), b"old").unwrap();
        fs::write(input.join("gone"), b"aaa").unwrap();
        let a = scan(&input, &ScanHandle::new());
        let file = d.0.join("test.treesz");
        snapshot::save(&file, &Meta::new(&a, "", false, 0), &a).unwrap();
        let base = snapshot::load(&file).unwrap();
        assert!(snapshot::diff(&base, &base.0, &a).unwrap().rows.is_empty());
        fs::write(input.join("a"), b"changed").unwrap();
        fs::remove_file(input.join("gone")).unwrap();
        fs::write(input.join("new"), b"x").unwrap();
        let b = scan(&input, &ScanHandle::new());
        let change = snapshot::diff(&base, &Meta::new(&b, "", false, 0), &b).unwrap();
        assert_eq!(
            change.rows.iter().map(|r| r.delta).collect::<Vec<_>>(),
            [4, -3, 1]
        );
        for bad in [
            Meta::new(&b, "*.txt", false, 0),
            Meta::new(&b, "", true, 0),
            Meta::new(&b, "", false, 1),
        ] {
            assert!(snapshot::diff(&base, &bad, &b).is_err())
        }
        fs::write(&file, b"{bad").unwrap();
        assert!(snapshot::load(&file).is_err());
    }
    #[test]
    fn repeated_scans_match() {
        let d = Fixture::new("repeat");
        for i in 0..100 {
            fs::write(d.0.join(format!("file{i}")), vec![0; i]).unwrap()
        }
        for _ in 0..20 {
            let root = scan(&d.0, &ScanHandle::new());
            assert_eq!((root.files, root.size), (100, 4950))
        }
    }
}
