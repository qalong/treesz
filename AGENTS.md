# TreeSZ 项目规则

> 会话启动自动加载。单一规则源；进度看 `ROADMAP.md`，流水看 `.workbuddy/memory/`。
> 定位：Rust 2024 + GPUI 的 Windows 目录空间分析器；小巧高效是硬指标。

## 技术栈

Rust 2024 / `gpui-kit =0.11.0`（锁定勿升）/ rayon / rfd / raw-window-handle 0.6 / reqwest 0.12 (blocking+json) / serde / embed-resource 3.0。
Release：`opt-level="s"` + thin LTO + `panic="abort"` + `strip=symbols`；产物约 14 MB、GUI 子系统无控制台。

## 目录

- `src/`：`main.rs`(UI/标题栏/更新下载，超大单文件) · `scanner`(扫描) · `analysis`(Top N/老文件/分布/CSV) · `treemap`(布局) · `format` · `config`(持久化) · `logging`(零依赖日志)
- `assets/` 图标 · `build.rs` 嵌图标 · `.github/workflows/release.yml` 发版
- `local/` 本地文档永不上传；`target/` `.workbuddy/` `*.log` 均 gitignore
- 运行时：日志 exe 旁 `logs/treesz.log`（失败回退 `%APPDATA%/treesz/logs/`）· 配置 `%APPDATA%/treesz/config.ini` · 更新包 `%USERPROFILE%/Downloads/`

## 编码规矩

1. 加依赖先论证必要性，能用标准库就不引第三方。
2. 构建/检查/测试一律 `--offline`。
3. `main.rs` 不加 `#[test]` 模块（触发递归限制且与 clippy 冲突），测试写在各模块。
4. `this.update(...)` 返回 `Result`，用 `let _ =` 忽略；`logging::*` 不要传多余的 `&format!()`。
5. `reqwest::blocking::Response` 无 `chunk()`，用 `Read::read` + buffer；网络走后台线程，进度用 `Arc<AtomicU64>`。
6. 日志统一走 `logging::{info,warn,error}`，关键路径留日志。
7. 只做分析展示：不删除/移动/重命名文件，不跟随符号链接。
8. 引入新库先查本机 registry 源码确认签名，别照抄网上旧片段。

## 已知坑

- `panic="abort"` 下 panic 可能来不及 flush；日志每条立即刷盘。
- 查 GitHub API 用 `curl` + `nocache` 参数（WebFetch 有约 15 分钟缓存）；gh CLI 未登录但 git 凭证可 push。
- 区分「用户拍板」与「AI 建议」，未经同意不把建议写成决定。

## 质量门禁

```bash
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings   # 零警告
cargo build --release --offline
```

UI/启动改动再做启动冒烟（看日志与进程存活）。

## 发版

推 `v*` tag 触发自动发布。步骤：①确认工作区干净+查远端 → ②bump `Cargo.toml` 版本并 `cargo check --offline` 同步 lock → ③跑门禁 → ④commit → `git tag -a vX.Y.Z` → push main 与 tag → ⑤`curl` 核验 Actions `conclusion=success` → ⑥核验 `releases/tags/vX.Y.Z` 附件与 `releases/latest`。
提交信息：Conventional Commit（`feat/fix/chore/docs`）+ 中文说明改了什么。

## 更新机制

启动静默 `check_update(false)`；标题栏按钮显示：检查中 / 已是最新（5 秒后恢复）/ 新版本 vX（高亮）/ 失败（tooltip）。手动 `check_update(true)` 弹窗；下载 zip 到 Downloads，`.part` 原子改名，优先 assets 中的 `windows-x64.zip`。

## 协作

- 中文、直接给结论不客套；先查文件再提问。
- 删除文件、改规则、对外发布、花钱前先确认。
- 实质工作后追加 `.workbuddy/memory/YYYY-MM-DD.md`（只记结论与决策）。
- 用户偏好先手动测试再发版，不擅自发版。

## 维护本文件

随项目演进自动提炼：新增功能/模块、改动约定、踩到新坑、发版完成后，主动把长期有效的内容更新进来，删掉过时内容。保持精简、单一来源，不记流水账与临时状态；规则只改这里，`CLAUDE.md` 仅做指向。
