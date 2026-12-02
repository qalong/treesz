#!/usr/bin/env bash
# 把 release 二进制打包成 macOS 的 TreeSZ.app。
#
# 为什么需要它：macOS 没有 Windows 的 windows_subsystem 链接器标志。Finder
# 双击「裸 Mach-O 二进制」会用 Terminal 打开并显示控制台；只有 .app bundle
# 才能作为 GUI 应用启动、不弹控制台。CI 发布包用的就是同样的打包逻辑。
#
# 用法（在仓库根目录执行）：
#   ./scripts/package-macos.sh                 # 打包当前架构 → dist/TreeSZ.app
#   ./scripts/package-macos.sh --run           # 打包后用 open 启动（无控制台）
#   ./scripts/package-macos.sh --target aarch64-apple-darwin
#   ./scripts/package-macos.sh --target x86_64-apple-darwin
set -euo pipefail

cd "$(dirname "$0")/.."

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
if [[ -z "$version" ]]; then
  echo "无法从 Cargo.toml 读取版本号" >&2
  exit 1
fi

target=""
run_app=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --target)
      target="${2:-}"
      [[ -n "$target" ]] || { echo "--target 缺少参数" >&2; exit 1; }
      shift 2
      ;;
    --run)
      run_app=1
      shift
      ;;
    --version)
      version="${2:-}"
      [[ -n "$version" ]] || { echo "--version 缺少参数" >&2; exit 1; }
      shift 2
      ;;
    -h|--help)
      sed -n '2,10p' "$0"
      exit 0
      ;;
    *)
      echo "未知参数: $1" >&2
      exit 1
      ;;
  esac
done

if [[ -z "$target" ]]; then
  case "$(uname -m)" in
    arm64)  target="aarch64-apple-darwin" ;;
    x86_64) target="x86_64-apple-darwin" ;;
    *) echo "不支持的 CPU 架构: $(uname -m)" >&2; exit 1 ;;
  esac
fi

case "$target" in
  aarch64-apple-darwin) arch="arm64" ;;
  x86_64-apple-darwin)  arch="x64" ;;
  *) echo "不支持的 target: $target（仅支持 aarch64/x86_64-apple-darwin）" >&2; exit 1 ;;
esac

echo "==> 构建 release: $target"
cargo build --release --target "$target"

bin="target/$target/release/treesz"
if [[ ! -x "$bin" ]]; then
  echo "找不到可执行文件: $bin" >&2
  exit 1
fi

app="dist/TreeSZ.app"
echo "==> 打包 $app ($arch, v$version)"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/treesz"
cp assets/treesz.icns "$app/Contents/Resources/treesz.icns"
cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>zh_CN</string>
  <key>CFBundleExecutable</key><string>treesz</string>
  <key>CFBundleIconFile</key><string>treesz.icns</string>
  <key>CFBundleIdentifier</key><string>com.qalong.treesz</string>
  <key>CFBundleName</key><string>TreeSZ</string>
  <key>CFBundleDisplayName</key><string>TreeSZ</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
plutil -lint "$app/Contents/Info.plist"
echo "==> 完成: $app"

if [[ "$run_app" -eq 1 ]]; then
  echo "==> 通过 LaunchServices 启动（不弹控制台）"
  open "$app"
fi
