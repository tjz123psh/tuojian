# tuojian（拓笺）

[![CI](https://github.com/tjz123psh/tuojian/actions/workflows/ci.yml/badge.svg)](https://github.com/tjz123psh/tuojian/actions/workflows/ci.yml)

面向 Arch Linux / Wayland 的原生截图工具，采用 Rust + **GPUI**「古籍笺纸 · 乌丝栏」单主题前端（`tuojian-gpui`），零毛玻璃，纯 Rust 标注渲染管线。

[使用手册](<docs/USAGE.md>) · [全部文档](<docs/README.md>) · [开发与发布](<docs/DEVELOPMENT.md>) · [贡献约定](<CONTRIBUTING.md>) · [更新记录](<CHANGELOG.md>)

## 功能

- **区域截图**：优先走 GPUI 原生 `zwlr_layer_shell_v1` `Overlay` 层即时定格画面（无平铺弹跳与窗口圆角内缩；不支持该协议的合成器自动回退全屏），并行预抓取底图，双显卡休眠独显场景下自动选用活跃集显 Vulkan ICD。
- **分类标注（7 大组 · 13 工具）**：主栏收束为 `选区 / 笔迹 / 线条 / 形状 / 标记 / 脱敏 / 取色`，次栏展开子工具并记忆上次选择；`tiny-skia` + `cosmic-text` 纯 Rust 单一渲染真相源，拖拽期零拷贝 GPU 预览、马赛克/模糊脏矩形补丁与 `O(W×H)` 滑动窗口盒式模糊。普通截图工具栏仅在松手完成框选后显现；长图/录屏框选期间不出现工具栏。**隐藏敏感内容请使用实色遮挡并检查范围；马赛克和模糊不能保证隐私。**
- **长截图与展卷编辑**：持久 `zwlr_layer_shell` / `zwlr_screencopy_manager_v1` 连续采集（`grim` 回退）与背压队列，支持上下回滚与大面积留白页面的双向拼接；4 条穿透式「乌丝朱砂」外置边框严格置于选区外侧，悬浮控制笺提供实时画面与位置标尺；完成后自动在「展卷」预览窗打开，并支持内联标注编辑。
- **原生录屏（无控制笺）**：仅使用 `gpu-screen-recorder` 单后端（支持核显 VA-API 硬件编码，无 `wf-recorder` 兜底）；默认开启系统音轨（`default_output`）、默认保存至 `~/Videos/录屏`，奇数选区自动偶数对齐。不弹悬浮控制笺以免入镜——全屏录屏零窗口阻塞运行，区域录屏仅在选区外侧保留 4px 穿透边框；通过系统托盘「停止录屏 / 取消录屏」或 `tuojian record`（`SIGUSR1` 保存）/ `tuojian record --cancel`（`SIGUSR2` 丢弃）结束。
- **钉图（Pin）**：无边框边缘贴合窗口，普通滚轮直接以 `125Hz` 指数平滑动画等比缩放窗口大小（`0` 键复位），支持拖拽移动、识字、复制与落盘。
- **OCR 与翻译**：本地 Tesseract 离线识别，或调用 OpenAI 兼容视觉/文本接口，支持备用模型与术语表。
- **工作台与托盘**：5 标签宣纸界面（常规 / 接口 / 识译 / 长卷 / 录屏，原子写入配置、文件名模板预览、连接测试、开机自启开关）及精简分组的系统原生 `ksni` 托盘（移除顶部只读信息行，录屏中原地切换「停止录屏 / 取消录屏」）。

## 界面预览

旧版阶段截图见 [docs/screenshots/](<docs/screenshots/>) 与 [文档导航](<docs/README.md>)，实际外观以已安装的 `0.4.0` GPUI「古籍笺纸 · 乌丝栏」版本为准。

## 系统要求

- 当前发行目标：Arch Linux x86_64、Wayland（单输出主流程已实机验收于 niri 1920×1080 `scale=1`；多输出、混合缩放与 HDR 尚未复测）。
- 图形与桌面运行库：`glib2`（`tuojian-ui` 伴生进程使用 `gio` / `glib`，已完全移除 `gtk4` / `gtk4-layer-shell` 依赖）、`wayland`、`libxkbcommon`、`libxkbcommon-x11`、`fontconfig`、`freetype2`、`vulkan-icd-loader`。
- 外部工具：`wl-clipboard`、`libnotify`、`grim`（wlroots 会话）与 Tesseract（含 `eng` / `chi_sim` 语言包）；可选 `gpu-screen-recorder`（用于原生录屏，缺失不影响截图/长图/OCR）。
- 普通用户无需 Rust 工具链，无需在本机编译。API OCR 与翻译需要自行配置兼容服务；本地 OCR 不需要外部服务。

## 安装与版本管理

### 一键安装与升级

```sh
curl -fsSL https://github.com/tjz123psh/tuojian/releases/latest/download/install.sh | bash
```

脚本下载发行包、校验 SHA256，检查并补齐系统依赖（运行库与 `wl-copy`、`notify-send`、`tesseract` 语言包、以及 wlroots 会话需要的 `grim`），全部就绪后交给版本管理器安装，**不从源码构建，也不写入合成器快捷键配置**。Arch 缺包时会询问提权，取消或补齐失败则不开始安装。`--no-deps` 可跳过全部系统包处理。

### 管理已安装版本

```sh
tuojian --version
tuojian build-info --json
tuojian release status --json
tuojian release rollback
tuojian release repair
tuojian release uninstall --yes
```

回退只切换程序和资源，不用旧配置覆盖新设置。截图、设置、恢复图片和用户改动不会被当作缓存删除。发行清单与故障恢复见 [发布格式](<docs/RELEASE_FORMAT.md>)。

## 使用

```sh
tuojian region             # 区域截图（tuojian-gpui）
tuojian long               # 开始/完成长截图（tuojian-gpui）
tuojian record             # 框选并立即录屏；再执行一次停止并保存
tuojian record --fullscreen # 无窗口全屏录屏；再执行一次停止并保存
tuojian record --cancel    # 取消当前录屏并丢弃临时文件
tuojian pin-last           # 钉住剪贴板图片（tuojian-gpui）
tuojian panel              # 打开 5 标签工作台与设置（tuojian-gpui）
tuojian preview image.png  # 打开「展卷」查看器与内联标注（tuojian-gpui）
tuojian recover list       # 查看待恢复图片（tuojian-ui 伴生）
tuojian status             # 当前截图服务状态
tuojian doctor             # 环境诊断（含可选 recorder 检查）
```

完整命令、快捷键、模型配置与故障排查见 [使用手册](<docs/USAGE.md>)。

## 配置和文件位置

配置模板为 [config.toml.example](<config.toml.example>)；默认配置在 `~/.config/tuojian/config.toml`，程序版本在 `~/.local/lib/tuojian`（5 个可执行文件：`tuojian`、`tuojianctl`、`tuojian-gpui`、`tuojian-tray`、`tuojian-ui`），日志在 `~/.local/state/tuojian/service.log`。

## 仓库结构

| 目录或入口 | 内容 |
| --- | --- |
| [crates](<crates/>) | 8 个 Rust crate（新增 `tuojian-gpui`；`tuojian-ui` 已精简为快捷键 portal 与恢复宿主） |
| [contrib](<contrib/>) | 发行模板、systemd 服务、图标与显式桌面配置示例 |
| [tests](<tests/>) | 安装器、发布包、portal 与故障路径测试 |
| [tools](<tools/>) | 打包、OCR 合成回归与辅助工具 |
| [docs](<docs/README.md>) | 使用、开发与历史验收文档 |
| [install-release.sh](<install-release.sh>) | 默认二进制安装入口，发布时命名为 `install.sh` |

## 构建与验证

默认由 Arch Linux CI 执行完整编译、strict clippy、Rust 测试、依赖审计、portal D-Bus 集成测试和安装/发布故障矩阵。本地轻量检查与发布步骤见 [贡献约定](<CONTRIBUTING.md>) 和 [开发与发布](<docs/DEVELOPMENT.md>)。

## 架构文档

- [DESIGN](<DESIGN.md>)：当前进程边界、crate 划分与实现取舍。
- [PERFORMANCE](<PERFORMANCE.md>)：带日期与环境说明的历史测量记录。
- [ARCHITECTURE](<ARCHITECTURE.md>)：最初 Rust 重写时的需求背景，以当前代码和 `DESIGN.md` 为准。
- [文档导航](<docs/README.md>)：其余兼容性与历史阶段记录。

## 许可证

[MIT](<LICENSE>)
