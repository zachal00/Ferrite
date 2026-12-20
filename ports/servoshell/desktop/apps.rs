// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use serde_json::{Value, json};
use servo::WebView;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use url::Url;

fn small_file(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    fs::File::open(path)?
        .take(256001)
        .read_to_string(&mut text)?;
    if text.len() > 256000 {
        return Err(io::Error::other("File too large"));
    }
    Ok(text)
}

pub fn extension(root: &Path) -> io::Result<Value> {
    let root = root.canonicalize()?;
    let manifest: Value = serde_json::from_str(&small_file(&root.join("manifest.json"))?)?;
    let unsupported = || {
        io::Error::other(
            "Only local Manifest V3 styles with HTTP(S) matches and no scripts or extra permissions are supported.",
        )
    };
    if manifest["manifest_version"] != 3
        || [
            "background",
            "permissions",
            "host_permissions",
            "action",
            "externally_connectable",
        ]
        .iter()
        .any(|k| !manifest[*k].is_null())
    {
        return Err(unsupported());
    }
    let name = manifest["name"].as_str().ok_or_else(unsupported)?;
    let mut rules = Vec::new();
    let mut total = 0;
    for rule in manifest["content_scripts"]
        .as_array()
        .ok_or_else(unsupported)?
    {
        if !rule
            .as_object()
            .ok_or_else(unsupported)?
            .keys()
            .all(|key| matches!(key.as_str(), "matches" | "css" | "run_at"))
        {
            return Err(unsupported());
        }
        let patterns = rule["matches"].as_array().ok_or_else(unsupported)?;
        if patterns.is_empty()
            || patterns.len() > 50
            || !patterns
                .iter()
                .all(|v| v.as_str().is_some_and(valid_pattern))
        {
            return Err(unsupported());
        }
        let mut css = String::new();
        for file in rule["css"].as_array().ok_or_else(unsupported)? {
            let target = root
                .join(file.as_str().ok_or_else(unsupported)?)
                .canonicalize()?;
            if !target.starts_with(&root) || target.extension().is_none_or(|e| e != "css") {
                return Err(unsupported());
            }
            let text = small_file(&target)?;
            total += text.len();
            if total > 512000 {
                return Err(unsupported());
            }
            css.push_str(&text);
            css.push('\n');
        }
        if css.is_empty() {
            return Err(unsupported());
        }
        rules.push(json!({"patterns":patterns,"css":css}));
    }
    if rules.is_empty() {
        return Err(unsupported());
    }
    Ok(json!({"name":name,"rules":rules,"enabled":false}))
}

fn valid_pattern(s: &str) -> bool {
    if s == "<all_urls>" {
        return true;
    }
    let Some((scheme, rest)) = s.split_once("://") else {
        return false;
    };
    let Some((host, path)) = rest.split_once('/') else {
        return false;
    };
    matches!(scheme, "https" | "http" | "*")
        && !host.is_empty()
        && (host == "*"
            || host
                .trim_start_matches("*.")
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c)))
        && !path.trim_end_matches('*').contains('*')
}
fn applies(s: &str, url: &Url) -> bool {
    if s == "<all_urls>" {
        return true;
    }
    let Some((scheme, rest)) = s.split_once("://") else {
        return false;
    };
    let Some((host, path)) = rest.split_once('/') else {
        return false;
    };
    let target = url.host_str().unwrap_or("");
    let actual = url.path().strip_prefix('/').unwrap_or("");
    (scheme == "*" || scheme == url.scheme())
        && (host == "*"
            || target == host
            || host.strip_prefix("*.").is_some_and(|base| {
                target == base || target.strip_suffix(base).is_some_and(|p| p.ends_with('.'))
            }))
        && path
            .strip_suffix('*')
            .map_or(actual == path, |p| actual.starts_with(p))
}

pub fn apply(view: &WebView, styles: &Value) {
    let Some(url) = view
        .url()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
    else {
        return;
    };
    let mut css = String::new();
    for ext in styles
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["enabled"] == true)
    {
        for rule in ext["rules"].as_array().into_iter().flatten() {
            if rule["patterns"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|s| applies(s, &url))
            {
                css.push_str(rule["css"].as_str().unwrap_or_default());
                css.push('\n');
            }
        }
    }
    if !css.is_empty() {
        let script = format!(
            "(()=>{{if(location.href!=={})return;const s=document.createElement('style');s.textContent={};document.head.appendChild(s)}})()",
            json!(url.as_str()),
            json!(css)
        );
        view.evaluate_javascript(script, |_| {});
    }
}

pub fn app_url(raw: &str) -> Option<Url> {
    let mut u = Url::parse(raw).ok()?;
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    u.set_fragment(None);
    u.set_query(None);
    Some(u)
}

pub fn launch(raw: &str) -> io::Result<()> {
    let url = app_url(raw).ok_or_else(|| io::Error::other("Invalid website"))?;
    std::process::Command::new(std::env::current_exe()?)
        .env("GROVE_APP", "1")
        .arg(url.as_str())
        .spawn()?;
    Ok(())
}
