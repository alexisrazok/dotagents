# Changelog

## [0.2.0] - 2026-12-04

### Added
- `.dotagents/config.toml` (`git_exclude`, `vault_wrap`, `warn_tokens`) and `--git-exclude` to manage `.git/info/exclude` without touching `.gitignore` or tracked files.
- Full `.dotagents/skills/<name>/` synchronization and orphan pruning across Claude, Agents, Codex, Gemini, and Cursor targets.
- `agent-vault` wrapping for `secret://` MCP entries and literal credential detection (`generate`, `sync`, `unify`, and `lint`).
- SHA-256 state tracking (`.dotagents/.state.json`) for reliable `smart_sync`, `dotagents clean`, and `dotagents lint` token budgets.

### Fixed
- Non-destructive `.codex/config.toml` updates preserving existing Codex settings and `env`, plus remote MCP (`url`, `headers`, `type`) support.
- Symlink protection across parent directories, rules, skills, imports, and orphan pruning, plus `join_rel` path-traversal validation.
- Real `--from` priority in `sync`, modular `agent-*.md` preservation, versioned backups, quoted YAML frontmatter roundtrips, and `--targets` validation.

## [0.1.0] - 2026-11-27

### Added
- Initial Rust release of `dotagents`.
- Interactive `dotagents unify` reconciliation wizard with automatic `.dotagents/backup/` before modifying existing agent configs, rule deduplication, conflict resolution, and MCP merging.
- Multi-agent compiler (`dotagents generate`) for Claude Code, Codex, Antigravity/Gemini, Cursor, and GitHub Copilot.
- Cross-OS `{{HOME}}` and Windows `cmd /c` MCP command wrapping, plus `--dry-run` and CI `--check` drift guard.
- `skill/SKILL.md` for AI agent integration.
