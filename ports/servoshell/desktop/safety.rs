// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::collections::HashSet;
use std::io::{Error, Read, Result};
use std::path::Path;
use std::sync::{LazyLock, RwLock};

static DENY: LazyLock<RwLock<HashSet<String>>> = LazyLock::new(Default::default);

pub fn configure(data: &serde_json::Value) {
    *DENY.write().unwrap() = data["blocked_hosts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
}

pub fn blocked(host: &str) -> bool {
    let hosts = DENY.read().unwrap();
    let mut domain = host.trim_end_matches('.');
    while !domain.is_empty() {
        if hosts.contains(domain) {
            return true;
        }
        let Some((_, next)) = domain.split_once('.') else {
            break;
        };
        domain = next;
    }
    false
}

pub fn read_list(path: &Path) -> Result<Vec<String>> {
    let mut input = String::new();
    std::fs::File::open(path)?
        .take(4000001)
        .read_to_string(&mut input)?;
    if input.len() > 4000000 {
        return Err(Error::other("List exceeds 4 MB"));
    }
    let mut domains = HashSet::new();
    for line in input.lines() {
        let mut fields = line
            .split('#')
            .next()
            .unwrap_or_default()
            .split_whitespace();
        let Some(first) = fields.next() else { continue };
        let domain = match first {
            "0.0.0.0" | "127.0.0.1" | "::" => fields.next().unwrap_or_default(),
            _ => first,
        }
        .trim_end_matches('.');
        if domain.len() <= 253
            && domain.contains('.')
            && domain.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            domains.insert(domain.to_ascii_lowercase());
        }
    }
    if domains.is_empty() {
        return Err(Error::other(
            "No domains found. Use a text list with one domain per line.",
        ));
    }
    let mut list = domains.into_iter().collect::<Vec<_>>();
    list.sort();
    Ok(list)
}

pub fn scan(path: &Path) -> String {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        let exe = std::path::PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_default())
            .join("Windows Defender/MpCmdRun.exe");
        let status = Command::new(exe)
            .args(["-Scan", "-ScanType", "3", "-File"])
            .arg(path)
            .arg("-DisableRemediation")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .status();
        match status {
            Ok(s) if s.success() => "Saved · Defender scan completed".into(),
            Ok(_) => "Warning: threat or scan error. Do not open. Check Windows Security.".into(),
            Err(_) => "Saved · Defender unavailable, file not scanned".into(),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        "Saved".into()
    }
}
