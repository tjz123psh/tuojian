# tuojian（拓笺）

[![CI](https://github.com/tjz123psh/tuojian/actions/workflows/ci.yml/badge.svg)](https://github.com/tjz123psh/tuojian/actions/workflows/ci.yml)

面向 Arch Linux / Wayland 的原生截图与录屏工具，采用 Rust + GPUI「古籍笺纸 · 乌丝栏」单主题界面，零 GTK4 依赖、零毛玻璃。

[使用手册](<docs/USAGE.md>) · [文档导航](<docs/README.md>) · [开发与发布](<docs/DEVELOPMENT.md>) · [更新记录](<CHANGELOG.md>)

## 功能

- **区域截图**：原生 `LayerShell` 即时定格（无平铺弹跳），不支持时自动回退全屏。
- **分类标注**：7 组 13 工具（选区 / 笔迹 / 线条 / 形状 / 标记 / 脱敏 / 取色），Lucide 单色图标、松手后显现工具栏；遮挡敏感内容请用实色遮挡。
- **长截图**：4px 外置穿透边框 + 悬浮控制笺，支持上下回滚与留白页拼接，完成后在「展卷」分块预览并内联标注（支持超大长图视口裁剪）。
- **录屏**：基于 `gpu-screen-recorder`（默认系统音轨、存至 `~/Videos/录屏`，支持文件名模板与编码×容器校验），无悬浮控制笺；区域仅留外置边框，全屏零窗口运行。
- **钉图（Pin）**：无边框置顶窗，滚轮平滑等比缩放（`0` 键复位）。
- **OCR 与翻译**：本地 Tesseract 离线识字，或 OpenAI 兼容接口识字/翻译。
- **工作台与托盘**：6 标签宣纸墨竹设置面板（含热键页、`Ctrl+1`–`6` / `Ctrl+S` / 未保存关闭提示）与精简 `ksni` 系统托盘（含重复上次选区、取色；录屏中原地切换「暂停/继续 · 停止 · 取消」）。

## 安装

```sh
curl -fsSL https://github.com/tjz123psh/tuojian/releases/latest/download/install.sh | bash
```

自动校验 SHA256 并检查补齐运行库（加 `--no-deps` 跳过系统包处理），不从源码编译、不改合成器快捷键。版本管理见 `tuojian release status|rollback|repair|uninstall --yes`。

## 常用命令

```sh
tuojian region              # 区域截图
tuojian long                # 开始 / 完成长截图
tuojian record              # 框选录屏；再执行一次停止保存
tuojian record --fullscreen # 全屏录屏；再执行一次停止保存
tuojian record --cancel     # 取消录屏并丢弃临时文件
tuojian pin-last            # 钉住剪贴板图片
tuojian panel               # 打开工作台
tuojian doctor              # 环境诊断
```

## 系统要求

- Arch Linux x86_64、Wayland（目前仅单屏 niri `1920×1080 scale=1` 实测；**KDE `KWin ScreenShot2` 捕获在 0.4.x GPUI 中暂未接入**，HiDPI 缩放、多屏与 HDR 亦待后续适配/复测）。
- 运行库：`glib2`、`wayland`、`libxkbcommon`、`libxkbcommon-x11`、`fontconfig`、`freetype2`、`vulkan-icd-loader`。
- 工具：`wl-clipboard`、`libnotify`、`grim`（wlroots）、`tesseract`（含 `eng` / `chi_sim`）；可选 `gpu-screen-recorder`（录屏）。

配置位于 `~/.config/tuojian/config.toml`（模板见 [config.toml.example](<config.toml.example>)），程序位于 `~/.local/lib/tuojian`，日志位于 `~/.local/state/tuojian/service.log`。

## 更多文档

- [使用手册](<docs/USAGE.md>) · [设计说明](<DESIGN.md>) · [发布格式](<docs/RELEASE_FORMAT.md>) · [贡献约定](<CONTRIBUTING.md>)

## 许可证

[MIT](<LICENSE>)
