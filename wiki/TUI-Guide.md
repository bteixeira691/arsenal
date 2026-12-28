# TUI Guide

Run `arsenal` with no subcommand to open the terminal UI. The TUI uses Ratatui and crossterm and is fully keyboard driven.

## Layout

- **Header**: `ARSENAL`, current kind filter, matching/total asset count, warnings.
- **Search bar**: live fuzzy search and `#tag` filtering.
- **Kind filters**: `ALL`, `SKILLS`, `AGENTS`, `COMMANDS`, `RULES`, `SNIPPETS`, `SOURCES`, each with counts.
- **Asset list** (left): kind badge, name, description.
- **Preview pane** (right, optional): metadata, tags, path, and Markdown body with search-match underlining.
- **Status line**: mode label, status messages, background job progress, and key hints.
- **Sources view**: configured roots with kind, existence, asset count, and labels; preview shows the selected source details and assets.

## Views

| View | Entered by | Behavior |
| --- | --- | --- |
| Assets | default / `0`–`5` | Browse and manage assets across all kinds or one kind |
| Sources | `6` / `:sources` | Inspect configured roots, search sources, add/edit/remove entries; `y` copies path, `o` opens it |

In Sources view, `/` filters sources; `A` adds a source; `6` or `0` returns to assets depending on the action used; the footer shows available keys.

## Modes

| Mode | Purpose |
| --- | --- |
| Normal | Navigation and actions |
| Search | Live search input (`/` or `ctrl-h`) |
| Command | `:` command palette |
| Form | Create an asset (`a`) |
| Install | Install from git (`i`) |
| InstallProgress | Background clone/copy progress |
| Edit | Full-pane in-app Markdown editor (`enter`) |
| Source | Add a source directory (`A`) |
| Keymap | Edit key bindings (`g k`) |
| Confirm | Delete confirmation (`d` then `y`/`n`) |
| Help | Keymap and command help (`?`) |
| Lint | Lint results modal (`L`) |
| History | Snapshot history modal (`H`) |
| Import | Import from directory/zip (`I`) |
| Bundled | Install bundled skills (`:bundled`, first run) |
| Picker | Suggestions / duplicates result picker |

## Default key bindings

Every binding is remappable in `[keys]`; see [Configuration](Configuration#keys).

| Key | Action name | Action |
| --- | --- | --- |
| `q` | `quit` | Quit |
| `?` | `help` | Keymap help |
| `:` | `command` | Command palette |
| `/` | `search` | Fuzzy search |
| `ctrl-h` | `focus_search` | Focus search (macOS Terminal sends Backspace; Backspace in Normal mode also focuses search) |
| `ctrl-l` | `focus_preview` | Focus preview |
| `n` | `next_match` | Next match |
| `N` | `prev_match` | Previous match |
| `a` | `create` | Create asset |
| `i` | `install` | Install from git |
| `L` | `lint` | Lint current asset |
| `H` | `history` | Snapshot history |
| `x` | `export` | Export as zip |
| `I` | `import` | Import from directory/zip |
| `A` | `add_source` | Add source folder |
| `e` | `edit` | Edit in `$EDITOR` |
| `enter` | `edit_inline` | Edit document in-app |
| `d` | `delete` | Delete (to trash) |
| `r` | `rename` | Rename asset |
| `y` | `yank_path` | Copy path (OSC 52) |
| `o` | `reveal` | Reveal in file manager |
| `R` | `rescan` | Rescan sources |
| `g c` | `config` | Edit configuration |
| `j` / `↓` | `down` | Move down |
| `k` / `↑` | `up` | Move up |
| `g g` / `home` | `top` | Jump to top |
| `G` / `end` | `bottom` | Jump to bottom |
| `ctrl-d` | `half_page_down` | Half page down |
| `ctrl-u` | `half_page_up` | Half page up |
| `ctrl-f` / `pgdn` | `page_down` | Page down |
| `ctrl-b` / `pgup` | `page_up` | Page up |
| `J` | `preview_down` | Scroll preview down |
| `K` | `preview_up` | Scroll preview up |
| `t` | `toggle_preview` | Toggle preview pane |
| `T` | `cycle_theme` | Cycle theme preset |
| `s` | `cycle_sort` | Cycle sort order (kind, name, modified, path) |
| `F` | `toggle_content_search` | Search document contents |
| `6` | `show_sources` | Show sources tab |
| `g k` | `edit_keymap` | Edit key bindings |
| `0` | `filter_all` | Show all kinds |
| `1` | `filter_skill` | Show skills |
| `2` | `filter_agent` | Show agents |
| `3` | `filter_command` | Show commands |
| `4` | `filter_rule` | Show rules |
| `5` | `filter_snippet` | Show snippets |

Additional behavior:

- `ctrl-c` quits outside the inline editor; inside the editor it copies.
- `esc` clears a pending key sequence, clears the active query in Normal mode, or restores the previous query in Search mode.
- `ctrl-left` / `ctrl-right` focus search/preview on terminals that reserve `ctrl-h`/`ctrl-l`.
- `j`/`k`, arrows, `g g`/`G`, page keys, and `ctrl-d`/`ctrl-u` scroll the preview when preview is focused.
- Vim-style key sequences are supported (`g g`, `g c`, `g k`); a pending prefix expires after one second.

## Search and filtering

- `/` (or `ctrl-h`, or Backspace in Normal mode) focuses the search bar.
- Terms are ANDed and fuzzy-matched against name, kind, tags, and description.
- `#tag` filters by tag: `/#ops deploy` means tag `ops` AND fuzzy `deploy`.
- `enter` keeps the query and returns focus to the list; `esc` restores the previous query.
- `F` toggles content search (matches document bodies; matching preview lines are underlined).
- `1`–`5` filter one kind; `0` shows all kinds.
- `s` cycles sort modes: kind, name, modified, path.

## Preview and navigation

- The preview shows the asset path, size/age, description, tags, frontmatter fields, and body.
- `t` toggles the preview pane.
- `ctrl-l` focuses the preview, then `j`/`k`/page keys scroll it instead of changing selection.
- `y` copies the selected path with OSC 52; `o` reveals it in the file manager.

## Creating assets

Press `a` (or `:new [KIND]`) to open the create form:

- Fields: Kind, Name, Description, Source, Submit.
- `tab`/`shift-tab` move between fields; `←`/`→` cycle Kind and Source choices.
- If the selected kind has multiple sources, choose the destination with `←`/`→`.
- `enter` submits; `esc` cancels.
- Creating writes Arsenal’s scaffold for that kind and never overwrites an existing file.

## Installing from git

Press `i` (or `:install [URL] [KIND]`):

- Clone URL, Kind, Name, Source fields.
- In the Source field, `a`/`A` toggles all matching visible sources; the field shows `all matching sources (N)`.
- Clone/copy progress is shown in a background job; the modal closes on success.

## Importing assets

Press `I` (or `:import [PATH]`):

- Source path, Kind, Source (or all matching sources), Conflict policy (`skip`, `overwrite`, `rename`), Submit.
- Same multi-source toggle with `a`/`A` in the Source field.
- Validation errors are displayed in the form; conflict results appear in the status line.

## Editing

- `enter` opens the inline full-pane editor with line numbers.
- Inline editing: `ctrl-s` saves atomically, `ctrl-z`/`ctrl-r` undo/redo, discard confirmation appears when dirty.
- `e` opens the asset in the configured external editor (`[editor].command`, else `$VISUAL`, `$EDITOR`, `vi`).
- After editing, Arsenal reloads assets; after editing configuration it reloads config and keybindings.

## Renaming assets

Press `r` or run `:rename NEW_NAME`. The selected asset is renamed inside its
source root: skills move as whole directories, flat assets rename their file,
frontmatter `name` updates, and history follows the new path. Existing
destinations are not overwritten.

## Creating, editing, and deleting sources

- `A` or `:source [PATH] [KIND]` opens the add-source form.
- The source form validates that the path is a directory and writes to the sources overlay (`config.sources.toml`).
- In Sources view, `A` adds another source; `6` returns to Sources; `y` copies the path; `o` reveals it.
- `arsenal sources list/add/remove/prune` performs the same operations from the CLI.

## Deleting

- `d` opens the confirmation modal (when `behavior.confirm_delete = true`).
- `y` or `enter` confirms; `n`, `esc`, or `q` cancels.
- Deletes move the asset (or the whole skill directory for bundle skills) to the trash unless `behavior.trash = false`.
- If a confirmation `Delete ...` succeeds, the status line shows `Deleted <label>` and the trash path.

## Linting in the TUI

Press `L` (or `:lint`) to lint the selected asset. The lint modal lists diagnostics with severity, field, and message; `j`/`k`, page keys, and `g`/`G` scroll; `esc` closes it.

## History and restore

Press `H` (or `:history`) to list snapshots for the selected asset. In the modal:

- `j`/`k` select a version.
- `r` asks to restore, `y` confirms; the current state is snapshotted and moved to trash before restore.
- `esc` closes.

## Command palette

Press `:` and enter one of these commands (aliases in parentheses):

| Command | Aliases | Behavior |
| --- | --- | --- |
| `q` | `q!`, `quit`, `quit!`, `qa`, `qa!`, `exit` | Quit |
| `w` | `write`, `rescan`, `reload` | Rescan sources |
| `new [KIND]` | `create`, `add` | Open create form (default current kind or skill) |
| `install [URL] [KIND]` | `clone` | Open install form, optionally prefilled |
| `lint` | `validate` | Lint current asset |
| `history` | `versions` | Open history modal |
| `export` | `x` | Export current asset as zip |
| `bundled` | `bootstrap` | Open bundled-skill picker |
| `suggest [--changed] [--language LANG] [--principle NAME] [--path PATH]... <PROMPT>` | — | Rank assets and open picker |
| `duplicates` | — | Open duplicate groups picker |
| `sync [ASSET]` | — | Sync current or named asset into other visible same-kind roots |
| `import [PATH]` | — | Open import form, optionally prefilled |
| `edit` | `e` | Open selected asset in `$EDITOR` |
| `inline` | `edit-inline` | Open inline editor |
| `sources` | — | Show Sources view |
| `keys` | `keymap`, `bindings` | Open keymap editor |
| `source [PATH] [KIND]` | — | Open add-source form |
| `delete` | `del`, `rm` | Delete selected asset |
| `yank` | `copy` | Copy selected path |
| `reveal` | `open` | Reveal selected path |
| `config` | `settings` | Open configuration in `$EDITOR` |
| `help` | `h` | Open help |
| `sort kind|name|modified|path` | `order` | Change sort |
| `filter all|skill|agent|command|rule|snippet` | `kind` | Change kind filter |
| `theme dark|light|mono` | `colors` | Change theme preset |
| `content on|off|toggle` | `contents` | Toggle content search |
| `warnings` | — | Show warning count and first warning |

## Picker behavior

`:suggest` and `:duplicates` open a picker:

- `j`/`k` or arrows move.
- `enter` reveals the selected asset.
- `esc` closes.

## Help and keymap editor

- `?` opens “Keymap & commands” help; `j`/`k`, page keys, `g`/`G` scroll; `q`/`?`/`esc` closes.
- `g k` opens the keymap editor: select an action with `j`/`k`, `enter` starts capture, press a new chord, `backspace` unbinds, `r` resets, `esc` closes. Changes are saved to `config.keys.toml`.

## Inline editor behavior

`enter` opens the full-pane editor:

- The file is read with its current fingerprint; saving fails if the file changed on disk.
- `ctrl-s` saves; `ctrl-z` and `ctrl-r` undo/redo.
- If dirty and you try to close, a discard confirmation appears (`y` discard, `n` keep editing, `esc` keep editing).
- Saving snapshots the previous content into history and writes atomically.

## Bundled skills picker

On first launch, `:bundled`, or `arsenal setup`, the bundled picker lists major integrations and whether each destination is `missing`, `outdated`, or `current` for the embedded `discovery-skills` and `skill-creator`. `enter` installs/updates; `f` forces reinstall; `esc` closes.

## Status and warnings

- Status messages are level-colored: info, success, warning, error.
- Configuration or scan warnings appear as `N configuration/scan warning(s) — press ? for details`; `:warnings` shows the first warning, and the help modal lists details.
- Background jobs show a spinner/progress in the status line and block conflicting operations until finished.

## Clipboard and file manager

- `y`: copies the selected asset path to the clipboard using OSC 52 and reports “OSC 52 copy sent”.
- `o`: reveals the selected path in the system file manager.
- On macOS Terminal, `ctrl-h` may arrive as Backspace; Backspace in Normal mode focuses search in both cases.
