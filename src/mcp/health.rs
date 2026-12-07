use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::asset;
use crate::config::Config;

use super::LATEST_PROTOCOL;

/// Run a one-shot preflight check without starting the server. Returns whether
/// the configuration is healthy; the caller decides the process exit code.
pub fn health(cfg: &Config, config_path: &Path, json: bool) -> Result<bool> {
    let (value, healthy) = health_value(cfg, config_path);
    if json {
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        println!(
            "status:    {}",
            value["status"].as_str().unwrap_or("unknown")
        );
        println!("version:   {}", value["version"].as_str().unwrap_or("?"));
        println!("protocol:  {}", value["protocol"].as_str().unwrap_or("?"));
        println!(
            "config:    {}",
            value["config"].as_str().unwrap_or("unknown")
        );
        println!(
            "sources:   {}/{} exist",
            value["sources_active"], value["sources_total"]
        );
        println!(
            "assets:    {} ({})",
            value["asset_total"],
            asset_count_summary(&value["assets"])
        );
        for warning in value["warnings"].as_array().into_iter().flatten() {
            if let Some(warning) = warning.as_str() {
                println!("warning:   {warning}");
            }
        }
    }
    io::stdout().flush().context("writing health report")?;
    Ok(healthy)
}

pub(super) fn health_value(cfg: &Config, config_path: &Path) -> (Value, bool) {
    let report = asset::scan(&cfg.sources, &cfg.behavior);
    let status = if report.active_sources == 0 {
        "unhealthy"
    } else if report.warnings.is_empty() {
        "ok"
    } else {
        "degraded"
    };
    let healthy = status != "unhealthy";

    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for asset in &report.assets {
        *counts.entry(asset.kind.as_str()).or_default() += 1;
    }

    let sources: Vec<Value> = cfg
        .sources
        .iter()
        .map(|source| {
            json!({
                "kind": source.kind.as_str(),
                "path": source.path,
                "resolved": source.resolved().display().to_string(),
                "label": source.label,
                "exists": source.resolved().is_dir(),
                "assets": report
                    .assets
                    .iter()
                    .filter(|asset| asset.source == source.path)
                    .count()
            })
        })
        .collect();

    let value = json!({
        "status": status,
        "healthy": healthy,
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": LATEST_PROTOCOL,
        "config": config_path.display().to_string(),
        "sources_active": report.active_sources,
        "sources_total": cfg.sources.len(),
        "sources": sources,
        "asset_total": report.assets.len(),
        "assets": {
            "skill": counts.get("skill").copied().unwrap_or(0),
            "agent": counts.get("agent").copied().unwrap_or(0),
            "command": counts.get("command").copied().unwrap_or(0),
            "rule": counts.get("rule").copied().unwrap_or(0),
            "snippet": counts.get("snippet").copied().unwrap_or(0)
        },
        "warnings": report.warnings
    });
    (value, healthy)
}

fn asset_count_summary(counts: &Value) -> String {
    let summary = ["skill", "agent", "command", "rule", "snippet"]
        .into_iter()
        .filter_map(|kind| {
            let count = counts[kind].as_u64().unwrap_or(0);
            (count > 0).then(|| format!("{count} {kind}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    if summary.is_empty() {
        "none".into()
    } else {
        summary
    }
}
