use serde_json::{Value, json};

use super::PROTOCOL_VERSION;

pub fn agent_card(base_url: &str, authenticated: bool) -> Value {
    let a2a_url = format!("{base_url}/a2a");
    let mut card = json!({
        "name": "Arsenal",
        "description": "Local-first manager for the Markdown skills, agents, commands, rules, and snippets used by coding agents. Supports deterministic asset discovery and management over MCP-style tool commands.",
        "supportedInterfaces": [{
            "url": a2a_url,
            "protocolBinding": "JSONRPC",
            "protocolVersion": PROTOCOL_VERSION
        }],
        "provider": {
            "organization": "Arsenal",
            "url": "https://github.com/bteixeira691/arsenal"
        },
        "version": env!("CARGO_PKG_VERSION"),
        "documentationUrl": "https://github.com/bteixeira691/arsenal",
        "capabilities": {
            "streaming": true,
            "pushNotifications": false,
            "extendedAgentCard": true
        },
        "defaultInputModes": ["application/json", "text/plain"],
        "defaultOutputModes": ["application/json", "text/plain"],
        "skills": [
            {
                "id": "find-assets",
                "name": "Find assets",
                "description": "Search, rank, and read Markdown skills, agents, commands, rules, and snippets. Plain text is ranked with suggest_skills; explicit tool commands use list_assets or read_asset.",
                "tags": ["skills", "assets", "search", "mcp", "arsenal"],
                "examples": [
                    "list_assets {\"query\":\"deploy\"}",
                    "review my code",
                    "{\"tool\":\"read_asset\",\"arguments\":{\"name\":\"deploy\"}}"
                ]
            },
            {
                "id": "manage-assets",
                "name": "Manage assets",
                "description": "Create, update, lint, version, sync, install, import, export, delete, and inspect Arsenal assets within configured source roots.",
                "tags": ["skills", "assets", "management", "mcp", "arsenal"],
                "examples": [
                    "lint_asset {\"name\":\"deploy\"}",
                    "{\"tool\":\"create_asset\",\"arguments\":{\"kind\":\"skill\",\"name\":\"deploy\",\"description\":\"Deploy services\"}}",
                    "list_versions {\"name\":\"deploy\"}"
                ]
            }
        ]
    });
    if authenticated {
        card["securitySchemes"] = json!({
            "bearerAuth": {
                "httpAuthSecurityScheme": {
                    "scheme": "Bearer",
                    "description": "Bearer token for A2A JSON-RPC calls"
                }
            }
        });
        card["securityRequirements"] = json!([
            { "schemes": { "bearerAuth": {} } }
        ]);
    }
    card
}
