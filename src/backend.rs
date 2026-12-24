use crate::scanner::{self, FsNode, ScanHandle};
use reqwest::Url;
use std::{
    collections::BTreeMap,
    io::{BufReader, Read},
    path::PathBuf,
    process::{Command, Stdio},
    sync::atomic::Ordering::Relaxed,
    time::{Duration, SystemTime},
};

#[derive(Clone, Debug)]
pub enum Source {
    Local(PathBuf),
    Dav(Url),
    Remote(String),
}
impl Source {
    pub fn network(input: &str) -> Result<Self, String> {
        let input = input.trim();
        if input.contains(['?', '#', '\\', '\0', '\r', '\n'])
            || input.split('/').any(|s| matches!(s, "." | ".."))
        {
            return Err("请使用不含查询串和上级引用的路径".into());
        }
        if let Some(value) = input.strip_prefix("rclone://") {
            let (name, path) = value.split_once('/').unwrap_or((value, ""));
            if name.len() < 2
                || !name.as_bytes()[0].is_ascii_alphanumeric()
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
                || path.contains(':')
                || path.starts_with('/')
            {
                return Err("请使用 rclone://连接名/目录，连接名至少两位".into());
            }
            return Ok(Self::Remote(format!("{name}:{path}")));
        }
        let mut url =
            Url::parse(input).map_err(|_| "请输入 WebDAV 的 HTTPS 地址或 rclone://连接名/目录")?;
        if !(url.scheme() == "https"
            || (url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))))
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(
                "请使用 HTTPS。需要认证时请通过 rclone 配置连接，地址中不要填写密码。".into(),
            );
        }
        if !url.path().ends_with('/') {
            url.path_segments_mut().map_err(|_| "无效地址")?.push("");
        }
        Ok(Self::Dav(url))
    }
    pub fn path(&self) -> PathBuf {
        match self {
            Self::Local(p) => p.clone(),
            Self::Dav(url) => PathBuf::from(url.as_str()),
            Self::Remote(s) => PathBuf::from(format!("rclone://{}", s.replacen(':', "/", 1))),
        }
    }
}
pub trait FsBackend {
    fn scan(&self, h: &ScanHandle) -> Result<FsNode, String>;
}
impl FsBackend for Source {
    fn scan(&self, h: &ScanHandle) -> Result<FsNode, String> {
        if h.is_cancelled() {
            return Err("已取消".into());
        }
        if let Self::Local(p) = self {
            return Ok(scanner::scan(p, h));
        }
        let mut tree = Listing::new(self.path());
        match self {
            Self::Dav(url) => dav(url, &mut tree, h)?,
            Self::Remote(spec) => remote(spec, &mut tree, h)?,
            _ => unreachable!(),
        }
        tree.finish(h)
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Entry {
    path: String,
    size: i64,
    is_dir: bool,
    #[serde(default)]
    mod_time: Option<String>,
}
pub fn component(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && !s.contains(['/', '\\', ':', '\0'])
        && !s.chars().any(char::is_control)
}
// Directories can arrive after their children, or be entirely implicit on S3.
struct Listing {
    root: PathBuf,
    folders: BTreeMap<PathBuf, (FsNode, bool, Vec<FsNode>)>,
}
impl Listing {
    fn new(root: PathBuf) -> Self {
        let mut node = FsNode::dir(&root, None, None, None, false);
        node.name = root.display().to_string();
        Self {
            root: root.clone(),
            folders: BTreeMap::from([(root, (node, true, vec![]))]),
        }
    }
    fn add(&mut self, e: Entry, h: &ScanHandle) -> Result<bool, String> {
        if h.is_cancelled() {
            return Err("已取消".into());
        }
        let mut path = self.root.clone();
        let mut parts = e.path.split('/').peekable();
        let mut depth = 0;
        while let Some(name) = parts.next() {
            depth += 1;
            if depth > 256 || !component(name) {
                return Err("远端返回不支持的路径或目录层级过深".into());
            }
            let dir = parts.peek().is_some() || e.is_dir;
            path.push(name);
            if h.rules.matches(&path, dir) {
                return Ok(false);
            }
            if dir {
                let folder = self.folders.entry(path.clone()).or_insert_with(|| {
                    (FsNode::dir(&path, None, None, None, false), false, vec![])
                });
                if parts.peek().is_none() {
                    if folder.1 {
                        return Err("远端出现重复目录".into());
                    }
                    folder.1 = true;
                    folder.0.modified = timestamp(e.mod_time.as_deref());
                }
            } else {
                let size = u64::try_from(e.size).map_err(|_| "远端未提供文件大小")?;
                let mut node =
                    FsNode::dir(&path, timestamp(e.mod_time.as_deref()), None, None, false);
                node.is_dir = false;
                node.files = 1;
                node.size = size;
                self.folders
                    .get_mut(path.parent().ok_or("缺少父目录")?)
                    .ok_or("目录结构异常")?
                    .2
                    .push(node);
                h.bytes.fetch_add(size, Relaxed);
            }
        }
        h.scanned.fetch_add(1, Relaxed);
        Ok(true)
    }
    fn finish(mut self, h: &ScanHandle) -> Result<FsNode, String> {
        while let Some((path, (mut node, _, mut children))) = self.folders.pop_last() {
            if h.is_cancelled() {
                return Err("已取消".into());
            }
            children.sort_unstable_by(|a, b| a.name.cmp(&b.name));
            if children.windows(2).any(|p| p[0].name == p[1].name) {
                return Err("同一路径出现多个对象".into());
            }
            node.children = children.into();
            node.aggregate();
            if path == self.root {
                return Ok(node);
            }
            self.folders
                .get_mut(path.parent().ok_or("缺少父目录")?)
                .ok_or("目录结构异常")?
                .2
                .push(node);
        }
        Err("无扫描结果".into())
    }
}
fn timestamp(s: Option<&str>) -> Option<SystemTime> {
    let t = chrono::DateTime::parse_from_rfc3339(s?).ok()?.timestamp();
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(u64::try_from(t).ok()?))
}

fn remote(spec: &str, tree: &mut Listing, h: &ScanHandle) -> Result<(), String> {
    let exe = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| {
            p.join(if cfg!(windows) {
                "rclone.exe"
            } else {
                "rclone"
            })
        })
        .find(|p| p.is_file())
        .ok_or("未找到 rclone，请安装并添加到 PATH，使用已配置的连接名。")?;
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.args([
        "lsjson",
        "--recursive",
        "--no-mimetype",
        "--checkers",
        "4",
        "--tpslimit",
        "4",
        "--contimeout",
        "10s",
        "--timeout",
        "30s",
        "--retries",
        "1",
        "--low-level-retries",
        "3",
        "--ask-password=false",
        "--",
        spec,
    ]);
    run_listing(cmd, tree, h)
}
fn run_listing(mut cmd: Command, tree: &mut Listing, h: &ScanHandle) -> Result<(), String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("无法启动 rclone {e}"))?;
    let stdout = child.stdout.take().ok_or("无法读取远程列表")?;
    std::thread::scope(|scope| {
        let reader = scope.spawn(|| parse_listing(stdout, tree, h));
        let mut last = (h.scanned(), std::time::Instant::now());
        loop {
            if h.scanned() != last.0 {
                last = (h.scanned(), std::time::Instant::now());
            }
            if h.is_cancelled() || last.1.elapsed() > Duration::from_secs(120) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(if h.is_cancelled() {
                    "已取消"
                } else {
                    "两分钟无响应，已停止连接"
                }
                .into());
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return Err(format!(
                            "远程列举失败（{status}），请检查连接名、凭据、权限和网络"
                        ));
                    }
                    return reader.join().map_err(|_| "列表解析中断")?;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(80)),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err.to_string());
                }
            }
        }
    })
}
// Consume the array incrementally. A truncated response must never look like a successful scan.
fn parse_listing(input: impl Read, tree: &mut Listing, h: &ScanHandle) -> Result<(), String> {
    use serde::de::{Deserializer, Error, SeqAccess, Visitor};
    struct Items<'a>(&'a mut Listing, &'a ScanHandle);
    impl<'de> Visitor<'de> for Items<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("rclone JSON array")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
            while let Some(e) = seq.next_element::<Entry>()? {
                self.0.add(e, self.1).map_err(A::Error::custom)?;
            }
            Ok(())
        }
    }
    let mut json = serde_json::Deserializer::from_reader(BufReader::new(input));
    json.deserialize_seq(Items(tree, h))
        .and_then(|_| json.end())
        .map_err(|e| format!("远端列表无效 {e}"))
}
fn dav(base: &Url, tree: &mut Listing, h: &ScanHandle) -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let result = runtime.block_on(async {
        let mut task = std::pin::pin!(dav_walk(base, tree, h));
        loop {
            if h.is_cancelled() {
                return Err("已取消".into());
            }
            if let Ok(result) = tokio::time::timeout(Duration::from_millis(80), &mut task).await {
                return result;
            }
        }
    });
    runtime.shutdown_background();
    result
}
async fn dav_walk(base: &Url, tree: &mut Listing, h: &ScanHandle) -> Result<(), String> {
    use reqwest::{Client, Method, redirect::Policy};
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let mut pending = vec![(base.clone(), String::new())];
    while let Some((url, prefix)) = pending.pop() {
        'attempt: for retry in 0..3 {
            if h.is_cancelled() {
                return Err("已取消".into());
            }
            if retry > 0 {
                tokio::time::sleep(Duration::from_millis(100 << retry)).await
            }
            let result=client.request(Method::from_bytes(b"PROPFIND").unwrap(),url.clone())
                .header("Depth","1").header("Content-Type","application/xml")
                .body(r#"<?xml version="1.0"?><propfind xmlns="DAV:"><prop><resourcetype/><getcontentlength/><getlastmodified/></prop></propfind>"#).send().await;
            let mut res = match result {
                Ok(r) if r.status().as_u16() == 207 => r,
                Ok(r) if !r.status().is_server_error() && r.status().as_u16() != 429 => {
                    return Err(format!(
                        "WebDAV 列举失败 {}，请检查地址和权限。认证请使用 rclone。",
                        r.status()
                    ));
                }
                _ if retry < 2 => continue,
                _ => return Err("WebDAV 连接失败，重试两次仍未成功".into()),
            };
            let mut data = vec![];
            loop {
                match res.chunk().await {
                    Ok(Some(chunk)) => {
                        if data.len() + chunk.len() > 32 * 1024 * 1024 {
                            return Err("单目录响应超过 32 MiB，请使用 rclone".into());
                        }
                        data.extend_from_slice(&chunk)
                    }
                    Ok(None) => break,
                    Err(_) if retry < 2 => continue 'attempt,
                    Err(_) => return Err("WebDAV 响应中断".into()),
                }
            }
            let body = std::str::from_utf8(&data).map_err(|_| "WebDAV 返回内容无法读取")?;
            parse_dav(&url, &prefix, body, tree, h, &mut pending)?;
            break;
        }
    }
    Ok(())
}
fn parse_dav(
    url: &Url,
    prefix: &str,
    body: &str,
    tree: &mut Listing,
    h: &ScanHandle,
    pending: &mut Vec<(Url, String)>,
) -> Result<(), String> {
    let doc = roxmltree::Document::parse(body).map_err(|_| "WebDAV XML 无效")?;
    if !doc.root_element().has_tag_name(("DAV:", "multistatus")) {
        return Err("无效的 WebDAV 响应".into());
    }
    let decode = |s: &str| {
        percent_encoding::percent_decode_str(s)
            .decode_utf8()
            .map(|s| s.into_owned())
            .map_err(|_| "路径编码无效")
    };
    let parent = decode(url.path())?;
    let mut seen = false;
    for item in doc
        .root_element()
        .children()
        .filter(|n| n.has_tag_name(("DAV:", "response")))
    {
        if h.is_cancelled() {
            return Err("已取消".into());
        }
        let href = item
            .children()
            .find(|n| n.has_tag_name("href"))
            .and_then(|n| n.text())
            .ok_or("WebDAV 路径缺失")?;
        let mut child = url.join(href).map_err(|_| "WebDAV 路径无效")?;
        if child.origin() != url.origin()
            || !child.username().is_empty()
            || child.password().is_some()
            || child.query().is_some()
            || child.fragment().is_some()
        {
            return Err("拒绝跨站或异常路径".into());
        }
        let path = decode(child.path())?;
        let props = item
            .children()
            .filter(|n| n.has_tag_name("propstat"))
            .filter(|p| {
                p.children().any(|n| {
                    n.has_tag_name("status")
                        && n.text().unwrap_or("").split_whitespace().nth(1) == Some("200")
                })
            })
            .flat_map(|n| n.descendants());
        let get = |tag: &str| props.clone().find(|n| n.has_tag_name(tag));
        let dir = get("resourcetype")
            .ok_or("无法读取 WebDAV 资源类型")?
            .children()
            .any(|n| n.has_tag_name("collection"));
        if path.trim_end_matches('/') == parent.trim_end_matches('/') {
            seen = dir;
            continue;
        }
        let name = path
            .strip_prefix(&parent)
            .ok_or("WebDAV 路径越界")?
            .trim_end_matches('/');
        if !component(name) {
            return Err("WebDAV 子路径无效".into());
        }
        let relative = format!("{prefix}{name}");
        let size = if dir {
            0
        } else {
            get("getcontentlength")
                .and_then(|n| n.text()?.trim().parse().ok())
                .ok_or("WebDAV 未返回文件大小")?
        };
        let mod_time = get("getlastmodified")
            .and_then(|n| chrono::DateTime::parse_from_rfc2822(n.text()?).ok())
            .map(|t| t.to_rfc3339());
        if tree.add(
            Entry {
                path: relative.clone(),
                size,
                is_dir: dir,
                mod_time,
            },
            h,
        )? && dir
        {
            if !child.path().ends_with('/') {
                child
                    .path_segments_mut()
                    .map_err(|_| "目录地址无效")?
                    .push("");
            }
            pending.push((child, format!("{relative}/")));
        }
    }
    if !seen {
        return Err("WebDAV 未确认当前目录".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};
    #[test]
    fn cancels_inflight_webdav() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let src =
            Source::network(&format!("http://{}/root", server.local_addr().unwrap())).unwrap();
        let handle = ScanHandle::new();
        let token = handle.clone();
        let worker = std::thread::spawn(move || src.scan(&token));
        server.set_nonblocking(true).unwrap();
        let wait = std::time::Instant::now();
        let _socket = loop {
            if let Ok(sock) = server.accept() {
                break sock;
            }
            assert!(wait.elapsed() < Duration::from_secs(4));
            std::thread::sleep(Duration::from_millis(10));
        };
        let now = std::time::Instant::now();
        handle.cancel();
        assert_eq!(worker.join().unwrap().unwrap_err(), "已取消");
        assert!(now.elapsed() < Duration::from_secs(2));
    }
    #[test]
    fn network_inputs_are_restricted() {
        for s in [
            "rclone://:sftp:bad",
            "rclone://--bad/a",
            "rclone://ok/../x",
            "https://user:secret@example.com",
            "http://example.com",
            "https://example.com/?token=x",
        ] {
            assert!(Source::network(s).is_err(), "{s}")
        }
        let Source::Remote(spec) = Source::network("rclone://store/my bucket/test").unwrap() else {
            panic!()
        };
        assert_eq!(spec, "store:my bucket/test");
    }
    #[test]
    fn listing_aggregates_implicit_folders_and_rejects_truncation() {
        let source = Source::network("rclone://store/").unwrap();
        let mut h = ScanHandle::new();
        h.rules = std::sync::Arc::new(crate::exclusions::Rules::parse("*.log").unwrap());
        let mut tree = Listing::new(source.path());
        let payload = r#"[
{"Path":"sub/文档.txt","Size":12,"IsDir":false,"ModTime":"2026-01-01T00:00:00Z"},
{"Path":"sub","Size":-1,"IsDir":true},
{"Path":"sub/more/path","Size":8,"IsDir":false},
{"Path":"ignore.log","Size":99,"IsDir":false}
]"#;
        parse_listing(payload.as_bytes(), &mut tree, &h).unwrap();
        let root = tree.finish(&h).unwrap();
        assert_eq!((root.files, root.dirs, root.size), (2, 2, 20));
        assert!(crate::find_node(&root, &root.path.join("sub/more/path")).is_some());
        for invalid in ["[", r#"[{"Path":"../../oops","Size":1,"IsDir":false}]"#] {
            assert!(
                parse_listing(invalid.as_bytes(), &mut Listing::new(source.path()), &h).is_err()
            );
        }
        h.cancel();
        assert!(source.scan(&h).is_err());
    }
    fn response(path: &str, folder: bool) -> String {
        let kind = if folder { "<d:collection/>" } else { "" };
        format!(
            "<d:response><d:href>{path}</d:href><d:propstat><d:prop><d:resourcetype>{kind}</d:resourcetype><d:getcontentlength>42</d:getcontentlength></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
        )
    }
    #[test]
    fn dav_rejects_cross_origin() {
        let xml = format!(
            "<d:multistatus xmlns:d='DAV:'>{}{}</d:multistatus>",
            response("/", true),
            response("https://bad.invalid/x", true)
        );
        let url = Url::parse("https://good.invalid/").unwrap();
        assert!(
            parse_dav(
                &url,
                "",
                &xml,
                &mut Listing::new("test".into()),
                &ScanHandle::new(),
                &mut vec![]
            )
            .is_err()
        );
    }
    #[test]
    fn dav_real_http_depth_retry_unicode_and_aggregation() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let src =
            Source::network(&format!("http://{}/root", server.local_addr().unwrap())).unwrap();
        let worker = std::thread::spawn(move || {
            for (i, p) in ["/root/", "/root/", "/root/sub/"].iter().enumerate() {
                let (mut sock, _) = server.accept().unwrap();
                let mut reader = BufReader::new(&sock);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(line.starts_with(&format!("PROPFIND {p} ")));
                let mut headers = String::new();
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    headers.push_str(&line.to_lowercase())
                }
                assert!(headers.contains("depth: 1"));
                let size = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                reader.read_exact(&mut vec![0; size]).unwrap();
                if i == 0 {
                    write!(
                        sock,
                        "HTTP/1.1 503 Busy\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    continue;
                }
                let xml = format!(
                    "<d:multistatus xmlns:d='DAV:'>{}{}</d:multistatus>",
                    response(p, true),
                    if i == 1 {
                        response("/root/sub/", true)
                    } else {
                        response("/root/sub/%E6%96%87.txt", false)
                    }
                );
                write!(sock,"HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}",xml.len()).unwrap();
            }
        });
        let tree = src.scan(&ScanHandle::new()).unwrap();
        worker.join().unwrap();
        assert_eq!((tree.files, tree.dirs, tree.size), (1, 1, 42));
        assert_eq!(tree.children[0].children[0].name, "文.txt");
    }
}
