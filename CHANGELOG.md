# Changelog

## 0.1.2 · Reading and navigation

- Choose horizontal paging, vertical paging, or continuous scrolling. Adjust the font size, line spacing, and page width in the reader.
- On Android, tap the new Continue Reading card on the bookshelf to reopen your last book. Drag the handle on the settings panel to resize it.
- In continuous mode, swipe to scroll and tap to stop. The reader remembers the first visible line in single-column text and keeps an overlap when you tap to move on from a partially scrolled page.
- **Android upgrade** — The development signing certificate has changed since 0.1.1. Back up your books and reading records before uninstalling the previous app. Uninstalling can erase the local library. [Release notes and downloads](https://github.com/sakucyber/Velmira/releases/tag/v0.1.2)

## 0.1.0 · Native Rust release

Velmira 0.1.0 begins the Rust release series. The desktop and Android apps share Rust crates for parsing, pagination, storage, AI requests, and synchronization. The desktop interface uses egui, and the library is stored in SQLite.

- Local TXT, EPUB, and CBZ libraries with reading progress, bookmarks, highlights, notes, and full-text search.
- Device pairing with a one-time code and encrypted peer communication.
- Configurable model providers, task-specific pools, and local ComfyUI workflows. Desktop adds editable comic storyboards, prompt plugins, and a JSON CLI for resumable chapter-to-comic jobs.
- Desktop motion-comic export to subtitled vertical MP4 using an external FFmpeg with H.264 support.
- Packages for Android, Linux, Windows, and macOS, with SHA-256 checksums. [Release notes and downloads](https://github.com/sakucyber/Velmira/releases/tag/v0.1.0)

### Moving from the Python and WebView version

On desktop, open the Rust app with `--migrate-legacy OLD_DATA_DIR` to migrate supported books, reading progress, bookmarks, and annotations into its library. Use the old app's data directory and keep the original CBZ files available for comics. The migration reads the old library without rewriting it.

The Android apps have different package IDs. Keep a copy of the old library and book files when moving between versions. The old LAN-hosted browser interface remains available in the Python and WebView edition. The Rust edition provides native apps and device pairing.

## Legacy Python and WebView milestones

- **0.7.0** added ComfyUI workflow imports, speech playback, and token usage controls. [Legacy 0.7.0 release](https://github.com/sakucyber/Velmira-old/releases/tag/v0.7.0)
- **0.6.x** moved comic generation toward whole-page rendering and refined panel detection and editable dialogue anchors. [Whole-page rendering](https://github.com/sakucyber/Velmira-old/commit/1f69a4f) · [Panel detection](https://github.com/sakucyber/Velmira-old/releases/tag/v0.6.9)
- **0.5.x** refined mobile reading, offline progress, and AI settings. [Legacy releases](https://github.com/sakucyber/Velmira-old/releases)
- **0.3.0** introduced the live local library. [Legacy 0.3.0 commit](https://github.com/sakucyber/Velmira-old/commit/a7f84f78cc7dae25d41173ed53cae3f2a7aa380f)
