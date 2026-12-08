mod compiler;
mod sync;
mod unify;

use clap::{Parser, Subcommand};
use compiler::{
    check_drift, check_skills_drift, clean_generated, compile_skills, compile_targets,
    compile_targets_with_compile_options, ensure_no_literal_secrets, estimate_tokens,
    find_literal_secrets, import_existing, init_workspace, lint_workspace, load_config, load_state,
    reject_path_symlinks, save_state, sync_skills_with_state, targets_include, update_git_exclude,
    validate_targets, write_generated_with_state, CompileOptions, DotagentsState, ALL_TARGETS,
};
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use sync::smart_sync_with_state;
use unify::run_unify;

#[derive(Parser, Debug)]
#[command(
    name = "dotagents",
    version,
    about = "Universal compiler and syncer for AI coding agent rules and MCP configs."
)]
struct Cli {
    #[arg(long, default_value = ".")]
    root: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Initialize .dotagents/ directory with starter rules and mcp.json
    Init {
        #[arg(long)]
        git_exclude: bool,
        #[arg(long)]
        no_concise: bool,
        #[arg(long)]
        no_model_routing: bool,
    },
    /// Import existing CLAUDE.md, AGENTS.md, GEMINI.md, .cursorrules, and .mcp.json
    Import,
    /// Interactive wizard to merge, deduplicate, and resolve conflicts across existing agent configs
    Unify {
        #[arg(long, default_value = "all")]
        targets: String,
        #[arg(long)]
        auto: bool,
    },
    /// Compile .dotagents/ into native files for each target agent
    Generate {
        #[arg(long, default_value = "all")]
        targets: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        check: bool,
        #[arg(long)]
        git_exclude: bool,
        #[arg(long)]
        vault: bool,
        #[arg(long)]
        concise: bool,
        #[arg(long)]
        model_routing: bool,
    },
    /// Smart sync: absorbs newer direct edits (e.g. CLAUDE.md) or regenerates from .dotagents/
    Sync {
        #[arg(long, default_value = "all")]
        targets: String,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        git_exclude: bool,
        #[arg(long)]
        vault: bool,
    },
    /// Lint .dotagents/ rules (token budget) and mcp.json (literal secrets)
    Lint {
        #[arg(long, default_value = "all")]
        targets: String,
    },
    /// Remove generated files tracked in .dotagents/.state.json and clean .git/info/exclude
    Clean,
    /// Show sync/drift status of generated target files
    Status {
        #[arg(long, default_value = "all")]
        targets: String,
    },
}

fn parse_targets(raw: &str) -> Result<Vec<String>, String> {
    let list: Vec<String> = raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    validate_targets(&list)?;
    Ok(list)
}

fn sync_git_exclude_with_state(
    root: &std::path::Path,
    state: &DotagentsState,
) -> Result<(), String> {
    let paths: Vec<String> = state.files.keys().cloned().collect();
    update_git_exclude(root, &paths)
}

fn sync_git_exclude_from_state(root: &std::path::Path) -> Result<(), String> {
    let state = load_state(root);
    sync_git_exclude_with_state(root, &state)
}

fn run(cli: Cli) -> Result<i32, String> {
    let root = std::fs::canonicalize(&cli.root).unwrap_or(cli.root);
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let is_windows = cfg!(windows);

    match cli.command {
        Commands::Init {
            git_exclude,
            no_concise,
            no_model_routing,
        } => {
            let dir = init_workspace(&root)?;
            let cfg_path = reject_path_symlinks(&root, ".dotagents/config.toml")?;
            if !cfg_path.exists() {
                let mut lines = Vec::new();
                if git_exclude {
                    lines.push("git_exclude = true".to_string());
                }
                lines.push(format!("concise = {}", !no_concise));
                lines.push(format!("model_routing = {}", !no_model_routing));
                std::fs::write(&cfg_path, lines.join("\n") + "\n").map_err(|e| e.to_string())?;
            }
            let config = load_config(&root)?;
            if git_exclude || config.git_exclude {
                sync_git_exclude_from_state(&root)?;
            }
            println!("Initialized {}", dir.display());
            Ok(0)
        }
        Commands::Import => {
            let count = import_existing(&root)?;
            println!("Imported {} existing files into .dotagents/", count);
            Ok(0)
        }
        Commands::Unify { targets, auto } => {
            let tlist = parse_targets(&targets)?;
            let stdin = io::stdin();
            let stdout = io::stdout();
            let mut reader = stdin.lock();
            let mut writer = stdout.lock();
            let summary = run_unify(&root, auto, &mut reader, &mut writer)?;
            ensure_no_literal_secrets(&root)?;
            let files = compile_targets(&root, &tlist, &home, is_windows)?;
            let expected_skills = compile_skills(&root, &tlist)?;
            let mut state = load_state(&root);
            let (written, files_dirty) = write_generated_with_state(
                &root,
                &files,
                targets_include(&tlist, "cursor"),
                targets_include(&tlist, "claude"),
                &mut state,
            )?;
            let (skill_sync, skills_dirty) =
                sync_skills_with_state(&root, &tlist, &expected_skills, &mut state)?;
            if files_dirty || skills_dirty {
                save_state(&root, &state)?;
            }
            let config = load_config(&root)?;
            if config.git_exclude {
                sync_git_exclude_with_state(&root, &state)?;
            }
            println!(
                "Backup guardado en: {}\nRegenerados {} archivos sincronizados.",
                summary.backup_dir,
                written + skill_sync.paths.len()
            );
            Ok(0)
        }
        Commands::Generate {
            targets,
            dry_run,
            check,
            git_exclude,
            vault,
            concise,
            model_routing,
        } => {
            let tlist = parse_targets(&targets)?;
            let config = load_config(&root)?;
            let files = compile_targets_with_compile_options(
                &root,
                &tlist,
                &home,
                is_windows,
                CompileOptions {
                    vault_override: vault,
                    concise_override: concise,
                    model_routing_override: model_routing,
                },
            )?;
            let expected_skills = compile_skills(&root, &tlist)?;

            if check {
                let secrets = find_literal_secrets(&root)?;
                if !secrets.is_empty() {
                    for s in &secrets {
                        eprintln!("Error: {}", s);
                    }
                    return Ok(1);
                }
                let mut drifted = check_drift(&root, &files);
                drifted.extend(check_skills_drift(&root, &expected_skills));
                if drifted.is_empty() {
                    println!(
                        "All {} generated files are up to date.",
                        files.len() + expected_skills.len()
                    );
                    return Ok(0);
                }
                eprintln!("Drift detected in:");
                for d in drifted {
                    eprintln!("  - {}", d);
                }
                return Ok(1);
            }
            if dry_run {
                println!("Dry run ({} files):", files.len() + expected_skills.len());
                for f in &files {
                    println!("  -> {}", f.rel_path);
                }
                for sf in &expected_skills {
                    println!("  -> {}", sf.rel_path);
                }
                return Ok(0);
            }

            if config.warn_tokens > 0 {
                for gf in &files {
                    let tokens = estimate_tokens(&gf.content);
                    if tokens > config.warn_tokens {
                        eprintln!(
                            "Warning: {} is ~{} tokens (exceeds warn_tokens={})",
                            gf.rel_path, tokens, config.warn_tokens
                        );
                    }
                }
            }

            ensure_no_literal_secrets(&root)?;
            let mut state = load_state(&root);
            let (n, files_dirty) = write_generated_with_state(
                &root,
                &files,
                targets_include(&tlist, "cursor"),
                targets_include(&tlist, "claude"),
                &mut state,
            )?;
            let (skill_sync, skills_dirty) =
                sync_skills_with_state(&root, &tlist, &expected_skills, &mut state)?;
            if files_dirty || skills_dirty {
                save_state(&root, &state)?;
            }
            if git_exclude || config.git_exclude {
                sync_git_exclude_with_state(&root, &state)?;
            }
            println!(
                "Generated {} files for targets: {}",
                n + skill_sync.paths.len(),
                targets
            );
            Ok(0)
        }
        Commands::Sync {
            targets,
            from,
            git_exclude,
            vault,
        } => {
            let tlist = parse_targets(&targets)?;
            let mut state = load_state(&root);
            let (outcome, dirty) = smart_sync_with_state(
                &root,
                &tlist,
                &home,
                is_windows,
                from.as_deref(),
                vault,
                &mut state,
            )?;
            if dirty {
                save_state(&root, &state)?;
            }
            if git_exclude || load_config(&root)?.git_exclude {
                sync_git_exclude_with_state(&root, &state)?;
            }
            match outcome.mode.as_str() {
                "up-to-date" => println!("All agent configs are already in sync."),
                "absorbed" => println!(
                    "Absorbed newer edits from '{}' into .dotagents/ and synced {} files.",
                    outcome.newest_source.unwrap_or_default(),
                    outcome.files_written
                ),
                _ => println!(
                    "Synced {} files from .dotagents/ to targets: {}",
                    outcome.files_written, targets
                ),
            }
            Ok(0)
        }
        Commands::Lint { targets } => {
            let tlist = parse_targets(&targets)?;
            let report = lint_workspace(&root, &tlist, &home, is_windows)?;
            println!("Rules token budget (warn_tokens={}):", report.warn_tokens);
            for (name, tokens) in &report.rule_tokens {
                let flag = if report.warn_tokens > 0 && *tokens > report.warn_tokens {
                    " [WARN: exceeds budget]"
                } else {
                    ""
                };
                println!("  rule {}: ~{} tokens{}", name, tokens, flag);
            }
            println!("Compiled files:");
            for (rel, tokens) in &report.file_tokens {
                let flag = if report.warn_tokens > 0 && *tokens > report.warn_tokens {
                    " [WARN: exceeds budget]"
                } else {
                    ""
                };
                println!("  {}: ~{} tokens{}", rel, tokens, flag);
            }
            if !report.secret_findings.is_empty() {
                eprintln!("Literal credential findings in .dotagents/mcp.json:");
                for f in &report.secret_findings {
                    eprintln!("  - {}", f);
                }
                return Ok(1);
            }
            println!("Lint passed: no literal secrets detected.");
            Ok(0)
        }
        Commands::Clean => {
            let removed = clean_generated(&root)?;
            println!(
                "Cleaned {} generated files and reset .dotagents/.state.json / .git/info/exclude.",
                removed
            );
            Ok(0)
        }
        Commands::Status { targets } => {
            let tlist = parse_targets(&targets)?;
            let files = compile_targets(&root, &tlist, &home, is_windows)?;
            let expected_skills = compile_skills(&root, &tlist)?;
            let mut drifted = check_drift(&root, &files);
            drifted.extend(check_skills_drift(&root, &expected_skills));
            println!("Supported targets: {}", ALL_TARGETS.join(", "));
            println!(
                "Generated files: {}, Drifted: {}",
                files.len() + expected_skills.len(),
                drifted.len()
            );
            for d in &drifted {
                println!("  [DRIFT] {}", d);
            }
            Ok(0)
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("Error: {}", e);
            ExitCode::from(1)
        }
    }
}
