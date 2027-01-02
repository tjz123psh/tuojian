# 使用手册

[返回项目首页](../README.md) · [文档导航](README.md)

## 标注与隐私

标注工具栏收束为 **7 个类别组**（数字键 `1`–`7`，连按同一数字键可在组内循环切换子工具，每组自动记住上次选中的子工具）：

| 键位 | 类别 | 子工具 |
| --- | --- | --- |
| `1` | 选区 | 选区（拖动/调整 8 控制点） |
| `2` | 笔迹 | 画笔、荧光 |
| `3` | 线条 | 直线、箭头（按住 `Shift` 吸附 45°） |
| `4` | 形状 | 方框（空心/实心、直角/圆角）、椭圆（空心/实心） |
| `5` | 标记 | 序号印章、文字（支持 `fcitx5` 中文输入） |
| `6` | 脱敏 | 遮挡、马赛克、模糊 |
| `7` | 取色 | 取色器（点击采样并复制 `#RRGGBB`） |

`Ctrl+Z` 撤销，`Ctrl+Shift+Z` / `Ctrl+Y` 重做，`Ctrl+C` 复制，`Enter` / `Ctrl+S` 落盘，`Esc` 或右键取消。普通截图工具栏只在松手结束框选后出现；长截图与录屏框选过程中全程不显示工具栏。

**实色遮挡**以精确整数像素直接覆盖目标区域，适合遮住敏感内容（仍需核对覆盖范围）；马赛克与模糊始终读取原始未标注底图，仅提供**视觉弱化，不保证敏感内容无法辨认或推测**，不能代替实色遮挡。取色同样读取原始截图。

## 使用

```sh
tuojian region             # 区域截图
tuojian long               # 开始/完成长截图
tuojian record             # 框选并立即开始录屏；再执行一次停止保存
tuojian record --fullscreen # 无窗口全屏录屏；再执行一次停止保存
tuojian record --audio off # 临时覆盖音轨（off | system | mic | both）
tuojian record --cancel    # 取消当前录屏并丢弃临时文件
tuojian pin-last           # 钉住剪贴板中的图片
tuojian panel              # 打开工作台与偏好设置
tuojian preview image.png  # 打开图片/长图查看器
tuojian recover list       # 列出交接失败后保留的恢复图片
tuojian recover open ID    # 按编号重新打开，仍保留恢复副本
tuojian recover discard ID # 明确删除指定恢复副本，不删除另存的图片
tuojian status             # 查看控制服务状态
tuojian doctor             # 完整环境诊断
tuojian shortcuts          # 查看应用全局快捷键的实际状态
tuojian shortcuts enable   # 启用并申请系统授权
tuojian shortcuts disable  # 停用应用绑定，不动旧桌面配置
tuojian shortcuts configure # 打开系统快捷键配置（需要接口版本2）
tuojian restart            # 重启控制服务
tuojian logs               # 查看服务日志
```

建议组合键（实际以系统授权返回为准）：

| 快捷键 | 动作 |
| --- | --- |
| `Mod+Print` | 区域截图 |
| `Mod+Shift+Print` | 开始或完成长截图 |
| `Mod+Ctrl+Print` | 钉住剪贴板图片 |

Tuojian 通过 XDG GlobalShortcuts 注册并处理全局按键。**当前 0.4.x GPUI 工作台暂未内建“快捷键”页**，请使用 `tuojian shortcuts enable` / `status` 管理或配置合成器快捷键（系统可能要求授权，以 `tuojian shortcuts status` 返回的实际组合键为准）。**桌面后端必须支持此接口；仅能枚举接口不等于能成功绑定。** （注：KDE Plasma 6.8.1 的 `ScreenShot2` 与 portal v2 实测来自已退役的 `0.3.x` GTK4 版本；`0.4.x` GPUI 尚未重新接入 `KWin ScreenShot2` 捕获。）本机 niri + GNOME portal 的历史拒绝记录见[兼容性与高速滚动记录](archive/SHORTCUTS_AND_SPEED.md)。

旧配置不会自动删除。`tuojian shortcuts legacy-list` 只读检查旧绑定；`install` / `remove` 子命令仅保留为显式传统兼容入口。版本化安装器不再自动写旧配置，即使环境中残留旧安装开关也不会恢复已移除的绑定。兼容示例在 `contrib/`：

- `niri-tuojian.kdl`（KDE 使用系统快捷键授权，不写入配置文件）

## 钉图

钉图窗口不显示系统标题栏与阴影外框。拖动图片可移动窗口；**普通滚轮**平滑等比缩放钉图窗口大小（`125Hz` 缓动动画，`0` 键复位 `100%`）；底部纸签提供「识字 / 复制 / 落盘 / ×」，`Esc` / `q` 也可关闭。在 niri 上建议配合 `open-floating true` 窗口规则避免首帧平铺晃屏。

## 长截图

Wayland 普通应用无法安全合成全局滚轮事件，所以 tuojian 不做自动滚动：

1. 执行 `tuojian long`、在选区工具栏点击「长图」，或使用已授权/配置的长截图快捷键；
2. 框选目标区域后自动呈现 4 条穿透式「乌丝朱砂」外置边框（严格置于选区外侧，绝不入镜）；
3. 手动垂直滚动目标窗口（基于持久 `zwlr_screencopy_manager_v1` 采集与双向拼接，支持上下回滚与大面积留白页）；控制笺按「右 → 左 → 下 → 上（底边锚定，展开不压选区）→ 紧凑横条 → 紧凑竖条 → 隐藏」停靠，支持暂停/继续与「览卷/收卷」实时画面及位置标尺；
4. 再次执行同一动作完成，或在控制笺聚焦时按 `Enter`（`Space` 暂停/继续、`p` 览卷/收卷、`Esc` 取消）；
5. 完成后按偏好保存/复制，并始终在「展卷」预览窗打开结果，方便立即审阅、内联标注编辑、钉图或查看告警。

采样期间请保持选区和窗口尺寸不变。透明终端的壁纸属于视口固定背景，合成后的 RGB 截图无法还原透明度；需要干净长图时请临时关闭终端透明度，并尽量把滚动条排除在选区外。

## 录屏

原生录屏仅使用 `gpu-screen-recorder` 单后端（不做 `wf-recorder` 兜底；缺失时提示安装并退出，可通过 `tuojian doctor` 检查 `recorder` 项）：

1. **开始录制**
   - **区域录屏**：托盘点「录屏（区域）」、执行 `tuojian record`，或在普通截图工具栏中点击「录屏」（松手/点击后立即关闭选区工具栏并开录，仅在选区外侧保留 4px 穿透边框，不入镜）。
   - **全屏录屏**：托盘点「录屏（全屏）」或执行 `tuojian record --fullscreen`（纯无窗口运行，零 Vulkan/GPUI 界面元素）。
   - 录屏不弹悬浮控制笺，避免控件进入录制画面。默认输出目录为 `~/Videos/录屏`，默认开启系统音轨（`system` / `default_output`），奇数选区宽高自动向下对齐至偶数（至少 2×2）。
2. **结束与取消**
   - **停止并保存**：托盘「录屏」分组原地切换为 **「停止录屏」**；或再次执行 `tuojian record`（向当前会话发送 `SIGUSR1` 收尾封装索引并弹保存通知）。
   - **取消并丢弃**：托盘点击 **「取消录屏」**；或执行 `tuojian record --cancel`（发送 `SIGUSR2`，停止编码器并删除未完成临时文件）。

可在工作台「卷伍 · 录屏」调整保存目录、帧率（1–240）、默认音轨（`静音 / 系统音 / 麦克风 / 双音轨`）、编码（`H.264 / HEVC / AV1 / VP9`）、画质档位（`均衡 / 高清 / 极清 / 原画`）、封装格式（`MP4 / MKV / WebM`）和是否录制鼠标指针；也可用 `--audio` 在命令行临时覆盖音轨。

## 托盘菜单

系统原生 `ksni` 托盘图标与悬停提示反映当前服务与录制状态，菜单顶部不显示只读版本/构建信息，按功能分为：

- **截图与贴图**：`区域截图`、`长截图`（运行中变为 `完成长截图`）、`钉住剪贴板`
- **录屏**：空闲时为 `录屏（区域）` / `录屏（全屏）`；录屏进行中原地切换为 `停止录屏` / `取消录屏`
- **工作台与偏好**：`打开工作台`、`截图后保存`、`截图后复制`
- **诊断维护与退出**：`运行诊断`、`重启截图服务`、`退出托盘`

## 配置和文件位置

主配置文件：

```text
~/.config/tuojian/config.toml
```

示例见 [`config.toml.example`](../config.toml.example)。如果该文件不存在，tuojian 会使用内置默认值；为便于旧用户迁移，也会只读回退到 `~/.config/pngshot/config.toml`，绝不会写入旧路径。

### 工作台与设置

托盘菜单选「打开工作台」（或左键点击托盘图标），也可以执行 `tuojian panel`。工作台采用宣纸「古籍笺纸 · 乌丝栏」单主题，左侧按 5 个页签组织：

- **壹 · 常规**：默认保存/复制/完成后打开查看器、开机随席驻留、保存目录与文件名模板预览。
- **贰 · 接口**：OpenAI 兼容 `base_url`、内联秘钥（默认遮蔽，0600 原子落盘）、环境变量名、HTTP 代理、超时与「测通并取模型」。
- **叁 · 识译**：内置 Tesseract 与 API 视觉模型切换、语言包/预处理/放大倍数、翻译主模型/备用模型/目标语言与术语表。
- **肆 · 长卷**：最小采样间隔、最小有效位移、最大重叠差异与抓屏/窗口适配诊断。
- **伍 · 录屏**：保存目录（留空默认 `~/Videos/录屏`）、帧率、默认音轨、视频编码、画质档位、封装格式、鼠标指针与 `gpu-screen-recorder` 状态。

所有改动仅在点击「落盘保存」后通过跨进程锁与三方合并原子写入 `~/.config/tuojian/config.toml` 与 `tray.json`（权限 `0600`），下一次截图/长截图/录屏自动生效。开机自启关闭选择在升级与回退后保留；`Esc` 关闭窗口。

- **模型接入**
  - 接口：根地址（`base_url`）、密钥、密钥所在的环境变量名、单次请求超时、HTTP 代理；「测试连接」会请求 `/models` 验证地址与密钥。密钥优先取这里填的值，其次取指定的环境变量，最后回退 `TUOJIAN_API_KEY` / `OPENAI_API_KEY`；本机地址（如 Ollama）可以完全不填密钥。
  - 模型：点「获取模型」从接口读回真实模型名，填进「翻译模型」和「OCR 视觉模型」两个选择器。选择器**既能点选也能手写**：右侧按钮展开可搜索的列表，点一行即填入；手写的名字如果不在获取到的列表里，面板会立刻标红提示（这是最常见的一类 404 来源）。
- **识别与翻译**：目标语言、备用模型；OCR 引擎二选一（内置 Tesseract / API 视觉模型）、Tesseract 语言包、图像预处理、放大倍数、视觉模型超时。
- **截图与输出**：「截图后保存 / 复制」开关；复制开关只控制普通截图，长图完成后默认自动复制。较长页面可上下滚动，底部保存操作固定可达。

代理那一项：接口在墙外（OpenAI、Google）时必须填，例如 `http://127.0.0.1:7890`；留空则依次读 `HTTPS_PROXY` / `ALL_PROXY` / `HTTP_PROXY`，填 `none` 表示强制直连。注意 systemd 启动的服务看不到你 shell 里 export 的变量，所以写进配置文件（面板）比依赖环境变量可靠。

保存后面板会把配置写到下面的配置文件（原子替换、权限 0600），**下一次**截图或长截图自动生效，不需要重启服务。

### 模型接口

翻译与 API 视觉 OCR 都走同一个 OpenAI 兼容接口，即 `POST {base_url}/chat/completions`：

- 翻译：把待翻译文本作为一条 user 消息发出，只有被上游明确拒绝（4xx/5xx 且服务端说明原因）时才按 `fallback_models` 换下一个模型；网络或本机错误不会把整组模型重试一遍。结果窗口底部会显示这次用的是哪个模型（原文已是目标语言时也会说明）。
- API OCR：把选区 PNG 以 data URL 放进消息里，要求模型"只输出图片中的文字"。模型留空时复用 `[llm].model`。

密钥建议放在环境变量里（`TUOJIAN_API_KEY`，或配置中 `api_key_env` 指定的名字）；直接写进 `config.toml` 也可用，但文件是明文。

**两种常见失败与对策**：

| 现象 | 原因与做法 |
| --- | --- |
| `连接失败：连接 <host> 超时（N 秒）` | 地址不可达（墙、断网、写错）。接口在墙外时在面板「HTTP 代理」里填本地代理，例如 `http://127.0.0.1:7890`；也可以换一个可达的 OpenAI 兼容服务（DeepSeek、OpenRouter、阿里云百炼等在国内可直连） |
| `接口可达，但模型 X 不在返回的 N 个模型里` | 地址和密钥都对，模型名写错了。例如 Google 的 OpenAI 兼容端点（`.../v1beta/openai`）用 `gemini-2.5-flash` 这类模型名，填 `gpt-4o-mini` 只会在真正翻译时 404 |

其他路径：

```text
~/.config/tuojian/tray.json             托盘保存/复制偏好
~/.local/state/tuojian/service.log       服务日志
~/Pictures/Screenshots/                 截图输出
~/Videos/录屏/                          录屏默认输出
$XDG_RUNTIME_DIR/tuojian/control.sock    用户私有控制 socket
```

常用运行期覆盖：

| 环境变量 | 用途 |
| --- | --- |
| `TUOJIAN_RUNTIME_DIR` | 覆盖 runtime/socket 目录，主要用于测试隔离 |
| `TUOJIAN_RENDERER` | 覆盖 overlay 默认使用的 Cairo GSK renderer |
| `TUOJIAN_TRACE` | 输出 `tuojian-ui` 启动阶段打点；**变量存在即启用**（写成 `0` 也生效） |
| `TUOJIAN_OCR_TRACE=1` | 输出 OCR 候选、PSM、耗时和置信度（不输出识别文本）；**必须精确为 `1`** |
| `TUOJIAN_LONGSHOT_TRACE=1` | 输出长截图生命周期、队列和拼接数值 trace；不记录像素或运行期文本；**必须精确为 `1`** |
| `TUOJIAN_LONGSHOT_BACKEND=grim` | 强制长截图改走 `grim` 调试（仅 wlroots）；当前 `0.4.x` GPUI 暂未接入 KDE `KWin ScreenShot2` |
| `TUOJIAN_ICON_PATH` | 覆盖托盘图标目录 |
| `TUOJIAN_API_KEY` | 模型接口密钥（默认读取的名字；也可在 `[api] api_key_env` 里改成别的变量） |
| `OPENAI_API_KEY` | 后备密钥变量，兼容只设置了它的旧配置 |
