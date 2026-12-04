#[path = "../src/compiler.rs"]
mod compiler;
#[path = "../src/sync.rs"]
mod sync;
#[path = "../src/unify.rs"]
mod unify;

use compiler::{
    check_drift, compile_targets, import_existing, init_workspace, parse_frontmatter,
    sanitize_rule_name, targets_include, validate_targets, write_generated, ALL_TARGETS,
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
    let files = compile_targets(root, &["cursor".to_string()], &PathBuf::from("/home/u"), false).unwrap();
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
    assert!(root.join(".dotagents/rules/imported-cursor-rust.md").is_file());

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

    let files = compile_targets(root, &["claude".to_string()], &PathBuf::from("/home/u"), false).unwrap();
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
    write_generated(root, &files_zero, targets_include(&cursor_targets, "cursor")).unwrap();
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
    fs::write(root.join("CLAUDE.md"), "- Always run cargo test before commit.\n").unwrap();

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
