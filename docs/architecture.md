# Velmira architecture

Velmira is a native Rust application with an egui interface and a local SQLite library. The desktop and Android apps share the novel reader, layout worker, and core libraries. Android handles file access through the Storage Access Framework. The desktop app adds the Agent CLI, update checks, and FFmpeg-based motion comic export. [Workspace manifest](../Cargo.toml) · [Desktop manifest](../apps/desktop/Cargo.toml) · [Android entry point](../apps/android/src/lib.rs)

| Crate | Responsibility |
| --- | --- |
| `vm-core` | Shared book, chapter, and reading-position types |
| `vm-format` | TXT, EPUB, and CBZ import |
| `vm-store` | SQLite library, FTS5 search, reading records, and sync persistence |
| `vm-text` | Text shaping, page layout, hit testing, and glyph rasterization |
| `vm-media` | Image decoding and desktop motion comic export |
| `vm-ai` | Model routing, storyboards, and comic generation jobs |
| `vm-sync` | Device enrollment, encrypted channels, and reading-record replication |
| `vm-update` | Release checks and installer download verification |

## Pagination and reading positions

`vm-core::Loc` stores a chapter index, paragraph index, and offset in Unicode scalar values within that paragraph. Progress and bookmarks use a `Loc`. An annotation stores its starting `Loc` and an exclusive end offset in the same paragraph. Search converts FTS5 matches back to offsets in the original text. Changing the font or viewport changes the page containing a saved position. The anchor still refers to the same text as long as the imported chapter and paragraph content is unchanged. [Location type](../crates/vm-core/src/lib.rs) · [Reading records](../crates/vm-store/src/reading_marks.rs) · [Search offsets](../crates/vm-store/src/database.rs)

```mermaid
flowchart LR
    Chapter[Chapter paragraphs] --> Layout[Shape and paginate on the layout worker]
    Layout --> Pages[PageLayout with glyph positions]
    Anchor[Saved Loc] --> Resolve[Find the page containing the anchor]
    Pages --> Resolve
    Resolve --> Raster[Rasterize the requested page]
    Raster --> View[Display the page in egui]
    Pages --> Selection[Resolve pointer positions and highlight ranges]
    Selection --> View
```

The worker owns the font database and caches. `cosmic-text` shapes and wraps the chapter. `PageLayout` retains page starts, paragraph lengths, glyph positions, and illustration placements. Swash rasterizes requested pages and egui displays them as textures. This shares the same reflow and location mapping across desktop and Android. It also puts selection, highlight geometry, and glyph hit testing in the native reader, where Velmira maintains the behavior a browser reader could delegate to the DOM. [Layout worker](../apps/desktop/src/workers.rs) · [Paginator](../crates/vm-text/src/lib.rs) · [Reader](../apps/desktop/src/reader.rs)

| Resource | Layout limit |
| --- | --- |
| Chapter text | 1 MiB of UTF-8 and 250,000 Unicode scalar values |
| Chapter layout | 250,000 shaped glyphs and 50,000 laid-out lines |
| Raster surface | Up to 4,096 pixels per axis and 8,388,608 pixels in total |
| Glyph image cache | Cleared after exceeding 4 MiB of image data or 4,096 entries |

`PageBox` validates dimensions, font size, and line height. The paginator also bounds paragraph and illustration counts. It reports oversize chapters, missing fonts, allocation failures, and layouts that belong to a different font system through `LayoutError`. [Layout budgets and errors](../crates/vm-text/src/lib.rs)

## Device enrollment and sync

The pairing code is a six-digit invitation. SPAKE2 derives the shared secret and protects the code against offline guessing from a recorded exchange. Velmira uses the secret as the preshared key for `Noise_XXpsk0_25519_ChaChaPoly_SHA256`, then exchanges encrypted confirmations. Each device saves the peer's static X25519 public key in its local trust store. [Pairing implementation](../crates/vm-sync/src/pairing.rs) · [Trust store](../apps/desktop/src/pairing_cli.rs)

```mermaid
sequenceDiagram
    participant A as Connecting device
    participant B as Inviting device
    Note over A,B: The user enters the six-digit invitation on the connecting device
    A->>B: SPAKE2 message
    B->>A: SPAKE2 message
    Note over A,B: Both derive the shared secret for the Noise enrollment handshake
    A->>B: Noise XXpsk0 message 1
    B->>A: Noise XXpsk0 message 2
    A->>B: Noise XXpsk0 message 3
    B->>A: Encrypted ready confirmation
    A->>B: Encrypted complete confirmation
    Note over A,B: Both store the peer's static public key
    Note over A,B: On a later TCP connection
    A->>B: Noise XX message 1
    B->>A: Noise XX message 2
    Note left of A: Check the inviting device's pinned key
    A->>B: Noise XX message 3
    Note right of B: Check the connecting device's pinned key
    A->>B: Send encrypted reading-record operations
    B->>A: Send encrypted reading-record operations
```

Subsequent sync sessions use `Noise_XX_25519_ChaChaPoly_SHA256` and check the peer's static key against the stored pin. Each device sends its own reading progress, bookmark, and annotation operations. The session exchanges journal positions so each peer can send only the operations the other still needs. Incoming batches commit to SQLite before the acknowledged position advances. [Pinned channel](../crates/vm-sync/src/channel.rs) · [Journal exchange](../crates/vm-sync/src/session.rs) · [SQLite replication](../crates/vm-store/src/replication.rs)

## Model pool routing

`ComicService` routes named tasks through a configured model pool. Tasks such as `planner` and `summary` require chat models. Image tasks select models with the image capabilities needed for the request. Models in the same configured provider share its in-flight request limit and its rolling 60-second request budget across that provider's keys. [AI service](../crates/vm-ai/src/service.rs) · [Pool configuration](../crates/vm-ai/src/pool_config.rs) · [Shared request budget](../crates/vm-ai/src/route.rs)

```mermaid
flowchart LR
    Task[Named task] --> Pool[Configured pool and required capability]
    Pool --> Capacity[Check available keys and provider capacity]
    Capacity --> Rank[Rank by model health and priority]
    Rank --> Select[Apply the task strategy]
    Select --> Request[Reserve a slot and call the provider]
    Request --> Result[Record the result and release the slot]
    Result -->|Eligible for failover| Capacity
```

Healthy models rank ahead of temporarily penalized models, followed by their configured priority. Within that group, tasks can use pool order, round robin, weighted random selection, or least usage. Least usage prefers fewer in-flight requests and fewer recent failures, then compares reported token totals when every candidate's successful requests include usage. It uses successful request counts when usage reporting is incomplete. [Model selection](../crates/vm-ai/src/pool.rs)

An HTTP `401` rejects the key for the current pool instance. Quota and rate-limit errors cool the affected key, with a supplied `Retry-After` taken into account for rate limits. If another key is ready for the same model, failover tries that key first. A retryable model failure can move the request to another model. Image timeouts stop the request because the provider may already have started generation. The total deadline, per-provider limits, and attempt limits bound the calls made by a task. [Failure classification](../crates/vm-ai/src/service.rs) · [Failover and cooldowns](../crates/vm-ai/src/pool.rs)

Storyboard requests send the selected passage and any supplied generation context to the configured text service. Image generation sends the panel prompts and any supplied image references to the configured image service. [Generation requests](../crates/vm-ai/src/service.rs) · [Data and privacy](../README.md#data-and-privacy)
