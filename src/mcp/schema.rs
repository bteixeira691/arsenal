use super::policy::MAX_LIST;
use super::*;

pub(super) fn tools() -> Vec<Value> {
    let kind = json!({
        "type": "string",
        "enum": ["skill", "agent", "command", "rule", "snippet"]
    });
    let asset_ref = json!({
        "path": {
            "type": "string",
            "description": "Asset file path, or a skill directory"
        },
        "kind": kind,
        "name": {
            "type": "string",
            "description": "Asset name from frontmatter or file stem"
        }
    });

    vec![
        json!({
            "name": "list_assets",
            "title": "List assets",
            "description": "List skills, agents, commands, rules, and snippets in the configured source roots. Supports the same fuzzy query and #tag filters as the TUI.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": kind,
                    "query": {
                        "type": "string",
                        "description": "Fuzzy words matched against name, kind, tags, and description; #tag filters tags"
                    },
                    "content": {
                        "type": "boolean",
                        "description": "Also match document bodies"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_LIST,
                        "default": 100
                    }
                },
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "read_asset",
            "title": "Read asset",
            "description": "Read one asset's Markdown and metadata. For skills, also returns the files in the skill directory.",
            "inputSchema": {
                "type": "object",
                "properties": asset_ref,
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "create_asset",
            "title": "Create asset",
            "description": "Create a new asset in a configured source root. Without content, writes Arsenal's scaffolding template.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": kind,
                    "name": { "type": "string" },
                    "description": { "type": "string" },
                    "content": {
                        "type": "string",
                        "description": "Complete Markdown document including frontmatter"
                    },
                    "dest": {
                        "type": "string",
                        "description": "Configured source root; defaults to the OMP root or the first source for the kind"
                    },
                    "overwrite": {
                        "type": "boolean",
                        "default": false
                    }
                },
                "required": ["kind", "name"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": false }
        }),
        json!({
            "name": "write_asset",
            "title": "Write asset",
            "description": "Replace an existing asset's complete Markdown document. Read it first unless you intend a full rewrite; writes are limited to assets found in configured sources.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Asset file path, or a skill directory"
                    },
                    "kind": kind,
                    "name": { "type": "string" },
                    "content": {
                        "type": "string",
                        "description": "Complete Markdown document including frontmatter"
                    }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "required": ["content"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": true }
        }),
        json!({
            "name": "delete_asset",
            "title": "Delete asset",
            "description": "Remove an asset. Skills are removed as whole directories. By default the asset moves to Arsenal's trash; purge deletes permanently.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Asset file path, or a skill directory"
                    },
                    "kind": kind,
                    "name": { "type": "string" },
                    "purge": {
                        "type": "boolean",
                        "default": false
                    }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": false }
        }),
        json!({
            "name": "install_asset",
            "title": "Install asset",
            "description": "Clone an HTTP(S)/SSH/git asset into a configured source root. MCP rejects file:// repositories.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "GitHub tree/blob/repository URL, owner/repo shorthand, or git URL"
                    },
                    "kind": kind,
                    "dest": {
                        "type": "string",
                        "description": "Configured source root; defaults to the OMP root or the first source for the kind"
                    },
                    "name": { "type": "string" },
                    "ref": {
                        "type": "string",
                        "description": "Git branch, tag, or commit"
                    },
                    "subdir": { "type": "string" },
                    "force": {
                        "type": "boolean",
                        "default": false
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "openWorldHint": true }
        }),
        json!({
            "name": "lint_asset",
            "title": "Lint asset",
            "description": "Validate one asset's frontmatter and body against its kind's conventions and the [lint] limits.",
            "inputSchema": {
                "type": "object",
                "properties": asset_ref,
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "list_versions",
            "title": "List versions",
            "description": "List snapshot history for an asset, newest first.",
            "inputSchema": {
                "type": "object",
                "properties": asset_ref,
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "diff_version",
            "title": "Diff version",
            "description": "Show a unified diff between a snapshot and the working tree, or between two snapshots.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "kind": kind,
                    "name": { "type": "string" },
                    "from": { "type": "integer", "minimum": 1 },
                    "to": { "type": "integer", "minimum": 1 }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "restore_version",
            "title": "Restore version",
            "description": "Restore an asset from a snapshot. The current state is snapshotted and moved to the trash first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "kind": kind,
                    "name": { "type": "string" },
                    "version": { "type": "integer", "minimum": 1 }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "required": ["version"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": true }
        }),
        json!({
            "name": "export_asset",
            "title": "Export asset",
            "description": "Export an asset as a zip archive or directory inside a configured source or the Arsenal exports directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "kind": kind,
                    "name": { "type": "string" },
                    "dest": { "type": "string", "description": "Destination directory or file" },
                    "format": { "type": "string", "enum": ["zip", "dir"], "default": "zip" },
                    "force": { "type": "boolean", "default": false }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "required": ["dest"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": false }
        }),
        json!({
            "name": "import_asset",
            "title": "Import asset",
            "description": "Import skills or flat assets from a directory, Markdown file, or zip in a configured source or the Arsenal exports directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Source directory, Markdown file, or zip" },
                    "kind": kind,
                    "dest": { "type": "string", "description": "Configured source root; defaults to the first source for the kind" },
                    "on_conflict": { "type": "string", "enum": ["skip", "overwrite", "rename"], "default": "skip" },
                    "dry_run": { "type": "boolean", "default": false },
                    "allow_invalid": { "type": "boolean", "default": false }
                },
                "required": ["path"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": true, "idempotentHint": false }
        }),
        json!({
            "name": "test_asset",
            "title": "Test asset",
            "description": "Run an asset as a system prompt against an OpenAI-compatible model and record tokens, latency, and TTFT.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "kind": kind,
                    "name": { "type": "string" },
                    "model": { "type": "string", "description": "Defaults to [ai].model" },
                    "message": { "type": "string" },
                    "arguments": {
                        "type": "object",
                        "additionalProperties": { "type": "string" },
                        "description": "Values for $PLACEHOLDER names"
                    }
                },
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "required": ["message"],
                "additionalProperties": false
            },
            "annotations": { "destructiveHint": false, "openWorldHint": true }
        }),
        json!({
            "name": "list_test_runs",
            "title": "List test runs",
            "description": "List recorded test runs for an asset, newest first.",
            "inputSchema": {
                "type": "object",
                "properties": asset_ref,
                "anyOf": [{ "required": ["path"] }, { "required": ["name"] }],
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "list_sources",
            "title": "List sources",
            "description": "List the configured source roots, their kinds, and whether they exist.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
        json!({
            "name": "server_health",
            "title": "Server health",
            "description": "Report server health: version, protocol, config path, source existence, per-source and per-kind asset counts, and scan warnings.",
            "inputSchema": {
                "type": "object",
                "additionalProperties": false
            },
            "annotations": { "readOnlyHint": true }
        }),
    ]
}
