# Velmira

[English](README.md) · 简体中文

Velmira 是本地优先的小说与漫画阅读器，支持 TXT、EPUB 和 CBZ。桌面端可把小说片段转成可编辑的分镜、漫画页或带字幕的竖屏 MP4。

**[下载 Velmira](https://github.com/sakucyber/Velmira/releases/latest)**

[![原生 Rust 构建检查](https://github.com/sakucyber/Velmira/actions/workflows/native-check.yml/badge.svg?branch=main)](https://github.com/sakucyber/Velmira/actions/workflows/native-check.yml) [![GitHub 发布版本](https://img.shields.io/github/v/release/sakucyber/Velmira)](https://github.com/sakucyber/Velmira/releases/latest) [![MIT 许可证](https://img.shields.io/badge/license-MIT-blue)](LICENSE) [![平台](https://img.shields.io/badge/platforms-Android%20%7C%20Linux%20%7C%20Windows%20%7C%20macOS-445a72)](https://github.com/sakucyber/Velmira/releases/latest)

0.1.0 是使用 Rust、egui 和 SQLite 重写后的首个原生版本。旧版 Python 和 WebView 版本见 [Velmira-old](https://github.com/sakucyber/Velmira-old)。[版本历史与迁移说明](CHANGELOG.md)

本项目由 Codex 辅助完成。

## 阅读与创作

- 本地管理书库、全文检索、保存书签与批注，无需注册账号即可配对设备。
- 自选文本和图像服务，图像生成可连接本机 ComfyUI 工作流。在模型池中配置任务路由、限流和故障转移。
- 在桌面阅读页生成、编辑分镜，出图后导出 CBZ。也可用桌面的「小说转漫剧」编辑镜头与字幕，并通过外部 FFmpeg 导出竖屏 MP4。
- 桌面端和 Android 都支持接续未完成的章节转漫画任务。桌面还可用 Agent CLI 批量出图与导出 CBZ。[桌面命令](#桌面端自动化)

## 功能

### 本地书库

- 导入 TXT、EPUB、FB2 和 CBZ，自动加入书架。
- TXT 按块识别编码并分段存入本地书库，没有固定的文件字节上限。导入 64 MiB 及以上的 TXT 前会请求确认。Android 遇到无法预知大小的文档也会先询问。请预留临时文件和书库所需空间。
- 超长无标题小说自动编号。搜索在后台进行，继续阅读会跳回上次保存的段落。原文件可在导入完成后移走。
- EPUB 目录、正文、插图及安全资源引用。
- 从当前 `main` 构建的桌面端和 Android 端可导入未压缩的 `.fb2` 文件，读取章节、书名、作者和内嵌封面。
- CBZ 图片自然排序和按页阅读。
- 封面、书名搜索、格式筛选、阅读状态筛选和排序。
- 重命名、移出书架、恢复，以及重新导入时恢复原有记录。

### 小说阅读

- 分页阅读、目录跳转、全文检索和精确进度恢复。
- 纸色、浅色和深色阅读主题，字号连续调整。
- 键盘翻页、点击翻页和触摸滑动。
- 书签管理、四色高亮、文字笔记、编辑和删除。
- EPUB 正文插图与章节锚点。

### 漫画阅读

- 适页和适宽两种视图。
- 页面切换、缩放滚动和独立阅读进度。
- 支持打开由 Velmira 导出的 CBZ 项目文件。

### 双栏阅读、角色卡与配音

1. 在「设置 → 模型与连接」添加兼容 OpenAI 接口的云端服务。为阅读摘要或回复绑定文本模型。自动创作还需要分镜规划和生图任务。基本阅读可离线使用。
2. 打开「人物、地点与朗读」。首次启用云端阅读时会说明发送的内容，确认后才会自动处理停留的页面。每次最多分析 4,000 个字符，点按带下划线的人名或地名查看卡片、描述和原文依据。可随时撤回授权。
3. 配音使用支持 /audio/speech 的语音模型，返回 24 kHz、16 位小端、单声道 PCM。依次填写旁白、温暖、明亮、低沉、平静音色。首次配置后自动朗读，可关闭。语音密钥只在本次运行中保留。
4. 在桌面阅读工具栏「自动创作」或窄窗口「更多」里选择自动漫画、自动短剧或自动漫剧。Android 在阅读设置「自动创作」选择。小说留在左侧，右侧预览分镜和配音。漫画按选定章节生成。短剧与漫剧使用选区或当前页，分别呈现电影风格和漫画风格的动态分镜短片。生成完成可在应用内播放，桌面可调用支持 libx264 和 AAC 的 FFmpeg 导出 MP4。

自动创作会把选定正文或章节片段、画面描述及配音内容交给你配置的对应服务，可能产生费用。短片预览文件临时保留，请在切换作品或退出前导出。初次使用引导可以跳过，也可以在设置里重新查看。

### AI 小说转漫画

- 从当前正文生成 2–6 格分镜。
- 每格包含画面描述和原文引用，生成前可检查与修改。
- 文本模型生成分镜，图像模型生成漫画页。
- 支持多个模型连接、顺序降级、轮询和随机调度。
- 支持 RPM、并发限制、重试、冷却和故障转移。
- 导出 CBZ 并重新加入本地书库。

在「设置 → 模型与连接」中配置提供商、模型池和任务路由。模型池配置位于应用数据目录的 `ai-model-pool.json`。配置文件保存密钥引用。Windows 支持用数据保护 API（DPAPI）保护在应用中填写的密钥。以下为仍可读取的旧版连接格式。

```json
{
  "strategy": "ordered",
  "connections": [
    {
      "endpoint": "https://api.openai.com/v1",
      "text_model": "gpt-4.1-mini",
      "image_model": "gpt-image-1",
      "rpm": 60,
      "concurrency": 2
    }
  ]
}
```

`strategy` 可选：

- `ordered`：按连接顺序故障转移。
- `round_robin`：在可用连接之间轮询。
- `random`：随机选择可用连接。

服务地址必须使用 HTTPS，或指向本机的 HTTP 地址。

### 设备配对

公开版本提供命令行设备配对入口：

```sh
# 接收端
velmira-native --pair-listen 0.0.0.0:7878

# 连接端
velmira-native --pair-connect 192.168.1.10:7878

# 查看或撤销已配对设备
velmira-native --paired-devices
velmira-native --unpair-device DEVICE_ID
```

配对使用 6 位一次性配对码。配对后的数据传输使用 Noise 协议加密，信任信息保存在本机。

### 更新检查

应用可检查 GitHub Release，并验证目标平台安装包的发布信息与下载完整性。更新不会修改书库或阅读记录。

## 构建

要求 Rust 1.88 或更高版本。

```sh
cargo build --release --locked -p velmira-native
cargo test --workspace --locked
```

Windows 产物：

```text
target/release/velmira-native.exe
```

Linux 和 macOS 产物：

```text
target/release/velmira-native
```

Linux CI 构建使用 `libasound2-dev`、`libgl1-mesa-dev`、`libegl1-mesa-dev`、`libxkbcommon-dev`、`libx11-dev` 和 `libwayland-dev`。文件对话框依赖 `xdg-desktop-portal`。

## 运行

```sh
# 使用系统应用数据目录
cargo run --release --locked -p velmira-native

# 指定独立数据目录
cargo run --release --locked -p velmira-native -- --data-dir ./data

# 启动时导入一本书
cargo run --release --locked -p velmira-native -- --import ./book.epub
```

把 `portable.txt` 放在可执行文件旁边，或在可执行文件目录创建 `data/` 后，应用会自动使用该目录作为便携数据目录。

主要命令行参数：

```text
--data-dir PATH
--import BOOK
--migrate-legacy OLD_DATA_DIR
--bench-startup LOG.jsonl
--pair-listen IP:PORT
--pair-connect IP:PORT
--paired-devices
--unpair-device ID
```

### 交互式阅读终端

在「设置 → 界面与同步」中勾选「启用交互式命令行（CLI）」后点击「打开阅读终端」。也可以从终端直接运行以下命令。

~~~sh
velmira-native --cli
velmira-native --cli --import "book.txt"
~~~

按 ↑ ↓ 选择书籍或逐行滚动，← → 切换书架页或章节，Enter 打开，PgUp 和 PgDn 翻页，Esc 弹出菜单，Q 退出。可点击书名、点击正文左右两侧或滚动鼠标滚轮。脚本仍然使用 agent 子命令。

### 桌面端自动化

在「设置 → 模型与连接」中配置分镜和出图任务，然后用 Agent CLI 查找书籍 ID 并启动任务。章节索引从 0 开始，待任务完成后即可导出。

```sh
velmira-native agent books
velmira-native agent manga run --book BOOK_ID --first 0 --last 2 --pages 1
velmira-native agent manga status --book BOOK_ID
velmira-native agent manga export --book BOOK_ID --output novel-comic.cbz
```

CLI 以 JSON 输出结果。用 `agent manga pause --book BOOK_ID` 暂停后，先用 `agent manga resume --book BOOK_ID` 解除暂停，再用 `agent manga run --book BOOK_ID` 继续已保存的计划。

## 数据与隐私

- 书籍、阅读记录、模型配置和配对信息默认只保存在本机。
- 生成分镜时会向配置的文本服务发送选定正文。
- 生成漫画时只发送分镜画面描述和模型请求。
- 应用不内置书籍内容，也不会上传整座书库。
- 清除应用数据或卸载应用会删除本地书库，请自行备份重要文件。

## 项目结构

```text
apps/desktop/          原生桌面应用、阅读器、漫画生成与更新界面
apps/android/          原生 Android 阅读器、模型配置与设备同步
crates/vm-ai/          文本/图像请求、模型池和故障转移
crates/vm-core/        书籍、章节、段落和定位等核心模型
crates/vm-format/      TXT、EPUB、FB2、CBZ 解析
crates/vm-media/       封面生成与图片解码
crates/vm-store/       SQLite 书库、进度、书签、批注和漫画归档
crates/vm-sync/        配对、加密信道和同步协议
crates/vm-text/        分页、排版和阅读位置计算
crates/vm-update/      Release 检查和安装包下载验证
scripts/               原生打包脚本
```

排版、设备配对和模型路由的实现见架构文档，旧版功能的跟进情况见路线图。[架构说明](docs/architecture.md) · [路线图](docs/ROADMAP.md)

## 反馈

可以在 Discussions 提问或分享作品，在 Issues 报告可复现问题或提交功能建议。[讨论区](https://github.com/sakucyber/Velmira/discussions) · [提交反馈](https://github.com/sakucyber/Velmira/issues/new/choose)

## 许可证

MIT，见 [LICENSE](LICENSE)。
