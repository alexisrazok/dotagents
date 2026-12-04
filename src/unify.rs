use crate::compiler::{
    init_workspace, parse_codex_mcp_servers, reject_if_symlink, reject_path_symlinks, McpManifest,
    McpServerSpec,
};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct FoundRule {
    pub source_agent: String,
    pub source_file: String,
    pub text: String,
    pub normalized: String,
    pub polarity: char,
}

#[derive(Debug, Clone)]
pub struct ConflictPair {
    pub kind: String,
    pub a: FoundRule,
    pub b: FoundRule,
}

#[derive(Debug, Clone, Default)]
pub struct UnifySummary {
    pub sources_scanned: usize,
    pub total_rules_found: usize,
    pub deduplicated: usize,
    pub conflicts_resolved: usize,
    pub mcp_merged: usize,
    pub backup_dir: String,
}

fn normalize_rule(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn detect_polarity(s: &str) -> char {
    let lower = s.to_lowercase();
    let neg_words = [
        "never ", "do not ", "don't ", "avoid ", "nunca ", "no uses ", "evita ",
    ];
    if neg_words.iter().any(|w| lower.contains(w)) {
        '-'
    } else {
        '+'
    }
}

fn strip_cue(norm: &str) -> String {
    for prefix in [
        "always ", "never ", "do not ", "don t ", "use ", "prefer ", "avoid ", "siempre ",
        "nunca ", "usa ", "evita ",
    ] {
        if let Some(rest) = norm.strip_prefix(prefix) {
            return rest.to_string();
        }
    }
    norm.to_string()
}

fn flush_rule_unit(lines: &mut Vec<String>, out: &mut Vec<FoundRule>, agent: &str, file_rel: &str) {
    if lines.is_empty() {
        return;
    }
    let text = lines.join("\n").trim().to_string();
    lines.clear();
    if text.chars().count() < 6 {
        return;
    }
    let norm = normalize_rule(&text);
    let pol = detect_polarity(&text);
    out.push(FoundRule {
        source_agent: agent.to_string(),
        source_file: file_rel.to_string(),
        text,
        normalized: norm,
        polarity: pol,
    });
}

fn strip_top_level_bullet(line: &str) -> Option<&str> {
    if line.starts_with(' ') || line.starts_with('\t') {
        return None;
    }
    for prefix in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            return Some(rest.trim_start());
        }
    }
    None
}

pub fn extract_rules_from_markdown(content: &str, agent: &str, file_rel: &str) -> Vec<FoundRule> {
    let normalized = content.replace("\r\n", "\n");
    let mut out = Vec::new();
    let mut in_code = false;
    let mut skip_fm =
        normalized.starts_with("---\n") && normalized.lines().skip(1).any(|l| l.trim() == "---");
    let mut fm_lines = 0usize;
    let mut current: Vec<String> = Vec::new();
    let mut in_list_item = false;

    for line in normalized.lines() {
        let trimmed = line.trim();
        if skip_fm {
            fm_lines += 1;
            if fm_lines > 1 && trimmed == "---" {
                skip_fm = false;
            }
            continue;
        }
        if in_code {
            current.push(line.to_string());
            if trimmed.starts_with("```") {
                in_code = false;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            in_code = true;
            current.push(line.to_string());
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("<!--") {
            flush_rule_unit(&mut current, &mut out, agent, file_rel);
            in_list_item = false;
            continue;
        }
        if let Some(item_text) = strip_top_level_bullet(line) {
            flush_rule_unit(&mut current, &mut out, agent, file_rel);
            in_list_item = true;
            current.push(item_text.to_string());
        } else if in_list_item && (line.starts_with(' ') || line.starts_with('\t')) {
            current.push(line.to_string());
        } else {
            if in_list_item {
                flush_rule_unit(&mut current, &mut out, agent, file_rel);
                in_list_item = false;
            }
            current.push(trimmed.to_string());
        }
    }
    flush_rule_unit(&mut current, &mut out, agent, file_rel);
    out
}

type McpCandidates = BTreeMap<String, Vec<(String, McpServerSpec)>>;

fn collect_existing_sources(
    root: &Path,
) -> Result<(Vec<FoundRule>, McpCandidates, Vec<String>, usize), String> {
    let mut rules = Vec::new();
    let mut mcp_candidates: BTreeMap<String, Vec<(String, McpServerSpec)>> = BTreeMap::new();
    let mut existing_files = Vec::new();
    let mut md_rule_files_count = 0usize;

    let md_sources = [
        ("claude", "CLAUDE.md"),
        ("codex", "AGENTS.md"),
        ("gemini", "GEMINI.md"),
        ("cursor", ".cursorrules"),
        ("copilot", ".github/copilot-instructions.md"),
    ];
    for (agent, rel) in md_sources {
        let p = reject_path_symlinks(root, rel)?;
        if p.is_file() {
            if let Ok(text) = fs::read_to_string(&p) {
                existing_files.push(rel.to_string());
                md_rule_files_count += 1;
                rules.extend(extract_rules_from_markdown(&text, agent, rel));
            }
        }
    }

    let cursor_rules_dir = reject_path_symlinks(root, ".cursor/rules")?;
    if cursor_rules_dir.is_dir() {
        let mut paths = Vec::new();
        for entry in fs::read_dir(&cursor_rules_dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok())
        {
            let p = entry.path();
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("rule.mdc");
            let rel = format!(".cursor/rules/{}", fname);
            reject_if_symlink(&p, &rel)?;
            if p.is_file() {
                paths.push((p, rel));
            }
        }
        paths.sort_by(|a, b| a.0.cmp(&b.0));
        for (p, rel) in paths {
            if let Ok(text) = fs::read_to_string(&p) {
                existing_files.push(rel.clone());
                md_rule_files_count += 1;
                rules.extend(extract_rules_from_markdown(&text, "cursor", &rel));
            }
        }
    }

    let mcp_json_sources = [".mcp.json", ".cursor/mcp.json", ".vscode/mcp.json"];
    for rel in mcp_json_sources {
        let p = reject_path_symlinks(root, rel)?;
        if p.is_file() {
            if let Ok(raw) = fs::read_to_string(&p) {
                if let Ok(manifest) = serde_json::from_str::<McpManifest>(&raw) {
                    existing_files.push(rel.to_string());
                    for (name, spec) in manifest.mcp_servers {
                        mcp_candidates
                            .entry(name)
                            .or_default()
                            .push((rel.to_string(), spec));
                    }
                }
            }
        }
    }

    let codex_toml = reject_path_symlinks(root, ".codex/config.toml")?;
    if codex_toml.is_file() {
        if let Ok(raw) = fs::read_to_string(&codex_toml) {
            if let Ok(servers) = parse_codex_mcp_servers(&raw) {
                if !servers.is_empty() {
                    existing_files.push(".codex/config.toml".into());
                    for (name, spec) in servers {
                        mcp_candidates
                            .entry(name)
                            .or_default()
                            .push((".codex/config.toml".into(), spec));
                    }
                }
            }
        }
    }

    Ok((rules, mcp_candidates, existing_files, md_rule_files_count))
}

fn agent_matches_priority(agent: &str, priority: Option<&str>) -> bool {
    priority.is_some_and(|p| p.eq_ignore_ascii_case(agent))
}

fn find_exclusive_group_conflicts(
    rules: &[FoundRule],
    priority_agent: Option<&str>,
) -> Vec<ConflictPair> {
    let groups: &[(&str, &[&str])] = &[
        ("package_manager", &["npm", "pnpm", "yarn", "bun"]),
        ("python_env", &["uv", "poetry", "pipenv"]),
        ("indentation", &["tabs", "spaces"]),
        ("language", &["spanish", "english", "español"]),
    ];
    let mut conflicts = Vec::new();
    for (gname, opts) in groups {
        let mut by_opt: BTreeMap<&str, FoundRule> = BTreeMap::new();
        for r in rules.iter().filter(|r| r.polarity == '+') {
            for opt in *opts {
                let padded = format!(" {} ", r.normalized);
                if padded.contains(&format!(" {} ", opt)) {
                    by_opt
                        .entry(*opt)
                        .and_modify(|existing| {
                            if agent_matches_priority(&r.source_agent, priority_agent)
                                && !agent_matches_priority(&existing.source_agent, priority_agent)
                            {
                                *existing = r.clone();
                            }
                        })
                        .or_insert_with(|| r.clone());
                }
            }
        }
        if by_opt.len() > 1 {
            let mut vals: Vec<FoundRule> = by_opt.into_values().collect();
            vals.sort_by(|a, b| {
                let a_prio = agent_matches_priority(&a.source_agent, priority_agent);
                let b_prio = agent_matches_priority(&b.source_agent, priority_agent);
                b_prio
                    .cmp(&a_prio)
                    .then_with(|| a.source_agent.cmp(&b.source_agent))
                    .then_with(|| a.source_file.cmp(&b.source_file))
                    .then_with(|| a.normalized.cmp(&b.normalized))
            });
            let primary = &vals[0];
            for other in vals.iter().skip(1) {
                if primary.normalized != other.normalized {
                    conflicts.push(ConflictPair {
                        kind: gname.to_string(),
                        a: primary.clone(),
                        b: other.clone(),
                    });
                }
            }
        }
    }
    conflicts
}

fn prompt_choice<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    prompt: &str,
    default: &str,
) -> String {
    let _ = write!(writer, "{} [{}]: ", prompt, default);
    let _ = writer.flush();
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return default.to_string();
    }
    let trimmed = line.trim();
    if trimmed.is_empty() {
        default.to_string()
    } else {
        trimmed.to_string()
    }
}

fn create_backup_dir(base: &Path) -> std::path::PathBuf {
    let backup_root = base.join("backup");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let ts = now.as_secs();
    let candidate = backup_root.join(ts.to_string());
    if !candidate.exists() {
        return candidate;
    }
    let ms = now.subsec_millis();
    let ms_candidate = backup_root.join(format!("{}-{}", ts, ms));
    if !ms_candidate.exists() {
        return ms_candidate;
    }
    let mut counter = 1usize;
    loop {
        let next = backup_root.join(format!("{}-{}-{}", ts, ms, counter));
        if !next.exists() {
            return next;
        }
        counter += 1;
    }
}

fn backup_rel_file(root: &Path, backup_dir: &Path, rel: &str) -> Result<(), String> {
    let mut src = root.to_path_buf();
    let mut dst = backup_dir.to_path_buf();
    for seg in rel.split('/') {
        src.push(seg);
        dst.push(seg);
    }
    if src.is_file() {
        fs::create_dir_all(backup_dir).map_err(|e| e.to_string())?;
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::copy(&src, &dst);
    }
    Ok(())
}

fn collect_existing_modular_rules(rules_dir: &Path) -> HashSet<String> {
    let mut existing = HashSet::new();
    let Ok(entries) = fs::read_dir(rules_dir) else {
        return existing;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let p = entry.path();
        if !p.is_file() || p.extension().and_then(|s| s.to_str()) != Some("md") {
            continue;
        }
        let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if fname == "general.md" || fname == "unified.md" {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&p) {
            for r in extract_rules_from_markdown(&raw, "dotagents", fname) {
                existing.insert(r.normalized);
            }
        }
    }
    existing
}

fn format_rule_bullet(rule: &str) -> String {
    if rule.starts_with("```") {
        rule.to_string()
    } else {
        format!("- {}", rule)
    }
}

fn mcp_source_matches_priority(source: &str, priority: Option<&str>) -> bool {
    let Some(pref) = priority else {
        return false;
    };
    match pref.to_ascii_lowercase().as_str() {
        "codex" => source == ".codex/config.toml",
        "cursor" => source == ".cursor/mcp.json",
        "claude" | "gemini" => source == ".mcp.json",
        _ => false,
    }
}

fn format_mcp_spec(spec: &McpServerSpec) -> String {
    if let Some(ref cmd) = spec.command {
        format!("{} {}", cmd, spec.args.join(" "))
            .trim()
            .to_string()
    } else if let Some(ref url) = spec.url {
        url.clone()
    } else {
        "<empty>".to_string()
    }
}

pub fn run_unify<R: BufRead, W: Write>(
    root: &Path,
    auto_accept: bool,
    reader: &mut R,
    writer: &mut W,
) -> Result<UnifySummary, String> {
    run_unify_with_priority(root, auto_accept, None, reader, writer)
}

pub fn run_unify_with_priority<R: BufRead, W: Write>(
    root: &Path,
    auto_accept: bool,
    priority_agent: Option<&str>,
    reader: &mut R,
    writer: &mut W,
) -> Result<UnifySummary, String> {
    let (rules, mcp_candidates, existing_files, md_rule_files_count) =
        collect_existing_sources(root)?;
    let base = init_workspace(root)?;
    let rules_dir = reject_path_symlinks(root, ".dotagents/rules")?;

    // Backup existing files into timestamped directory before modifying anything
    let backup_dir = create_backup_dir(&base);
    for rel in &existing_files {
        backup_rel_file(root, &backup_dir, rel)?;
    }
    backup_rel_file(root, &backup_dir, ".dotagents/mcp.json")?;

    let mut summary = UnifySummary {
        sources_scanned: existing_files.len(),
        total_rules_found: rules.len(),
        backup_dir: backup_dir.to_string_lossy().into_owned(),
        ..Default::default()
    };

    // Group rules by stripped core text
    let mut grouped: BTreeMap<String, Vec<FoundRule>> = BTreeMap::new();
    for r in &rules {
        let key = strip_cue(&r.normalized);
        grouped.entry(key).or_default().push(r.clone());
    }

    let mut shared_rules: Vec<String> = Vec::new();
    let mut shared_normalized: HashSet<String> = HashSet::new();
    let mut scoped_rules: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut excluded_normalized: HashSet<String> = HashSet::new();

    // Resolve direct polarity conflicts first
    for group in grouped.values() {
        let pos: Vec<&FoundRule> = group.iter().filter(|r| r.polarity == '+').collect();
        let neg: Vec<&FoundRule> = group.iter().filter(|r| r.polarity == '-').collect();
        if !pos.is_empty() && !neg.is_empty() {
            let a = pos
                .iter()
                .copied()
                .find(|r| agent_matches_priority(&r.source_agent, priority_agent))
                .unwrap_or(pos[0]);
            let b = neg
                .iter()
                .copied()
                .find(|r| agent_matches_priority(&r.source_agent, priority_agent))
                .unwrap_or(neg[0]);
            let choice = if auto_accept {
                if agent_matches_priority(&b.source_agent, priority_agent)
                    && !agent_matches_priority(&a.source_agent, priority_agent)
                {
                    "2".to_string()
                } else {
                    "1".to_string()
                }
            } else {
                let _ = writeln!(writer, "\n[CONFLICTO] Regla opuesta detectada:");
                let _ = writeln!(
                    writer,
                    "  1) [{} - {}] {}",
                    a.source_agent, a.source_file, a.text
                );
                let _ = writeln!(
                    writer,
                    "  2) [{} - {}] {}",
                    b.source_agent, b.source_file, b.text
                );
                let _ = writeln!(writer, "  3) Mantener cada una solo en su agente");
                prompt_choice(reader, writer, "Elige opcion (1/2/3)", "1")
            };
            summary.conflicts_resolved += 1;
            match choice.as_str() {
                "2" => {
                    shared_rules.push(b.text.clone());
                    shared_normalized.insert(b.normalized.clone());
                    excluded_normalized.insert(a.normalized.clone());
                }
                "3" => {
                    scoped_rules
                        .entry(a.source_agent.clone())
                        .or_default()
                        .push(a.text.clone());
                    scoped_rules
                        .entry(b.source_agent.clone())
                        .or_default()
                        .push(b.text.clone());
                    excluded_normalized.insert(a.normalized.clone());
                    excluded_normalized.insert(b.normalized.clone());
                }
                _ => {
                    shared_rules.push(a.text.clone());
                    shared_normalized.insert(a.normalized.clone());
                    excluded_normalized.insert(b.normalized.clone());
                }
            }
        }
    }

    // Resolve exclusive-group conflicts (e.g. npm vs pnpm)
    for cp in find_exclusive_group_conflicts(&rules, priority_agent) {
        if excluded_normalized.contains(&cp.a.normalized)
            || excluded_normalized.contains(&cp.b.normalized)
        {
            continue;
        }
        let choice = if auto_accept {
            "1".to_string()
        } else {
            let _ = writeln!(writer, "\n[CONFLICTO: {}]", cp.kind);
            let _ = writeln!(
                writer,
                "  1) [{} - {}] {}",
                cp.a.source_agent, cp.a.source_file, cp.a.text
            );
            let _ = writeln!(
                writer,
                "  2) [{} - {}] {}",
                cp.b.source_agent, cp.b.source_file, cp.b.text
            );
            let _ = writeln!(writer, "  3) Mantener cada una solo en su agente");
            prompt_choice(reader, writer, "Elige cual prevalece (1/2/3)", "1")
        };
        summary.conflicts_resolved += 1;
        match choice.as_str() {
            "2" => {
                excluded_normalized.insert(cp.a.normalized.clone());
            }
            "3" => {
                scoped_rules
                    .entry(cp.a.source_agent.clone())
                    .or_default()
                    .push(cp.a.text.clone());
                scoped_rules
                    .entry(cp.b.source_agent.clone())
                    .or_default()
                    .push(cp.b.text.clone());
                excluded_normalized.insert(cp.a.normalized.clone());
                excluded_normalized.insert(cp.b.normalized.clone());
            }
            _ => {
                excluded_normalized.insert(cp.b.normalized.clone());
            }
        }
    }

    // Deduplicate remaining rules
    for (_key, group) in grouped {
        let valid: Vec<FoundRule> = group
            .into_iter()
            .filter(|r| !excluded_normalized.contains(&r.normalized))
            .collect();
        if valid.is_empty() {
            continue;
        }
        if valid.len() > 1 {
            summary.deduplicated += valid.len() - 1;
        }
        let representative = valid
            .iter()
            .find(|r| agent_matches_priority(&r.source_agent, priority_agent))
            .unwrap_or(&valid[0]);
        if !shared_normalized.contains(&representative.normalized) {
            // If rule appeared in only 1 agent and multiple markdown rule files exist, ask or promote
            let unique_agents: Vec<&str> = {
                let mut v: Vec<&str> = valid.iter().map(|r| r.source_agent.as_str()).collect();
                v.sort();
                v.dedup();
                v
            };
            if unique_agents.len() == 1 && !auto_accept && md_rule_files_count > 1 {
                let _ = writeln!(
                    writer,
                    "\n[REGLA UNICA en {}] {}",
                    unique_agents[0], representative.text
                );
                let ans = prompt_choice(
                    reader,
                    writer,
                    "¿Promover a todos los agentes (a), mantener solo en este (s), o descartar (d)?",
                    "a",
                );
                match ans.to_ascii_lowercase().as_str() {
                    "s" => {
                        scoped_rules
                            .entry(unique_agents[0].to_string())
                            .or_default()
                            .push(representative.text.clone());
                    }
                    "d" => {}
                    _ => {
                        shared_rules.push(representative.text.clone());
                        shared_normalized.insert(representative.normalized.clone());
                    }
                }
            } else {
                shared_rules.push(representative.text.clone());
                shared_normalized.insert(representative.normalized.clone());
            }
        }
    }

    // Write unified rules, skipping rules already defined in modular .dotagents/rules/*.md files
    let existing_modular = collect_existing_modular_rules(&rules_dir);
    shared_rules.retain(|r| !existing_modular.contains(&normalize_rule(r)));
    for rlist in scoped_rules.values_mut() {
        rlist.retain(|r| !existing_modular.contains(&normalize_rule(r)));
    }
    scoped_rules.retain(|_, v| !v.is_empty());

    // Remove starter general.md if we actually unified real rules or modular rules cover them
    if !shared_rules.is_empty() || !scoped_rules.is_empty() || !existing_modular.is_empty() {
        let starter = reject_path_symlinks(root, ".dotagents/rules/general.md")?;
        if starter.is_file() {
            backup_rel_file(root, &backup_dir, ".dotagents/rules/general.md")?;
            let _ = fs::remove_file(starter);
        }
    }

    let unified_path = reject_path_symlinks(root, ".dotagents/rules/unified.md")?;
    if !shared_rules.is_empty() {
        let bullets = shared_rules
            .iter()
            .map(|r| format_rule_bullet(r))
            .collect::<Vec<_>>()
            .join("\n");
        let content = format!(
            "---\ndescription: Unified project guidelines\ntargets: [\"*\"]\nglobs: [\"*\"]\n---\n\n{}\n",
            bullets
        );
        fs::write(&unified_path, content).map_err(|e| e.to_string())?;
    } else if unified_path.is_file() && !existing_modular.is_empty() {
        let _ = fs::remove_file(&unified_path);
    }

    for (agent, rlist) in scoped_rules {
        let bullets = rlist
            .iter()
            .map(|r| format_rule_bullet(r))
            .collect::<Vec<_>>()
            .join("\n");
        let content = format!(
            "---\ndescription: {} specific guidelines\ntargets: [\"{}\"]\nglobs: [\"*\"]\n---\n\n{}\n",
            agent, agent, bullets
        );
        let agent_path =
            reject_path_symlinks(root, &format!(".dotagents/rules/agent-{}.md", agent))?;
        fs::write(agent_path, content).map_err(|e| e.to_string())?;
    }

    // Merge MCP servers, preserving existing entries in .dotagents/mcp.json
    let mcp_path = reject_path_symlinks(root, ".dotagents/mcp.json")?;
    let mut merged_mcp = fs::read_to_string(&mcp_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<McpManifest>(&raw).ok())
        .unwrap_or_default();
    let had_candidates = !mcp_candidates.is_empty();
    for (srv_name, candidates) in mcp_candidates {
        let chosen = if candidates.len() == 1 {
            candidates[0].1.clone()
        } else if auto_accept {
            candidates
                .iter()
                .find(|(src, _)| mcp_source_matches_priority(src, priority_agent))
                .map(|(_, spec)| spec.clone())
                .unwrap_or_else(|| candidates[0].1.clone())
        } else {
            let all_same = candidates.windows(2).all(|w| w[0].1 == w[1].1);
            if all_same {
                candidates[0].1.clone()
            } else {
                let _ = writeln!(
                    writer,
                    "\n[MCP CONFLICTO] Servidor '{}' difiere entre archivos:",
                    srv_name
                );
                for (idx, (src, spec)) in candidates.iter().enumerate() {
                    let _ = writeln!(writer, "  {}) [{}] {}", idx + 1, src, format_mcp_spec(spec));
                }
                let ans = prompt_choice(reader, writer, "Elige definicion", "1");
                let idx = ans.parse::<usize>().unwrap_or(1).saturating_sub(1);
                candidates
                    .get(idx)
                    .map(|c| c.1.clone())
                    .unwrap_or_else(|| candidates[0].1.clone())
            }
        };
        merged_mcp.mcp_servers.insert(srv_name, chosen);
        summary.mcp_merged += 1;
    }

    if had_candidates && !merged_mcp.mcp_servers.is_empty() {
        let json_out = serde_json::to_string_pretty(&merged_mcp).map_err(|e| e.to_string())? + "\n";
        fs::write(&mcp_path, json_out).map_err(|e| e.to_string())?;
    }

    let _ = writeln!(
        writer,
        "\nUnificacion completada: {} archivos escaneados, {} reglas encontradas, {} duplicadas eliminadas, {} conflictos resueltos, {} servidores MCP unificados.",
        summary.sources_scanned,
        summary.total_rules_found,
        summary.deduplicated,
        summary.conflicts_resolved,
        summary.mcp_merged
    );

    Ok(summary)
}
