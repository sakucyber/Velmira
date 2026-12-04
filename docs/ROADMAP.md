# Velmira roadmap

The Rust edition supports local TXT, EPUB, and CBZ libraries on desktop and Android. Platform-specific details and downloads are in the release notes. [Rust v0.1.0 release](https://github.com/sakucyber/Velmira/releases/tag/v0.1.0)

| Area | Current Rust edition | Follow-up to evaluate |
| --- | --- | --- |
| Reading aloud | Desktop Reading AI can generate a WAV for a selection through a configured speech provider. | In-reader playback controls and moving continuously through a chapter. |
| Browser access | Native apps exchange reading records between paired devices. The legacy app provides a LAN-hosted browser reader. | Demand for browser access alongside native device pairing. |
| Choosing passages | Desktop supports text selection for reading tools and motion-comic input. Automatic comic jobs accept chapter ranges and page counts. | More control over how long chapters are divided into comic pages. |
| Book formats | v0.1.0 supports TXT, EPUB, and CBZ. Builds from `main` also import uncompressed FB2 on desktop and Android. | Evaluate PDF or MOBI support. |

For the old library migration workflow, see the version history. Share use cases in Discussions so future work can reflect what readers and creators need. [Migration](../CHANGELOG.md#moving-from-the-python-and-webview-version) · [Discussions](https://github.com/sakucyber/Velmira/discussions)
