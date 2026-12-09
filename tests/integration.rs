#[path = "../src/compiler.rs"]
mod compiler;
#[path = "../src/sync.rs"]
mod sync;
#[path = "../src/unify.rs"]
mod unify;

use compiler::{
    check_drift, clean_generated, compile_targets, compile_targets_with_options, estimate_tokens,
    find_literal_secrets, import_existing, init_workspace, lint_workspace, load_config,
    parse_frontmatter, sanitize_rule_name, sha256_hex, sync_skills, targets_include,
    update_git_exclude, validate_targets, write_generated, ALL_TARGETS,
};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
use sync::smart_sync;
use tempfile::TempDir;
use unify::{extract_rules_from_markdown, run_unify};

#[test]
fn init_generate_and_drift_check() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents").join("mcp.json"),
        r#"{"mcpServers":{"demo":{"command":"npx","args":["-y","demo","{{HOME}}/work"]}}}"#,
    )
    .unwrap();

    let targets = vec!["all".to_string()];
    let home = PathBuf::from("/home/alice");
    let files = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files, targets_include(&targets, "cursor")).unwrap();

    assert!(root.join("CLAUDE.md").is_file());
    assert!(root.join("AGENTS.md").is_file());
    assert!(root.join("GEMINI.md").is_file());
    assert!(root.join(".github/copilot-instructions.md").is_file());
    assert!(root.join(".cursor/rules/general.mdc").is_file());
    assert!(root.join(".mcp.json").is_file());
    assert!(root.join(".codex/config.toml").is_file());

    assert!(check_drift(root, &files).is_empty());

    // Simulate drift
    fs::write(root.join("CLAUDE.md"), "manual edit").unwrap();
    assert_eq!(check_drift(root, &files), vec!["CLAUDE.md".to_string()]);
}

#[test]
fn windows_mcp_wrapping_and_import() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::write(root.join("CLAUDE.md"), "- Always write tests.").unwrap();
    let imported = import_existing(root).unwrap();
    assert_eq!(imported, 1);

    fs::write(
        root.join(".dotagents").join("mcp.json"),
        r#"{"mcpServers":{"gh":{"command":"npx","args":["-y","srv","{{HOME}}/repo"]}}}"#,
    )
    .unwrap();

    let win_home = PathBuf::from(r"C:\Users\alice");
    let files = compile_targets(root, &["claude".to_string()], &win_home, true).unwrap();
    let mcp = files.iter().find(|f| f.rel_path == ".mcp.json").unwrap();
    assert!(mcp.content.contains("\"cmd\""));
    assert!(mcp.content.contains("\"/c\""));
    assert!(
        mcp.content.contains("C:\\\\Users\\\\alice/repo")
            || mcp.content.contains("C:\\Users\\alice")
    );
}

#[test]
fn sanitizes_rule_names() {
    assert_eq!(ALL_TARGETS.len(), 5);
    assert_eq!(sanitize_rule_name("my-rule_1").unwrap(), "my-rule_1");
    assert_eq!(sanitize_rule_name("../evil").unwrap(), "evil");
    assert!(sanitize_rule_name("...").is_err());
}

#[test]
fn unify_deduplicates_resolves_conflicts_merges_mcp_and_backs_up() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    fs::write(
        root.join("CLAUDE.md"),
        "- Never commit .env files.\n- Always use pnpm for dependencies.\n- Only Claude special rule.\n",
    )
    .unwrap();
    fs::write(
        root.join("AGENTS.md"),
        "- Never commit .env files.\n- Always use npm for dependencies.\n",
    )
    .unwrap();
    fs::write(
        root.join(".mcp.json"),
        r#"{"mcpServers":{"github":{"command":"npx","args":["-y","gh"]}}}"#,
    )
    .unwrap();
    fs::create_dir_all(root.join(".cursor")).unwrap();
    fs::write(
        root.join(".cursor").join("mcp.json"),
        r#"{"mcpServers":{"postgres":{"command":"npx","args":["-y","pg"]}}}"#,
    )
    .unwrap();

    // Simulate user choosing option 1 for conflict (pnpm), and 's' (keep scoped) for unique Claude rule
    let input = b"1\ns\n";
    let mut reader = Cursor::new(&input[..]);
    let mut output = Vec::new();
    let summary = run_unify(root, false, &mut reader, &mut output).unwrap();

    assert_eq!(summary.deduplicated, 1);
    assert_eq!(summary.conflicts_resolved, 1);
    assert_eq!(summary.mcp_merged, 2);
    assert!(summary.backup_dir.contains("backup"));
    assert!(Path::new(&summary.backup_dir).join("CLAUDE.md").is_file());
    assert!(root.join(".dotagents/rules/unified.md").is_file());
    assert!(root.join(".dotagents/rules/agent-claude.md").is_file());

    let files =
        compile_targets(root, &["all".to_string()], &PathBuf::from("/home/u"), false).unwrap();
    write_generated(root, &files, true).unwrap();

    let agents_md = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    let claude_md = fs::read_to_string(root.join("CLAUDE.md")).unwrap();
    assert!(agents_md.contains("pnpm"));
    assert!(!agents_md.contains("use npm"));
    assert!(claude_md.contains("Only Claude special rule"));
    assert!(!agents_md.contains("Only Claude special rule"));
}

#[test]
fn smart_sync_absorbs_newer_direct_agent_edits() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");
    let targets = vec!["all".to_string()];

    init_workspace(root).unwrap();
    let files = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files, targets_include(&targets, "cursor")).unwrap();

    // Up-to-date check
    let o1 = smart_sync(root, &targets, &home, false, None).unwrap();
    assert_eq!(o1.mode, "up-to-date");

    // Simulate Claude editing CLAUDE.md directly after .dotagents/ was created
    thread::sleep(Duration::from_millis(50));
    fs::write(
        root.join("CLAUDE.md"),
        "- Keep functions small and well-tested.\n- Always run cargo clippy before finishing.\n",
    )
    .unwrap();

    let o2 = smart_sync(root, &targets, &home, false, None).unwrap();
    assert_eq!(o2.mode, "absorbed");
    assert_eq!(o2.newest_source.as_deref(), Some("CLAUDE.md"));
    assert!(o2.files_written > 0);

    // Verify GEMINI.md and AGENTS.md received the new rule
    let gemini = fs::read_to_string(root.join("GEMINI.md")).unwrap();
    let agents = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(gemini.contains("Always run cargo clippy before finishing."));
    assert!(agents.contains("Always run cargo clippy before finishing."));
}

#[test]
fn codex_config_toml_preserves_keys_and_env() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::create_dir_all(root.join(".codex")).unwrap();
    fs::write(
        root.join(".codex").join("config.toml"),
        r#"model = "o3"
approval_policy = "on-request"
sandbox_mode = "workspace-write"

[profiles.fast]
model = "gpt-4o"

[mcp_servers.stale]
command = "old-cmd"
args = ["--old"]
"#,
    )
    .unwrap();

    fs::write(
        root.join(".dotagents").join("mcp.json"),
        r#"{"mcpServers":{"gh":{"command":"npx","args":["-y","gh"],"env":{"GITHUB_TOKEN":"tok","CFG_DIR":"{{HOME}}/.gh"}}}}"#,
    )
    .unwrap();

    let home = PathBuf::from("/home/alice");
    let files = compile_targets(root, &["codex".to_string()], &home, false).unwrap();
    write_generated(root, &files, false).unwrap();

    let toml_out = fs::read_to_string(root.join(".codex/config.toml")).unwrap();
    assert!(toml_out.contains("model = \"o3\""));
    assert!(toml_out.contains("approval_policy = \"on-request\""));
    assert!(toml_out.contains("sandbox_mode = \"workspace-write\""));
    assert!(toml_out.contains("[profiles.fast]"));
    assert!(!toml_out.contains("stale"));
    assert!(toml_out.contains("GITHUB_TOKEN = \"tok\""));
    assert!(toml_out.contains("CFG_DIR = \"/home/alice/.gh\""));
}

#[test]
fn remote_mcp_server_with_url_and_headers() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents").join("mcp.json"),
        r#"{"mcpServers":{"remote_api":{"url":"https://mcp.example.com/sse","type":"http","headers":{"Authorization":"Bearer xyz"}}}}"#,
    )
    .unwrap();

    let home = PathBuf::from("/home/alice");
    let files = compile_targets(root, &["all".to_string()], &home, false).unwrap();
    write_generated(root, &files, true).unwrap();

    let mcp_json = fs::read_to_string(root.join(".mcp.json")).unwrap();
    assert!(mcp_json.contains("\"url\": \"https://mcp.example.com/sse\""));
    assert!(mcp_json.contains("\"type\": \"http\""));
    assert!(mcp_json.contains("\"Authorization\": \"Bearer xyz\""));
    assert!(!mcp_json.contains("\"command\""));

    let codex_toml = fs::read_to_string(root.join(".codex/config.toml")).unwrap();
    assert!(codex_toml.contains("url = \"https://mcp.example.com/sse\""));
    assert!(codex_toml.contains("type = \"http\""));
    assert!(codex_toml.contains("Authorization = \"Bearer xyz\""));
}

#[test]
fn sync_from_gemini_prioritizes_gemini_over_claude() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");

    fs::write(root.join("CLAUDE.md"), "- Always use npm for packages.\n").unwrap();
    fs::write(root.join("GEMINI.md"), "- Always use pnpm for packages.\n").unwrap();

    let outcome = smart_sync(root, &["all".to_string()], &home, false, Some("gemini")).unwrap();
    assert_eq!(outcome.mode, "absorbed");
    assert_eq!(outcome.newest_source.as_deref(), Some("gemini"));

    let claude = fs::read_to_string(root.join("CLAUDE.md")).unwrap();
    let agents = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(claude.contains("pnpm"));
    assert!(!claude.contains("use npm"));
    assert!(agents.contains("pnpm"));
}

#[test]
fn cleans_orphaned_cursor_mdc_and_empty_mcp() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents/rules/temp.md"),
        "---\ndescription: Temp\ntargets: [\"*\"]\nglobs: [\"*\"]\n---\n\n- Temporary rule.\n",
    )
    .unwrap();
    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{"mcpServers":{"demo":{"command":"npx","args":["-y","demo"]}}}"#,
    )
    .unwrap();

    let targets = vec!["all".to_string()];
    let files = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files, targets_include(&targets, "cursor")).unwrap();
    assert!(root.join(".cursor/rules/temp.mdc").is_file());
    assert!(root.join(".mcp.json").is_file());
    assert!(root.join(".cursor/mcp.json").is_file());
    assert!(root.join(".codex/config.toml").is_file());

    // Delete temp.md and clear mcpServers
    fs::remove_file(root.join(".dotagents/rules/temp.md")).unwrap();
    fs::write(
        root.join(".dotagents/mcp.json"),
        "{\n  \"mcpServers\": {}\n}\n",
    )
    .unwrap();

    let files2 = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files2, targets_include(&targets, "cursor")).unwrap();

    assert!(!root.join(".cursor/rules/temp.mdc").exists());
    assert!(root.join(".cursor/rules/general.mdc").is_file());

    let mcp_json = fs::read_to_string(root.join(".mcp.json")).unwrap();
    let cursor_mcp = fs::read_to_string(root.join(".cursor/mcp.json")).unwrap();
    let codex_toml = fs::read_to_string(root.join(".codex/config.toml")).unwrap();
    assert!(!mcp_json.contains("demo"));
    assert!(!cursor_mcp.contains("demo"));
    assert!(!codex_toml.contains("mcp_servers"));
}

#[test]
fn rejects_invalid_target() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();
    let home = PathBuf::from("/home/u");

    assert!(validate_targets(&["invalid_agent".to_string()]).is_err());
    assert!(compile_targets(root, &["invalid_agent".to_string()], &home, false).is_err());
}

#[test]
fn frontmatter_crlf_eof_multiline_lists_and_always_apply() {
    let raw = "---\r\ndescription: \"CRLF rule\"\r\ntargets:\r\n  - cursor\r\n  - claude\r\nglobs:\r\n  - \"*\"\r\nalwaysApply: false\r\n---\r\n\r\n- Keep it clean.\r\n";
    let doc = parse_frontmatter(raw, "crlf");
    assert_eq!(doc.description, "CRLF rule");
    assert_eq!(doc.targets, vec!["cursor", "claude"]);
    assert_eq!(doc.globs, vec!["*"]);
    assert_eq!(doc.always_apply, Some(false));
    assert_eq!(doc.body, "- Keep it clean.");

    // Closing --- at EOF without trailing newline
    let eof_raw = "---\ndescription: EOF\ntargets: [\"*\"]\n---";
    let eof_doc = parse_frontmatter(eof_raw, "eof");
    assert_eq!(eof_doc.description, "EOF");
    assert_eq!(eof_doc.body, "");

    // Verify alwaysApply: false is respected when compiling .mdc
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();
    fs::write(root.join(".dotagents/rules/crlf.md"), raw).unwrap();
    let files = compile_targets(
        root,
        &["cursor".to_string()],
        &PathBuf::from("/home/u"),
        false,
    )
    .unwrap();
    let mdc = files
        .iter()
        .find(|f| f.rel_path == ".cursor/rules/crlf.mdc")
        .unwrap();
    assert!(mdc.content.contains("alwaysApply: false"));
}

#[test]
fn import_copilot_cursor_mdc_codex_and_merge_mcp() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    fs::create_dir_all(root.join(".github")).unwrap();
    fs::write(
        root.join(".github/copilot-instructions.md"),
        "- Use strict types.\n",
    )
    .unwrap();

    fs::create_dir_all(root.join(".cursor/rules")).unwrap();
    fs::write(
        root.join(".cursor/rules/rust.mdc"),
        "---\ndescription: Rust rules\nglobs: [\"*.rs\"]\nalwaysApply: false\n---\n\n- Run cargo clippy.\n",
    )
    .unwrap();

    fs::write(
        root.join(".mcp.json"),
        r#"{"mcpServers":{"claude_srv":{"command":"npx","args":["-y","c"]}}}"#,
    )
    .unwrap();

    fs::create_dir_all(root.join(".codex")).unwrap();
    fs::write(
        root.join(".codex/config.toml"),
        "[mcp_servers.codex_srv]\ncommand = \"uvx\"\nargs = [\"srv\"]\n\n[mcp_servers.codex_srv.env]\nTOKEN = \"abc\"\n",
    )
    .unwrap();

    let count = import_existing(root).unwrap();
    assert_eq!(count, 4);
    assert!(root.join(".dotagents/rules/imported-copilot.md").is_file());
    assert!(root
        .join(".dotagents/rules/imported-cursor-rust.md")
        .is_file());

    let merged_mcp = fs::read_to_string(root.join(".dotagents/mcp.json")).unwrap();
    assert!(merged_mcp.contains("claude_srv"));
    assert!(merged_mcp.contains("codex_srv"));
    assert!(merged_mcp.contains("TOKEN"));
}

#[cfg(unix)]
#[test]
fn write_generated_refuses_symlinks() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    let outside = root.join("outside.txt");
    fs::write(&outside, "do not touch").unwrap();
    symlink(&outside, root.join("CLAUDE.md")).unwrap();

    let files = compile_targets(
        root,
        &["claude".to_string()],
        &PathBuf::from("/home/u"),
        false,
    )
    .unwrap();
    let res = write_generated(root, &files, false);
    assert!(res.is_err());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "do not touch");
}

#[test]
fn smart_sync_preserves_modular_rules_and_code_blocks() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");
    let targets = vec!["all".to_string()];

    init_workspace(root).unwrap();
    fs::write(
        root.join(".dotagents/rules/security.md"),
        "---\ndescription: Security\ntargets: [\"*\"]\nglobs: [\"*\"]\n---\n\n- Never log API keys.\n",
    )
    .unwrap();

    let files = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files, targets_include(&targets, "cursor")).unwrap();

    thread::sleep(Duration::from_millis(50));
    fs::write(
        root.join("CLAUDE.md"),
        "- Never log API keys.\n- Always format with rustfmt:\n  - Check CI before push\n```sh\ncargo fmt --check\n```\n",
    )
    .unwrap();

    let outcome = smart_sync(root, &targets, &home, false, None).unwrap();
    assert_eq!(outcome.mode, "absorbed");

    let unified = fs::read_to_string(root.join(".dotagents/rules/unified.md")).unwrap();
    assert!(!unified.contains("Never log API keys."));
    assert!(unified.contains("cargo fmt --check"));
    assert!(unified.contains("Check CI before push"));
}

#[test]
fn prunes_orphaned_cursor_mdc_when_zero_rules() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");
    init_workspace(root).unwrap();

    let cursor_targets = vec!["cursor".to_string()];
    let files = compile_targets(root, &cursor_targets, &home, false).unwrap();
    write_generated(root, &files, targets_include(&cursor_targets, "cursor")).unwrap();
    assert!(root.join(".cursor/rules/general.mdc").is_file());

    // Remove all rules so cursor compiles to 0 files
    fs::remove_file(root.join(".dotagents/rules/general.md")).unwrap();
    let files_zero = compile_targets(root, &cursor_targets, &home, false).unwrap();
    assert!(files_zero.is_empty());

    // Without cursor active, orphaned .mdc is kept
    write_generated(root, &files_zero, false).unwrap();
    assert!(root.join(".cursor/rules/general.mdc").is_file());

    // With cursor active, orphaned .mdc is pruned even with 0 generated files
    write_generated(
        root,
        &files_zero,
        targets_include(&cursor_targets, "cursor"),
    )
    .unwrap();
    assert!(!root.join(".cursor/rules/general.mdc").exists());
}

#[test]
fn unify_preserves_existing_dotagents_mcp_and_backs_up_dotagents_files() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{"mcpServers":{"existing_only":{"command":"uvx","args":["existing-srv"]}}}"#,
    )
    .unwrap();
    fs::write(
        root.join(".mcp.json"),
        r#"{"mcpServers":{"new_from_claude":{"command":"npx","args":["-y","new-srv"]}}}"#,
    )
    .unwrap();
    fs::write(
        root.join("CLAUDE.md"),
        "- Always run cargo test before commit.\n",
    )
    .unwrap();

    let mut empty = Cursor::new(Vec::<u8>::new());
    let mut out = Vec::new();
    let summary = run_unify(root, true, &mut empty, &mut out).unwrap();

    let merged_mcp = fs::read_to_string(root.join(".dotagents/mcp.json")).unwrap();
    assert!(merged_mcp.contains("existing_only"));
    assert!(merged_mcp.contains("new_from_claude"));

    let backup = PathBuf::from(&summary.backup_dir);
    let backed_up_mcp = fs::read_to_string(backup.join(".dotagents/mcp.json")).unwrap();
    assert!(backed_up_mcp.contains("existing_only"));
    assert!(!backed_up_mcp.contains("new_from_claude"));
    assert!(backup.join(".dotagents/rules/general.md").is_file());
    assert!(!root.join(".dotagents/rules/general.md").exists());
}

#[test]
fn extract_rules_ignores_unclosed_horizontal_rule() {
    let md = "---\n- Always keep tests green.\n- Never commit secrets.\n";
    let rules = extract_rules_from_markdown(md, "claude", "CLAUDE.md");
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0].text, "Always keep tests green.");
    assert_eq!(rules[1].text, "Never commit secrets.");
}

fn run_cli(root: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_dotagents"))
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn sha256_matches_standard_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn git_exclude_adds_untracked_only_and_cleans_obsolete() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    // Initialize git repo and track CLAUDE.md
    let git_init = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["init"])
        .output()
        .unwrap();
    assert!(git_init.status.success());

    fs::write(root.join("CLAUDE.md"), "tracked").unwrap();
    std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["add", "CLAUDE.md"])
        .output()
        .unwrap();

    // Pre-existing user rule in .git/info/exclude must be preserved
    let exclude_path = root.join(".git/info/exclude");
    fs::write(&exclude_path, "*.log\n").unwrap();

    init_workspace(root).unwrap();
    fs::write(root.join(".dotagents/config.toml"), "git_exclude = true\n").unwrap();
    assert!(load_config(root).unwrap().git_exclude);

    let out = run_cli(root, &["generate", "--targets", "claude,codex"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let exclude = fs::read_to_string(&exclude_path).unwrap();
    assert!(exclude.contains("*.log"));
    assert!(exclude.contains("# dotagents:start"));
    assert!(exclude.contains(".dotagents/"));
    assert!(exclude.contains("AGENTS.md"));
    // CLAUDE.md is tracked by git, so it must NOT be added to .git/info/exclude
    assert!(!exclude.contains("CLAUDE.md"));

    // Updating exclude with fewer paths prunes obsolete entries (AGENTS.md)
    update_git_exclude(root, &["GEMINI.md".to_string()]).unwrap();
    let exclude2 = fs::read_to_string(&exclude_path).unwrap();
    assert!(!exclude2.contains("AGENTS.md"));
    assert!(exclude2.contains("GEMINI.md"));
}

#[test]
fn sync_and_prune_skills_respecting_targets_and_symlinks() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    let s1 = root.join(".dotagents/skills/my-skill/scripts");
    fs::create_dir_all(&s1).unwrap();
    fs::write(
        root.join(".dotagents/skills/my-skill/SKILL.md"),
        "---\ndescription: My skill\ntargets: [\"claude\", \"cursor\"]\n---\n\n# My Skill\n",
    )
    .unwrap();
    fs::write(s1.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();

    let s2 = root.join(".dotagents/skills/all-skill");
    fs::create_dir_all(&s2).unwrap();
    fs::write(s2.join("SKILL.md"), "# All Skill\n").unwrap();

    let targets = vec!["all".to_string()];
    let synced = sync_skills(root, &targets).unwrap();
    assert!(synced.contains(&".claude/skills/my-skill/SKILL.md".to_string()));
    assert!(synced.contains(&".claude/skills/my-skill/scripts/run.sh".to_string()));
    assert!(synced.contains(&".cursor/skills/my-skill/SKILL.md".to_string()));
    assert!(!root.join(".codex/skills/my-skill").exists());
    assert!(root.join(".codex/skills/all-skill/SKILL.md").is_file());
    assert!(root.join(".gemini/skills/all-skill/SKILL.md").is_file());
    assert!(root.join(".agents/skills/all-skill/SKILL.md").is_file());

    // Remove my-skill and subfile, verify pruning
    fs::remove_dir_all(root.join(".dotagents/skills/my-skill")).unwrap();
    sync_skills(root, &targets).unwrap();
    assert!(!root.join(".claude/skills/my-skill").exists());
    assert!(!root.join(".cursor/skills/my-skill").exists());
    assert!(root.join(".codex/skills/all-skill/SKILL.md").is_file());
}

#[cfg(unix)]
#[test]
fn sync_skills_refuses_symlinks() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::create_dir_all(root.join(".dotagents/skills/demo")).unwrap();
    fs::write(root.join(".dotagents/skills/demo/SKILL.md"), "# Demo\n").unwrap();

    fs::create_dir_all(root.join(".claude/skills/demo")).unwrap();
    let outside = root.join("outside.txt");
    fs::write(&outside, "secret").unwrap();
    symlink(&outside, root.join(".claude/skills/demo/SKILL.md")).unwrap();

    let err = sync_skills(root, &["claude".to_string()]).unwrap_err();
    assert!(err.contains("Refusing to overwrite symlink"));
}

#[test]
fn agent_vault_wraps_secret_env_and_preserves_plain_env() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"],
      "env": {
        "GITHUB_TOKEN": "secret://GITHUB_TOKEN",
        "LOG_LEVEL": "debug"
      }
    },
    "plain": {
      "command": "uvx",
      "args": ["mcp-server-git"]
    }
  }
}"#,
    )
    .unwrap();

    let home = PathBuf::from("/home/alice");
    let files = compile_targets(root, &["all".to_string()], &home, false).unwrap();

    let mcp = files.iter().find(|f| f.rel_path == ".mcp.json").unwrap();
    let val: serde_json::Value = serde_json::from_str(&mcp.content).unwrap();
    assert_eq!(val["mcpServers"]["github"]["command"], "agent-vault");
    assert_eq!(
        val["mcpServers"]["github"]["args"],
        serde_json::json!([
            "run",
            "--env",
            "GITHUB_TOKEN=secret://GITHUB_TOKEN",
            "--",
            "npx",
            "-y",
            "@modelcontextprotocol/server-github"
        ])
    );
    assert_eq!(val["mcpServers"]["github"]["env"]["LOG_LEVEL"], "debug");
    assert!(val["mcpServers"]["github"]["env"]["GITHUB_TOKEN"].is_null());
    // Without vault_wrap, plain server stays unwrapped
    assert_eq!(val["mcpServers"]["plain"]["command"], "uvx");

    let codex = files
        .iter()
        .find(|f| f.rel_path == ".codex/config.toml")
        .unwrap();
    assert!(codex.content.contains("command = \"agent-vault\""));
    assert!(codex.content.contains("GITHUB_TOKEN=secret://GITHUB_TOKEN"));

    // With vault_wrap = true in config.toml, even plain server is wrapped
    fs::write(root.join(".dotagents/config.toml"), "vault_wrap = true\n").unwrap();
    let files_wrapped = compile_targets(root, &["claude".to_string()], &home, false).unwrap();
    let mcp_w = files_wrapped
        .iter()
        .find(|f| f.rel_path == ".mcp.json")
        .unwrap();
    let val_w: serde_json::Value = serde_json::from_str(&mcp_w.content).unwrap();
    assert_eq!(val_w["mcpServers"]["plain"]["command"], "agent-vault");
}

#[test]
fn check_and_lint_reject_literal_secrets_but_allow_references() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    // References are allowed
    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{"mcpServers":{"ok":{"command":"npx","args":["srv"],"env":{"A":"secret://MY_KEY","B":"${ENV_VAR}"}}}}"#,
    )
    .unwrap();
    assert!(find_literal_secrets(root).unwrap().is_empty());

    // Literal secret in env or headers must be flagged
    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{
  "mcpServers": {
    "bad_env": {
      "command": "npx",
      "args": ["srv"],
      "env": { "OPENAI_API_KEY": "sk-proj-1234567890" }
    },
    "bad_hdr": {
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer ghp_abcdef123456" }
    }
  }
}"#,
    )
    .unwrap();

    let findings = find_literal_secrets(root).unwrap();
    assert_eq!(findings.len(), 2);

    // generate must also fail and block writing .mcp.json when literal secrets are present
    let gen_first = run_cli(root, &["generate"]);
    assert!(!gen_first.status.success());
    let gen_stderr = String::from_utf8_lossy(&gen_first.stderr);
    assert!(gen_stderr.contains("sk-"));
    assert!(gen_stderr.contains("ghp_"));
    assert!(!root.join(".mcp.json").exists());

    let check_out = run_cli(root, &["generate", "--check"]);
    assert!(!check_out.status.success());
    let stderr = String::from_utf8_lossy(&check_out.stderr);
    assert!(stderr.contains("sk-"));
    assert!(stderr.contains("ghp_"));

    let lint_out = run_cli(root, &["lint"]);
    assert!(!lint_out.status.success());
}

#[test]
fn smart_sync_uses_sha256_state_and_ignores_mtime_only_changes() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");
    let targets = vec!["all".to_string()];

    init_workspace(root).unwrap();
    let files = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files, targets_include(&targets, "cursor")).unwrap();
    assert!(root.join(".dotagents/.state.json").is_file());

    // Simulate git pull updating .dotagents/rules/general.md
    fs::write(
        root.join(".dotagents/rules/general.md"),
        "---\ndescription: Updated via git pull\ntargets: [\"*\"]\nglobs: [\"*\"]\n---\n\n- New rule from upstream.\n",
    )
    .unwrap();

    // Simulate git checkout touching CLAUDE.md mtime without changing its generated content
    thread::sleep(Duration::from_millis(50));
    let old_claude = fs::read_to_string(root.join("CLAUDE.md")).unwrap();
    fs::write(root.join("CLAUDE.md"), old_claude).unwrap();

    // smart_sync must NOT absorb old CLAUDE.md; it must forward-sync the upstream rule!
    let outcome = smart_sync(root, &targets, &home, false, None).unwrap();
    assert_eq!(outcome.mode, "forward");
    let new_claude = fs::read_to_string(root.join("CLAUDE.md")).unwrap();
    assert!(new_claude.contains("New rule from upstream."));
}

#[test]
fn clean_removes_generated_files_state_and_git_exclude() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["init"])
        .output()
        .unwrap();

    let gen_out = run_cli(root, &["init", "--git-exclude"]);
    assert!(gen_out.status.success());
    let gen2 = run_cli(root, &["generate"]);
    assert!(gen2.status.success());

    assert!(root.join("CLAUDE.md").is_file());
    assert!(root.join(".dotagents/.state.json").is_file());
    let exclude_before = fs::read_to_string(root.join(".git/info/exclude")).unwrap();
    assert!(exclude_before.contains("# dotagents:start"));

    let clean_out = run_cli(root, &["clean"]);
    assert!(clean_out.status.success());

    assert!(!root.join("CLAUDE.md").exists());
    assert!(!root.join("AGENTS.md").exists());
    assert!(!root.join(".dotagents/.state.json").exists());
    let exclude_after = fs::read_to_string(root.join(".git/info/exclude")).unwrap();
    assert!(!exclude_after.contains("# dotagents:start"));
    // .dotagents/rules is preserved
    assert!(root.join(".dotagents/rules/general.md").is_file());
    assert_eq!(clean_generated(root).unwrap(), 0);
}

#[test]
fn lint_reports_token_budget_and_generate_warns() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::write(root.join(".dotagents/config.toml"), "warn_tokens = 10\n").unwrap();
    fs::write(
        root.join(".dotagents/rules/general.md"),
        "---\ndescription: Long rule\ntargets: [\"*\"]\n---\n\n- This rule has enough words to easily exceed ten estimated tokens.\n",
    )
    .unwrap();

    assert!(estimate_tokens("hello world!") > 0);
    let report = lint_workspace(
        root,
        &["claude".to_string()],
        &PathBuf::from("/home/u"),
        false,
    )
    .unwrap();
    assert_eq!(report.warn_tokens, 10);
    assert!(report.rule_tokens[0].1 > 10);
    assert!(report.file_tokens[0].1 > 10);
    assert!(report.secret_findings.is_empty());

    let out = run_cli(root, &["generate", "--targets", "claude"]);
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("exceeds warn_tokens=10"));
}

#[test]
fn clean_rejects_path_traversal_in_state() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    let outside = root.parent().unwrap().join("outside_victim.txt");
    fs::write(&outside, "keep me").unwrap();

    fs::write(
        root.join(".dotagents/.state.json"),
        r#"{"files":{"../outside_victim.txt":"deadbeef"}}"#,
    )
    .unwrap();

    let err = clean_generated(root).unwrap_err();
    assert!(err.contains("Invalid path segment"));
    assert!(outside.is_file());
    let _ = fs::remove_file(&outside);
}

#[test]
fn write_generated_rejects_parent_symlink() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        init_workspace(root).unwrap();

        let outside_dir = TempDir::new().unwrap();
        symlink(outside_dir.path(), root.join(".cursor")).unwrap();

        let files = compile_targets(
            root,
            &["cursor".to_string()],
            &PathBuf::from("/home/u"),
            false,
        )
        .unwrap();
        let err = write_generated(root, &files, true).unwrap_err();
        assert!(err.contains("Refusing to overwrite symlink"));
    }
}

#[test]
fn find_literal_secrets_detects_args_url_and_mixed_placeholders() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{
  "mcpServers": {
    "mixed_env": {
      "command": "npx",
      "args": ["srv", "--token=glpat-secret123"],
      "env": { "KEY": "${DUMMY} sk-ant-real-secret" }
    },
    "bad_url": {
      "url": "https://user:gho_secret456@example.com/mcp"
    }
  }
}"#,
    )
    .unwrap();

    let findings = find_literal_secrets(root).unwrap();
    assert_eq!(findings.len(), 3);
    assert!(findings
        .iter()
        .any(|f| f.contains("args[1]") && f.contains("glpat-")));
    assert!(findings
        .iter()
        .any(|f| f.contains("env 'KEY'") && f.contains("sk-ant-")));
    assert!(findings
        .iter()
        .any(|f| f.contains("url") && f.contains("gho_")));
}

#[test]
fn clean_preserves_other_keys_in_codex_config_toml() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::create_dir_all(root.join(".codex")).unwrap();
    fs::write(root.join(".codex/config.toml"), "model = \"gpt-5\"\n").unwrap();
    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{"mcpServers":{"demo":{"command":"npx","args":["-y","demo"]}}}"#,
    )
    .unwrap();

    let files = compile_targets(
        root,
        &["codex".to_string()],
        &PathBuf::from("/home/u"),
        false,
    )
    .unwrap();
    write_generated(root, &files, false).unwrap();

    let before = fs::read_to_string(root.join(".codex/config.toml")).unwrap();
    assert!(before.contains("model = \"gpt-5\""));
    assert!(before.contains("[mcp_servers.demo]"));

    clean_generated(root).unwrap();

    let after = fs::read_to_string(root.join(".codex/config.toml")).unwrap();
    assert!(after.contains("model = \"gpt-5\""));
    assert!(!after.contains("mcp_servers"));
}

#[test]
fn smart_sync_reports_change_when_pruning_deleted_skill() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    let skill_dir = root.join(".dotagents/skills/temp-skill");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\ntargets: [\"claude\"]\n---\nHello\n",
    )
    .unwrap();

    let targets = vec!["claude".to_string()];
    let home = PathBuf::from("/home/u");
    let first = smart_sync(root, &targets, &home, false, None).unwrap();
    assert_eq!(first.mode, "forward");
    assert!(root.join(".claude/skills/temp-skill/SKILL.md").is_file());

    let second = smart_sync(root, &targets, &home, false, None).unwrap();
    assert_eq!(second.mode, "up-to-date");
    assert_eq!(second.files_written, 0);

    // Delete the skill from .dotagents/skills/
    fs::remove_dir_all(&skill_dir).unwrap();

    let third = smart_sync(root, &targets, &home, false, None).unwrap();
    assert_eq!(third.mode, "forward");
    assert!(third.files_written > 0);
    assert!(!root.join(".claude/skills/temp-skill").exists());
}

#[test]
fn agent_vault_path_detection_and_remote_secret_error() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{
  "mcpServers": {
    "already_wrapped": {
      "command": "/usr/local/bin/agent-vault",
      "args": ["run", "--", "npx", "srv"],
      "env": { "TOKEN": "secret://TOK" }
    },
    "arg_secret": {
      "command": "npx",
      "args": ["--token", "secret://ARG_TOK"]
    }
  }
}"#,
    )
    .unwrap();

    let files = compile_targets(
        root,
        &["claude".to_string()],
        &PathBuf::from("/home/u"),
        false,
    )
    .unwrap();
    let mcp = files.iter().find(|f| f.rel_path == ".mcp.json").unwrap();
    let val: serde_json::Value = serde_json::from_str(&mcp.content).unwrap();
    assert_eq!(
        val["mcpServers"]["already_wrapped"]["command"],
        "/usr/local/bin/agent-vault"
    );
    assert_eq!(val["mcpServers"]["arg_secret"]["command"], "agent-vault");

    // Remote MCP with secret:// and vault_wrap = true must error
    fs::write(root.join(".dotagents/config.toml"), "vault_wrap = true\n").unwrap();
    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{
  "mcpServers": {
    "remote": {
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer secret://REMOTE_TOK" }
    }
  }
}"#,
    )
    .unwrap();

    let err = compile_targets(
        root,
        &["claude".to_string()],
        &PathBuf::from("/home/u"),
        false,
    )
    .unwrap_err();
    assert!(err.contains("cannot be wrapped with agent-vault"));
}

#[test]
fn git_exclude_preserves_other_targets_on_subset_generate_and_init() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let git_init = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["init"])
        .output()
        .unwrap();
    assert!(git_init.status.success());

    assert!(run_cli(root, &["init", "--git-exclude"]).status.success());
    assert!(run_cli(root, &["generate", "--targets", "all"])
        .status
        .success());
    assert!(
        run_cli(root, &["generate", "--targets", "claude", "--git-exclude"])
            .status
            .success()
    );
    assert!(run_cli(root, &["init", "--git-exclude"]).status.success());

    let exclude = fs::read_to_string(root.join(".git/info/exclude")).unwrap();
    assert!(exclude.contains("CLAUDE.md"));
    assert!(exclude.contains("AGENTS.md"));
    assert!(exclude.contains("GEMINI.md"));
}

#[cfg(unix)]
#[test]
fn write_generated_rejects_cursor_rules_symlink_when_zero_cursor_rules() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let outside = TempDir::new().unwrap();
    fs::write(outside.path().join("keep.mdc"), "do not delete").unwrap();

    fs::create_dir_all(root.join(".cursor")).unwrap();
    symlink(outside.path(), root.join(".cursor/rules")).unwrap();

    let err = write_generated(root, &[], true).unwrap_err();
    assert!(err.contains("symlink"));
    assert!(outside.path().join("keep.mdc").is_file());
}

#[test]
fn remote_mcp_with_secret_in_url_or_headers_errors_without_vault() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{
  "mcpServers": {
    "remote_url": {
      "url": "https://example.com/mcp?token=secret://URL_TOK"
    }
  }
}"#,
    )
    .unwrap();

    let err_url = compile_targets_with_options(
        root,
        &["claude".to_string()],
        &PathBuf::from("/home/u"),
        false,
        false,
    )
    .unwrap_err();
    assert!(err_url.contains("cannot be wrapped with agent-vault"));

    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{
  "mcpServers": {
    "remote_hdr": {
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer secret://HDR_TOK" }
    }
  }
}"#,
    )
    .unwrap();

    let err_hdr = compile_targets_with_options(
        root,
        &["claude".to_string()],
        &PathBuf::from("/home/u"),
        false,
        false,
    )
    .unwrap_err();
    assert!(err_hdr.contains("cannot be wrapped with agent-vault"));
}

#[test]
fn sync_blocks_literal_secret_in_mcp_json() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{
  "mcpServers": {
    "bad": {
      "command": "npx",
      "args": ["srv"],
      "env": { "TOKEN": "ghp_1234567890abcdef" }
    }
  }
}"#,
    )
    .unwrap();

    let sync_out = run_cli(root, &["sync"]);
    assert!(!sync_out.status.success());
    let stderr = String::from_utf8_lossy(&sync_out.stderr);
    assert!(stderr.contains("ghp_"));
    assert!(!root.join(".mcp.json").exists());
}

#[cfg(unix)]
#[test]
fn load_rules_rejects_symlink_rule_file() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    let outside = TempDir::new().unwrap();
    let secret_file = outside.path().join("outside.md");
    fs::write(&secret_file, "- Outside rule").unwrap();
    symlink(&secret_file, root.join(".dotagents/rules/foo.md")).unwrap();

    let err = compiler::load_rules(root).unwrap_err();
    assert!(err.contains("symlink"));
}

#[test]
fn smart_sync_does_not_promote_agent_scoped_rules_to_unified() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");
    let targets = vec!["all".to_string()];
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents/rules/agent-claude.md"),
        "---\ndescription: Claude only\ntargets: [\"claude\"]\nglobs: [\"*\"]\n---\n\n- Use Claude specific tool.\n",
    )
    .unwrap();

    let initial = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &initial, true).unwrap();

    // Edit CLAUDE.md with a new rule while keeping the agent-claude.md rule
    std::thread::sleep(std::time::Duration::from_millis(25));
    let claude_path = root.join("CLAUDE.md");
    let mut claude_content = fs::read_to_string(&claude_path).unwrap();
    claude_content.push_str("\n- New shared guideline from Claude.\n");
    fs::write(&claude_path, claude_content).unwrap();

    let outcome = smart_sync(root, &targets, &home, false, None).unwrap();
    assert_eq!(outcome.mode, "absorbed");

    let unified = fs::read_to_string(root.join(".dotagents/rules/unified.md")).unwrap();
    assert!(unified.contains("New shared guideline from Claude."));
    assert!(!unified.contains("Use Claude specific tool."));

    let agents_md = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(!agents_md.contains("Use Claude specific tool."));
}

#[test]
fn frontmatter_description_with_colon_is_quoted_and_roundtrips() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");

    fs::create_dir_all(root.join(".cursor/rules")).unwrap();
    fs::write(
        root.join(".cursor/rules/api.mdc"),
        "---\ndescription: \"API: v2 guidelines\"\nglobs: *.rs\nalwaysApply: false\n---\n\n- Validate inputs.\n",
    )
    .unwrap();

    let imported = import_existing(root).unwrap();
    assert_eq!(imported, 1);

    let imported_md =
        fs::read_to_string(root.join(".dotagents/rules/imported-cursor-api.md")).unwrap();
    assert!(imported_md.contains("description: \"API: v2 guidelines\""));

    let files = compile_targets(root, &["cursor".to_string()], &home, false).unwrap();
    let mdc = files
        .iter()
        .find(|f| f.rel_path == ".cursor/rules/imported-cursor-api.mdc")
        .unwrap();
    assert!(mdc.content.contains("description: \"API: v2 guidelines\""));
    let parsed = parse_frontmatter(&mdc.content, "api");
    assert_eq!(parsed.description, "API: v2 guidelines");
}

#[test]
fn windows_mcp_wrapping_handles_cmd_suffix_and_case_insensitivity() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    fs::write(
        root.join(".dotagents/mcp.json"),
        r#"{
  "mcpServers": {
    "upper": { "command": "NPX", "args": ["-y", "pkg1"] },
    "cmd_ext": { "command": "npx.cmd", "args": ["-y", "pkg2"] }
  }
}"#,
    )
    .unwrap();

    let files = compile_targets(
        root,
        &["claude".to_string()],
        &PathBuf::from("C:\\Users\\u"),
        true,
    )
    .unwrap();
    let mcp = files.iter().find(|f| f.rel_path == ".mcp.json").unwrap();
    let val: serde_json::Value = serde_json::from_str(&mcp.content).unwrap();
    assert_eq!(val["mcpServers"]["upper"]["command"], "cmd");
    assert_eq!(val["mcpServers"]["upper"]["args"][0], "/c");
    assert_eq!(val["mcpServers"]["upper"]["args"][1], "NPX");
    assert_eq!(val["mcpServers"]["cmd_ext"]["command"], "cmd");
    assert_eq!(val["mcpServers"]["cmd_ext"]["args"][0], "/c");
    assert_eq!(val["mcpServers"]["cmd_ext"]["args"][1], "npx.cmd");
}

#[test]
fn unify_blocks_literal_secrets_before_replicating_to_targets() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    fs::write(
        root.join(".mcp.json"),
        r#"{"mcpServers":{"bad":{"command":"npx","args":["srv"],"env":{"OPENAI_API_KEY":"sk-proj-1234567890"}}}}"#,
    )
    .unwrap();

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dotagents"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "unify",
            "--auto",
            "--targets",
            "claude,cursor",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("sk-"));
    assert!(!root.join(".cursor/mcp.json").exists());
}

#[cfg(unix)]
#[test]
fn init_git_exclude_rejects_dangling_symlink_config_toml() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new().unwrap();
    let root = dir.path();
    init_workspace(root).unwrap();

    let outside = root.join("outside.toml");
    symlink(&outside, root.join(".dotagents/config.toml")).unwrap();

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dotagents"))
        .args(["--root", root.to_str().unwrap(), "init", "--git-exclude"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("symlink"));
    assert!(!outside.exists());
}

#[cfg(unix)]
#[test]
fn import_existing_rejects_symlink_in_claude_md() {
    use std::os::unix::fs::symlink;

    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let secret = dir.path().join("outside.md");
    fs::write(&secret, "secret instructions").unwrap();
    symlink(&secret, root.join("CLAUDE.md")).unwrap();

    let err = import_existing(root).unwrap_err();
    assert!(err.contains("symlink"));
}

#[test]
fn sync_updates_git_exclude_when_up_to_date_and_config_enabled() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    let git_init = std::process::Command::new("git")
        .arg("init")
        .current_dir(root)
        .output()
        .unwrap();
    assert!(git_init.status.success());

    init_workspace(root).unwrap();
    fs::write(root.join(".dotagents/config.toml"), "git_exclude = true\n").unwrap();

    let gen_out = std::process::Command::new(env!("CARGO_BIN_EXE_dotagents"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "generate",
            "--targets",
            "claude",
        ])
        .output()
        .unwrap();
    assert!(gen_out.status.success());

    let exclude_path = root.join(".git/info/exclude");
    fs::write(&exclude_path, "").unwrap();

    let sync_out = std::process::Command::new(env!("CARGO_BIN_EXE_dotagents"))
        .args([
            "--root",
            root.to_str().unwrap(),
            "sync",
            "--targets",
            "claude",
        ])
        .output()
        .unwrap();
    assert!(sync_out.status.success());
    let stdout = String::from_utf8_lossy(&sync_out.stdout);
    assert!(stdout.contains("already in sync"));

    let exclude_content = fs::read_to_string(&exclude_path).unwrap();
    assert!(exclude_content.contains("CLAUDE.md"));
}

#[test]
fn frontmatter_description_with_quotes_roundtrips_idempotently() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");

    fs::create_dir_all(root.join(".cursor/rules")).unwrap();
    fs::write(
        root.join(".cursor/rules/quotes.mdc"),
        "---\ndescription: \"API \\\"v2\\\" \\\\ core\"\nglobs: *.rs\nalwaysApply: false\n---\n\n- Keep stable.\n",
    )
    .unwrap();

    import_existing(root).unwrap();
    let imported_md =
        fs::read_to_string(root.join(".dotagents/rules/imported-cursor-quotes.md")).unwrap();
    assert!(imported_md.contains("description: \"API \\\"v2\\\" \\\\ core\""));

    let files = compile_targets(root, &["cursor".to_string()], &home, false).unwrap();
    let mdc = files
        .iter()
        .find(|f| f.rel_path == ".cursor/rules/imported-cursor-quotes.mdc")
        .unwrap();
    assert!(mdc
        .content
        .contains("description: \"API \\\"v2\\\" \\\\ core\""));

    let parsed = parse_frontmatter(&mdc.content, "quotes");
    assert_eq!(parsed.description, "API \"v2\" \\ core");
}

#[test]
fn concise_mode_generates_brief_rule_across_all_targets_and_lint() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");
    init_workspace(root).unwrap();
    fs::write(root.join(".dotagents/config.toml"), "concise = true\n").unwrap();

    let targets: Vec<String> = ALL_TARGETS.iter().map(|s| (*s).to_string()).collect();
    let files = compile_targets(root, &targets, &home, false).unwrap();

    let expected_rule = "Be maximally concise to save tokens";
    for rel in [
        "CLAUDE.md",
        "AGENTS.md",
        "GEMINI.md",
        ".github/copilot-instructions.md",
        ".cursor/rules/concise.mdc",
    ] {
        let gf = files.iter().find(|f| f.rel_path == rel).unwrap();
        assert!(gf.content.contains(expected_rule), "missing in {}", rel);
    }

    let report = compiler::lint_workspace(root, &targets, &home, false).unwrap();
    assert!(report
        .rule_tokens
        .iter()
        .any(|(name, tok)| name == "concise" && *tok > 0));

    // User-defined concise.md takes precedence over synthetic concise rule
    fs::write(
        root.join(".dotagents/rules/concise.md"),
        "---\ndescription: Custom concise\ntargets: [\"*\"]\n---\n\n- Custom brief output.\n",
    )
    .unwrap();
    let files_custom = compile_targets(root, &["claude".to_string()], &home, false).unwrap();
    let claude = files_custom
        .iter()
        .find(|f| f.rel_path == "CLAUDE.md")
        .unwrap();
    assert!(claude.content.contains("Custom brief output."));
    assert!(!claude.content.contains(expected_rule));
}

#[test]
fn model_routing_generates_scoped_rules_claude_agents_and_codex_profiles() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");
    init_workspace(root).unwrap();
    fs::write(
        root.join(".dotagents/config.toml"),
        "model_routing = true\n",
    )
    .unwrap();

    // Pre-existing .codex/config.toml with user keys and custom fast profile
    fs::create_dir_all(root.join(".codex")).unwrap();
    fs::write(
        root.join(".codex/config.toml"),
        "model = \"gpt-5\"\n\n[profiles.fast]\nmodel_reasoning_effort = \"minimal\"\n\n[profiles.custom]\nmodel_reasoning_effort = \"low\"\n",
    )
    .unwrap();

    // Custom agent in .dotagents/agents/ should compile and override default if same name
    fs::create_dir_all(root.join(".dotagents/agents")).unwrap();
    fs::write(
        root.join(".dotagents/agents/reviewer.md"),
        "---\nname: reviewer\ndescription: Custom reviewer\nmodel: sonnet\n---\n\nReview carefully.\n",
    )
    .unwrap();

    let targets: Vec<String> = ALL_TARGETS.iter().map(|s| (*s).to_string()).collect();
    let files = compile_targets(root, &targets, &home, false).unwrap();

    let claude_md = files.iter().find(|f| f.rel_path == "CLAUDE.md").unwrap();
    assert!(claude_md.content.contains("haiku (explorer)"));
    assert!(!claude_md.content.contains("flash_lite"));
    assert!(!claude_md.content.contains("Codex profiles"));

    let gemini_md = files.iter().find(|f| f.rel_path == "GEMINI.md").unwrap();
    assert!(gemini_md.content.contains("flash_lite"));
    assert!(!gemini_md.content.contains("haiku (explorer)"));

    let agents_md = files.iter().find(|f| f.rel_path == "AGENTS.md").unwrap();
    assert!(agents_md.content.contains("Codex profiles"));
    assert!(!agents_md.content.contains("haiku (explorer)"));

    let cursor_routing = files
        .iter()
        .find(|f| f.rel_path == ".cursor/rules/model-routing-cursor.mdc")
        .unwrap();
    assert!(cursor_routing.content.contains("fast/light models"));
    assert!(!files
        .iter()
        .any(|f| f.rel_path.starts_with(".cursor/rules/model-routing-claude")));

    // .claude/agents/*.md
    let explorer = files
        .iter()
        .find(|f| f.rel_path == ".claude/agents/explorer.md")
        .unwrap();
    assert!(explorer.content.contains("model: haiku"));
    assert!(explorer.content.contains("tools: Read, Grep, Glob, Bash"));

    let builder = files
        .iter()
        .find(|f| f.rel_path == ".claude/agents/builder.md")
        .unwrap();
    assert!(builder.content.contains("model: sonnet"));

    let architect = files
        .iter()
        .find(|f| f.rel_path == ".claude/agents/architect.md")
        .unwrap();
    assert!(architect.content.contains("model: opus"));

    let reviewer = files
        .iter()
        .find(|f| f.rel_path == ".claude/agents/reviewer.md")
        .unwrap();
    assert!(reviewer.content.contains("Custom reviewer"));

    // .codex/config.toml generated even with empty mcpServers, preserving user keys & fast profile
    let codex_toml = files
        .iter()
        .find(|f| f.rel_path == ".codex/config.toml")
        .unwrap();
    let parsed: toml::Value = toml::from_str(&codex_toml.content).unwrap();
    assert_eq!(parsed["model"].as_str(), Some("gpt-5"));
    assert_eq!(
        parsed["profiles"]["fast"]["model_reasoning_effort"].as_str(),
        Some("minimal")
    );
    assert_eq!(
        parsed["profiles"]["balanced"]["model_reasoning_effort"].as_str(),
        Some("medium")
    );
    assert_eq!(
        parsed["profiles"]["deep"]["model_reasoning_effort"].as_str(),
        Some("high")
    );
    assert_eq!(
        parsed["profiles"]["custom"]["model_reasoning_effort"].as_str(),
        Some("low")
    );
}

#[test]
fn prunes_orphaned_claude_agents_and_cleans_codex_profiles() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");
    init_workspace(root).unwrap();
    fs::write(
        root.join(".dotagents/config.toml"),
        "model_routing = true\n",
    )
    .unwrap();

    let targets = vec!["claude".to_string(), "codex".to_string()];
    let files = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files, false).unwrap();
    assert!(root.join(".claude/agents/explorer.md").is_file());
    assert!(root.join(".claude/agents/builder.md").is_file());
    assert!(root.join(".claude/agents/architect.md").is_file());
    assert!(root.join(".codex/config.toml").is_file());

    // Disabling model_routing prunes orphaned .claude/agents/*.md
    fs::write(
        root.join(".dotagents/config.toml"),
        "model_routing = false\n",
    )
    .unwrap();
    let files_off = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files_off, false).unwrap();
    assert!(!root.join(".claude/agents/explorer.md").exists());
    assert!(!root.join(".claude/agents/builder.md").exists());
    assert!(!root.join(".claude/agents/architect.md").exists());

    // Re-enable and write again, then clean_generated removes .codex/config.toml completely when empty
    fs::write(
        root.join(".dotagents/config.toml"),
        "model_routing = true\n",
    )
    .unwrap();
    let files_on = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files_on, false).unwrap();
    assert!(root.join(".codex/config.toml").is_file());

    clean_generated(root).unwrap();
    assert!(!root.join(".codex/config.toml").exists());
    assert!(!root.join(".claude/agents/explorer.md").exists());
}

#[test]
fn cli_init_sets_concise_and_model_routing_and_generate_overrides() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dotagents"))
        .args(["--root", root.to_str().unwrap(), "init"])
        .output()
        .unwrap();
    assert!(out.status.success());

    let cfg = fs::read_to_string(root.join(".dotagents/config.toml")).unwrap();
    assert!(cfg.contains("concise = true"));
    assert!(cfg.contains("model_routing = true"));

    // Test --no-concise --no-model-routing and generate overrides in a fresh dir
    let dir2 = TempDir::new().unwrap();
    let root2 = dir2.path();
    let out2 = std::process::Command::new(env!("CARGO_BIN_EXE_dotagents"))
        .args([
            "--root",
            root2.to_str().unwrap(),
            "init",
            "--no-concise",
            "--no-model-routing",
        ])
        .output()
        .unwrap();
    assert!(out2.status.success());

    let cfg2 = fs::read_to_string(root2.join(".dotagents/config.toml")).unwrap();
    assert!(cfg2.contains("concise = false"));
    assert!(cfg2.contains("model_routing = false"));

    let gen_out = std::process::Command::new(env!("CARGO_BIN_EXE_dotagents"))
        .args([
            "--root",
            root2.to_str().unwrap(),
            "generate",
            "--targets",
            "claude,codex",
            "--concise",
            "--model-routing",
        ])
        .output()
        .unwrap();
    assert!(gen_out.status.success());

    let claude_md = fs::read_to_string(root2.join("CLAUDE.md")).unwrap();
    assert!(claude_md.contains("Be maximally concise to save tokens"));
    assert!(claude_md.contains("haiku (explorer)"));
    assert!(root2.join(".claude/agents/explorer.md").is_file());
    assert!(root2.join(".codex/config.toml").is_file());
}

#[test]
fn preserves_existing_unmanaged_claude_agents_when_pruning() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = PathBuf::from("/home/u");
    init_workspace(root).unwrap();
    fs::write(
        root.join(".dotagents/config.toml"),
        "model_routing = true\n",
    )
    .unwrap();

    fs::create_dir_all(root.join(".claude/agents")).unwrap();
    fs::write(
        root.join(".claude/agents/repo-custom.md"),
        "---\nname: repo-custom\ndescription: Custom repo agent\n---\n\nKeep me.\n",
    )
    .unwrap();

    let targets = vec!["claude".to_string()];
    let files = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files, false).unwrap();

    assert!(root.join(".claude/agents/repo-custom.md").is_file());
    assert!(root.join(".claude/agents/explorer.md").is_file());

    // Disable model_routing: explorer.md should be pruned, repo-custom.md must remain
    fs::write(
        root.join(".dotagents/config.toml"),
        "model_routing = false\n",
    )
    .unwrap();
    let files2 = compile_targets(root, &targets, &home, false).unwrap();
    write_generated(root, &files2, false).unwrap();

    assert!(root.join(".claude/agents/repo-custom.md").is_file());
    assert!(!root.join(".claude/agents/explorer.md").exists());
}
