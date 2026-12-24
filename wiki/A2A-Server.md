# A2A Server

`arsenal a2a` runs an [Agent2Agent (A2A)](https://a2a-protocol.org) v1 JSON-RPC server over HTTP. It serves an Agent Card at `/.well-known/agent-card.json` and executes deterministic Arsenal tools through the same MCP tool layer as MCP and ACP.

```sh
arsenal a2a
arsenal a2a --listen 127.0.0.1:8787
arsenal a2a --listen 0.0.0.0:8787 --public-url https://arsenal.example.com --token "$SECRET"
export ARSENAL_A2A_TOKEN=secret
arsenal a2a --max-tasks 100 --task-ttl-seconds 3600
```

## Options

| Flag | Default | Environment | Meaning |
| --- | --- | --- | --- |
| `--listen ADDR` | `127.0.0.1:8787` | — | TCP bind address |
| `--public-url URL` | derived from the bound address | — | Base URL used in `supportedInterfaces[].url` |
| `--token TOKEN` | none | `ARSENAL_A2A_TOKEN` | Bearer token required on RPC calls |
| `--max-tasks N` | `500` | — | Maximum retained tasks |
| `--task-ttl-seconds N` | `604800` (7 days) | — | Drop tasks older than this; `0` keeps forever |

### Authentication and bind rules

- RPC calls (`POST /a2a`, `/`, `/rpc`) **always require** `Authorization: Bearer <token>`.
- Provide a token with `--token` or `ARSENAL_A2A_TOKEN`. On a loopback listener with neither set, Arsenal generates a random token and prints it to stderr:
  ```text
  arsenal a2a: generated bearer token (set --token or ARSENAL_A2A_TOKEN to choose one): <token>
  ```
- Non-loopback listeners refuse to start without an explicit token.
- Listening on an unspecified address (`0.0.0.0` / `::`) requires `--public-url`.
- The Agent Card (`GET /.well-known/agent-card.json` or `/.well-known/agent.json`) and `GET /health` are public.
- When a token is configured, the Agent Card includes `securitySchemes.bearerAuth` and `securityRequirements`.

## HTTP surface

| Method and path | Behavior |
| --- | --- |
| `GET /.well-known/agent-card.json` | Agent Card with `ETag`, `Cache-Control: public, max-age=300`, and `If-None-Match` → `304 Not Modified` |
| `GET /.well-known/agent.json` | Alias of the Agent Card |
| `GET /health` | `{"status":"ok","name":"arsenal","version":"0.8.0"}` |
| `POST /a2a`, `POST /`, `POST /rpc` | JSON-RPC 2.0 A2A requests |

Request validation:

- The `Host` header must match the listener/public URL host (prevents DNS-rebinding requests). Invalid → `403 Forbidden`.
- If present, `Origin` must also match an allowed host; otherwise `403 Forbidden`.
- POST requests must send `Content-Type: application/json` or `application/a2a+json` (parameters after `;` are ignored); otherwise `415 Unsupported Media Type`.
- `Authorization: Bearer <token>` is checked in constant time; wrong/missing → `401 Unauthorized` with `WWW-Authenticate: Bearer`.
- `Expect: 100-continue` receives the interim response before the body is read.
- Limits: 8 MiB request body, 16 KiB per header line, 100 headers, 64 concurrent connections (excess returns `503 Service Unavailable`).

### Agent Card

The card is built by `src/a2a/card.rs` and includes:

- `name`: `Arsenal`
- `description`
- `supportedInterfaces`: one `JSONRPC` interface at `<base_url>/a2a`, `protocolVersion: "1.0"`
- `provider`: Arsenal / repository URL
- `version`: compiled package version (`0.8.0`)
- `documentationUrl`: repository URL
- `capabilities`: `streaming: true`, `pushNotifications: false`, `extendedAgentCard: true`
- `defaultInputModes`: `["application/json", "text/plain"]`
- `defaultOutputModes`: `["application/json", "text/plain"]`
- `skills`: `find-assets` and `manage-assets`, with examples
- Optional `securitySchemes` / `securityRequirements` when token auth is enabled

## JSON-RPC methods

| Method | Alias | Behavior |
| --- | --- | --- |
| `SendMessage` | `message/send` | Executes a message and returns `{ "task": { ... } }` |
| `SendStreamingMessage` | `message/stream` | Same execution, returned as an SSE stream (`text/event-stream`) |
| `GetTask` | `tasks/get` | Params: `id` (also accepts `taskId`), optional `historyLength` |
| `ListTasks` | `tasks/list` | Filters: `contextId`, `status`, `statusTimestampAfter`, `pageSize` (1–100, default 50), `pageToken`, `historyLength`, `includeArtifacts` (default false) |
| `CancelTask` | `tasks/cancel` | Params: `id`; only non-terminal tasks can be canceled |
| `SubscribeToTask` | `tasks/resubscribe` | Existing tasks are terminal/synchronous, so returns `-32004` |
| `CreateTaskPushNotificationConfig`, `GetTaskPushNotificationConfig`, `ListTaskPushNotificationConfigs`, `DeleteTaskPushNotificationConfig` | — | Not supported: `-32003` |
| `GetExtendedAgentCard` | — | Returns the authenticated Agent Card |
| anything else | — | `-32601` Method not found |

`A2A-Version` header: absent and `1.0` are accepted; `0.3` is also accepted as a compatibility alias; other non-empty values return `-32009`.

## Message parts and command forms

Each part must contain exactly one of `text`, `raw`, `url`, or `data`.

- A `data` part must be a command object:
  ```json
  { "tool": "list_assets", "arguments": { "kind": "skill" } }
  ```
  (`name` is accepted as an alias for `tool`).
- A `text` part contains one of the shared command forms:
  - JSON command object: `{"tool":"list_assets","arguments":{"kind":"skill"}}`
  - tool name + JSON arguments: `list_assets {"kind":"skill"}`
  - any other text: ranked with `suggest_skills`.
- `raw` and `url` parts return `-32005` (`ContentTypeNotSupportedError`).

The task result stores the tool output as one artifact named `result`:

- string result → `{ "text": "..." }`
- object/array/number/etc. → `{ "data": <result>, "mediaType": "application/json" }`

## Task semantics and persistence

- Tasks complete synchronously. `GetTask` and `ListTasks` read the persistent store.
- Creating a task returns `status.state: "TASK_STATE_COMPLETED"` on success or `"TASK_STATE_FAILED"` with `status.message` on tool error; history includes the user message (and an agent message for failures).
- Supplying an existing `taskId` continues only if the task is non-terminal; terminal tasks return `-32004`.
- Unknown `taskId` returns `-32001`. A supplied `contextId` that disagrees with the existing task returns `-32602`.
- Task storage path:
  ```text
  ${XDG_DATA_HOME:-~/.local/share}/arsenal/a2a/tasks.json
  ```
  plus a `tasks.lock` file for cross-process locking. Writes use an exclusive lock, merge existing on-disk tasks, prune, and atomically replace the file.
- Pruning removes tasks older than `--task-ttl-seconds` and keeps at most `--max-tasks` (oldest removed first).
- `ListTasks` sorts most-recently updated first and returns `tasks`, `nextPageToken` (empty when done), `pageSize`, and `totalSize`. `includeArtifacts` defaults to false and removes `artifacts` when false.

## Error codes

| Code | Reason |
| --- | --- |
| `-32700` | JSON parse error |
| `-32600` | Invalid request / unsupported JSON-RPC version |
| `-32601` | Method not found |
| `-32602` | Invalid params |
| `-32603` | Internal error (task store lock) |
| `-32001` | `TASK_NOT_FOUND` |
| `-32002` | `TASK_NOT_CANCELABLE` |
| `-32003` | `PUSH_NOTIFICATION_NOT_SUPPORTED` |
| `-32004` | `UNSUPPORTED_OPERATION` |
| `-32005` | `CONTENT_TYPE_NOT_SUPPORTED` |
| `-32009` | `VERSION_NOT_SUPPORTED` |

## Example requests

Fetch the Agent Card:

```sh
curl -s http://127.0.0.1:8787/.well-known/agent-card.json | jq
```

Send a command (no explicit token is needed only if you kept the generated loopback token; include it when set):

```sh
curl -s http://127.0.0.1:8787/a2a \
  -H 'Content-Type: application/json' \
  -H "Authorization: Bearer $TOKEN" \
  -d '{
    "jsonrpc":"2.0","id":1,"method":"SendMessage",
    "params":{"message":{"messageId":"m1","role":"ROLE_USER",
      "parts":[{"text":"list_assets {\"kind\":\"skill\"}"}]}}
  }' | jq
```

Send a structured data command:

```sh
curl -s http://127.0.0.1:8787/a2a \
  -H 'Content-Type: application/a2a+json' \
  -H "Authorization: Bearer $TOKEN" \
  -d '{
    "jsonrpc":"2.0","id":2,"method":"SendMessage",
    "params":{"message":{"messageId":"m2","role":"ROLE_USER",
      "parts":[{"data":{"tool":"lint_asset","arguments":{"name":"deploy-service"}}}]}}
  }' | jq
```

Streaming response:

```sh
curl -N http://127.0.0.1:8787/a2a \
  -H 'Content-Type: application/json' \
  -H "Authorization: Bearer $TOKEN" \
  -d '{"jsonrpc":"2.0","id":3,"method":"SendStreamingMessage","params":{"message":{"messageId":"m3","role":"ROLE_USER","parts":[{"text":"list_sources"}]}}}'
```

## Logging and shutdown

- Each RPC writes one JSON log line to stderr:
  ```json
  {"ts":1760000000000,"component":"a2a","method":"SendMessage","status":"ok","duration_ms":3}
  ```
- On Unix, `SIGINT` and `SIGTERM` stop accepting new connections gracefully and join active connection threads.
- HTTP/1.1 only; no in-process TLS. For non-loopback production exposure, terminate TLS at a reverse proxy and keep `--token` enabled.
- Tasks persist across restarts but are not a multi-tenant database; the bearer token grants access to the single configured Arsenal catalog.

## Related pages

- Shared command forms and tool set: [MCP Server](MCP-Server)
- ACP equivalent: [ACP Server](ACP-Server)
- Storage locations: [Integrations and Storage](Integrations-and-Storage)
