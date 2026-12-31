# Installation

This page covers installing, verifying, upgrading, and uninstalling Arsenal 0.8.1.

## Supported platforms

| Platform | Asset |
| --- | --- |
| macOS arm64 / x64 | Release binary + npm package |
| Linux arm64 / x64 (glibc) | Release binary + npm package |
| Windows x64 | Release binary + Winget + npm package; static MSVC runtime, no VC++ Redistributable required |

Source builds require **Rust 1.88 or newer**.

## Install with winget (Windows)

```powershell
winget install --id Bteixeira.Arsenal --exact
arsenal
```

The [`Bteixeira.Arsenal`](https://github.com/microsoft/winget-pkgs/tree/master/manifests/b/Bteixeira/Arsenal)
package installs the portable Windows x64 binary and exposes the `arsenal`
command. Requires the Windows Package Manager (`winget`) available on Windows
10/11 through App Installer.

## Install with Bun or npm

```sh
bun install -g arsenal-tui
# or
npm install -g arsenal-tui

arsenal
```

The npm/Bun package is a launcher. On first run it:

1. Detects the platform and downloads the matching GitHub release binary.
2. Verifies its SHA-256 checksum.
3. Caches the binary.
4. Executes it.

Launcher environment overrides:

| Variable | Purpose |
| --- | --- |
| `ARSENAL_REPO` | Change `owner/repo` used for release downloads |
| `ARSENAL_RELEASE_BASE_URL` | Point at a release mirror |
| `ARSENAL_CACHE_DIR` | Override the launcher cache location |
| `ARSENAL_BINARY` | Run a local binary instead of downloading |
| `HTTPS_PROXY` / `HTTP_PROXY` | Proxy network access |

The launcher retries failed downloads and falls back to `curl` on macOS/Linux or PowerShell/`curl.exe` on Windows when `fetch` cannot reach GitHub.

## Install from source

```sh
cargo install --path . --root "$HOME/.local"
arsenal
```

The binary is placed at `$HOME/.local/bin/arsenal`. Make sure that directory is on your `PATH`.

For development:

```sh
cargo run -- --help
```

## Verify the installation

```sh
arsenal --version
arsenal --help
arsenal a2a --help
```

Expected version for this release:

```text
arsenal 0.8.1
```

If another `arsenal` binary shadows the new one, run `which -a arsenal` and fix `PATH` order. The npm launcher path is typically `~/.bun/bin/arsenal`; a Cargo install is typically `~/.local/bin/arsenal`.

## First run

Running `arsenal` with no configuration:

1. Writes a commented default configuration to `~/.config/arsenal/config.toml` (or the resolved config path).
2. Scans the integration roots that already exist on disk.
3. Opens the bundled-skill picker on first launch so you can install `discovery-skills` and `skill-creator` into an integration.

Use `arsenal config init --force` to rewrite the default configuration later.

## Upgrade

- **winget**: run `winget upgrade --id Bteixeira.Arsenal --exact`.
- **npm/Bun launcher**: reinstall or update the global package, or set `ARSENAL_BINARY` to a new local build.
- **Cargo source install**: rerun `cargo install --path . --root "$HOME/.local" --force`.
- **Repo-local/.config**: configuration files are preserved across upgrades. Unknown old sections are ignored by the configuration parser.

## Uninstall Arsenal

```sh
arsenal uninstall
```

This removes the executable. When launched through the npm/Bun launcher, it also removes the launcher cache and tries to uninstall the global `arsenal-tui` package. When installed through Winget, uninstall with `winget uninstall --id Bteixeira.Arsenal --exact`. Configuration, history, trash, and managed assets are preserved.

The command refuses to remove development builds under `target/debug/` or `target/release/`.

## Uninstall an asset (not Arsenal)

```sh
arsenal remove <name-or-path>
arsenal remove <name-or-path> --kind skill
arsenal remove <name-or-path> --purge
```

By default the asset moves to the Arsenal trash directory. `--purge` deletes it permanently.
