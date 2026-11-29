# Velmira

English · [简体中文](README.zh-CN.md)

Velmira is a local-first reader for novels and comics. This repository contains the new version, rewritten in Rust with egui and SQLite. It supports Android, Linux, Windows, and macOS. The previous version is available at [Velmira-old](https://github.com/sakucyber/Velmira-old).

This project was developed with assistance from Codex.

[Download Velmira 0.1.0](https://github.com/sakucyber/Velmira/releases/tag/v0.1.0). Velmira imports TXT, EPUB, and CBZ files and keeps your library, reading progress, bookmarks, and annotations on your device.

AI-assisted novel-to-comic conversion uses a configurable model pool to connect to text and image services. Device pairing uses a one-time code and an end-to-end encrypted channel. It works without an account or a cloud server.

## Features

### Local library

- Import TXT, EPUB, and CBZ files directly into your library.
- Detect TXT encodings, remove front matter, split chapters, and index paragraphs.
- Display EPUB tables of contents, text, and illustrations, with safe handling of resource references.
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

### AI-assisted novel-to-comic conversion

- Create a storyboard of 2–6 panels from the current passage.
- Review and edit each panel's visual description and source quotation before generating images.
- Use text models to draft storyboards and image models to generate comic pages.
- Use multiple model connections with ordered failover, round-robin selection, or random selection.
- Configure requests per minute (RPM), concurrency limits, retries, cooldowns, and failover.
- Export comics as CBZ and import them into the local library.

Configure providers, model pools, and task routing in Models & Connections. Model pool settings are stored in `ai-model-pool.json` in the application data directory. This file stores references to API keys. On Windows, the app can protect keys entered in the interface using the Windows Data Protection API (DPAPI). Velmira can still read the following legacy connection format.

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

Linux builds in CI use `libgl1-mesa-dev`, `libegl1-mesa-dev`, `libxkbcommon-dev`, `libx11-dev`, and `libwayland-dev`. File dialogs use `xdg-desktop-portal`.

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
crates/vm-format/      TXT, EPUB, and CBZ parsing
crates/vm-media/       Cover generation and image decoding
crates/vm-store/       SQLite library, reading progress, annotations, and comic archives
crates/vm-sync/        Device pairing, encrypted channels, and the sync protocol
crates/vm-text/        Pagination, text layout, and reading positions
crates/vm-update/      Release checks and installer download verification
scripts/               Native packaging scripts
```

## Current status

In the desktop app, you can open comic projects from the novel reader and export vertical MP4 comic dramas with subtitles. MP4 export requires an external FFmpeg installation.

## License

MIT. See [LICENSE](LICENSE).
