# Velmira

English · [简体中文](README.zh-CN.md)

Velmira is a local-first reader for TXT, EPUB, and CBZ. On desktop, turn a novel excerpt into an editable storyboard, comic pages, or a subtitled vertical MP4.

**[Download Velmira](https://github.com/sakucyber/Velmira/releases/latest)**

[![Native Rust checks](https://github.com/sakucyber/Velmira/actions/workflows/native-check.yml/badge.svg?branch=main)](https://github.com/sakucyber/Velmira/actions/workflows/native-check.yml) [![GitHub release](https://img.shields.io/github/v/release/sakucyber/Velmira)](https://github.com/sakucyber/Velmira/releases/latest) [![MIT license](https://img.shields.io/badge/license-MIT-blue)](LICENSE) [![Platforms](https://img.shields.io/badge/platforms-Android%20%7C%20Linux%20%7C%20Windows%20%7C%20macOS-445a72)](https://github.com/sakucyber/Velmira/releases/latest)

Version 0.1.0 starts the native release series, rewritten in Rust with egui and SQLite. The Python and WebView release series remains available at [Velmira-old](https://github.com/sakucyber/Velmira-old). [Version history and migration notes](CHANGELOG.md)

This project was developed with assistance from Codex.

## Read and create

- Read and search your library locally, keep bookmarks and annotations, and pair devices without an account.
- Connect your own text and image providers, including a local ComfyUI workflow for image generation. Configure task routing, rate limits, and failover in the model pool.
- Generate an editable storyboard in the desktop reader, render comic pages, and export them as CBZ. Use the desktop motion-comic studio to edit shots and subtitles and export vertical MP4 with external FFmpeg.
- Resume chapter-to-comic jobs on desktop or Android. On desktop, the Agent CLI supports scripted batch generation and CBZ export. [Desktop commands](#desktop-automation)

## Features

### Local library

- Import TXT, EPUB, FB2, and CBZ files directly into your library.
- Import TXT in chunks with no fixed file size cutoff. Velmira asks for confirmation starting at 64 MiB and on Android when the provider reports an unknown length. Leave room for temporary copies and the local database.
- Search large books in the background and return to your last reading position even if the source file has moved.
- Display EPUB tables of contents, text, and illustrations, with safe handling of resource references.
- Import uncompressed `.fb2` files with chapters, title, author, and embedded cover in current desktop and Android builds from `main`.
- Sort CBZ images in natural filename order and read them page by page.
- Browse covers, search by title, filter by format and reading status, and sort books.
- Rename, remove, and restore books. Reimporting a book restores its previous records.

### Novel reader

- Page through text, jump to chapters, search the full text, and resume at your last reading position.
- Choose paper, light, or dark themes and adjust the font size.
- Turn pages with the keyboard, clicks, or touch gestures.
- Manage bookmarks, highlight text in four colors, and edit or delete notes.
- View inline EPUB illustrations and follow chapter anchors.

### Comic reader

- Fit the page or fit its width to the reader.
- Navigate pages, zoom and scroll, and track comic reading progress separately.
- Open CBZ projects exported from Velmira.

### Reading cards, speech and split previews

1. Set up an OpenAI-compatible cloud service under Settings → Models. Bind a text model for summaries or replies. Creation also needs planning and image tasks. Basic reading works offline.
2. Open the character, place and narration panel. On first use, review the consent prompt. After approval the reader analyzes up to 4,000 characters of a settled page. Select an underlined character or place to see a description and a source quote. You can revoke consent at any time.
3. To hear new lines as they arrive, configure a speech model supporting /audio/speech with 24 kHz mono, little-endian 16-bit PCM. Voice slots are narrator, warm, bright, deep, and calm. Speech credentials last for the current session.
4. In a novel, choose Create or More on desktop, or open reader settings on Android. Comics use the selected chapters. The two episode modes use a selection or the visible page for cinematic or illustrated storyboards with camera moves, captions and optional narration. Read on the left while frames arrive on the right. Replay completed episodes in the app. On desktop, export MP4 with an FFmpeg build supporting libx264 and AAC.

Creation sends excerpts, descriptions and spoken lines to the relevant configured services. Usage charges may apply. Episode previews use temporary files, so export before switching projects or exiting. The introductory guide can be skipped or reopened in settings.

### AI-assisted novel-to-comic conversion

- Create a storyboard of 2–6 panels from the current passage.
- Review and edit each panel's visual description and source quotation before generating images.
- Use text models to draft storyboards and image models to generate comic pages.
- Use multiple model connections with ordered failover, round-robin selection, or random selection.
- Configure requests per minute (RPM), concurrency limits, retries, cooldowns, and failover.
- Export comics as CBZ and import them into the local library.

Configure providers, model pools, and task routing in Settings → Models. Model pool settings are stored in `ai-model-pool.json` in the application data directory. This file stores references to API keys. On Windows, the app can protect keys entered in the interface using the Windows Data Protection API (DPAPI). Velmira can still read the following legacy connection format.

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

Choose one of these values for `strategy`.

- `ordered` tries connections in order and moves to the next on failure.
- `round_robin` cycles through available connections.
- `random` chooses an available connection at random.

Endpoints must use HTTPS. HTTP is supported for local endpoints.

### Device pairing

The desktop release supports device pairing from the command line.

```sh
# Receiving device
velmira-native --pair-listen 0.0.0.0:7878

# Connecting device
velmira-native --pair-connect 192.168.1.10:7878

# List or remove paired devices
velmira-native --paired-devices
velmira-native --unpair-device DEVICE_ID
```

Pairing uses a six-digit, one-time code. Paired devices exchange data over an encrypted Noise channel and store trust information locally.

### Update checks

The app checks GitHub Releases and verifies the release metadata and download integrity of the installer for your platform. Updates preserve your library and reading records.

## Build

Building from source requires Rust 1.88 or later.

```sh
cargo build --release --locked -p velmira-native
cargo test --workspace --locked
```

On Windows, the executable is `target/release/velmira-native.exe`. On Linux and macOS, it is `target/release/velmira-native`.

Linux builds in CI use `libasound2-dev`, `libgl1-mesa-dev`, `libegl1-mesa-dev`, `libxkbcommon-dev`, `libx11-dev`, and `libwayland-dev`. File dialogs use `xdg-desktop-portal`.

## Run

```sh
# Use the system application data directory
cargo run --release --locked -p velmira-native

# Use a separate data directory
cargo run --release --locked -p velmira-native -- --data-dir ./data

# Import a book at startup
cargo run --release --locked -p velmira-native -- --import ./book.epub
```

Place `portable.txt` next to the executable or create a `data/` directory there to store app data in the `data/` directory next to the executable.

Common command-line options include the following.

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

### Interactive terminal

Enable the interactive CLI in the desktop interface settings and select Open reading terminal, or launch it directly.

~~~sh
velmira-native --cli
velmira-native --cli --import "book.txt"
~~~

Use Up and Down to select a book or scroll, Left and Right to change shelf pages or chapters, Enter to read, Page Up and Page Down to turn pages, Esc for the menu, and Q to quit. Click a book or either side of a page, or use the scroll wheel. The agent commands still provide JSON output for scripts.

### Desktop automation

Configure text and image tasks in Settings → Models, then use the Agent CLI to find the book ID and run a resumable job. Chapter indices are zero-based. Export once the job reports completion.

```sh
velmira-native agent books
velmira-native agent manga run --book BOOK_ID --first 0 --last 2 --pages 1
velmira-native agent manga status --book BOOK_ID
velmira-native agent manga export --book BOOK_ID --output novel-comic.cbz
```

The CLI emits JSON. To continue after `agent manga pause --book BOOK_ID`, clear the pause flag with `agent manga resume --book BOOK_ID` and run the saved plan again with `agent manga run --book BOOK_ID`.

## Data and privacy

- By default, books, reading records, model settings, and pairing information are stored locally.
- Storyboard generation sends the selected passage to the configured text service.
- Comic generation sends the panel descriptions and model request to the configured image service.
- The app ships without books and never uploads your entire library.
- Clearing application data or uninstalling the app can remove the local library. Back up important files.

## Project structure

```text
apps/desktop/          Native desktop app, readers, comic generation, and updates
apps/android/          Native Android readers, model settings, and device sync
crates/vm-ai/          Text and image requests, model pools, and failover
crates/vm-core/        Core models for books, chapters, paragraphs, and locations
crates/vm-format/      TXT, EPUB, FB2, and CBZ parsing
crates/vm-media/       Cover generation and image decoding
crates/vm-store/       SQLite library, reading progress, annotations, and comic archives
crates/vm-sync/        Device pairing, encrypted channels, and the sync protocol
crates/vm-text/        Pagination, text layout, and reading positions
crates/vm-update/      Release checks and installer download verification
scripts/               Native packaging scripts
```

See how pagination, device pairing, and model routing work. [Architecture](docs/architecture.md) · [Roadmap](docs/ROADMAP.md)

## Feedback

Use Discussions for questions or to share a project. Use Issues for reproducible bugs and feature requests. [Discussions](https://github.com/sakucyber/Velmira/discussions) · [Open an issue](https://github.com/sakucyber/Velmira/issues/new/choose)

## License

MIT. See [LICENSE](LICENSE).
