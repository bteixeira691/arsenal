use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::asset::{Asset, Kind};
use crate::config::{self, Source};

use super::*;

pub(super) const MAX_LIST: usize = 1000;
pub(super) const MAX_SKILL_FILES: usize = 200;
pub(super) const MAX_READ_BYTES: u64 = 8 * 1024 * 1024;

impl Server {
    pub(super) fn destination_allowed(&self, path: &Path) -> bool {
        let roots = self.allowed_roots();
        let target = normalized_path(path);
        roots.iter().any(|root| target.starts_with(root))
    }

    pub(super) fn source_allowed(&self, path: &Path) -> bool {
        self.destination_allowed(path)
    }

    fn allowed_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self
            .cfg
            .sources
            .iter()
            .map(|source| canonical(&source.resolved()))
            .collect();
        let exports = config::data_dir().join("exports");
        let _ = fs::create_dir_all(&exports);
        roots.push(canonical(&exports));
        roots
    }

    pub(super) fn choose_source(
        &self,
        kind: Kind,
        dest: Option<String>,
    ) -> std::result::Result<Source, ToolError> {
        if let Some(dest) = dest {
            let target = canonical(&config::literal_path(&dest));
            return self
                .cfg
                .sources
                .iter()
                .find(|source| source.kind == kind && canonical(&source.resolved()) == target)
                .cloned()
                .ok_or_else(|| {
                    ToolError::invalid(format!(
                        "`{dest}` is not a configured {} source; call list_sources",
                        kind.as_str()
                    ))
                });
        }
        self.cfg.install_source(kind).cloned().ok_or_else(|| {
            ToolError::invalid(format!(
                "no configured {} source; add one with `arsenal sources add` or pass dest",
                kind.plural()
            ))
        })
    }
}

pub(super) fn data_root(name: &str) -> PathBuf {
    config::data_dir().join(name)
}
pub(super) fn mcp_install_url_allowed(url: &str) -> bool {
    install_host(url).is_some_and(|host| host_allowed(&host))
}

fn install_host(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.to_ascii_lowercase().starts_with("file://") {
        return None;
    }
    let rest = if let Some((_, rest)) = trimmed.split_once("://") {
        rest
    } else {
        trimmed.strip_prefix("git@")?
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(after_bracket) = authority.strip_prefix('[') {
        after_bracket.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn host_allowed(host: &str) -> bool {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return is_public_ipv4(ip);
    }
    if let Ok(ip) = host.parse::<Ipv6Addr>() {
        return is_public_ipv6(ip);
    }
    let numeric = host.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
        || host.starts_with("0x")
        || host.contains(".0x");
    if numeric {
        return false;
    }
    host.contains('.')
        && !host.ends_with(".localhost")
        && !host.ends_with(".local")
        && !host.ends_with(".internal")
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_multicast()
        || octets[0] == 0
        || (octets[0] == 100 && (64..=127).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
        || (octets[0] == 198 && matches!(octets[1], 18 | 19))
        || octets[0] >= 240)
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_unique_local()
        || ip.is_unicast_link_local()
        || ip.is_multicast()
    {
        return false;
    }
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let segments = ip.segments();
    if segments[0] == 0x2001 && segments[1] == 0x0db8 {
        return false;
    }
    if segments[..6].iter().all(|segment| *segment == 0) {
        let low = u32::from(segments[6]) << 16 | u32::from(segments[7]);
        return is_public_ipv4(Ipv4Addr::from(low));
    }
    true
}
pub(super) fn lock_named(name: &str) -> std::result::Result<std::fs::File, String> {
    let directory = data_root("locks");
    fs::create_dir_all(&directory)
        .map_err(|error| format!("creating {}: {error}", directory.display()))?;
    let lock_path = directory.join(format!("{name}.lock"));
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| format!("opening {}: {error}", lock_path.display()))?;
    fs2::FileExt::lock_exclusive(&file)
        .map_err(|error| format!("locking {}: {error}", lock_path.display()))?;
    Ok(file)
}

pub(super) fn lock_asset(path: &Path) -> std::result::Result<std::fs::File, String> {
    let name = asset::fingerprint_bytes(path.to_string_lossy().as_bytes()).to_hex();
    lock_named(&name)
}
pub(super) fn resolve_asset<'a>(
    assets: &'a [Asset],
    args: &Value,
) -> std::result::Result<&'a Asset, ToolError> {
    let kind = optional_kind(args)?;
    let name = optional_str(args, "name")?;
    let path = optional_str(args, "path")?;
    if name.is_none() && path.is_none() {
        return Err(ToolError::invalid("provide `path` or `name`"));
    }
    let target = path
        .as_deref()
        .map(|path| canonical(&config::literal_path(path)));

    let matches: Vec<&Asset> = assets
        .iter()
        .filter(|asset| {
            if let Some(kind) = kind
                && asset.kind != kind
            {
                return false;
            }
            if let Some(target) = &target {
                let file = canonical(&asset.path) == *target;
                let directory = asset.kind == Kind::Skill
                    && asset
                        .path
                        .parent()
                        .is_some_and(|parent| canonical(parent) == *target);
                if !file && !directory {
                    return false;
                }
            }
            if let Some(name) = &name
                && !asset.name.eq_ignore_ascii_case(name)
            {
                return false;
            }
            true
        })
        .collect();

    match matches.as_slice() {
        [] => Err(ToolError::invalid("no asset matches; call list_assets")),
        [asset] => Ok(asset),
        many => {
            let listing = many
                .iter()
                .map(|asset| {
                    format!(
                        "  {} {} ({})",
                        asset.kind.as_str(),
                        asset.name,
                        asset.path.display()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Err(ToolError::invalid(format!(
                "multiple assets match; narrow with kind, name, or path:\n{listing}"
            )))
        }
    }
}

pub(super) fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn normalized_path(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if absolute.exists() {
        return canonical(&absolute);
    }
    let mut existing = absolute.as_path();
    while !existing.exists() {
        match existing.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => existing = parent,
            _ => break,
        }
    }
    let mut resolved = canonical(existing);
    let remainder = absolute.strip_prefix(existing).unwrap_or(Path::new(""));
    for component in remainder.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(part) => resolved.push(part),
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::config::Config;

    fn server(root: &Path) -> Server {
        let cfg = Config {
            sources: vec![Source::new(Kind::Skill, root.to_string_lossy())],
            ..Config::default()
        };
        Server::new(cfg, root.join("config.toml"))
    }

    #[test]
    fn missing_middle_directory_cannot_escape_the_source() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        fs::create_dir_all(&source).unwrap();
        let server = server(&source);

        let escaped = source
            .join("nope")
            .join("..")
            .join("..")
            .join("..")
            .join("tmp")
            .join("evil.zip");
        assert!(
            !server.destination_allowed(&escaped),
            "{}",
            escaped.display()
        );

        let nested = source.join("new").join("nested").join("asset.md");
        assert!(server.destination_allowed(&nested), "{}", nested.display());
    }
}
