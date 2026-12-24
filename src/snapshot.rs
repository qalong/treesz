use crate::{
    backend,
    format::human_size,
    insights::{Line, Report},
    scanner::FsNode,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize, Clone)]
pub struct Meta {
    version: u32,
    pub root: PathBuf,
    pub rules: String,
    pub allocated: bool,
    pub errors: u64,
    pub time: String,
    bytes: u64,
    files: u64,
    dirs: u64,
}
impl Meta {
    pub fn new(root: &FsNode, rules: &str, allocated: bool, errors: u64) -> Self {
        Self {
            version: 1,
            root: root.path.clone(),
            rules: rules.to_owned(),
            allocated,
            errors,
            time: chrono::Local::now().to_rfc3339(),
            bytes: root.size,
            files: root.files,
            dirs: root.dirs,
        }
    }
    pub fn history(&self) -> std::io::Result<()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = crate::config::config_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("history.jsonl");
        let old = std::fs::read_to_string(&path).unwrap_or_default();
        let mut file = BufWriter::new(File::create(path)?);
        writeln!(file, "{}", serde_json::to_string(self)?)?;
        for line in old.lines().take(99) {
            writeln!(file, "{line}")?;
        }
        file.flush()
    }
}
pub fn history() -> Result<Report, String> {
    let data = std::fs::read_to_string(crate::config::config_dir().join("history.jsonl"))
        .map_err(|_| "暂无扫描记录")?;
    let rows = data
        .lines()
        .filter_map(|s| serde_json::from_str::<Meta>(s).ok())
        .map(|m| Line {
            label: format!(
                "{}  ·  {}  ·  {} 文件  ·  {} 异常  ·  {}",
                m.time,
                if m.allocated { "占用" } else { "逻辑" },
                m.files,
                m.errors,
                m.root.display()
            ),
            value: human_size(m.bytes),
            path: None,
            delta: 0,
            directory: true,
        })
        .collect();
    Ok(Report {
        title: "扫描历史 · 最近 100 次".into(),
        rows,
    })
}
#[derive(Serialize, Deserialize)]
struct Record {
    name: String,
    size: u64,
    dir: bool,
    failed: bool,
    children: usize,
    times: [Option<i64>; 3],
}
fn seconds(t: SystemTime) -> Option<i64> {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok(),
        Err(e) => i64::try_from(e.duration().as_secs()).ok().map(|s| -s),
    }
}
fn time(s: i64) -> Option<SystemTime> {
    if s < 0 {
        UNIX_EPOCH.checked_sub(Duration::from_secs(s.unsigned_abs()))
    } else {
        UNIX_EPOCH.checked_add(Duration::from_secs(s as u64))
    }
}
pub fn save(path: &Path, meta: &Meta, root: &FsNode) -> Result<(), String> {
    fn emit(out: &mut impl Write, n: &FsNode, depth: usize) -> std::io::Result<()> {
        if depth > 256
            || (depth > 0
                && (!backend::component(&n.name)
                    || n.path.file_name().and_then(|s| s.to_str()) != Some(&n.name)))
        {
            return Err(std::io::Error::other("路径过深或包含不支持的名称"));
        }
        serde_json::to_writer(
            &mut *out,
            &Record {
                name: n.name.clone(),
                size: n.size,
                dir: n.is_dir,
                failed: n.failed,
                children: n.children.len(),
                times: [
                    n.modified.and_then(seconds),
                    n.accessed.and_then(seconds),
                    n.created.and_then(seconds),
                ],
            },
        )?;
        writeln!(out)?;
        for c in n.children.iter() {
            emit(out, c, depth + 1)?
        }
        Ok(())
    }
    let tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))
        .map_err(|e| e.to_string())?;
    let mut out = BufWriter::new(tmp.as_file());
    serde_json::to_writer(&mut out, meta).map_err(|e| e.to_string())?;
    writeln!(out)
        .and_then(|_| emit(&mut out, root, 0))
        .and_then(|_| out.flush())
        .map_err(|e| e.to_string())?;
    drop(out);
    tmp.persist(path).map_err(|e| e.to_string())?;
    Ok(())
}
pub fn load(path: &Path) -> Result<(Meta, Arc<FsNode>), String> {
    fn read<T: serde::de::DeserializeOwned>(s: &mut impl BufRead) -> Result<T, String> {
        let mut row = String::new();
        if s.read_line(&mut row).map_err(|e| e.to_string())? == 0 {
            return Err("快照不完整".into());
        }
        serde_json::from_str(&row).map_err(|_| "快照数据损坏".into())
    }
    fn node(input: &mut impl BufRead, parent: &Path, depth: usize) -> Result<FsNode, String> {
        if depth > 256 {
            return Err("快照层级过深".into());
        }
        let r: Record = read(input)?;
        if (!r.dir && (r.children != 0 || depth == 0))
            || (depth > 0 && !backend::component(&r.name))
        {
            return Err("快照结构异常".into());
        }
        let path = if depth == 0 {
            parent.to_owned()
        } else {
            parent.join(&r.name)
        };
        let [m, a, c] = r.times.map(|t| t.and_then(time));
        let mut n = FsNode::dir(&path, m, a, c, r.failed);
        n.name = r.name;
        if !r.dir {
            n.is_dir = false;
            n.files = 1;
            n.size = r.size;
            return Ok(n);
        }
        let mut names = HashSet::new();
        let mut children = vec![];
        for _ in 0..r.children {
            let item = node(input, &path, depth + 1)?;
            if !names.insert(item.name.clone()) {
                return Err("快照名称重复".into());
            }
            children.push(item);
        }
        n.children = children.into();
        n.aggregate();
        if n.size != r.size {
            return Err("快照大小校验失败".into());
        }
        Ok(n)
    }
    let mut input = BufReader::new(File::open(path).map_err(|e| e.to_string())?);
    let meta: Meta = read(&mut input)?;
    if meta.version != 1 || meta.root.as_os_str().is_empty() {
        return Err("快照版本或根路径不支持".into());
    }
    let tree = node(&mut input, &meta.root, 0)?;
    if (tree.size, tree.dirs, tree.files) != (meta.bytes, meta.dirs, meta.files)
        || !input.fill_buf().map_err(|e| e.to_string())?.is_empty()
    {
        return Err("快照汇总不一致".into());
    }
    Ok((meta, Arc::new(tree)))
}
pub fn diff(old: &(Meta, Arc<FsNode>), now: &Meta, root: &FsNode) -> Result<Report, String> {
    let (before, base) = old;
    if before.root != now.root || before.allocated != now.allocated || before.rules != now.rules {
        return Err("根目录、统计方式或排除规则不一致，无法对比".into());
    }
    fn walk<'a>(
        n: &'a FsNode,
        items: &mut HashMap<(&'a Path, bool), &'a FsNode>,
    ) -> Result<(), String> {
        if n.failed {
            return Err("存在不可读项，无法确认增删".into());
        }
        items.insert((&n.path, n.is_dir), n);
        for c in n.children.iter() {
            walk(c, items)?
        }
        Ok(())
    }
    if before.errors != 0 || now.errors != 0 {
        return Err("扫描有异常，已停止比较，避免误报删除".into());
    }
    let mut a = HashMap::new();
    let mut b = HashMap::new();
    walk(base, &mut a)?;
    walk(root, &mut b)?;
    let mut rows = Vec::new();
    for &(p, dir) in a.keys().chain(b.keys().filter(|key| !a.contains_key(key))) {
        if p == now.root {
            continue;
        }
        let prev = a.get(&(p, dir));
        let next = b.get(&(p, dir));
        let x = prev.map_or(0, |n| n.size);
        let y = next.map_or(0, |n| n.size);
        let status = match (prev, next) {
            (None, _) => "新增",
            (_, None) => "移除",
            (Some(i), Some(j))
                if x != y
                    || (!dir && i.modified.and_then(seconds) != j.modified.and_then(seconds)) =>
            {
                "修改"
            }
            _ => continue,
        };
        let delta = y as i128 - x as i128;
        rows.push(Line {
            label: format!(
                "{} · {} · {}",
                status,
                if dir { "目录" } else { "文件" },
                p.display()
            ),
            path: next.map(|_| p.to_owned()),
            value: format!(
                "{} → {}  {}{}",
                human_size(x),
                human_size(y),
                if delta < 0 { "−" } else { "+" },
                human_size(x.abs_diff(y))
            ),
            delta,
            directory: dir,
        })
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.delta.unsigned_abs()));
    Ok(Report {
        title: format!(
            "{} → {} · {} 项变化 · 文件增减图（绿增 / 红减）",
            human_size(base.size),
            human_size(root.size),
            rows.len()
        ),
        rows,
    })
}
