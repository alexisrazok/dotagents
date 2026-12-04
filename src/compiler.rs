use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const ALL_TARGETS: &[&str] = &["claude", "codex", "gemini", "cursor", "copilot"];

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
            || ALL_TARGETS.iter().any(|supported| supported.eq_ignore_ascii_case(t));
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
    let rules_dir = base.join("rules");
    fs::create_dir_all(&rules_dir).map_err(|e| e.to_string())?;

    let sample_rule = rules_dir.join("general.md");
    if !sample_rule.exists() {
        fs::write(
            &sample_rule,
            "---\ndescription: Core project guidelines\ntargets: [\"*\"]\nglobs: [\"*\"]\n---\n\n- Keep functions small and well-tested.\n- Never commit secrets or .env files.\n",
        )
        .map_err(|e| e.to_string())?;
    }

    let mcp_file = base.join("mcp.json");
    if !mcp_file.exists() {
        fs::write(&mcp_file, "{\n  \"mcpServers\": {}\n}\n").map_err(|e| e.to_string())?;
    }
    Ok(base)
}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for seg in rel.split('/') {
        p.push(seg);
    }
    p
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

pub fn import_existing(root: &Path) -> Result<usize, String> {
    let base = init_workspace(root)?;
    let rules_dir = base.join("rules");
    let mut imported = 0usize;

    let sources = [
        ("claude", "CLAUDE.md"),
        ("agents", "AGENTS.md"),
        ("gemini", "GEMINI.md"),
        ("cursorrules", ".cursorrules"),
        ("copilot", ".github/copilot-instructions.md"),
    ];
    for (name, rel) in sources {
        let src = join_rel(root, rel);
        if src.is_file() {
            let content = fs::read_to_string(&src).map_err(|e| e.to_string())?;
            let dest = rules_dir.join(format!("imported-{}.md", name));
            let wrapped = format!(
                "---\ndescription: Imported from {}\ntargets: [\"*\"]\nglobs: [\"*\"]\n---\n\n{}\n",
                rel,
                content.trim()
            );
            fs::write(dest, wrapped).map_err(|e| e.to_string())?;
            imported += 1;
        }
    }

    let cursor_rules_dir = root.join(".cursor").join("rules");
    if cursor_rules_dir.is_dir() {
        let mut mdc_paths: Vec<PathBuf> = fs::read_dir(&cursor_rules_dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("mdc"))
            .collect();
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
                doc.description, globs_json
            );
            if let Some(aa) = doc.always_apply {
                fm.push_str(&format!("alwaysApply: {}\n", aa));
            }
            fm.push_str(&format!("---\n\n{}\n", doc.body));
            let dest = rules_dir.join(format!("imported-cursor-{}.md", clean_stem));
            fs::write(dest, fm).map_err(|e| e.to_string())?;
            imported += 1;
        }
    }

    let dot_mcp_path = base.join("mcp.json");
    let mut merged_mcp = if dot_mcp_path.is_file() {
        let raw = fs::read_to_string(&dot_mcp_path).map_err(|e| e.to_string())?;
        serde_json::from_str::<McpManifest>(&raw).unwrap_or_default()
    } else {
        McpManifest::default()
    };
    let mut mcp_updated = false;

    let mcp_src = root.join(".mcp.json");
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

    let codex_toml = root.join(".codex").join("config.toml");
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
        let json_out =
            serde_json::to_string_pretty(&merged_mcp).map_err(|e| e.to_string())? + "\n";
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
                        "description" => {
                            description = val.trim_matches('"').trim_matches('\'').to_string()
                        }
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

fn parse_inline_list(val: &str) -> Vec<String> {
    val.trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn load_rules(root: &Path) -> Result<Vec<RuleDoc>, String> {
    let rules_dir = root.join(".dotagents").join("rules");
    if !rules_dir.is_dir() {
        return Err("Missing .dotagents/rules directory. Run `dotagents init` first.".into());
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(&rules_dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("md"))
        .collect();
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

fn render_mcp_for_os(manifest: &McpManifest, home: &Path, is_windows: bool) -> McpManifest {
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
            if is_windows && matches!(c.as_str(), "npx" | "uvx" | "pnpx" | "bunx") {
                let mut wrapped = vec!["/c".to_string(), c.clone()];
                wrapped.extend(args);
                cmd = Some("cmd".to_string());
                args = wrapped;
            }
        }
        let env = spec
            .env
            .iter()
            .map(|(k, v)| (k.clone(), v.replace("{{HOME}}", &home_str)))
            .collect();
        let url = spec.url.as_ref().map(|u| u.replace("{{HOME}}", &home_str));
        let headers = spec
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), v.replace("{{HOME}}", &home_str)))
            .collect();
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
    out
}

fn string_map_to_toml(map: &BTreeMap<String, String>) -> toml::Value {
    let mut tbl = toml::map::Map::new();
    for (k, v) in map {
        tbl.insert(k.clone(), toml::Value::String(v.clone()));
    }
    toml::Value::Table(tbl)
}

fn render_codex_toml(root: &Path, rendered: &McpManifest) -> Result<Option<String>, String> {
    let codex_toml_path = root.join(".codex").join("config.toml");
    let exists = codex_toml_path.is_file();
    if rendered.mcp_servers.is_empty() && !exists {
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
    validate_targets(targets)?;
    let docs = load_rules(root)?;
    let mut outputs = Vec::new();

    let wants = |t: &str| targets_include(targets, t);

    if wants("claude") {
        outputs.push(GeneratedFile {
            rel_path: "CLAUDE.md".into(),
            content: render_markdown_bundle(&docs, "claude"),
        });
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
                d.description, globs, always_apply, d.body
            );
            outputs.push(GeneratedFile {
                rel_path: format!(".cursor/rules/{}.mdc", d.name),
                content: mdc,
            });
        }
    }

    let mcp_path = root.join(".dotagents").join("mcp.json");
    if mcp_path.is_file() {
        let raw = fs::read_to_string(&mcp_path).map_err(|e| e.to_string())?;
        let manifest: McpManifest = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        let rendered = render_mcp_for_os(&manifest, home, is_windows);
        let json_text =
            serde_json::to_string_pretty(&rendered).map_err(|e| e.to_string())? + "\n";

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
        if wants("codex") {
            if let Some(toml_text) = render_codex_toml(root, &rendered)? {
                outputs.push(GeneratedFile {
                    rel_path: ".codex/config.toml".into(),
                    content: toml_text,
                });
            }
        }
    }

    Ok(outputs)
}

fn reject_if_symlink(path: &Path, rel_path: &str) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("Refusing to overwrite symlink: {}", rel_path))
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn write_generated(
    root: &Path,
    files: &[GeneratedFile],
    prune_cursor: bool,
) -> Result<usize, String> {
    for gf in files {
        let dest = join_rel(root, &gf.rel_path);
        reject_if_symlink(&dest, &gf.rel_path)?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&dest, &gf.content).map_err(|e| e.to_string())?;
    }

    // Clean orphaned .cursor/rules/*.mdc when cursor target is active
    if prune_cursor || files.iter().any(|f| f.rel_path.starts_with(".cursor/")) {
        let cursor_rules_dir = root.join(".cursor").join("rules");
        if cursor_rules_dir.is_dir() {
            let expected: std::collections::HashSet<&str> = files
                .iter()
                .map(|f| f.rel_path.as_str())
                .filter(|p| p.starts_with(".cursor/rules/") && p.ends_with(".mdc"))
                .collect();
            if let Ok(entries) = fs::read_dir(&cursor_rules_dir) {
                for entry in entries.filter_map(|e| e.ok()) {
                    let p = entry.path();
                    if p.extension().and_then(|s| s.to_str()) == Some("mdc") {
                        if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                            let rel = format!(".cursor/rules/{}", fname);
                            if !expected.contains(rel.as_str()) {
                                reject_if_symlink(&p, &rel)?;
                                let _ = fs::remove_file(&p);
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(files.len())
}

pub fn check_drift(root: &Path, files: &[GeneratedFile]) -> Vec<String> {
    let mut drifted = Vec::new();
    for gf in files {
        let mut dest = root.to_path_buf();
        for seg in gf.rel_path.split('/') {
            dest.push(seg);
        }
        let current = fs::read_to_string(&dest).unwrap_or_default();
        if current != gf.content {
            drifted.push(gf.rel_path.clone());
        }
    }
    drifted
}
