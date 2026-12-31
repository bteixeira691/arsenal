# Configuration

Arsenal reads TOML configuration. This page documents every configuration field in Arsenal 0.8.1.

## Configuration file resolution

Resolution order:

1. `--config PATH`
2. `$ARSENAL_CONFIG`
3. `.arsenal.toml` in the current working directory or nearest ancestor
4. `$XDG_CONFIG_HOME/arsenal/config.toml`
5. `~/.config/arsenal/config.toml`

`arsenal config path` prints the resolved path. `arsenal config validate` parses an existing config, prints `ok <path>`, and emits warnings for invalid values, unknown key actions, or invalid key sequences. `arsenal config init [--force]` writes the commented default config.

When the resolved config does not exist, most commands create the default file on first use. Read-only commands such as `sources list`, `sources prune --dry-run`, and `mcp health` do not create it.

## Complete default configuration

```toml
[editor]
command = ""                 # empty: $VISUAL, $EDITOR, then vi
args = ["+{line}", "{file}"]

[layout]
list_width = 38              # clamped to 20..70
show_preview = true

[search]
content = false              # search bodies by default

[behavior]
scan_depth = 4               # clamped to 1..12
confirm_delete = true
trash = true                  # move deletes to the trash directory
show_missing_sources = false # hide missing labeled integration roots

[lint]
max_name = 64
max_description = 1024
min_body = 40
reserved = []                # words rejected in skill/agent/snippet names

[history]
enabled = true
max_versions = 50            # clamped to 1..1000
max_age_days = 180           # capped at 36500; 0 keeps forever
max_file_bytes = 26214400    # minimum 1024

[theme]
preset = "dark"              # dark | light | mono
# accent = "cyan"
# border = "darkgray"
# muted = "gray"
# success = "green"
# warning = "yellow"
# error = "red"
# skill = "cyan"
# agent = "magenta"
# command = "green"
# rule = "yellow"
# snippet = "blue"

[keys]
# "quit" = "q"
# "search" = "/"
# "focus_preview" = "ctrl-l"

[[sources]]
kind = "skill"
path = "~/my-skills"
# label = "My Skills"
# depth = 4
```

## `[editor]`

Controls the external editor opened by `e` in the TUI and `arsenal edit`.

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `command` | string | `""` | Editor command, for example `"nvim"` or `"code --wait"`. Empty means `$VISUAL`, then `$EDITOR`, then `vi`. |
| `args` | array of strings | `["+{line}", "{file}"]` | Arguments passed to the editor. `{file}` is replaced with the asset path and `{line}` with the line number. If no argument contains `{file}`, the asset path is appended. An empty array uses the default arguments. |

The command line is shell-split, so quoted executable paths such as `"'/path/with spaces/editor.sh'"` are supported.

## `[layout]`

| Key | Type | Default | Range | Meaning |
| --- | --- | --- | --- | --- |
| `list_width` | integer | `38` | `20..70` | Width of the asset list in the TUI main area. |
| `show_preview` | boolean | `true` | — | Show the preview pane by default. `t` toggles it at runtime. |

`list_width` is clamped to `20..70` during normalization.

## `[search]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `content` | boolean | `false` | Search document bodies in addition to names, tags, and descriptions. Toggle per session with `F` or `:content on|off|toggle`. |

## `[behavior]`

| Key | Type | Default | Range | Meaning |
| --- | --- | --- | --- | --- |
| `scan_depth` | integer | `4` | `1..12` | Recursion depth for non-skill sources (`*.md` scanning). |
| `confirm_delete` | boolean | `true` | — | Ask for confirmation before deleting in the TUI. |
| `trash` | boolean | `true` | — | Move deleted assets to the trash directory instead of unlinking them. |
| `show_missing_sources` | boolean | `false` | — | Show configured integration roots that do not exist yet in the Sources tab, pickers, `sources list`, and protocol servers. Custom paths without a label are always visible. |

## `[lint]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `max_name` | integer | `64` | Clamped to `1..200`. Maximum `name` length in characters; longer is an error. |
| `max_description` | integer | `1024` | Clamped to `1..10000`. Maximum `description` length in characters; longer is an error. |
| `min_body` | integer | `40` | Clamped to `0..10000`. Bodies shorter than this produce a warning. |
| `reserved` | array of strings | `[]` | Words rejected in skill, agent, and snippet names (case-insensitive substring check). |

See [Assets and Skills](Assets-and-Skills) for every lint rule.

## `[history]`

| Key | Type | Default | Range | Meaning |
| --- | --- | --- | --- | --- |
| `enabled` | boolean | `true` | — | Snapshot assets before managed writes and deletes. |
| `max_versions` | integer | `50` | `1..1000` | Maximum retained versions per asset. |
| `max_age_days` | integer | `180` | `0..36500` | Drop snapshots older than this many days. `0` keeps them forever. |
| `max_file_bytes` | integer | `26214400` | minimum `1024` | Skip files larger than this from snapshots (a snapshot of a bundle with a file over the limit fails with an actionable error). |

History snapshots are written by TUI edits, deletes, MCP writes/deletes, imports, restores, and syncs.

## `[theme]`

Presets:

| Preset | Description |
| --- | --- |
| `dark` | Cyan accent, darkgray borders, gray muted text |
| `light` | Blue accent, darkgray borders |
| `mono` | Terminal default colors with reversed selection |

All optional color overrides:

| Key | Default (`dark`) | Applies to |
| --- | --- | --- |
| `accent` | `cyan` | Accents, titles, highlights |
| `border` | `darkgray` | Borders |
| `muted` | `gray` | Secondary text |
| `success` | `green` | Success status |
| `warning` | `yellow` | Warning status |
| `error` | `red` | Error status |
| `skill` | `cyan` | Skill kind badge/color |
| `agent` | `magenta` | Agent kind badge/color |
| `command` | `green` | Command kind badge/color |
| `rule` | `yellow` | Rule kind badge/color |
| `snippet` | `blue` | Snippet kind badge/color |

Accepted colors: `reset`, `default`, `black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `gray`/`grey`, `darkgray`/`darkgrey`, `white`, `lightred`, `lightgreen`, `lightyellow`, `lightblue`, `lightmagenta`, `lightcyan`, or `#rrggbb`.

`T` cycles presets at runtime; `:theme dark|light|mono` selects one.

## `[keys]`

Maps an action name to a key sequence. The key map is built from the built-in defaults and then overridden by entries here. Unknown action names and malformed sequences produce startup and `arsenal config validate` warnings, while the built-in binding remains.

Key syntax:

- Each token is a chord; chords are separated by whitespace: `"g g"`, `"ctrl-d"`, `"?"`.
- Modifiers: `ctrl`/`control`/`c`, `alt`/`meta`/`option`/`a`, `shift`/`s`, written either as `ctrl-d` or `ctrl+d`.
- Named keys: `enter`/`return`/`cr`, `esc`/`escape`, `tab`, `backtab`/`s-tab`/`shift-tab`, `backspace`/`bs`, `delete`/`del`, `insert`/`ins`, `left`, `right`, `up`, `down`, `home`, `end`, `pageup`/`pgup`, `pagedown`/`pgdn`, `space`, `f1`–`f24`.
- An empty string (`""`) disables an action.
- A sequence is a prefix when it is a shorter prefix of a longer sequence; the pending prefix expires after 1 second.

All 45 action names and their default bindings:

| Action name | Default | Action |
| --- | --- | --- |
| `quit` | `q` | Quit |
| `help` | `?` | Keymap help |
| `command` | `:` | Command palette |
| `search` | `/` | Fuzzy search |
| `focus_search` | `ctrl-h` | Focus search |
| `focus_preview` | `ctrl-l` | Focus preview |
| `next_match` | `n` | Next match |
| `prev_match` | `N` | Previous match |
| `create` | `a` | Create asset |
| `install` | `i` | Install from git |
| `lint` | `L` | Lint current asset |
| `history` | `H` | Snapshot history |
| `export` | `x` | Export as zip |
| `import` | `I` | Import from directory/zip |
| `add_source` | `A` | Add source folder |
| `edit` | `e` | Edit in `$EDITOR` |
| `edit_inline` | `enter` | Edit document in-app |
| `delete` | `d` | Delete (to trash) |
| `rename` | `r` | Rename asset |
| `yank_path` | `y` | Copy path (OSC 52) |
| `reveal` | `o` | Reveal in file manager |
| `rescan` | `R` | Rescan sources |
| `config` | `g c` | Edit configuration |
| `down` | `j` | Move down |
| `up` | `k` | Move up |
| `top` | `g g` | Jump to top |
| `bottom` | `G` | Jump to bottom |
| `half_page_down` | `ctrl-d` | Half page down |
| `half_page_up` | `ctrl-u` | Half page up |
| `page_down` | `ctrl-f` | Page down |
| `page_up` | `ctrl-b` | Page up |
| `preview_down` | `J` | Scroll preview down |
| `preview_up` | `K` | Scroll preview up |
| `toggle_preview` | `t` | Toggle preview pane |
| `cycle_theme` | `T` | Cycle theme preset |
| `cycle_sort` | `s` | Cycle sort order |
| `toggle_content_search` | `F` | Search document contents |
| `show_sources` | `6` | Show sources tab |
| `edit_keymap` | `g k` | Edit key bindings |
| `filter_all` | `0` | Show all kinds |
| `filter_skill` | `1` | Show skills |
| `filter_agent` | `2` | Show agents |
| `filter_command` | `3` | Show commands |
| `filter_rule` | `4` | Show rules |
| `filter_snippet` | `5` | Show snippets |

Duplicate bindings warn and keep the earlier action in `Action::ALL` order.

The TUI's `g k` keymap editor writes changes to `config.keys.toml` next to the main config instead of rewriting `config.toml`.

## `[[sources]]`

Each `[[sources]]` entry points a directory at one asset kind.

| Key | Type | Required | Meaning |
| --- | --- | --- | --- |
| `kind` | string | yes | `skill`, `agent`, `command`, `rule`, or `snippet` |
| `path` | string | yes | Directory path; supports `~` and `$VAR`/`${VAR}` expansion |
| `label` | string | no | Display label, e.g. `"Claude Code"` |
| `depth` | integer | no | Optional per-source scan depth; values outside `1..12` warn and are clamped when scanning |

When no configuration exists, default sources are built from integration roots that already exist, plus two snippet roots:

- `~/.config/arsenal/snippets`
- `./.arsenal/snippets`

Relative paths resolve from the current working directory.

Sources added through `arsenal sources add` or the TUI `A` action are stored in `config.sources.toml`; the main `config.toml` is not rewritten. Sources removed with `arsenal sources remove` are removed from that overlay. `arsenal sources prune` removes missing documented integration roots from both files while preserving comments and custom paths.

The global `--root KIND=PATH` option (repeatable) replaces all configured sources for one invocation.

## `[ai]` section

The `[ai]` section and all AI-provider settings were removed in 0.8.0. Existing files containing an `[ai]` section still load because unknown TOML fields are ignored. The old `~/.local/share/arsenal/runs/` directory is no longer used and can be deleted manually.

## Configuration files managed by Arsenal

Overlays are written next to the active config file using its stem:

- `<stem>.sources.toml` — extra sources managed by `arsenal sources` and the TUI
- `<stem>.keys.toml` — key bindings managed by `g k`

For the default `config.toml`, these are `config.sources.toml` and `config.keys.toml`.
