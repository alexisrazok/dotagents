use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

pub const ALL_TARGETS: &[&str] = &["claude", "codex", "gemini", "cursor", "copilot"];
pub const DEFAULT_WARN_TOKENS: usize = 400;

const GIT_EXCLUDE_START: &str = "# dotagents:start";
const GIT_EXCLUDE_END: &str = "# dotagents:end";

const SECRET_PREFIXES: &[&str] = &[
    "sk-ant-",
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "github_pat_",
    "AIza",
    "xoxb-",
    "xoxp-",
    "AKIA",
    "glpat-",
    "npm_",
    "hf_",
];

fn default_warn_tokens() -> usize {
    DEFAULT_WARN_TOKENS
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DotagentsConfig {
    #[serde(default)]
    pub git_exclude: bool,
    #[serde(default)]
    pub vault_wrap: bool,
    #[serde(default = "default_warn_tokens")]
    pub warn_tokens: usize,
    #[serde(default)]
    pub concise: bool,
    #[serde(default)]
    pub model_routing: bool,
}

impl Default for DotagentsConfig {
    fn default() -> Self {
        Self {
            git_exclude: false,
            vault_wrap: false,
            warn_tokens: DEFAULT_WARN_TOKENS,
            concise: false,
            model_routing: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CompileOptions {
    pub vault_override: bool,
    pub concise_override: bool,
    pub model_routing_override: bool,
}

pub fn load_config(root: &Path) -> Result<DotagentsConfig, String> {
    let cfg_path = reject_path_symlinks(root, ".dotagents/config.toml")?;
    if !cfg_path.is_file() {
        return Ok(DotagentsConfig::default());
    }
    let raw = fs::read_to_string(&cfg_path).map_err(|e| e.to_string())?;
    toml::from_str::<DotagentsConfig>(&raw)
        .map_err(|e| format!("Invalid .dotagents/config.toml: {}", e))
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DotagentsState {
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

fn sha256_compress(h: &mut [u32; 8], block: &[u8]) {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut w = [0u32; 64];
    for (i, word) in w[..16].iter_mut().enumerate() {
        let j = i * 4;
        *word = u32::from_be_bytes([block[j], block[j + 1], block[j + 2], block[j + 3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }
    for (slot, val) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
        *slot = slot.wrapping_add(val);
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let (chunks, rem) = data.as_chunks::<64>();
    for chunk in chunks {
        sha256_compress(&mut h, chunk);
    }

    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;
    let total_tail = if rem.len() < 56 { 64 } else { 128 };
    tail[total_tail - 8..total_tail].copy_from_slice(&bit_len.to_be_bytes());

    sha256_compress(&mut h, &tail[..64]);
    if total_tail == 128 {
        sha256_compress(&mut h, &tail[64..128]);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        let _ = write!(out, "{:08x}", word);
    }
    out
}

pub fn load_state(root: &Path) -> DotagentsState {
    let state_path = root.join(".dotagents").join(".state.json");
    let Ok(raw) = fs::read_to_string(state_path) else {
        return DotagentsState::default();
    };
    serde_json::from_str::<DotagentsState>(&raw).unwrap_or_default()
}

pub fn save_state(root: &Path, state: &DotagentsState) -> Result<(), String> {
    let dot_dir = root.join(".dotagents");
    if !dot_dir.is_dir() {
        return Ok(());
    }
    let state_path = dot_dir.join(".state.json");
    reject_if_symlink(&state_path, ".dotagents/.state.json")?;
    let json = serde_json::to_string_pretty(state).map_err(|e| e.to_string())? + "\n";
    fs::write(state_path, json).map_err(|e| e.to_string())
}

pub fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

pub fn targets_include(targets: &[String], target: &str) -> bool {
    targets
        .iter()
        .any(|x| x == "all" || x == "*" || x.eq_ignore_ascii_case(target))
}

pub fn validate_targets(targets: &[String]) -> Result<(), String> {
    if targets.is_empty() {
        return Err(format!(
            "No targets specified. Supported targets: {}, all",
            ALL_TARGETS.join(", ")
        ));
    }
    for t in targets {
        let valid = t == "all"
            || t == "*"
            || ALL_TARGETS
                .iter()
                .any(|supported| supported.eq_ignore_ascii_case(t));
        if !valid {
            return Err(format!(
                "Invalid target '{}'. Supported targets: {}, all",
                t,
                ALL_TARGETS.join(", ")
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct McpServerSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(
        default,
        rename = "type",
        alias = "transport",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpManifest {
    #[serde(default, rename = "mcpServers")]
    pub mcp_servers: BTreeMap<String, McpServerSpec>,
}

#[derive(Debug, Clone)]
pub struct RuleDoc {
    pub name: String,
    pub description: String,
    pub globs: Vec<String>,
    pub targets: Vec<String>,
    pub always_apply: Option<bool>,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct GeneratedFile {
    pub rel_path: String,
    pub content: String,
}

pub fn sanitize_rule_name(raw: &str) -> Result<String, String> {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if clean.is_empty() {
        return Err(format!("Invalid rule name: '{}'", raw));
    }
    Ok(clean)
}

pub fn init_workspace(root: &Path) -> Result<PathBuf, String> {
    let base = root.join(".dotagents");
    let rules_dir = reject_path_symlinks(root, ".dotagents/rules")?;
    fs::create_dir_all(&rules_dir).map_err(|e| e.to_string())?;

    let sample_rule = rules_dir.join("general.md");
    reject_if_symlink(&sample_rule, ".dotagents/rules/general.md")?;
    if !sample_rule.exists() {
        fs::write(
            &sample_rule,
            "---\ndescription: Core project guidelines\ntargets: [\"*\"]\nglobs: [\"*\"]\n---\n\n- Keep functions small and well-tested.\n- Never commit secrets or .env files.\n",
        )
        .map_err(|e| e.to_string())?;
    }

    let mcp_file = base.join("mcp.json");
    reject_if_symlink(&mcp_file, ".dotagents/mcp.json")?;
    if !mcp_file.exists() {
        fs::write(&mcp_file, "{\n  \"mcpServers\": {}\n}\n").map_err(|e| e.to_string())?;
    }
    Ok(base)
}

pub(crate) fn join_rel(root: &Path, rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.starts_with('\\')
        || Path::new(rel).is_absolute()
    {
        return Err(format!("Invalid relative path: {}", rel));
    }
    let mut p = root.to_path_buf();
    for seg in rel.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains(':')
            || seg.contains('\\')
            || seg.contains('\0')
            || Path::new(seg).is_absolute()
        {
            return Err(format!("Invalid path segment '{}' in '{}'", seg, rel));
        }
        p.push(seg);
    }
    if !p.starts_with(root) || p == root {
        return Err(format!("Path escapes workspace root: {}", rel));
    }
    Ok(p)
}

pub(crate) fn reject_path_symlinks(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let final_path = join_rel(root, rel)?;
    let mut cur = root.to_path_buf();
    let mut cur_rel = String::new();
    for seg in rel.split('/') {
        cur.push(seg);
        if !cur_rel.is_empty() {
            cur_rel.push('/');
        }
        cur_rel.push_str(seg);
        reject_if_symlink(&cur, &cur_rel)?;
    }
    Ok(final_path)
}

fn toml_string_map(val: Option<&toml::Value>) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(tbl) = val.and_then(|v| v.as_table()) {
        for (k, v) in tbl {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
    }
    map
}

pub fn parse_codex_mcp_servers(raw: &str) -> Result<BTreeMap<String, McpServerSpec>, String> {
    let val = toml::from_str::<toml::Value>(raw)
        .map_err(|e| format!("Invalid .codex/config.toml: {}", e))?;
    let mut servers = BTreeMap::new();
    if let Some(tbl) = val.get("mcp_servers").and_then(|v| v.as_table()) {
        for (name, v) in tbl {
            if let Some(obj) = v.as_table() {
                let command = obj
                    .get("command")
                    .and_then(|c| c.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let args = obj
                    .get("args")
                    .and_then(|a| a.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                let env = toml_string_map(obj.get("env"));
                let url = obj
                    .get("url")
                    .and_then(|u| u.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let headers = toml_string_map(obj.get("headers"));
                let server_type = obj
                    .get("type")
                    .or_else(|| obj.get("transport"))
                    .and_then(|t| t.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from);

                if command.is_some() || url.is_some() {
                    servers.insert(
                        name.clone(),
                        McpServerSpec {
                            command,
                            args,
                            env,
                            url,
                            headers,
                            server_type,
                        },
                    );
                }
            }
        }
    }
    Ok(servers)
}

fn format_yaml_scalar(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s != s.trim()
        || s.chars().any(|c| {
            matches!(
                c,
                ':' | '#'
                    | '"'
                    | '\''
                    | '{'
                    | '}'
                    | '['
                    | ']'
                    | ','
                    | '&'
                    | '*'
                    | '?'
                    | '|'
                    | '-'
                    | '<'
                    | '>'
                    | '='
                    | '!'
                    | '%'
                    | '@'
                    | '`'
                    | '\n'
                    | '\r'
            )
        });
    if needs_quote {
        let escaped = s
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r");
        format!("\"{}\"", escaped)
    } else {
        s.to_string()
    }
}

pub fn import_existing(root: &Path) -> Result<usize, String> {
    let _base = init_workspace(root)?;
    let _rules_dir = reject_path_symlinks(root, ".dotagents/rules")?;
    let mut imported = 0usize;

    let sources = [
        ("claude", "CLAUDE.md"),
        ("agents", "AGENTS.md"),
        ("gemini", "GEMINI.md"),
        ("cursorrules", ".cursorrules"),
        ("copilot", ".github/copilot-instructions.md"),
    ];
    for (name, rel) in sources {
        let src = reject_path_symlinks(root, rel)?;
        if src.is_file() {
            let content = fs::read_to_string(&src).map_err(|e| e.to_string())?;
            let dest =
                reject_path_symlinks(root, &format!(".dotagents/rules/imported-{}.md", name))?;
            let desc = format_yaml_scalar(&format!("Imported from {}", rel));
            let wrapped = format!(
                "---\ndescription: {}\ntargets: [\"*\"]\nglobs: [\"*\"]\n---\n\n{}\n",
                desc,
                content.trim()
            );
            fs::write(dest, wrapped).map_err(|e| e.to_string())?;
            imported += 1;
        }
    }

    let cursor_rules_dir = reject_path_symlinks(root, ".cursor/rules")?;
    if cursor_rules_dir.is_dir() {
        let mut mdc_paths: Vec<PathBuf> = Vec::new();
        for entry in fs::read_dir(&cursor_rules_dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
        {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some("mdc") {
                let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("rule.mdc");
                reject_if_symlink(&p, &format!(".cursor/rules/{}", fname))?;
                if p.is_file() {
                    mdc_paths.push(p);
                }
            }
        }
        mdc_paths.sort();
        for p in mdc_paths {
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("cursor");
            let clean_stem = sanitize_rule_name(stem)?;
            let raw = fs::read_to_string(&p).map_err(|e| e.to_string())?;
            let doc = parse_frontmatter(&raw, &clean_stem);
            let globs_json = doc
                .globs
                .iter()
                .map(|g| format!("\"{}\"", g))
                .collect::<Vec<_>>()
                .join(", ");
            let mut fm = format!(
                "---\ndescription: {}\ntargets: [\"cursor\"]\nglobs: [{}]\n",
                format_yaml_scalar(&doc.description),
                globs_json
            );
            if let Some(aa) = doc.always_apply {
                fm.push_str(&format!("alwaysApply: {}\n", aa));
            }
            fm.push_str(&format!("---\n\n{}\n", doc.body));
            let dest = reject_path_symlinks(
                root,
                &format!(".dotagents/rules/imported-cursor-{}.md", clean_stem),
            )?;
            fs::write(dest, fm).map_err(|e| e.to_string())?;
            imported += 1;
        }
    }

    let dot_mcp_path = reject_path_symlinks(root, ".dotagents/mcp.json")?;
    let mut merged_mcp = if dot_mcp_path.is_file() {
        let raw = fs::read_to_string(&dot_mcp_path).map_err(|e| e.to_string())?;
        serde_json::from_str::<McpManifest>(&raw).unwrap_or_default()
    } else {
        McpManifest::default()
    };
    let mut mcp_updated = false;

    let mcp_src = reject_path_symlinks(root, ".mcp.json")?;
    if mcp_src.is_file() {
        let raw = fs::read_to_string(&mcp_src).map_err(|e| e.to_string())?;
        let parsed: McpManifest =
            serde_json::from_str(&raw).map_err(|e| format!("Invalid .mcp.json: {}", e))?;
        for (name, spec) in parsed.mcp_servers {
            merged_mcp.mcp_servers.insert(name, spec);
        }
        mcp_updated = true;
        imported += 1;
    }

    let codex_toml = reject_path_symlinks(root, ".codex/config.toml")?;
    if codex_toml.is_file() {
        let raw = fs::read_to_string(&codex_toml).map_err(|e| e.to_string())?;
        let servers = parse_codex_mcp_servers(&raw)?;
        if !servers.is_empty() {
            for (name, spec) in servers {
                merged_mcp.mcp_servers.entry(name).or_insert(spec);
            }
            mcp_updated = true;
            imported += 1;
        }
    }

    if mcp_updated {
        let json_out = serde_json::to_string_pretty(&merged_mcp).map_err(|e| e.to_string())? + "\n";
        fs::write(&dot_mcp_path, json_out).map_err(|e| e.to_string())?;
    }

    Ok(imported)
}

pub fn parse_frontmatter(raw: &str, name: &str) -> RuleDoc {
    let normalized = raw.replace("\r\n", "\n");
    let mut description = String::from("Project guidelines");
    let mut globs = vec!["*".to_string()];
    let mut targets = vec!["*".to_string()];
    let mut always_apply: Option<bool> = None;
    let mut body = normalized.trim().to_string();

    if let Some(rest) = normalized.strip_prefix("---\n") {
        let mut fm_lines = Vec::new();
        let mut found_end = false;
        let mut body_start = 0usize;
        let mut offset = 0usize;

        for line in rest.split_inclusive('\n') {
            if line.trim() == "---" {
                found_end = true;
                body_start = offset + line.len();
                break;
            }
            fm_lines.push(line.trim_end_matches('\n'));
            offset += line.len();
        }

        if found_end {
            body = rest[body_start..].trim().to_string();
            let mut list_key: Option<&str> = None;

            for line in fm_lines {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                if let Some(item) = trimmed.strip_prefix("- ") {
                    let clean_item = item.trim().trim_matches('"').trim_matches('\'').to_string();
                    if !clean_item.is_empty() {
                        match list_key {
                            Some("targets") => targets.push(clean_item),
                            Some("globs") => globs.push(clean_item),
                            _ => {}
                        }
                    }
                    continue;
                }
                if let Some((k, v)) = line.split_once(':') {
                    let key = k.trim();
                    let val = v.trim();
                    list_key = None;
                    match key {
                        "description" => description = parse_yaml_scalar(val),
                        "targets" => {
                            if val.is_empty() {
                                targets.clear();
                                list_key = Some("targets");
                            } else {
                                targets = parse_inline_list(val);
                            }
                        }
                        "globs" => {
                            if val.is_empty() {
                                globs.clear();
                                list_key = Some("globs");
                            } else {
                                globs = parse_inline_list(val);
                            }
                        }
                        "alwaysApply" => match val.to_ascii_lowercase().as_str() {
                            "true" => always_apply = Some(true),
                            "false" => always_apply = Some(false),
                            _ => {}
                        },
                        _ => {}
                    }
                }
            }
        }
    }

    RuleDoc {
        name: name.to_string(),
        description,
        globs,
        targets,
        always_apply,
        body,
    }
}

fn parse_yaml_scalar(val: &str) -> String {
    if let Some(inner) = val.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        out
    } else if let Some(inner) = val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        inner.replace("''", "'")
    } else {
        val.to_string()
    }
}

fn parse_inline_list(val: &str) -> Vec<String> {
    val.trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn load_rules(root: &Path) -> Result<Vec<RuleDoc>, String> {
    let rules_dir = reject_path_symlinks(root, ".dotagents/rules")?;
    if !rules_dir.is_dir() {
        return Err("Missing .dotagents/rules directory. Run `dotagents init` first.".into());
    }
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(&rules_dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
    {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) == Some("md") {
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("rule.md");
            reject_if_symlink(&p, &format!(".dotagents/rules/{}", fname))?;
            if p.is_file() {
                entries.push(p);
            }
        }
    }
    entries.sort();

    let mut docs = Vec::new();
    for path in entries {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("rule");
        let name = sanitize_rule_name(stem)?;
        let raw = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        docs.push(parse_frontmatter(&raw, &name));
    }
    Ok(docs)
}

const CONCISE_RULE_BODY: &str = "- Be maximally concise to save tokens: output only direct answers, code, or exact changes; skip preambles, recaps, and filler.";

const MODEL_ROUTING_RULES: &[(&str, &str)] = &[
    ("claude", "- Route subagents by task cost: use haiku (explorer) for read-only search/lookup, sonnet (builder) for implementation/tests, and opus (architect) for complex planning or unblocking."),
    ("gemini", "- Route subagents by task cost: use flash_lite or flash for searches/simple tasks, inherit for standard edits, and pro only for complex architecture or blockers."),
    ("codex", "- Match reasoning effort to the task using Codex profiles: fast (low) for lookups/simple edits, balanced (medium) for implementation, deep (high) for architecture or hard debugging."),
    ("cursor", "- Use fast/light models for codebase lookups and routine edits; reserve reasoning/frontier models for architecture and multi-file debugging."),
];

const DEFAULT_CLAUDE_AGENTS: &[(&str, &str)] = &[
    (
        "explorer",
        "---\nname: explorer\ndescription: Fast read-only codebase search, file lookup, and symbol discovery.\ntools: Read, Grep, Glob, Bash\nmodel: haiku\n---\n\nSearch the codebase quickly and return exact file paths, line numbers, and concise findings. Do not modify files.\n",
    ),
    (
        "builder",
        "---\nname: builder\ndescription: Standard implementation, refactoring, and test execution.\nmodel: sonnet\n---\n\nImplement the requested changes cleanly, run relevant tests, and report concise results.\n",
    ),
    (
        "architect",
        "---\nname: architect\ndescription: Complex architecture planning, multi-file design, and hard debugging.\nmodel: opus\n---\n\nAnalyze root causes and design minimal, clean solutions for complex blockers or architectural changes.\n",
    ),
];

fn load_effective_rules(root: &Path, config: &DotagentsConfig) -> Result<Vec<RuleDoc>, String> {
    let mut docs = load_rules(root)?;
    if config.concise && !docs.iter().any(|d| d.name == "concise") {
        docs.push(RuleDoc {
            name: "concise".to_string(),
            description: "Concise output".to_string(),
            globs: vec!["*".to_string()],
            targets: vec!["*".to_string()],
            always_apply: Some(true),
            body: CONCISE_RULE_BODY.to_string(),
        });
    }
    if config.model_routing {
        for (target, body) in MODEL_ROUTING_RULES {
            let name = format!("model-routing-{}", target);
            if !docs.iter().any(|d| d.name == name) {
                docs.push(RuleDoc {
                    name,
                    description: format!("Model routing ({})", target),
                    globs: vec!["*".to_string()],
                    targets: vec![(*target).to_string()],
                    always_apply: Some(true),
                    body: (*body).to_string(),
                });
            }
        }
    }
    Ok(docs)
}

fn compile_claude_agents(root: &Path, model_routing: bool) -> Result<Vec<GeneratedFile>, String> {
    let agents_dir = reject_path_symlinks(root, ".dotagents/agents")?;
    let mut defined = HashSet::new();
    let mut out = Vec::new();

    if agents_dir.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(&agents_dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("md"))
            .collect();
        entries.sort();

        for path in entries {
            let fname = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("agent.md");
            let rel_src = format!(".dotagents/agents/{}", fname);
            reject_if_symlink(&path, &rel_src)?;
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("agent");
            let name = sanitize_rule_name(stem)?;
            let content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            defined.insert(name.clone());
            out.push(GeneratedFile {
                rel_path: format!(".claude/agents/{}.md", name),
                content,
            });
        }
    }

    if model_routing {
        for (name, content) in DEFAULT_CLAUDE_AGENTS {
            if !defined.contains(*name) {
                out.push(GeneratedFile {
                    rel_path: format!(".claude/agents/{}.md", name),
                    content: (*content).to_string(),
                });
            }
        }
    }

    Ok(out)
}

fn rule_applies(doc: &RuleDoc, target: &str) -> bool {
    doc.targets
        .iter()
        .any(|t| t == "*" || t.eq_ignore_ascii_case(target))
}

fn render_markdown_bundle(docs: &[RuleDoc], target: &str) -> String {
    let mut sections =
        vec!["<!-- Generated by dotagents. Edit .dotagents/rules/ instead. -->".to_string()];
    for d in docs.iter().filter(|d| rule_applies(d, target)) {
        sections.push(format!("## {}\n\n{}", d.description, d.body));
    }
    sections.join("\n\n") + "\n"
}

fn is_agent_vault_cmd(cmd: &str) -> bool {
    Path::new(cmd)
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("agent-vault"))
}

fn render_mcp_for_os(
    manifest: &McpManifest,
    home: &Path,
    is_windows: bool,
    vault_wrap: bool,
) -> Result<McpManifest, String> {
    let home_str = if is_windows {
        home.to_string_lossy().into_owned()
    } else {
        home.to_string_lossy().replace('\\', "/")
    };

    let mut out = McpManifest::default();
    for (name, spec) in &manifest.mcp_servers {
        let mut cmd = spec.command.clone();
        let mut args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.replace("{{HOME}}", &home_str))
            .collect();
        if let Some(ref c) = cmd {
            let lower = c.to_ascii_lowercase();
            if is_windows
                && matches!(
                    lower.as_str(),
                    "npx"
                        | "npx.cmd"
                        | "uvx"
                        | "uvx.cmd"
                        | "pnpx"
                        | "pnpx.cmd"
                        | "bunx"
                        | "bunx.cmd"
                )
            {
                let mut wrapped = vec!["/c".to_string(), c.clone()];
                wrapped.extend(args);
                cmd = Some("cmd".to_string());
                args = wrapped;
            }
        }

        let mut env = BTreeMap::new();
        let mut secret_envs = Vec::new();
        for (k, v) in &spec.env {
            let expanded = v.replace("{{HOME}}", &home_str);
            if expanded.contains("secret://") {
                secret_envs.push((k.clone(), expanded));
            } else {
                env.insert(k.clone(), expanded);
            }
        }

        let url = spec.url.as_ref().map(|u| u.replace("{{HOME}}", &home_str));
        let headers: BTreeMap<String, String> = spec
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), v.replace("{{HOME}}", &home_str)))
            .collect();

        let has_secret_in_args = args.iter().any(|a| a.contains("secret://"));
        let has_secret_in_headers = headers.values().any(|v| v.contains("secret://"));
        let has_secret_in_url = url.as_deref().is_some_and(|u| u.contains("secret://"));

        if let Some(orig_cmd) = cmd.take() {
            let should_wrap = (!secret_envs.is_empty() || has_secret_in_args || vault_wrap)
                && !is_agent_vault_cmd(&orig_cmd);
            if should_wrap {
                let mut vault_args = vec!["run".to_string()];
                for (k, v) in &secret_envs {
                    vault_args.push("--env".to_string());
                    vault_args.push(format!("{}={}", k, v));
                }
                vault_args.push("--".to_string());
                vault_args.push(orig_cmd);
                vault_args.extend(args);
                cmd = Some("agent-vault".to_string());
                args = vault_args;
            } else {
                for (k, v) in secret_envs {
                    env.insert(k, v);
                }
                cmd = Some(orig_cmd);
            }
        } else if !secret_envs.is_empty() || has_secret_in_headers || has_secret_in_url {
            return Err(format!(
                "Remote MCP server '{}' has no 'command' and cannot be wrapped with agent-vault, but contains 'secret://' in url/env/headers.",
                name
            ));
        }

        out.mcp_servers.insert(
            name.clone(),
            McpServerSpec {
                command: cmd,
                args,
                env,
                url,
                headers,
                server_type: spec.server_type.clone(),
            },
        );
    }
    Ok(out)
}

fn string_map_to_toml(map: &BTreeMap<String, String>) -> toml::Value {
    let mut tbl = toml::map::Map::new();
    for (k, v) in map {
        tbl.insert(k.clone(), toml::Value::String(v.clone()));
    }
    toml::Value::Table(tbl)
}

fn apply_codex_routing_profiles(
    toml_root: &mut toml::map::Map<String, toml::Value>,
) -> Result<(), String> {
    let profiles_val = toml_root
        .entry("profiles".to_string())
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
    let profiles_tbl = profiles_val
        .as_table_mut()
        .ok_or_else(|| "Existing 'profiles' in .codex/config.toml is not a table".to_string())?;

    for (name, effort) in [("fast", "low"), ("balanced", "medium"), ("deep", "high")] {
        if !profiles_tbl.contains_key(name) {
            let mut entry = toml::map::Map::new();
            entry.insert(
                "model_reasoning_effort".into(),
                toml::Value::String(effort.into()),
            );
            profiles_tbl.insert(name.into(), toml::Value::Table(entry));
        }
    }
    Ok(())
}

fn render_codex_toml(
    root: &Path,
    rendered: &McpManifest,
    model_routing: bool,
) -> Result<Option<String>, String> {
    let codex_toml_path = reject_path_symlinks(root, ".codex/config.toml")?;
    let exists = codex_toml_path.is_file();
    if rendered.mcp_servers.is_empty() && !model_routing && !exists {
        return Ok(None);
    }

    let mut toml_root = if exists {
        let raw = fs::read_to_string(&codex_toml_path).map_err(|e| e.to_string())?;
        toml::from_str::<toml::map::Map<String, toml::Value>>(&raw)
            .map_err(|e| format!("Failed to parse existing .codex/config.toml: {}", e))?
    } else {
        toml::map::Map::new()
    };

    if rendered.mcp_servers.is_empty() {
        toml_root.remove("mcp_servers");
    } else {
        let mut servers_tbl = toml::map::Map::new();
        for (sname, spec) in &rendered.mcp_servers {
            let mut entry = toml::map::Map::new();
            if let Some(ref cmd) = spec.command {
                entry.insert("command".into(), toml::Value::String(cmd.clone()));
                entry.insert(
                    "args".into(),
                    toml::Value::Array(
                        spec.args.iter().cloned().map(toml::Value::String).collect(),
                    ),
                );
            }
            if !spec.env.is_empty() {
                entry.insert("env".into(), string_map_to_toml(&spec.env));
            }
            if let Some(ref url) = spec.url {
                entry.insert("url".into(), toml::Value::String(url.clone()));
            }
            if !spec.headers.is_empty() {
                entry.insert("headers".into(), string_map_to_toml(&spec.headers));
            }
            if let Some(ref st) = spec.server_type {
                entry.insert("type".into(), toml::Value::String(st.clone()));
            }
            servers_tbl.insert(sname.clone(), toml::Value::Table(entry));
        }
        toml_root.insert("mcp_servers".into(), toml::Value::Table(servers_tbl));
    }

    if model_routing {
        apply_codex_routing_profiles(&mut toml_root)?;
    }

    let toml_text =
        toml::to_string_pretty(&toml::Value::Table(toml_root)).map_err(|e| e.to_string())?;
    Ok(Some(toml_text))
}

pub fn compile_targets(
    root: &Path,
    targets: &[String],
    home: &Path,
    is_windows: bool,
) -> Result<Vec<GeneratedFile>, String> {
    compile_targets_with_options(root, targets, home, is_windows, false)
}

pub fn compile_targets_with_options(
    root: &Path,
    targets: &[String],
    home: &Path,
    is_windows: bool,
    vault_override: bool,
) -> Result<Vec<GeneratedFile>, String> {
    compile_targets_with_compile_options(
        root,
        targets,
        home,
        is_windows,
        CompileOptions {
            vault_override,
            ..Default::default()
        },
    )
}

pub fn compile_targets_with_compile_options(
    root: &Path,
    targets: &[String],
    home: &Path,
    is_windows: bool,
    opts: CompileOptions,
) -> Result<Vec<GeneratedFile>, String> {
    validate_targets(targets)?;
    let mut config = load_config(root)?;
    config.vault_wrap |= opts.vault_override;
    config.concise |= opts.concise_override;
    config.model_routing |= opts.model_routing_override;
    let vault_wrap = config.vault_wrap;
    let docs = load_effective_rules(root, &config)?;
    let mut outputs = Vec::new();

    let wants = |t: &str| targets_include(targets, t);

    if wants("claude") {
        outputs.push(GeneratedFile {
            rel_path: "CLAUDE.md".into(),
            content: render_markdown_bundle(&docs, "claude"),
        });
        outputs.extend(compile_claude_agents(root, config.model_routing)?);
    }
    if wants("codex") {
        outputs.push(GeneratedFile {
            rel_path: "AGENTS.md".into(),
            content: render_markdown_bundle(&docs, "codex"),
        });
    }
    if wants("gemini") {
        outputs.push(GeneratedFile {
            rel_path: "GEMINI.md".into(),
            content: render_markdown_bundle(&docs, "gemini"),
        });
    }
    if wants("copilot") {
        outputs.push(GeneratedFile {
            rel_path: ".github/copilot-instructions.md".into(),
            content: render_markdown_bundle(&docs, "copilot"),
        });
    }
    if wants("cursor") {
        for d in docs.iter().filter(|d| rule_applies(d, "cursor")) {
            let globs = d.globs.join(", ");
            let always_apply = d
                .always_apply
                .unwrap_or_else(|| d.globs.iter().any(|g| g == "*"));
            let mdc = format!(
                "---\ndescription: {}\nglobs: {}\nalwaysApply: {}\n---\n\n{}\n",
                format_yaml_scalar(&d.description),
                globs,
                always_apply,
                d.body
            );
            outputs.push(GeneratedFile {
                rel_path: format!(".cursor/rules/{}.mdc", d.name),
                content: mdc,
            });
        }
    }

    let mcp_path = reject_path_symlinks(root, ".dotagents/mcp.json")?;
    let rendered = if mcp_path.is_file() {
        let raw = fs::read_to_string(&mcp_path).map_err(|e| e.to_string())?;
        let manifest: McpManifest = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        Some(render_mcp_for_os(&manifest, home, is_windows, vault_wrap)?)
    } else {
        None
    };

    if let Some(ref rendered) = rendered {
        let json_text = serde_json::to_string_pretty(rendered).map_err(|e| e.to_string())? + "\n";

        if (wants("claude") || wants("gemini"))
            && (!rendered.mcp_servers.is_empty() || root.join(".mcp.json").is_file())
        {
            outputs.push(GeneratedFile {
                rel_path: ".mcp.json".into(),
                content: json_text.clone(),
            });
        }
        if wants("cursor")
            && (!rendered.mcp_servers.is_empty() || root.join(".cursor/mcp.json").is_file())
        {
            outputs.push(GeneratedFile {
                rel_path: ".cursor/mcp.json".into(),
                content: json_text,
            });
        }
    }

    if wants("codex") {
        let empty_manifest = McpManifest::default();
        let codex_manifest = rendered.as_ref().unwrap_or(&empty_manifest);
        if let Some(toml_text) = render_codex_toml(root, codex_manifest, config.model_routing)? {
            outputs.push(GeneratedFile {
                rel_path: ".codex/config.toml".into(),
                content: toml_text,
            });
        }
    }

    Ok(outputs)
}

pub(crate) fn reject_if_symlink(path: &Path, rel_path: &str) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("Refusing to overwrite symlink: {}", rel_path))
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

fn prune_orphaned_dir_files(
    root: &Path,
    dir_rel: &str,
    ext: &str,
    files: &[GeneratedFile],
    state: &mut DotagentsState,
    only_state_tracked: bool,
) -> Result<bool, String> {
    let dir = reject_path_symlinks(root, dir_rel)?;
    if !dir.is_dir() {
        return Ok(false);
    }
    let prefix = format!("{}/", dir_rel);
    let dot_ext = format!(".{}", ext);
    let expected: HashSet<&str> = files
        .iter()
        .map(|f| f.rel_path.as_str())
        .filter(|p| p.starts_with(&prefix) && p.ends_with(&dot_ext))
        .collect();
    let mut dirty = false;
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some(ext) {
                if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                    let rel = format!("{}{}", prefix, fname);
                    if !expected.contains(rel.as_str())
                        && (!only_state_tracked || state.files.contains_key(&rel))
                    {
                        reject_if_symlink(&p, &rel)?;
                        let _ = fs::remove_file(&p);
                        if state.files.remove(&rel).is_some() {
                            dirty = true;
                        }
                    }
                }
            }
        }
    }
    Ok(dirty)
}

#[allow(dead_code)]
pub fn write_generated(
    root: &Path,
    files: &[GeneratedFile],
    prune_cursor: bool,
) -> Result<usize, String> {
    let mut state = load_state(root);
    let prune_claude = files
        .iter()
        .any(|f| f.rel_path == "CLAUDE.md" || f.rel_path.starts_with(".claude/agents/"));
    let (written, dirty) =
        write_generated_with_state(root, files, prune_cursor, prune_claude, &mut state)?;
    if dirty {
        save_state(root, &state)?;
    }
    Ok(written)
}

pub fn write_generated_with_state(
    root: &Path,
    files: &[GeneratedFile],
    prune_cursor: bool,
    prune_claude: bool,
    state: &mut DotagentsState,
) -> Result<(usize, bool), String> {
    let mut state_dirty = false;

    for gf in files {
        let dest = reject_path_symlinks(root, &gf.rel_path)?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&dest, &gf.content).map_err(|e| e.to_string())?;
        let hash = sha256_hex(gf.content.as_bytes());
        if state.files.get(&gf.rel_path) != Some(&hash) {
            state.files.insert(gf.rel_path.clone(), hash);
            state_dirty = true;
        }
    }

    // Clean orphaned .cursor/rules/*.mdc when cursor target is active
    if prune_cursor || files.iter().any(|f| f.rel_path.starts_with(".cursor/")) {
        state_dirty |= prune_orphaned_dir_files(root, ".cursor/rules", "mdc", files, state, false)?;
    }

    // Clean orphaned .claude/agents/*.md when claude target is active (only files managed by dotagents)
    if prune_claude
        || files
            .iter()
            .any(|f| f.rel_path == "CLAUDE.md" || f.rel_path.starts_with(".claude/agents/"))
    {
        state_dirty |= prune_orphaned_dir_files(root, ".claude/agents", "md", files, state, true)?;
    }

    Ok((files.len(), state_dirty))
}

pub fn check_drift(root: &Path, files: &[GeneratedFile]) -> Vec<String> {
    let mut drifted = Vec::new();
    for gf in files {
        let Ok(dest) = join_rel(root, &gf.rel_path) else {
            drifted.push(gf.rel_path.clone());
            continue;
        };
        let current = fs::read_to_string(&dest).unwrap_or_default();
        if current != gf.content {
            drifted.push(gf.rel_path.clone());
        }
    }
    drifted
}

fn looks_like_literal_secret(val: &str) -> Option<&'static str> {
    let trimmed = val.trim();
    if trimmed.contains("PRIVATE KEY") && !trimmed.starts_with("secret://") {
        return Some("PRIVATE KEY");
    }
    for chunk in trimmed.split_whitespace() {
        if chunk.starts_with("secret://") {
            continue;
        }
        for token in chunk.split(['=', ':', '@', ',', ';', '?', '&']) {
            let tok = token.trim_matches(|c| c == '"' || c == '\'');
            if tok.is_empty() || (tok.starts_with("${") && tok.ends_with('}')) {
                continue;
            }
            for prefix in SECRET_PREFIXES {
                if tok.starts_with(prefix) {
                    return Some(prefix);
                }
            }
        }
    }
    None
}

fn push_secret_finding(findings: &mut Vec<String>, server_name: &str, field: &str, val: &str) {
    if let Some(prefix) = looks_like_literal_secret(val) {
        findings.push(format!(
            "MCP server '{}' {} contains literal credential (prefix '{}'). Use 'secret://NAME' or '${{VAR}}' instead.",
            server_name, field, prefix
        ));
    }
}

pub fn find_literal_secrets(root: &Path) -> Result<Vec<String>, String> {
    let mcp_path = root.join(".dotagents").join("mcp.json");
    if !mcp_path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&mcp_path).map_err(|e| e.to_string())?;
    let manifest: McpManifest =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid .dotagents/mcp.json: {}", e))?;

    let mut findings = Vec::new();
    for (server_name, spec) in &manifest.mcp_servers {
        for (k, v) in &spec.env {
            push_secret_finding(&mut findings, server_name, &format!("env '{}'", k), v);
        }
        for (k, v) in &spec.headers {
            push_secret_finding(&mut findings, server_name, &format!("header '{}'", k), v);
        }
        for (idx, arg) in spec.args.iter().enumerate() {
            push_secret_finding(&mut findings, server_name, &format!("args[{}]", idx), arg);
        }
        if let Some(ref url) = spec.url {
            push_secret_finding(&mut findings, server_name, "url", url);
        }
    }
    Ok(findings)
}

pub fn ensure_no_literal_secrets(root: &Path) -> Result<(), String> {
    let findings = find_literal_secrets(root)?;
    if !findings.is_empty() {
        return Err(findings.join("\n"));
    }
    Ok(())
}

fn resolve_git_exclude_file(root: &Path) -> Option<PathBuf> {
    if let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--git-path", "info/exclude"])
        .output()
    {
        if out.status.success() {
            let rel = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !rel.is_empty() {
                let p = PathBuf::from(&rel);
                return Some(if p.is_absolute() { p } else { root.join(p) });
            }
        }
    }
    let fallback = root.join(".git").join("info").join("exclude");
    if root.join(".git").is_dir() {
        Some(fallback)
    } else {
        None
    }
}

fn git_tracked_files(root: &Path, candidate_paths: &[&str]) -> HashSet<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(root)
        .args(["ls-files", "-z", "--", ".dotagents"]);
    for path in candidate_paths {
        if !path.is_empty() && !path.starts_with(':') {
            cmd.arg(path);
        }
    }
    let Ok(out) = cmd.output() else {
        return HashSet::new();
    };
    if !out.status.success() {
        return HashSet::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

fn strip_dotagents_exclude_block(existing: &str) -> Vec<String> {
    let mut kept = Vec::new();
    let mut inside = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed == GIT_EXCLUDE_START {
            inside = true;
            continue;
        }
        if trimmed == GIT_EXCLUDE_END {
            inside = false;
            continue;
        }
        if !inside {
            kept.push(line.to_string());
        }
    }
    while kept.last().is_some_and(|l| l.is_empty()) {
        kept.pop();
    }
    kept
}

pub fn update_git_exclude(root: &Path, generated_rel_paths: &[String]) -> Result<(), String> {
    let Some(exclude_path) = resolve_git_exclude_file(root) else {
        return Ok(());
    };
    reject_if_symlink(&exclude_path, ".git/info/exclude")?;

    let existing = if exclude_path.is_file() {
        fs::read_to_string(&exclude_path).map_err(|e| e.to_string())?
    } else {
        String::new()
    };

    let mut norm_paths = Vec::with_capacity(generated_rel_paths.len());
    for rel in generated_rel_paths {
        let norm = rel.trim_start_matches("./");
        if norm.contains('\n') || norm.contains('\r') || norm.contains('\0') {
            return Err(format!("Invalid path for .git/info/exclude: {:?}", norm));
        }
        if norm.is_empty() {
            continue;
        }
        if norm
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
        {
            return Err(format!(
                "Invalid path segment for .git/info/exclude: {}",
                norm
            ));
        }
        norm_paths.push(norm);
    }

    let mut lines = strip_dotagents_exclude_block(&existing);
    let tracked = git_tracked_files(root, &norm_paths);
    let mut entries = std::collections::BTreeSet::new();

    if !tracked
        .iter()
        .any(|p| p == ".dotagents" || p.starts_with(".dotagents/"))
    {
        entries.insert(".dotagents/".to_string());
    }
    for norm in norm_paths {
        if !tracked.contains(norm) {
            let entry = if norm.starts_with('#') || norm.starts_with('!') {
                format!("\\{}", norm)
            } else {
                norm.to_string()
            };
            entries.insert(entry);
        }
    }

    if !entries.is_empty() {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.push(GIT_EXCLUDE_START.to_string());
        lines.extend(entries);
        lines.push(GIT_EXCLUDE_END.to_string());
    }

    if let Some(parent) = exclude_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let out = if lines.is_empty() {
        String::new()
    } else {
        lines.join("\n") + "\n"
    };
    fs::write(&exclude_path, out).map_err(|e| e.to_string())
}

pub fn clear_git_exclude(root: &Path) -> Result<(), String> {
    let Some(exclude_path) = resolve_git_exclude_file(root) else {
        return Ok(());
    };
    if !exclude_path.is_file() {
        return Ok(());
    }
    reject_if_symlink(&exclude_path, ".git/info/exclude")?;
    let existing = fs::read_to_string(&exclude_path).map_err(|e| e.to_string())?;
    let lines = strip_dotagents_exclude_block(&existing);
    let out = if lines.is_empty() {
        String::new()
    } else {
        lines.join("\n") + "\n"
    };
    fs::write(&exclude_path, out).map_err(|e| e.to_string())
}

#[derive(Debug, Clone)]
pub struct SkillFile {
    pub rel_path: String,
    pub bytes: Arc<[u8]>,
    pub hash: String,
}

fn target_skills_dir(target: &str) -> Option<&'static str> {
    match target.to_ascii_lowercase().as_str() {
        "claude" => Some(".claude/skills"),
        "codex" => Some(".codex/skills"),
        "gemini" => Some(".gemini/skills"),
        "cursor" => Some(".cursor/skills"),
        "copilot" => Some(".agents/skills"),
        _ => None,
    }
}

fn active_skill_dirs(targets: &[String]) -> Vec<(&'static str, &'static str)> {
    ALL_TARGETS
        .iter()
        .filter(|t| targets_include(targets, t))
        .filter_map(|t| target_skills_dir(t).map(|dir| (*t, dir)))
        .collect()
}

fn collect_dir_rel_paths(base: &Path, current: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = fs::read_dir(current)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    entries.sort();

    for path in entries {
        let rel = path
            .strip_prefix(base)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if rel.contains('\n') || rel.contains('\r') || rel.contains('\0') {
            return Err(format!("Invalid skill file path: {:?}", rel));
        }
        reject_if_symlink(&path, &rel)?;
        if path.is_dir() {
            collect_dir_rel_paths(base, &path, out)?;
        } else if path.is_file() {
            out.push(rel);
        }
    }
    Ok(())
}

fn collect_dir_files(
    base: &Path,
    current: &Path,
    out: &mut Vec<(String, Arc<[u8]>, String)>,
) -> Result<(), String> {
    let mut rels = Vec::new();
    collect_dir_rel_paths(base, current, &mut rels)?;
    for rel in rels {
        let bytes: Arc<[u8]> = fs::read(base.join(&rel)).map_err(|e| e.to_string())?.into();
        let hash = sha256_hex(&bytes);
        out.push((rel, bytes, hash));
    }
    Ok(())
}

fn reject_symlinks_in_tree(path: &Path, rel_prefix: &str) -> Result<(), String> {
    reject_if_symlink(path, rel_prefix)?;
    if path.is_dir() {
        for entry in fs::read_dir(path)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
        {
            let child = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let child_rel = format!("{}/{}", rel_prefix, name);
            reject_symlinks_in_tree(&child, &child_rel)?;
        }
    }
    Ok(())
}

struct SkillSpec {
    name: String,
    targets: Vec<String>,
    files: Vec<(String, Arc<[u8]>, String)>,
}

fn load_skills(root: &Path) -> Result<Vec<SkillSpec>, String> {
    let dot_dir = root.join(".dotagents");
    reject_if_symlink(&dot_dir, ".dotagents")?;
    let skills_root = dot_dir.join("skills");
    reject_if_symlink(&skills_root, ".dotagents/skills")?;
    if !skills_root.is_dir() {
        return Ok(Vec::new());
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(&skills_root)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
    {
        let p = entry.path();
        let raw_name = p.file_name().and_then(|s| s.to_str()).unwrap_or("skill");
        reject_if_symlink(&p, &format!(".dotagents/skills/{}", raw_name))?;
        if p.is_dir() {
            dirs.push(p);
        }
    }
    dirs.sort();

    let mut specs = Vec::new();
    for dir in dirs {
        let raw_name = dir.file_name().and_then(|s| s.to_str()).unwrap_or("skill");
        let name = sanitize_rule_name(raw_name)?;
        let skill_md = dir.join("SKILL.md");
        reject_if_symlink(
            &skill_md,
            &format!(".dotagents/skills/{}/SKILL.md", raw_name),
        )?;
        let targets = if skill_md.is_file() {
            let raw = fs::read_to_string(&skill_md).map_err(|e| e.to_string())?;
            parse_frontmatter(&raw, &name).targets
        } else {
            vec!["*".to_string()]
        };
        let mut files = Vec::new();
        collect_dir_files(&dir, &dir, &mut files)?;
        specs.push(SkillSpec {
            name,
            targets,
            files,
        });
    }
    Ok(specs)
}

pub fn compile_skills(root: &Path, targets: &[String]) -> Result<Vec<SkillFile>, String> {
    validate_targets(targets)?;
    let skills = load_skills(root)?;
    let active_dirs = active_skill_dirs(targets);
    let mut out = Vec::new();

    for (target_name, base_dir) in active_dirs {
        for skill in &skills {
            let applies = skill
                .targets
                .iter()
                .any(|t| t == "*" || t.eq_ignore_ascii_case(target_name));
            if !applies {
                continue;
            }
            for (rel_in_skill, bytes, hash) in &skill.files {
                out.push(SkillFile {
                    rel_path: format!("{}/{}/{}", base_dir, skill.name, rel_in_skill),
                    bytes: Arc::clone(bytes),
                    hash: hash.clone(),
                });
            }
        }
    }
    Ok(out)
}

#[allow(dead_code)]
pub fn check_skills_drift(root: &Path, expected: &[SkillFile]) -> Vec<String> {
    let mut drifted = Vec::new();
    for sf in expected {
        let Ok(dest) = join_rel(root, &sf.rel_path) else {
            drifted.push(sf.rel_path.clone());
            continue;
        };
        let current = fs::read(&dest).unwrap_or_default();
        if current.as_slice() != sf.bytes.as_ref() {
            drifted.push(sf.rel_path.clone());
        }
    }
    drifted
}

pub struct SkillSyncResult {
    pub paths: Vec<String>,
    pub changed: usize,
}

#[allow(dead_code)]
pub fn sync_skills(root: &Path, targets: &[String]) -> Result<Vec<String>, String> {
    Ok(sync_skills_with_stats(root, targets)?.paths)
}

#[allow(dead_code)]
pub fn sync_skills_with_stats(root: &Path, targets: &[String]) -> Result<SkillSyncResult, String> {
    let expected = compile_skills(root, targets)?;
    let mut state = load_state(root);
    let (res, state_dirty) = sync_skills_with_state(root, targets, &expected, &mut state)?;
    if state_dirty {
        save_state(root, &state)?;
    }
    Ok(res)
}

pub fn sync_skills_with_state(
    root: &Path,
    targets: &[String],
    expected: &[SkillFile],
    state: &mut DotagentsState,
) -> Result<(SkillSyncResult, bool), String> {
    let mut state_dirty = false;
    let mut changed = 0usize;

    let expected_map: BTreeMap<&str, &[u8]> = expected
        .iter()
        .map(|s| (s.rel_path.as_str(), s.bytes.as_ref()))
        .collect();

    for sf in expected {
        let dest = reject_path_symlinks(root, &sf.rel_path)?;
        let expected_len = sf.bytes.len() as u64;
        let meta = fs::metadata(&dest).ok();
        let same_size_file = meta
            .as_ref()
            .is_some_and(|m| m.is_file() && m.len() == expected_len);

        let up_to_date = if same_size_file && state.files.get(&sf.rel_path) == Some(&sf.hash) {
            true
        } else if same_size_file {
            fs::read(&dest)
                .ok()
                .is_some_and(|disk| disk.as_slice() == sf.bytes.as_ref())
        } else {
            false
        };

        if !up_to_date {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&dest, &sf.bytes).map_err(|e| e.to_string())?;
            state.files.insert(sf.rel_path.clone(), sf.hash.clone());
            state_dirty = true;
            changed += 1;
        } else if state.files.get(&sf.rel_path) != Some(&sf.hash) {
            state.files.insert(sf.rel_path.clone(), sf.hash.clone());
            state_dirty = true;
        }
    }

    let skills_src_exists = root.join(".dotagents").join("skills").is_dir();
    let active_dirs = active_skill_dirs(targets);

    // Prune orphaned skill directories and orphaned subfiles inside active target skill dirs
    for (_target_name, base_dir) in &active_dirs {
        let target_root = reject_path_symlinks(root, base_dir)?;
        if !target_root.is_dir() {
            continue;
        }

        let expected_skill_names: HashSet<String> = expected
            .iter()
            .filter_map(|sf| {
                sf.rel_path
                    .strip_prefix(&format!("{}/", base_dir))
                    .and_then(|rest| rest.split('/').next())
                    .map(String::from)
            })
            .collect();

        if let Ok(entries) = fs::read_dir(&target_root) {
            for entry in entries.filter_map(|e| e.ok()) {
                let skill_dir = entry.path();
                if !skill_dir.is_dir() && !skill_dir.is_symlink() {
                    continue;
                }
                let skill_name = entry.file_name().to_string_lossy().into_owned();
                let skill_rel_dir = format!("{}/{}", base_dir, skill_name);

                if !expected_skill_names.contains(&skill_name) {
                    let prefix = format!("{}/", skill_rel_dir);
                    let was_tracked = state.files.keys().any(|k| k.starts_with(&prefix));
                    if skills_src_exists || was_tracked {
                        reject_symlinks_in_tree(&skill_dir, &skill_rel_dir)?;
                        fs::remove_dir_all(&skill_dir).map_err(|e| e.to_string())?;
                        state.files.retain(|k, _| !k.starts_with(&prefix));
                        state_dirty = true;
                        changed += 1;
                    }
                } else {
                    let mut existing_rels = Vec::new();
                    collect_dir_rel_paths(&skill_dir, &skill_dir, &mut existing_rels)?;
                    for sub_rel in existing_rels {
                        let full_rel = format!("{}/{}", skill_rel_dir, sub_rel);
                        if !expected_map.contains_key(full_rel.as_str()) {
                            let p = reject_path_symlinks(root, &full_rel)?;
                            if fs::remove_file(&p).is_ok() {
                                changed += 1;
                            }
                            if state.files.remove(&full_rel).is_some() {
                                state_dirty = true;
                            }
                        }
                    }
                }
            }
        }
    }

    Ok((
        SkillSyncResult {
            paths: expected.iter().map(|s| s.rel_path.clone()).collect(),
            changed,
        },
        state_dirty,
    ))
}

fn remove_empty_ancestors(root: &Path, start: Option<&Path>) {
    let mut cur = start;
    while let Some(dir) = cur {
        if dir == root {
            break;
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

pub fn clean_generated(root: &Path) -> Result<usize, String> {
    let state = load_state(root);
    let mut removed = 0usize;

    for rel_path in state.files.keys() {
        let p = reject_path_symlinks(root, rel_path)?;
        if !p.is_file() {
            continue;
        }
        if rel_path == ".codex/config.toml" {
            let raw = fs::read_to_string(&p).map_err(|e| e.to_string())?;
            let mut tbl = toml::from_str::<toml::map::Map<String, toml::Value>>(&raw)
                .map_err(|e| format!("Failed to parse .codex/config.toml: {}", e))?;
            let mut touched = tbl.remove("mcp_servers").is_some();
            if let Some(toml::Value::Table(profiles)) = tbl.get_mut("profiles") {
                for key in ["fast", "balanced", "deep"] {
                    if profiles.remove(key).is_some() {
                        touched = true;
                    }
                }
                if profiles.is_empty() {
                    tbl.remove("profiles");
                    touched = true;
                }
            }
            if touched {
                removed += 1;
            }
            if tbl.is_empty() {
                fs::remove_file(&p).map_err(|e| e.to_string())?;
                remove_empty_ancestors(root, p.parent());
            } else {
                let toml_text =
                    toml::to_string_pretty(&toml::Value::Table(tbl)).map_err(|e| e.to_string())?;
                fs::write(&p, toml_text).map_err(|e| e.to_string())?;
            }
        } else {
            fs::remove_file(&p).map_err(|e| e.to_string())?;
            removed += 1;
            remove_empty_ancestors(root, p.parent());
        }
    }

    clear_git_exclude(root)?;

    let state_path = root.join(".dotagents").join(".state.json");
    reject_if_symlink(&state_path, ".dotagents/.state.json")?;
    if state_path.is_file() {
        fs::remove_file(&state_path).map_err(|e| e.to_string())?;
    }

    Ok(removed)
}

#[derive(Debug, Clone)]
pub struct LintReport {
    pub warn_tokens: usize,
    pub rule_tokens: Vec<(String, usize)>,
    pub file_tokens: Vec<(String, usize)>,
    pub secret_findings: Vec<String>,
}

pub fn lint_workspace(
    root: &Path,
    targets: &[String],
    home: &Path,
    is_windows: bool,
) -> Result<LintReport, String> {
    let config = load_config(root)?;
    let docs = load_effective_rules(root, &config)?;
    let rule_tokens = docs
        .iter()
        .map(|d| (d.name.clone(), estimate_tokens(&d.body)))
        .collect();

    let files = compile_targets_with_options(root, targets, home, is_windows, false)?;
    let file_tokens = files
        .iter()
        .map(|f| (f.rel_path.clone(), estimate_tokens(&f.content)))
        .collect();

    let secret_findings = find_literal_secrets(root)?;

    Ok(LintReport {
        warn_tokens: config.warn_tokens,
        rule_tokens,
        file_tokens,
        secret_findings,
    })
}
