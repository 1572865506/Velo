# Velo

Velo 是一个面向 Windows 的轻量看图与 PDF 文档查看器，使用 Rust 与 [GPUI](https://github.com/zed-industries/zed)（Zed 的 UI 框架）构建。

界面采用紧凑的自绘标题栏与暗色/浅色双主题，重点优化大图、超大 PDF、PSD/PSB 等重型文件的打开速度、内存占用与缩放清晰度。

## 功能特性

- **图片浏览**：适应窗口 / 1:1 切换、以鼠标位置为锚点的缩放、双击在适应与 1:1 之间切换并聚焦双击点、旋转、翻转、通道切换、轻量裁切编辑与另存。
- **多格式支持**：覆盖 60+ 扩展名，包括常规图片、HEIC / AVIF / JXL、GIF / APNG / WebP 动图、相机 RAW、SVG / EPS / AI / EMF、PSD / PSB、PDF 等。
- **大图优化**：超高分辨率图片采用分块按需解码与区域渲染；超大 TIFF 采用流式按行区域解码，无需将整张图读入内存；大尺寸 PSD / PSB 通过分块解码在 1:1 缩放时保留原始像素清晰度。
- **PDF 模式**：PDFium 矢量渲染、自由平移（可将页面拖出窗口）、96 DPI 基准的 1:1 / 适应视图、连续滚动、页面旋转、文本选择与复制、目录 / 书签 / 缩略图侧栏、侧栏状态记忆、多页跳转与打印。
- **标签与分栏**：多标签管理，标签过多时自动渐隐并支持滚轮滚动与 `Ctrl+Tab` 切换；支持双栏对比、分割线拖拽调整宽度以及视图锁定同步。
- **界面与交互**：系统光标、图片模式滚轮默认缩放、图片与 PDF 分离的同目录切换逻辑、透明像素棋盘格背景、明暗主题、设置持久化（窗口状态、多图打开模式、PDF 侧栏等）。
- **系统集成**：安装包可注册全部支持格式与「打开方式」条目，并通过 `VeloThumb.dll` 为资源管理器提供缩略图。
- **软件更新**：设置中心支持手动检查更新，默认启动时也会在后台自动检查；发现新版本后可下载安装包、校验 SHA-256 并静默安装重启。
- **动画与色彩**：GIF / WebP / APNG 动画播放与逐帧浏览；ICC 色彩管理转换为 sRGB。
- **OCR 文字识别与翻译**：支持识别图片与 PDF 当前页文字，识别后自动在分栏另一侧打开副本文件并将识别文字直接覆盖回原文位置；右键副本可复制文字、切换原文/译文或覆盖显示，并可选择翻译为简体中文、繁體中文、英语、日语、韩语、俄语、法语、德语、西班牙语等 40 种语言后直接覆盖原文。OCR 引擎采用纯 Rust 的 RustO + RTen，模型权重不随软件内置，可在设置中心按需下载、切换或删除模型插件（PP-OCRv6 轻量版约 5.5 MB / 均衡版约 25.3 MB）。

## 效率实测

![Velo 效率测评报告预览](docs/performance-report-preview.png)

在 Intel Core i7-8700K / 64GB RAM / Windows 11 专业版上，对 19 种格式、29 个真实样本的实测结果：

| 指标 | 实测结果 |
| --- | --- |
| 样本加载 / 缩略图成功率 | 29 / 29，全部通过 |
| 全部样本平均首屏 | 1020 ms（中位数 877 ms） |
| 大型 TIFF 平均首屏（5 个） | 861 ms |
| 最大样本 Apple A4.tif（1.36 GB） | 首屏 910 ms · 常驻内存 97.9 MB |
| 8138 页 A320 PDF（443 MB） | 首屏 1.62 s · 常驻内存 102.1 MB |
| 165 MP Apple A17Pro.jpg（283 MB） | 首屏 1.26 s · 常驻内存 102.1 MB |
| 缩略图平均耗时 | 211 ms |

完整交互式报告（耗时条形图、体积/耗时散点图、内存对比与可筛选明细表）：[`docs/performance-report.html`](docs/performance-report.html)，下载后用浏览器打开即可查看。

## OCR 模型插件

Velo 本体不包含 OCR 模型权重，避免安装包体积膨胀。首次使用 OCR 时请在「设置中心 → OCR 模型插件」下载所需模型；模型包通过 SHA-256 校验后解压到 `%APPDATA%\Velo\ocr-models\<模型 ID>\`，之后可离线识别。

- 入口：标题栏 `OCR` 按钮、右键菜单「OCR → 重新识别」或快捷键 `Ctrl+Shift+O`。
- 输入：图片模式识别当前图片（自动按旋转方向处理）；PDF 模式识别当前页。
- 输出：不再使用独立文本面板；识别结果直接按原文字位置覆盖在当前文件页面上，无需切换分栏。只有触发翻译时才会自动在另一栏打开副本做对照，原文件一侧保持原样。
- 选择复制：覆盖在页面上的 OCR 原文与译文支持像普通文本一样用鼠标拖选高亮，`Ctrl+C` 复制选中内容，`Ctrl+A` 选中当前页全部识别文字；右键「OCR → 复制识别文字或译文」仍可一键复制全部。
- 覆盖渲染：按文字框位置采样背景色/前景色替换原文字显示；页面缩放、平移与 PDF 连续滚动时坐标自动跟随。右键「OCR」子菜单可切换显示 OCR 原文 / 译文、隐藏或显示覆盖。
- 翻译：右键页面打开「翻译」子菜单，顶部直接列出 9 种常用语言（简体中文 / 繁體中文 / 英语 / 日语 / 韩语 / 俄语 / 法语 / 德语 / 西班牙语），分隔线下方还有 31 种更多语种（葡萄牙语、意大利语、阿拉伯语、荷兰语、波兰语、土耳其语、越南语、泰语、印尼语、马来语、印地语、乌克兰语、捷克语、瑞典语、丹麦语、芬兰语、挪威语、希腊语、希伯来语、罗马尼亚语、匈牙利语、保加利亚语、斯洛伐克语、克罗地亚语、塞尔维亚语、波斯语、孟加拉语、泰米尔语、乌尔都语、加泰罗尼亚语、菲律宾语），共 40 种；条目超出窗口高度时子菜单内可滚动。按段落合并连续行调用公共翻译接口（MyMemory，需要联网），整段译文按原段落区域自动换行重排、过长时自适应缩小字号，翻译完成后自动以译文覆盖副本原文。软件会先粗略判断原文语种（中文简/繁、日、韩、英、法、德、西、俄、阿等），选中与原文相同的目标语言时会提示更换。翻译不引入本地模型或额外运行库，软件包体积几乎不变。
- 分栏对照：分栏同步锁定后，两侧拖动平移、滚动与缩放会自动对齐；同一文档、相同比例下直接同步平移与滚动位置，避免因缩放锚点不同产生的错位。

## 支持格式

- 常见图片：`png` `jpg` `jpeg` `jpe` `jfif` `webp` `gif` `bmp` `ico` `tif` `tiff` `tga` `pnm` `qoi` `dds` `exr` `hdr` 等
- 新一代格式：`heic` `heif` `avif` `avifs` `jxl`
- 矢量与设计文件：`svg` `svgz` `eps` `ai` `emf` `psd` `psb`
- 相机 RAW：常见 `dng` / `cr2` / `cr3` / `nef` / `arw` 等
- 文档：`pdf`

完整扩展名列表由安装脚本与 `src/viewer.rs` 维护。

## 构建

环境要求：

- Windows 10 / 11 x64
- Rust stable（MSVC 工具链）
- Windows SDK（`build.rs` 会调用 `rc.exe` 编译图标资源；缺失时会跳过图标资源）

```powershell
cargo build --release --workspace
```

或直接运行：

```bat
build-release.bat
```

构建产物：

- `target\release\velo.exe`
- `target\release\VeloThumb.dll`

PDF 渲染依赖的 `pdfium.dll` 已放在 `assets/` 中，并在编译时嵌入可执行文件，运行时无需单独分发。`vendor/gpui_platform_windows` 是为 Windows 系统光标补充而保留的本地补丁依赖。

## 打包安装程序

安装 [Inno Setup 6](https://jrsoftware.org/isinfo.php) 后执行：

```powershell
ISCC.exe installer\velo.iss
```

输出文件为 `installer\dist\Velo-Setup-<版本号>.exe`。安装时可选择创建桌面快捷方式，以及注册全部支持格式的关联和资源管理器缩略图。

## 软件更新

Velo 通过 GitHub Releases 检查更新：设置中心可手动检查，默认启动约 2 秒后也会在后台检查（可在设置中心关闭）。发现新版本后可下载安装包、校验 SHA-256，然后退出应用、静默安装并自动重启。

发布新版本时，请同步更新 `Cargo.toml` 与 `installer/velo.iss` 的版本号，并在 GitHub Release 中上传以下附件：

- `Velo-Setup-<版本号>.exe`
- `Velo-Setup-<版本号>.exe.sha256`
- `update.json`（字段：`version`、`pub_date`、`notes`、`installer`、`sha256`、`page`）

客户端固定读取 `https://github.com/1572865506/Velo/releases/latest/download/update.json`，更新下载地址按 `releases/download/v<版本号>/<installer>` 拼接，因此需要发布正式 Release（不能是 Draft / Pre-release）。

## 项目结构

```text
src/                    主程序（GPUI 界面、图片/PDF 查看与渲染、设置、打印、更新）
thumb/                  VeloThumb.dll（资源管理器缩略图提供程序）
assets/                 图标资源与内嵌的 pdfium.dll
installer/velo.iss      Inno Setup 6 安装脚本
vendor/                 本地修补的 gpui_platform_windows 依赖
build.rs                Windows 图标与版本资源编译脚本
docs/                   性能测评报告与预览图
```

## 第三方组件

本项目使用了多个开源 Rust crate，完整列表与版本见 `Cargo.toml`、`Cargo.lock`。其中内嵌的 PDFium 使用 BSD-3-Clause 许可证，GPUI 及其平台层遵循各自原始许可证。

## 许可证

本项目采用 [MIT License](LICENSE) 开源。