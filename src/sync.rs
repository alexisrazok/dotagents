use crate::compiler::{
    check_drift, compile_skills, compile_targets_with_options, ensure_no_literal_secrets,
    init_workspace, join_rel, load_state, save_state, sha256_hex, sync_skills_with_state,
    targets_include, write_generated_with_state, DotagentsState, GeneratedFile, ALL_TARGETS,
};
use crate::unify::run_unify_with_priority;
use std::fs;
use std::io;
use std::path::Path;
use std::time::SystemTime;

#[derive(Debug, Clone)]
pub struct SyncOutcome {
    pub mode: String, // "forward" | "absorbed" | "up-to-date"
    pub newest_source: Option<String>,
    pub files_written: usize,
}

fn latest_mtime_in_dir(dir: &Path) -> Option<SystemTime> {
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<SystemTime> = None;
    for entry in entries.filter_map(|e| e.ok()) {
        let p = entry.path();
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let candidate = if meta.is_dir() {
            latest_mtime_in_dir(&p)
        } else if meta.is_file() {
            meta.modified().ok()
        } else {
            None
        };
        if let Some(mt) = candidate {
            best = Some(best.map_or(mt, |b| b.max(mt)));
        }
    }
    best
}

fn dotagents_mtime(root: &Path) -> Option<SystemTime> {
    let base = root.join(".dotagents");
    let candidates = [
        latest_mtime_in_dir(&base.join("rules")),
        latest_mtime_in_dir(&base.join("skills")),
        fs::metadata(base.join("mcp.json"))
            .and_then(|m| m.modified())
            .ok(),
        fs::metadata(base.join("config.toml"))
            .and_then(|m| m.modified())
            .ok(),
    ];
    candidates.into_iter().flatten().max()
}

fn agent_from_source(src: &str) -> Option<&'static str> {
    let lower = src.to_ascii_lowercase();
    if lower == "claude" || lower == "claude.md" || lower == ".mcp.json" {
        Some("claude")
    } else if lower == "codex" || lower == "agents.md" || lower == ".codex/config.toml" {
        Some("codex")
    } else if lower == "gemini" || lower == "gemini.md" {
        Some("gemini")
    } else if lower == "cursor" || lower == ".cursorrules" || lower.starts_with(".cursor/") {
        Some("cursor")
    } else if lower == "copilot" || lower == ".github/copilot-instructions.md" {
        Some("copilot")
    } else {
        None
    }
}

#[allow(dead_code)]
pub fn smart_sync(
    root: &Path,
    targets: &[String],
    home: &Path,
    is_windows: bool,
    force_from: Option<&str>,
) -> Result<SyncOutcome, String> {
    smart_sync_with_options(root, targets, home, is_windows, force_from, false)
}

fn apply_sync_outputs(
    root: &Path,
    targets: &[String],
    files: &[GeneratedFile],
    state: &mut DotagentsState,
) -> Result<(usize, bool), String> {
    let (written, files_dirty) = write_generated_with_state(
        root,
        files,
        targets_include(targets, "cursor"),
        targets_include(targets, "claude"),
        state,
    )?;
    let expected_skills = compile_skills(root, targets)?;
    let (skill_sync, skills_dirty) =
        sync_skills_with_state(root, targets, &expected_skills, state)?;
    Ok((
        written + skill_sync.paths.len(),
        files_dirty || skills_dirty,
    ))
}

/// Smart two-way sync:
/// - Uses `.dotagents/.state.json` SHA-256 hashes to detect genuine target edits
///   (ignoring mtime-only changes from `git pull` / `git checkout`).
/// - If any genuinely modified target file is newer than `.dotagents/`,
///   absorbs changes via `unify --auto` (with backup) before regenerating all targets.
/// - Otherwise regenerates targets from `.dotagents/`.
pub fn smart_sync_with_options(
    root: &Path,
    targets: &[String],
    home: &Path,
    is_windows: bool,
    force_from: Option<&str>,
    vault_override: bool,
) -> Result<SyncOutcome, String> {
    let mut state = load_state(root);
    let (outcome, dirty) = smart_sync_with_state(
        root,
        targets,
        home,
        is_windows,
        force_from,
        vault_override,
        &mut state,
    )?;
    if dirty {
        save_state(root, &state)?;
    }
    Ok(outcome)
}

pub(crate) fn smart_sync_with_state(
    root: &Path,
    targets: &[String],
    home: &Path,
    is_windows: bool,
    force_from: Option<&str>,
    vault_override: bool,
    state: &mut DotagentsState,
) -> Result<(SyncOutcome, bool), String> {
    if !root.join(".dotagents").is_dir() {
        init_workspace(root)?;
    }

    if let Some(agent) = force_from {
        let priority = agent_from_source(agent).ok_or_else(|| {
            format!(
                "Invalid --from agent '{}'. Supported: {}",
                agent,
                ALL_TARGETS.join(", ")
            )
        })?;
        let mut sink = io::sink();
        let mut empty = io::empty();
        run_unify_with_priority(root, true, Some(priority), &mut empty, &mut sink)?;
        ensure_no_literal_secrets(root)?;
        let files = compile_targets_with_options(root, targets, home, is_windows, vault_override)?;
        let (files_written, dirty) = apply_sync_outputs(root, targets, &files, state)?;
        return Ok((
            SyncOutcome {
                mode: "absorbed".into(),
                newest_source: Some(agent.to_string()),
                files_written,
            },
            dirty,
        ));
    }

    ensure_no_literal_secrets(root)?;
    let files = compile_targets_with_options(root, targets, home, is_windows, vault_override)?;
    let drifted = check_drift(root, &files);
    if drifted.is_empty() {
        let expected_skills = compile_skills(root, targets)?;
        let (skill_sync, dirty) = sync_skills_with_state(root, targets, &expected_skills, state)?;
        if skill_sync.changed == 0 {
            return Ok((
                SyncOutcome {
                    mode: "up-to-date".into(),
                    newest_source: None,
                    files_written: 0,
                },
                dirty,
            ));
        }
        return Ok((
            SyncOutcome {
                mode: "forward".into(),
                newest_source: None,
                files_written: skill_sync.changed,
            },
            dirty,
        ));
    }

    let base_mt = dotagents_mtime(root);
    let mut newer_target: Option<(String, SystemTime)> = None;

    for rel in &drifted {
        let Ok(p) = join_rel(root, rel) else {
            continue;
        };

        // If .state.json has a recorded hash for this file and the disk bytes still
        // match that hash, the file was NOT edited by an agent (e.g. only mtime changed).
        if let Some(recorded_hash) = state.files.get(rel) {
            if let Ok(bytes) = fs::read(&p) {
                if sha256_hex(&bytes) == *recorded_hash {
                    continue;
                }
            }
        }

        if let Ok(mt) = fs::metadata(&p).and_then(|m| m.modified()) {
            let is_newer = base_mt.is_none_or(|b| mt > b);
            if is_newer {
                match &newer_target {
                    Some((_, best_mt)) if mt <= *best_mt => {}
                    _ => newer_target = Some((rel.clone(), mt)),
                }
            }
        }
    }

    if let Some((newest_rel, _)) = newer_target {
        let priority = agent_from_source(&newest_rel);
        let mut sink = io::sink();
        let mut empty = io::empty();
        run_unify_with_priority(root, true, priority, &mut empty, &mut sink)?;
        ensure_no_literal_secrets(root)?;
        let refreshed =
            compile_targets_with_options(root, targets, home, is_windows, vault_override)?;
        let (files_written, dirty) = apply_sync_outputs(root, targets, &refreshed, state)?;
        return Ok((
            SyncOutcome {
                mode: "absorbed".into(),
                newest_source: Some(newest_rel),
                files_written,
            },
            dirty,
        ));
    }

    let (files_written, dirty) = apply_sync_outputs(root, targets, &files, state)?;
    Ok((
        SyncOutcome {
            mode: "forward".into(),
            newest_source: None,
            files_written,
        },
        dirty,
    ))
}
