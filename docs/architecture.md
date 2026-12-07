# Architecture

Arsenal is a single Rust binary with **three frontends over one shared core**: a
ratatui TUI, a clap CLI, and a stdio MCP server. There is no async runtime;
background work uses `std::thread` plus `mpsc` channels, and every long-lived
artifact is a plain Markdown file or a JSON/JSONL record on disk.

This document describes how the pieces fit together. For user-facing behavior
see the [README](../README.md); for the MCP protocol details see
[MCP server](mcp.md); for contributing see [Development](development.md).

## 1. Bird's-eye view

```mermaid
flowchart TB
    subgraph frontends["Frontends"]
        TUI["TUI<br/>app.rs · ui.rs · keys.rs · editor.rs"]
        CLI["CLI<br/>main.rs (clap)"]
        MCP["MCP server<br/>mcp.rs (stdio JSON-RPC)"]
    end
    subgraph services["Core services"]
        ASSET["asset.rs<br/>scan · load · write · trash"]
        SEARCH["search.rs"]
        LINT["lint.rs"]
        HISTORY["history.rs"]
        INSTALL["install.rs"]
        TRANSFER["transfer.rs"]
        PROMPT["prompt.rs"]
        AI["ai.rs"]
        RUNS["runs.rs"]
    end
    CFG["config.rs<br/>paths · sources · overlays · theme"]
    INT["integrations.rs<br/>known agent-tool roots"]

    TUI --> ASSET
    TUI --> SEARCH
    TUI --> LINT
    TUI --> HISTORY
    TUI --> INSTALL
    TUI --> TRANSFER
    CLI --> ASSET
    CLI --> SEARCH
    CLI --> LINT
    CLI --> HISTORY
    CLI --> INSTALL
    CLI --> TRANSFER
    CLI --> PROMPT
    CLI --> AI
    CLI --> RUNS
    MCP --> ASSET
    MCP --> SEARCH
    MCP --> LINT
    MCP --> HISTORY
    MCP --> INSTALL
    MCP --> TRANSFER
    MCP --> PROMPT
    MCP --> AI
    MCP --> RUNS
    services --> CFG
    INT --> CFG
```

The three frontends deliberately share the same configuration, source roots,
safety limits, and on-disk state, so an asset created in the TUI is immediately
visible to the CLI and to an agent connected over MCP.

## 2. Entry points

### `main.rs`: one `run()` for everything

`Cli::parse()` feeds `run(cli)`. The subcommand decides what happens:

- **No subcommand** → load config, build `App::new`, start `run_tui`.
- **One-shot commands** (`list`, `lint`, `history`, `install`, `export`, …) →
  load config, do the work, print, exit.
- **`mcp`** → hand the config to `mcp::serve` (or `mcp::health`).

Configuration is loaded lazily per command through `load_config`. If no config
file exists it writes a documented default and returns a warning; warnings go to
stderr and never abort the command.

### The TUI event loop

```mermaid
sequenceDiagram
    autonumber
    participant Term as Terminal
    participant Main as run_tui (main.rs)
    participant App as App (app.rs)
    participant Ui as ui::draw
    participant Eff as handle_effects
    Main->>Term: ratatui::try_init + panic hook
    Main->>App: App::new(config)
    loop until app.quit
        Main->>App: tick() — poll jobs, expire status after 8s
        Main->>Ui: draw(frame, &mut app)
        Ui-->>App: layout + scroll metrics written back
        Main->>Term: flush frame
        Main->>Term: event::poll(250 ms)
        Term-->>Main: Key / Paste
        Main->>App: on_key / on_paste
        App-->>Main: queued Effect values, optional copy text
        Main->>Eff: drain effects
        Eff->>Term: suspend for $EDITOR, re-init, reveal, start install thread
        Main->>Term: write OSC 52 clipboard (if any)
    end
    Main->>Term: ratatui::try_restore
```

The loop is immediate-mode: render the current state, block for input, update
state, apply side effects. There is no diffing, dirty flag, or update thread.
Key releases are ignored, and `ctrl-c` quits from every mode except the inline
editor (where it is copy).

### The MCP server

`arsenal mcp` speaks newline-delimited JSON-RPC 2.0 over stdin/stdout. It reuses
the same core services as the TUI and CLI but applies stricter filesystem
boundaries. See [MCP server](mcp.md).

## 3. The TUI layer

### State: one `App`, three axes and payload side tables

`App` groups its fields into roughly:

| Group | Fields |
| --- | --- |
| Config/paths | `cfg`, `config_path`, `data_dir` |
| Asset model | `assets`, `filtered` (indices into `assets`), `selected`, `fingerprints`, `counts[5]`, `active_sources` |
| Navigation/layout | `view`, `focus`, `source_selected`, `list_top`, `source_top`, `list_height`, `preview_scroll`, `preview_max_scroll`, `show_preview`, `help_scroll`, `query`, `kind_filter`, `content_search`, `sort` |
| Mode + modal payloads | `mode`, `input`, `form`, `install`, `install_job`, `background`, `saving`, `source_form`, `import_form`, `lint_view`, `history_view`, `keymap_editor`, `editor`, `discard_prompt`, `confirm` |
| Key state | `keys`, `pending`, `pending_at` |
| Output channels | `status`, `warnings`, `effects`, `copy`, `quit` |

Three independent axes describe "where the user is":

```mermaid
flowchart LR
    subgraph axes["Independent axes"]
        V["View<br/>Assets · Sources"]
        F["Focus<br/>Search · List · Preview"]
        M["Mode<br/>Normal · Search · Command · Form ·<br/>Install · InstallProgress · Edit · Source ·<br/>Keymap · Confirm · Help · Lint · History · Import"]
    end
    M --> P["Payload side tables (Option fields)<br/>form · install · source_form · import_form<br/>lint_view · history_view · keymap_editor · editor · confirm"]
    F --> N["Navigation keys are reinterpreted:<br/>in Preview they scroll instead of moving the selection"]
```

`Mode` is a fieldless enum; the modal data lives in separate `Option<...>`
fields that handlers `take()`, mutate, and put back. This keeps rendering and
dispatch simple, at the cost of hand-maintained invariants (a handler must cope
with a missing payload).

### Modes and overlays

Every modal has a renderer under `ui/` and a handler under `app/`:

| Mode | Renderer | Handler |
| --- | --- | --- |
| Form (create asset) | `form_modal` | `on_form` |
| Install (from git) | `install_modal` | `on_install` |
| InstallProgress | `install_progress_modal` | none — keys ignored |
| Source (add root) | `source_modal` | `on_source` |
| Import | `import_modal` | `on_import` |
| Keymap (`g k`) | `keymap_modal` | `on_keymap` |
| Confirm (delete) | `confirm_modal` | `on_confirm` |
| Help (`?`) | `help_modal` | `on_help` |
| Lint (`L`) | `lint_modal` | `on_lint` |
| History (`H`) | `history_modal` | `on_history` |
| Edit (inline editor) | `editor_view` + discard prompt | `on_edit` |

`Search` and `Command` are inline modes (search bar / `:` line), not modals.

```mermaid
stateDiagram-v2
    [*] --> Normal
    Normal --> Search: / ctrl-h
    Normal --> Command: command palette
    Normal --> Form: a
    Normal --> Install: i
    Normal --> Import: I
    Normal --> Source: A
    Normal --> Keymap: g k
    Normal --> Help: ?
    Normal --> Lint: L
    Normal --> History: H
    Normal --> Confirm: d
    Normal --> Edit: enter
    Search --> Normal: enter keeps query · esc restores
    Command --> Normal: run · esc
    Form --> Normal: create · cancel
    Install --> Normal: cancel
    Install --> InstallProgress: submit
    InstallProgress --> Normal: job finished or failed
    Import --> Normal: done · cancel
    Source --> Normal: add · cancel
    Keymap --> Normal: close
    Help --> Normal: close
    Lint --> Normal: close
    History --> Normal: close
    Confirm --> Normal: confirm · cancel
    Edit --> Normal: esc when clean or discarded
    note right of InstallProgress: no cancel key, ctrl-c quits the app
```

### Actions and keymaps

Physical keys never call functions directly. `Chord`s resolve to a semantic
`Action`, and `run_action` is the single executor. The same `Action` vocabulary
is reused by the command palette, the help labels, and the `[keys]` config
names.

```mermaid
flowchart LR
    E["crossterm Key event"] --> N["normalize()<br/>shift/case rules"]
    N --> C["Chord"]
    C --> P["Pending sequence<br/>max 3 chords · stale prefix checked on next key"]
    P --> R{"Keymap::resolve"}
    R -->|Matched| A["Action"]
    R -->|Prefix| W["Keep waiting"]
    R -->|Unmatched| X["Clear pending"]
    A --> RA["run_action()"]
    RA --> ST["Mutate App state"]
    RA --> EF["Push Effect"]
    EF --> HE["handle_effects() in main loop"]
    HE --> ED["Suspend terminal, run $EDITOR"]
    HE --> TH["Spawn install worker thread"]
    HE --> RV["Open file manager"]
```

Key sequences are vim-style: `g g` is one sequence, not two keys. `Chord::parse`
and `Chord::from_event` both run `normalize`, so `G`, `?`, and `ctrl-h` behave
the same across terminals (uppercase implies shift; ctrl/alt letters are
lowercased).

The four `Effect` variants are the only side effects the TUI cannot perform
inline:

```rust
pub enum Effect {
    EditAsset { path: PathBuf, line: usize },
    EditConfig,
    Reveal(PathBuf),
    Install(install::Request),
}
```

Clipboard copy is a separate `copy: Option<String>` drained by the event loop
and written as OSC 52 (which is why `y` works over SSH).

Asynchronous work has two slots polled by `App::tick`:

- `InstallJob` — streaming progress + completion for `git` installs.
- `BackgroundJob` — one-shot results for export, import, restore, and editor
  save.

Both are plain `mpsc` channels fed by `thread::spawn` workers.

### Rendering

`ui::draw` lays out the frame top-down:

```mermaid
flowchart TD
    Frame["Terminal frame"] --> H["Header · 1 line"]
    Frame --> S["Search bar · 5 lines"]
    Frame --> T["Kind tabs · 3 lines"]
    Frame --> B["Body · flexible"]
    Frame --> St["Status bar · 1 line"]
    B --> E["Editor pane (Mode::Edit)"]
    B --> SV["Sources view"]
    B --> AV["Assets view"]
    AV --> L["Asset list"]
    AV --> P["Preview pane (when show_preview and width ≥ 60)"]
    SV --> SL["Source list"]
    SV --> SP["Source preview"]
    Frame -.-> M["Modal overlay<br/>centered, cleared rect"]
```

A guard renders "Terminal too small" below 24×13. The search bar and kind tabs
collapse in `Mode::Edit`. `layout.list_width` is a percentage clamped to 20–70.

Note that `draw` takes `&mut App`: it writes layout results back into the model
(`list_height`, `preview_max_scroll`, clamped `help_scroll`, `ensure_visible`).
This keeps the immediate-mode loop simple but couples layout to navigation
state.

### Inline editor

`DocumentEditor` wraps `ratatui_textarea::TextArea` plus the path, a dirty flag,
and a content fingerprint captured at open time. Saving is the interesting part:

```mermaid
sequenceDiagram
    autonumber
    participant U as User
    participant App as App::on_edit
    participant W as Worker thread
    participant FS as Filesystem
    U->>App: ctrl-s
    App->>App: mark saving (all keys ignored until done)
    App->>W: spawn save job
    W->>FS: read current file
    W->>W: fingerprint still matches the one at open?
    alt changed on disk
        W-->>App: error "file changed on disk, reopen the editor"
    else unchanged
        W->>FS: history snapshot before write (bundle-aware)
        W->>FS: atomic write (temp file + persist)
        W-->>App: BackgroundResult::Save
        App->>App: clear dirty · rescan · status message
    end
```

Undo/redo (`ctrl-z`/`ctrl-r`) and bracketed paste are owned by the textarea.
`e` still opens the file in `$EDITOR` through `Effect::EditAsset`.

## 4. Data model

```mermaid
classDiagram
    class Kind {
        <<enum>>
        Skill
        Agent
        Command
        Rule
        Snippet
    }
    class Asset {
        +PathBuf path
        +Kind kind
        +String source
        +String name
        +String description
        +Vec~String~ tags
        +Map fields
        +String body
        +Option~SystemTime~ modified
        +Option~u64~ size
        +u64 fingerprint
    }
    class Source {
        +Kind kind
        +String path
        +Option~String~ label
        +Option~usize~ depth
    }
    Asset --> Kind
    Asset --> Source : discovered under
    Source --> Kind
```

`Kind`'s declaration order (`Skill < Agent < Command < Rule < Snippet`) is the
canonical order used for sorting, colors, badges (`S A C R P`), and the TUI
count array. `Asset::load` caps files at 16 MiB, splits frontmatter, computes
fallbacks (`name` from frontmatter → directory/file stem, `description` from
frontmatter → first prose line, truncated to 320 chars), and fingerprints the
raw bytes.

A skill is a *bundle* when its file is `SKILL.md` and its parent is not the
source root itself. Root-level `SKILL.md` and flat `*.md` files in a skill root
are treated as flat skills.

### Identity rules

Different subsystems intentionally use different identity keys:

| Identity | Key | Used by |
| --- | --- | --- |
| Scan | Canonical filesystem path | Catalog (same file in two roots stays distinct) |
| Content | 64-bit FNV-1a fingerprint | TUI duplicate markers only |
| History | SHA-256 of canonical target path | `history/assets/<key>/` |
| Test run | SHA-256 of canonical asset path | `runs/<key>/` |
| Install/import | Slugified name (≤ 64 chars) | Destination path |

A consequence of history keying: renaming or moving an asset starts a fresh
history.

### Frontmatter parsing

1. Strip BOM, normalize CRLF → LF.
2. Require a trimmed `---` line; otherwise the whole document is body.
3. Find the closing `---` or `...`; unterminated frontmatter means the whole
   document is body.
4. Parse YAML with `serde_yaml_ng`; any error or non-mapping root is discarded.
5. Fall back to a lenient `key: value` line parser (continuations, `- item`
   lists, block-scalar markers) so a broken header never hides the document.
6. Flatten YAML values to strings; `tags`/`keywords` split on commas.

## 5. Discovery and catalog

```mermaid
flowchart TD
    S["Configured sources"] --> R{"Root directory exists?"}
    R -->|no| Skip["Skip silently (not counted as active)"]
    R -->|yes| K{"Source kind"}
    K -->|skill| SL["Skill layout<br/>root SKILL.md · one-level subdirs · flat md"]
    K -->|other| W["WalkDir<br/>depth ≤ scan_depth (1..12)<br/>skip hidden + build dirs"]
    SL --> DD["Canonical-path dedup (global set)"]
    W --> DD
    DD --> Load["Asset::load (≤ 16 MiB)<br/>frontmatter → YAML → lenient fallback"]
    Load --> Warn["Warnings (capped at 25)"]
    Load --> List["Sorted by kind, then name"]
```

- Non-skill walks skip hidden entries and
  `node_modules|target|vendor|dist|build|.git`.
- Skill scanning is intentionally shallow: the root's `SKILL.md`, immediate
  subdirectories containing `SKILL.md`, and flat Markdown files in the root.
- Symlinked skill entrypoints are skipped with a warning; walks never follow
  symlinks.
- The dedup set is keyed by path only, not `(path, kind)`.

Roots come from `default_sources()`: every integration root for every supported
kind, plus `~/.config/arsenal/snippets` and `./.arsenal/snippets`.

## 6. Configuration

Resolution order for the config file:

1. `--config PATH`
2. `$ARSENAL_CONFIG`
3. `$XDG_CONFIG_HOME/arsenal/config.toml`
4. `~/.config/arsenal/config.toml`

```mermaid
flowchart LR
    Def["Built-in defaults"] --> N["normalize()<br/>clamp · warn · merge"]
    Main["config.toml<br/>[keys] [sources] …"] --> N
    KO["config.keys.toml<br/>managed overlay"] --> N
    SO["config.sources.toml<br/>managed overlay"] --> N
    Root["--root KIND=PATH<br/>replaces all sources"] --> N
    N --> Cfg["Config used by every command"]
```

Every section is `#[serde(default)]`, so partial TOML is valid. `normalize`
clamps layout width, scan depth, lint limits, history limits, and AI settings;
warns about invalid theme presets and unparsable colors (falling back to
defaults); and drops blank source paths. Overlays keep `config.toml` (and the user's comments)
untouched: `g k` writes `config.keys.toml`, `A`/`arsenal sources add` writes
`config.sources.toml`.

## 7. Storage layout

```text
$XDG_CONFIG_HOME/arsenal/            # or ~/.config/arsenal
├── config.toml                     # main config, created on first run
├── config.sources.toml             # managed source overlay
└── config.keys.toml                # managed key overlay

$XDG_DATA_HOME/arsenal/             # or ~/.local/share/arsenal
├── trash/<secs>.<nanos>/<basename>  # deleted assets, kept indefinitely
├── history/
│   ├── .lock                       # fs2 advisory lock (shared/exclusive)
│   ├── blobs/<sha256>              # content-addressed file bytes
│   └── assets/<sha256(path)>/index.jsonl  # one snapshot per line
├── runs/<sha256(path)>/<ms>[-N].json      # test-run records
└── exports/                        # MCP-approved transfer location
```

## 8. Search

```mermaid
flowchart LR
    Q["Query string"] --> T["Whitespace split → terms (ANDed)"]
    T --> Tag{"#tag term?"}
    Tag -->|yes| TM["Tag substring match<br/>flat +20"]
    Tag -->|no| FM["SkimMatcherV2 fuzzy<br/>name · kind · tags · description"]
    FM --> BS{"Content search on?"}
    BS -->|yes| CM["Body line substring<br/>40 + 2 per matching line (max 10)"]
    TM --> Sum["Sum scores"]
    FM --> Sum
    CM --> Sum
    Sum --> Sort["With query: score desc, then name"]
    Sort --> Empty["Without query: sort mode<br/>Kind · Name · Modified · Path"]
```

Content search is enabled by `[search].content`, `--content`, or `F` in the TUI.
The kind filter is applied before scoring.

## 9. Lint

`lint::lint` returns a `Report { diagnostics, errors, warnings }`; `valid()`
means zero errors. Unknown frontmatter keys are never flagged.

| Rule | Severity |
| --- | --- |
| No frontmatter at all | warning |
| `name` missing (skill, agent, snippet) | error |
| `name` longer than `max_name`, containing `<`/`>` or a reserved word | error |
| `name` not lowercase kebab-case | warning |
| Skill bundle name ≠ directory name | warning |
| `description` missing | error |
| `description` too long or containing XML brackets | error |
| Empty body | error |
| Body shorter than `min_body` | warning |
| Duplicate tags | warning |
| No tags (skill, agent) | warning |
| `model_pattern` does not compile as regex | error |
| Agent `tools` present but empty | warning |
| Rule `globs` present but empty, or `alwaysApply` not true/false | warning |

`arsenal lint` exits non-zero on errors; `--strict` also fails on warnings.

## 10. History

Every Arsenal write snapshots first. Storage is content-addressed: identical
file bytes are stored once and shared across assets and versions.

```mermaid
flowchart TD
    W["Write: editor · MCP · import · restore"] --> E{"history.enabled?"}
    E -->|no| A["Atomic write"]
    E -->|yes| L["Exclusive lock on history/.lock"]
    L --> T["Resolve target<br/>bundle dir for SKILL.md"]
    T --> C["Collect files, dirs, modes<br/>skip hidden + build dirs"]
    C --> H["SHA-256 per file<br/>bundle hash: path + hash + mode"]
    H --> S{"Same as newest snapshot?"}
    S -->|yes| A
    S -->|no| B["Store missing blobs<br/>blobs/sha256"]
    B --> I["Append version<br/>assets/key/index.jsonl"]
    I --> P{"Exceeds max_versions<br/>or max_age_days?"}
    P -->|no| A
    P -->|yes| G["Prune index entries<br/>GC unreferenced blobs"]
    G --> A
```

Modes are part of the snapshot hash and are restored. Version numbers only
advance when the bundle changes.

```mermaid
flowchart TD
    R["restore --version N"] --> L["Exclusive lock"]
    L --> F["Find snapshot N"]
    F --> V["Validate every path (safe_relative)"]
    V --> B["Rebuild bundle in a temp dir"]
    B --> S["Snapshot current state (before restore)"]
    S --> T["Trash the current target"]
    T --> N["Rename restored tree into place"]
    N --> Done["Done"]
    T -->|rename fails| RB["Best-effort rollback from trash"]
```

GC reads every asset index, collects referenced blob hashes, and deletes
unreferenced blobs. Trash keeps the previous state, so restore is reversible.

## 11. Install

```mermaid
flowchart TD
    U["URL or owner/repo"] --> P["parse_url<br/>GitHub tree/blob → .git<br/>generic git passthrough"]
    P --> V["validate_ref<br/>no leading dash · no whitespace"]
    V --> T["TempDir workspace"]
    T --> C["git clone --depth 1 --no-tags<br/>300 s timeout"]
    C -->|fails and ref given| F["Full clone + git checkout ref<br/>60 s timeout"]
    C --> G["512 MiB size guard<br/>checked during and after clone"]
    F --> G
    G --> B["Join subdir<br/>reject absolute/.. · canonical containment"]
    B --> Res["Resolve skill directory or Markdown file"]
    Res --> N["Derive name → slug (≤ 64)"]
    N --> D["Destination root/name or root/name.md"]
    D --> X{"Destination exists?"}
    X -->|no| Copy["copy_tree (skill) / fs::copy"]
    X -->|yes, no --force| Err["Error"]
    X -->|yes, --force| Trash["Move old copy to trash"] --> Copy
    Copy --> Done["Installed { path, kind, name, files }"]
```

- GitHub web forms are rewritten to `https://github.com/owner/repo.git`;
  `/tree/<ref>/<subdir>` and `/blob/<ref>/<path>` are understood. Generic git
  URLs (`git@`, `ssh://`, `git://`, `http(s)://`, `file://`) pass through.
- Skill resolution accepts a base containing `SKILL.md`, or searches up to
  depth 6; exactly one candidate must match.
- `copy_tree` refuses symlinks and skips `.git`.
- The clone is always deleted; the installed copy is the only thing left.

## 12. Import and export

Export produces a zip or a directory; import accepts a directory, a Markdown
file, or a zip. Limits: 20,000 entries, 50 MiB per file, 500 MiB total.

```mermaid
flowchart TD
    Z["Zip archive"] --> C1["Entry count ≤ 20,000"]
    C1 --> C2["NUL and duplicate names rejected"]
    C2 --> C3["enclosed_name + clean_join<br/>zip-slip rejected"]
    C3 --> C4["Symlink entries rejected<br/>Unix mode 0o120000"]
    C4 --> C5["Per-file cap 50 MiB<br/>read with take(MAX+1)"]
    C5 --> C6["Running total cap 500 MiB"]
    C6 --> Stage["Extract to staging dir"]
    Stage --> Cand["Discover candidates<br/>skills ≤ depth 6 · other kinds ≤ depth 3"]
    Cand --> Lint{"Lint errors?"}
    Lint -->|yes and not allow-invalid| Invalid["Report invalid"]
    Lint -->|no| Dest["Destination slug<br/>conflict: skip · overwrite · rename"]
    Dest --> Tx["Stage-then-rename transaction<br/>snapshot + trash existing destination"]
```

- Any symlink candidate aborts the import.
- `--dry-run` performs no writes and prefixes actions with `would-`.
- Zip export preserves Unix modes; bundle exports skip hidden/build
  directories, while `copy_tree` (install/import/dir-export) only skips `.git`.
- Conflicts default to `skip`; `rename` tries `-2 … -9999`.

## 13. Prompt, AI, and test runs

```mermaid
flowchart LR
    A["Asset body"] --> P["Detect $PLACEHOLDERS<br/>regex"]
    P --> S["Substitute known args<br/>unknown left intact"]
    S --> D{"Bundle skill?"}
    D -->|no| M["Build user message"]
    D -->|yes| W["Walk bundled files<br/>depth ≤ 12 · skip hidden/build dirs"]
    W --> Inline["Inline: scripts and files<br/>referenced in the body"]
    W --> Summary["Summarize: unreferenced files<br/>longer than the threshold"]
    Inline --> Cap["2 MiB per file · 8 MiB total"]
    Summary --> Cap
    Cap --> M
    M --> AI["OpenAI-compatible streaming API"]
    AI --> R["Record run JSON<br/>tokens · latency · TTFT · status"]
```

- Placeholders are only detected in the body; unknown names are left literal.
- Progressive disclosure applies only to skill bundles with a `SKILL.md`
  inside a directory; flat skills get no bundled files.
- API key resolution: `[ai].api_key_env`, then `ARSENAL_AI_API_KEY`,
  `OPENROUTER_API_KEY`, `OPENAI_API_KEY`. It is never written to config.
- The streaming parser handles SSE and non-streaming JSON; it records
  time-to-first-token, total latency, and merged usage.
- Runs are stored as JSON keyed by the asset path hash and listed newest first.

## 14. Concurrency and safety model

Arsenal trusts no single mechanism; mutating paths layer several:

| Layer | Mechanism |
| --- | --- |
| Serialization | `fs2` advisory locks: history index, per-asset MCP locks, named install/import locks |
| Durability | Atomic writes via `NamedTempFile` + `persist` |
| Transactions | Stage-then-rename with best-effort rollback (import, restore, export dir) |
| Optimistic concurrency | Editor save and `write_asset` compare a content fingerprint before writing |
| Path defense | `clean_join`, `safe_relative`, canonical containment, symlink refusal |
| Bounds | See the limits table |

Advisory locks only protect cooperating processes; another program can still
write the same file.

| Limit | Default |
| --- | --- |
| Asset size | 16 MiB |
| MCP message line | 8 MiB |
| MCP file read / write content | 8 MiB |
| Git clone | 512 MiB, 300 s (checkout 60 s) |
| Zip import | 20,000 entries · 50 MiB/file · 500 MiB total |
| Prompt bundled file | 2 MiB/file · 8 MiB total |
| History snapshot file | 25 MiB (`max_file_bytes`) |
| AI request timeout | 120 s (1–600) |
| Concurrent long MCP calls | 4 |

## 15. Integrations

`integrations.rs` hard-codes the documented user and project roots for OMP,
Claude Code, OpenCode, Codex, Gemini CLI, the generic Agents directories, and
GitHub project skills. `sources()` emits one `Source` per base × supported kind,
and those become the default source list. Detection is purely filesystem
existence at scan time; labels are inferred from path substrings. Install
destinations prefer OMP's native root for the kind, otherwise the first
configured source. See the [README](../README.md#integrations) for the table of
roots.

## 16. Module map

| Module | Lines | Responsibility |
| --- | ---: | --- |
| `main.rs` | 1632 | CLI definition, command dispatch, TUI event loop, effects |
| `app.rs` | 1578 | App state, enums, payloads, key/paste dispatch, lint/history views |
| `app/actions.rs` | 363 | Key actions and the command palette executor |
| `app/editor.rs` | 159 | Inline editor |
| `app/forms.rs` | 441 | Form, install, source, import, keymap modal handlers |
| `app/jobs.rs` | 279 | Install/background jobs over `mpsc` |
| `app/tests.rs` | 716 | TUI unit tests |
| `ui.rs` | 717 | Layout, header, status bar, shared text helpers |
| `ui/modals.rs` | 915 | Every modal renderer |
| `ui/widgets.rs` | 602 | Asset/source lists and preview panes |
| `mcp.rs` | 854 | Server, serve loop, JSON-RPC validation/dispatch |
| `mcp/tools.rs` | 511 | Tool handlers |
| `mcp/schema.rs` | 324 | Tool JSON schemas |
| `mcp/policy.rs` | 258 | Path/host policy, locks, limits |
| `mcp/resources.rs` | 125 | Resources list/read and file URIs |
| `mcp/health.rs` | 120 | Health report |
| `config.rs` | 1126 | Config model, defaults, overlays, paths, themes |
| `install.rs` | 1221 | Git clone, URL parsing, asset resolution |
| `asset.rs` | 1068 | Kind/Asset model, scanning, frontmatter, atomic writes |
| `history.rs` | 1035 | Snapshots, index, GC, diff, restore |
| `transfer.rs` | 942 | Zip/dir export and import, safety checks |
| `keys.rs` | 717 | Chords, sequences, actions, keymap |
| `lint.rs` | 388 | Per-kind validation rules |
| `search.rs` | 386 | Query parsing, fuzzy + content search, sorting |
| `ai.rs` | 309 | Streaming OpenAI-compatible client |
| `prompt.rs` | 277 | Placeholder substitution, progressive disclosure |
| `integrations.rs` | 183 | Known agent-tool roots |
| `runs.rs` | 203 | Test-run records |
| `editor.rs` | 121 | External `$EDITOR` and file-manager integration |

Reading order for newcomers: `asset.rs` → `config.rs` → `search.rs` → `main.rs`
(CLI) → `app.rs`/`ui.rs` (TUI) → `mcp.rs`.
