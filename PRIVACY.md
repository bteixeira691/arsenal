# Arsenal Privacy Policy

Effective: 2026-12-31

Arsenal is a local-first terminal application and command-line tool maintained
in the [bteixeira691/arsenal](https://github.com/bteixeira691/arsenal)
repository. This policy explains what data Arsenal handles, where it is stored,
when it leaves your machine, and how you can control or delete it.

## Summary

- Arsenal has no accounts, telemetry, analytics, advertising, or crash reporting.
- The Arsenal application does not collect or transmit your personal data to the
  maintainer.
- Assets, configuration, history, trash, exports, and A2A task records are stored
  locally in the directories and source roots you choose.
- Arsenal contacts the network only for actions you initiate, such as installing
  an asset from a Git source or downloading a release through the npm/Bun
  launcher.
- The MCP, ACP, and A2A servers only serve clients that connect to the local
  process you start. A2A can be exposed on a network address only when you
  configure it to do so.

## Data Arsenal handles

Arsenal reads and writes the Markdown skill, agent, command, rule, and snippet
files in source roots you configure, plus the following application data:

- Configuration and overlays under `${XDG_CONFIG_HOME:-~/.config}/arsenal`
  (or the path selected by `--config`), including source paths, editor settings,
  key bindings, themes, and history settings.
- Snapshot history under `${XDG_DATA_HOME:-~/.local/share}/arsenal/history`,
  containing copies of asset files saved before managed writes, deletes, and
  restores.
- Deleted assets kept in `${XDG_DATA_HOME:-~/.local/share}/arsenal/trash` unless
  trash is disabled or a permanent purge is requested.
- Exported archives or directories under the destination you choose, plus
  Arsenal's own `exports` directory.
- Bounded A2A task records under `${XDG_DATA_HOME:-~/.local/share}/arsenal/a2a`
  when `arsenal a2a` handles tasks.
- Diagnostic messages written to your terminal or stderr while commands run.

Arsenal does not add hidden metadata, identifiers, or analytics to your asset
files.

## Purposes and legal basis

Arsenal uses local data only to provide the features you invoke: browsing,
searching, editing, linting, snapshotting, restoring, exporting, importing,
syncing, installing, and serving assets to protocol clients. Processing is
carried out locally under your direction. Arsenal does not use your data for
profiling, advertising, or model training.

## Transmission and sharing

Arsenal does not upload your assets, history, configuration, or usage data to
the maintainer. Data leaves your machine only when you take an action that
requires a network connection, for example:

- `arsenal install` or the TUI install flow fetches a repository you specify
  (using Git or HTTPS). The remote host receives the request and normal network
  metadata such as your IP address and Git client identity.
- The npm/Bun launcher downloads a release binary and its checksum from GitHub or
  from a release base URL you configure. GitHub receives normal download
  metadata.
- You start `arsenal mcp`, `arsenal acp`, or `arsenal a2a` and a client you
  authorize connects to it. A2A responses go only to clients that connect to the
  address you configure.
- A configured external editor or file manager is launched when you invoke an
  edit or reveal action; that program's own data practices apply.

Arsenal does not sell, rent, or share personal data with third parties for
marketing or any other purpose. It has no third-party processors other than the
network services you choose to contact as described above.

## Credentials and tokens

- A2A bearer tokens are supplied through `--token` or `ARSENAL_A2A_TOKEN`. When
  none is supplied for a loopback server, Arsenal generates an ephemeral token
  and prints it to stderr. Arsenal does not write bearer tokens to its
  configuration or data files.
- Any credentials used by Git when fetching an install source are managed by
  Git and your operating system credential store, not by Arsenal.
- Configuration files may contain source paths and editor commands you choose;
  they are stored locally with your user permissions.

## Retention and deletion

Local data remains in the locations listed above until you delete it. You can
remove assets through Arsenal's delete, purge, or trash flows, delete snapshot
history with the filesystem, disable history or trash in configuration, and
remove configuration or data directories manually. Uninstalling Arsenal removes
the executable and launcher files, but intentionally preserves configuration,
history, trash, and managed assets unless you delete them yourself.

## Your choices

You control which source roots Arsenal scans, whether history and trash are
enabled, where exports and A2A tasks are stored, which network sources are
installed, and whether protocol servers listen only on loopback or on a
configured network address. You can inspect every stored file because Arsenal
uses plain Markdown and JSON/JSONL on your local filesystem. You can stop using
Arsenal at any time and delete its local directories.

## Changes and contact

Material changes to this policy will be published in this repository with an
updated effective date. Questions or requests about this policy can be opened
as an issue at
<https://github.com/bteixeira691/arsenal/issues>.
