# ACP Server

`arsenal acp` runs an [Agent Client Protocol](https://agentclientprotocol.com) v1 server over stdio. It is a deterministic agent: it executes Arsenal asset-management tools and never calls a language model.

```sh
arsenal acp
```

## Transport

- Newline-delimited JSON-RPC 2.0 on stdin/stdout.
- One JSON object per line; embedded newlines are not allowed.
- Stdout carries ACP messages only; structured request logs and warnings go to stderr.
- Maximum input line size: 8 MiB (`MAX_MESSAGE_BYTES`).
- JSON-RPC batches (arrays) are rejected with `-32600`.

## Supported methods

| Method | Parameters | Result |
| --- | --- | --- |
| `initialize` | `protocolVersion`, `clientCapabilities?`, `clientInfo?` | `protocolVersion: 1`, `agentInfo`, `agentCapabilities`, `authMethods: []` |
| `session/new` | `cwd` (absolute path required), `mcpServers` (array; accepted and ignored) | `{ "sessionId": "arsenal-N" }` |
| `session/list` | `cwd?` (absolute path filter) | `{ "sessions": [{ "sessionId", "cwd" }] }` |
| `session/prompt` | `sessionId`, `prompt` (array of content blocks) | Emits `session/update` notifications, then `{ "stopReason": "end_turn" }` or `"cancelled"` |
| `session/cancel` | `sessionId` | Notification; sets cancellation flags for every active prompt in the session |
| `session/close` | `sessionId` | `{}`; cancels active prompts and removes the session |
| `$/cancel_request` | — | Ignored notification |
| any other request | — | JSON-RPC `-32601` Method not found |

`initialize` advertises:

```json
{
  "protocolVersion": 1,
  "agentInfo": { "name": "arsenal", "title": "Arsenal", "version": "0.8.1" },
  "agentCapabilities": {
    "loadSession": false,
    "promptCapabilities": {
      "image": false,
      "audio": false,
      "embeddedContext": false
    },
    "mcpCapabilities": { "http": false, "sse": false },
    "sessionCapabilities": { "close": {}, "list": {} }
  },
  "authMethods": []
}
```

`mcpServers` in `session/new` is validated as an array when present but ignored because Arsenal does not connect to other MCP servers.

## Prompt content and command forms

`session/prompt` accepts content blocks of type:

- `text` with a `text` string;
- `resource_link` with a `uri` string.

Unsupported block types return `-32602`. Multiple text blocks are joined with `\n`.

The joined text is one of the shared command forms:

1. A JSON command object:
   ```json
   {"tool":"list_assets","arguments":{"kind":"skill"}}
   ```
2. A tool name followed by JSON arguments:
   ```text
   list_assets {"kind":"skill"}
   ```
3. Any other text: ranked with `suggest_skills` using the text as the prompt.

See [MCP Server](MCP-Server) for the complete tool list.

## Session update sequence

For a successful tool command, the server writes notifications in this order before the response:

```json
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"arsenal-1","update":{"sessionUpdate":"tool_call","toolCallId":"arsenal-call-1","title":"Arsenal list_assets","name":"list_assets","kind":"search","status":"pending","rawInput":{"kind":"skill"}}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"arsenal-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"arsenal-call-1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"..."}}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"arsenal-1","update":{"sessionUpdate":"agent_message_chunk","messageId":"arsenal-msg-2","content":{"type":"text","text":"..."}}}}
```

- `tool_call` is emitted with status `pending` before execution.
- `tool_call_update` is emitted with status `completed` or `failed` and a `content` block containing the result or error text.
- `agent_message_chunk` always carries the final text (pretty JSON for tool results, or `error: ...` on failure) and a `messageId`.
- Tool errors still finish with `stopReason: "end_turn"` and the error text.
- If a cancellation flag is set, the prompt returns `stopReason: "cancelled"`; already-running tool calls finish at the next tool boundary.

Tool kind mapping used in `tool_call`:

| Tools | `kind` |
| --- | --- |
| `list_assets`, `list_versions`, `list_duplicates`, `list_sources`, `suggest_skills` | `search` |
| `read_asset`, `lint_asset`, `diff_version`, `server_health` | `read` |
| `delete_asset` | `delete` |
| `create_asset`, `write_asset`, `rename_asset`, `install_asset`, `import_asset`, `export_asset`, `sync_asset`, `restore_version`, `install_bundled_skill` | `edit` |
| anything else | `other` |

## Limits, concurrency, and cancellation

- Up to 32 prompt workers run concurrently (`MAX_PROMPT_WORKERS`); excess `session/prompt` requests receive JSON-RPC error `-32000` (“too many concurrent prompts”).
- Prompt workers run in parallel; multiple prompts may target the same session. Each prompt has its own cancellation flag.
- `session/cancel` sets every active prompt flag for the session, and `session/close` does the same before removing the session.
- Cancel is cooperative: the tool result is checked before and after execution; an in-flight filesystem/network call is not forcibly aborted.
- Unknown or unsupported prompt block types, missing sessions (`-32002`), and malformed sessions are returned as JSON-RPC errors.

## Error codes

| Code | Meaning |
| --- | --- |
| `-32700` | Parse error (invalid JSON/UTF-8) |
| `-32600` | Invalid Request (batch, non-object, bad jsonrpc, missing method, oversized input) |
| `-32601` | Method not found |
| `-32602` | Invalid params (bad session/new or prompt shape, unsupported content block, relative cwd) |
| `-32603` | Internal error (poisoned state lock) |
| `-32000` | Too many concurrent prompts |
| `-32002` | Session not found (resource not found) |

## Example exchange

```text
→ {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}
← {"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentInfo":{"name":"arsenal","title":"Arsenal","version":"0.8.1"},"agentCapabilities":{"loadSession":false,"promptCapabilities":{"image":false,"audio":false,"embeddedContext":false},"mcpCapabilities":{"http":false,"sse":false},"sessionCapabilities":{"close":{},"list":{}}},"authMethods":[]}}
→ {"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/tmp/project","mcpServers":[]}}
← {"jsonrpc":"2.0","id":2,"result":{"sessionId":"arsenal-1"}}
→ {"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":"arsenal-1","prompt":[{"type":"text","text":"list_assets {\"kind\":\"skill\"}"}]}}
← {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"arsenal-1","update":{"sessionUpdate":"tool_call",...}}}
← {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"arsenal-1","update":{"sessionUpdate":"tool_call_update",...}}}
← {"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"arsenal-1","update":{"sessionUpdate":"agent_message_chunk",...}}}
← {"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}
```

## Security and logging

- ACP shares the MCP tool layer, so writes remain inside configured sources and honor path boundaries, lint checks, history, and trash.
- Request logs are JSON lines on stderr with `ts`, `component` (`"acp"`), `method`, `status`, and `duration_ms`.
- There are no authentication methods in ACP v1 (`authMethods: []`); the protocol is a stdio subprocess transport and access is controlled by the process that spawned it.
