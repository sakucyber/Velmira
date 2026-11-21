# Velmira Native

Velmira Native 是 Rust 重构中的桌面预览。界面使用 egui/Glow，中文正文由 cosmic-text 和 Swash 排版。SQLite、章节压缩与阅读资源由应用进程直接处理。

```sh
cargo build --release --locked -p velmira-native
cargo test --workspace --locked
cargo run --release --locked -p velmira-native -- --import samples/demo-text.txt
```

Windows 可运行 `target/release/velmira-native.exe`。Linux 桌面需要 X11 或 Wayland、OpenGL 驱动及用于文件对话框的 XDG Desktop Portal。可以用拖放或 `--import` 直接打开本地文件。内置简体中文字体覆盖基本汉字和扩展 A。正文需要更多语言字形时，可用环境变量 `VELMIRA_FONT` 指定涵盖所需字符的字体。

- 导入 TXT、EPUB 正文或 CBZ。书架用封面卡片显示阅读进度，支持书名搜索、排序、按格式筛选、改名和移出后恢复。
- 支持目录、方向键／空格翻页、字号调节、进度恢复和 CBZ 适页／适宽。小说正文默认跟随应用的日间或夜间模式，也可单独选用纸色、浅色或深色。
- 在文字阅读页搜索本书、记录当前位置书签。在正文内拖动选择同一段落的文字，再点「添加批注」选择颜色和写笔记。
- 数据保存到操作系统应用数据目录，亦可通过 `--data-dir PATH` 指定。当前数据库文件名为 `velmira.db`。
- 通过 `--migrate-legacy PATH` 导入旧版书库，参数可指向旧版数据目录或其中的 `app.db`。旧库的 TXT／EPUB 章节、进度、书签和批注可迁移。仍保留原文件的 CBZ（包括已导出的漫画）及 EPUB 封面也可迁移。缺少原文件的漫画可补齐后重试。
- 打开小说后点击「小说转漫画」，填入支持 `chat/completions` 和 `images/generations` 的 OpenAI 兼容接口，选择正文和保存位置。图像接口需返回 `b64_json`。程序会生成一页并将 CBZ 加入书架。
- 「更新」可以查看 GitHub 稳定版或测试版，为当前平台匹配下载链接。自动检查默认在启动 30 秒后进行，在本次运行中可关闭。
- `--bench-startup PATH.jsonl` 记录应用入口到首帧、书架加载、排版和页面渲染各阶段的时间。保持空书架窗口打开五分钟可额外记录空闲内存。Windows 记录私有工作集，Linux 记录 RSS。应用内计时不含系统装载可执行文件的时间。

EPUB 和 CBZ 支持从光栅图片提取书架封面。EPUB 阅读页可以打开本章插图，已导入的 EPUB 可重新导入以补齐插图。旧版 AI 配置和编辑项目迁移、设备同步、完整 AI 漫画工作流、原生安卓、安装器和 v1.1 扩展格式仍在开发中。
