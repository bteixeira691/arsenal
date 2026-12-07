use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use walkdir::WalkDir;

use super::policy::canonical;
use super::policy::{MAX_LIST, MAX_READ_BYTES, MAX_SKILL_FILES};
use super::*;

impl Server {
    pub(super) fn list_resources(&self) -> RpcResult {
        let assets = self.scan();
        let resources: Vec<Value> = assets
            .iter()
            .map(|asset| {
                json!({
                    "uri": file_uri(&canonical(&asset.path)),
                    "name": format!("{}: {}", asset.kind.as_str(), asset.name),
                    "description": asset.description,
                    "mimeType": "text/markdown",
                    "size": asset.size
                })
            })
            .take(MAX_LIST)
            .collect();
        Ok(json!({ "resources": resources }))
    }

    pub(super) fn read_resource(&self, params: &Value) -> RpcResult {
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::invalid_params("`uri` is required"))?;
        let path = path_from_file_uri(uri).ok_or_else(|| {
            RpcError::invalid_params("`uri` must be a file:// URL returned by resources/list")
        })?;
        let target = canonical(&path);
        let assets = self.scan();
        let asset = assets
            .iter()
            .find(|asset| canonical(&asset.path) == target)
            .ok_or_else(|| RpcError::not_found(format!("unknown resource `{uri}`")))?;
        let metadata = fs::metadata(&asset.path).map_err(|error| RpcError {
            code: -32603,
            message: format!("reading {}: {error}", asset.path.display()),
        })?;
        if metadata.len() > MAX_READ_BYTES {
            return Err(RpcError {
                code: -32603,
                message: format!("asset is larger than {MAX_READ_BYTES} bytes"),
            });
        }
        let text = fs::read_to_string(&asset.path).map_err(|error| RpcError {
            code: -32603,
            message: format!("reading {}: {error}", asset.path.display()),
        })?;
        Ok(json!({
            "contents": [{
                "uri": uri,
                "mimeType": "text/markdown",
                "text": text
            }]
        }))
    }
}

pub(super) fn skill_files(directory: &Path) -> Vec<Value> {
    WalkDir::new(directory)
        .max_depth(12)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            let hidden = entry.depth() > 0 && name.starts_with('.');
            !hidden && name != ".git"
        })
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .take(MAX_SKILL_FILES)
        .map(|entry| {
            let relative = entry.path().strip_prefix(directory).unwrap_or(entry.path());
            json!({
                "path": relative.to_string_lossy(),
                "size": entry.metadata().map(|meta| meta.len()).ok()
            })
        })
        .collect()
}

fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = if text.starts_with('/') {
        text
    } else {
        format!("/{text}")
    };
    let mut uri = String::from("file://");
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

fn path_from_file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let mut iter = rest.bytes();
    while let Some(byte) = iter.next() {
        if byte == b'%' {
            let pair = [iter.next()?, iter.next()?];
            let pair = std::str::from_utf8(&pair).ok()?;
            bytes.push(u8::from_str_radix(pair, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    #[cfg(windows)]
    let text = text.trim_start_matches('/').to_string();
    Some(PathBuf::from(text))
}
