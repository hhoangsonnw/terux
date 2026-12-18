use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

pub const SKILL_NAME: &str = "terux-cli";
pub const SKILL_CONTENT: &str = include_str!("../skills/terux-cli/SKILL.md");

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug)]
struct SkillTargetSpec {
    agent: &'static str,
    label: &'static str,
    detect_dir: &'static str,
    alt_detect_dir: Option<&'static str>,
    skill_rel_path: &'static str,
}

const TARGETS: &[SkillTargetSpec] = &[
    SkillTargetSpec {
        agent: "agents",
        label: "Shared Agent Skills",
        detect_dir: ".agents",
        alt_detect_dir: None,
        skill_rel_path: ".agents/skills/terux-cli/SKILL.md",
    },
    SkillTargetSpec {
        agent: "claude",
        label: "Claude Code",
        detect_dir: ".claude",
        alt_detect_dir: None,
        skill_rel_path: ".claude/skills/terux-cli/SKILL.md",
    },
    SkillTargetSpec {
        agent: "codex",
        label: "OpenAI Codex",
        detect_dir: ".codex",
        alt_detect_dir: None,
        skill_rel_path: ".codex/skills/terux-cli/SKILL.md",
    },
    SkillTargetSpec {
        agent: "gemini",
        label: "Gemini CLI",
        detect_dir: ".gemini",
        alt_detect_dir: None,
        skill_rel_path: ".gemini/skills/terux-cli/SKILL.md",
    },
    SkillTargetSpec {
        agent: "opencode",
        label: "OpenCode",
        detect_dir: ".config/opencode",
        alt_detect_dir: Some(".opencode"),
        skill_rel_path: ".config/opencode/skills/terux-cli/SKILL.md",
    },
    SkillTargetSpec {
        agent: "cursor",
        label: "Cursor",
        detect_dir: ".cursor",
        alt_detect_dir: None,
        skill_rel_path: ".cursor/skills/terux-cli/SKILL.md",
    },
    SkillTargetSpec {
        agent: "qwen",
        label: "Qwen CLI",
        detect_dir: ".qwen",
        alt_detect_dir: None,
        skill_rel_path: ".qwen/skills/terux-cli/SKILL.md",
    },
];

#[derive(Clone, Debug, PartialEq)]
pub enum SkillCommand {
    Show,
    Status {
        agents: Vec<String>,
    },
    Install {
        agents: Vec<String>,
        all: bool,
        dir: Option<PathBuf>,
        dry_run: bool,
        force: bool,
    },
    Uninstall {
        agents: Vec<String>,
        all: bool,
        dir: Option<PathBuf>,
        dry_run: bool,
        force: bool,
    },
}

pub fn validate_agent_names(names: &[String]) -> Result<Vec<String>, String> {
    let mut normalized = Vec::new();
    for raw in names {
        let trimmed = raw.trim().to_ascii_lowercase();
        let Some(spec) = TARGETS.iter().find(|t| t.agent == trimmed) else {
            let valid: Vec<&str> = TARGETS.iter().map(|t| t.agent).collect();
            return Err(format!(
                "unknown agent '{}'; supported agents: {}",
                raw,
                valid.join(", ")
            ));
        };
        if !normalized.contains(&spec.agent.to_owned()) {
            normalized.push(spec.agent.to_owned());
        }
    }
    Ok(normalized)
}

pub fn is_managed_skill_content(text: &str) -> bool {
    let trimmed = text.trim_start();
    let rest = if let Some(r) = trimmed.strip_prefix("---\r\n") {
        r
    } else if let Some(r) = trimmed.strip_prefix("---\n") {
        r
    } else {
        return false;
    };
    let end = rest
        .find("\r\n---")
        .or_else(|| rest.find("\n---"))
        .unwrap_or(0);
    if end == 0 {
        return false;
    }
    let frontmatter = &rest[..end];
    frontmatter
        .lines()
        .any(|line| line.trim() == format!("name: {SKILL_NAME}"))
}

fn spec_for(agent: &str) -> &'static SkillTargetSpec {
    TARGETS
        .iter()
        .find(|spec| spec.agent == agent)
        .expect("validated agent target")
}

fn is_detected(home: &Path, spec: &SkillTargetSpec) -> bool {
    home.join(spec.detect_dir).exists()
        || spec
            .alt_detect_dir
            .is_some_and(|alt| home.join(alt).exists())
}

struct ResolvedTarget {
    agent: String,
    label: String,
    detected: bool,
    path: PathBuf,
}

fn resolve_status_targets(home: &Path, agents: &[String]) -> Result<Vec<ResolvedTarget>, String> {
    let validated = validate_agent_names(agents)?;
    let selected: Vec<&SkillTargetSpec> = if validated.is_empty() {
        TARGETS.iter().collect()
    } else {
        validated.iter().map(|id| spec_for(id)).collect()
    };
    Ok(selected
        .into_iter()
        .map(|spec| ResolvedTarget {
            agent: spec.agent.to_owned(),
            label: spec.label.to_owned(),
            detected: is_detected(home, spec),
            path: home.join(spec.skill_rel_path),
        })
        .collect())
}

fn resolve_mutation_targets(
    home: &Path,
    agents: &[String],
    all: bool,
    dir: Option<&Path>,
) -> Result<Vec<ResolvedTarget>, String> {
    let validated = validate_agent_names(agents)?;
    let mut out = Vec::new();
    if all {
        for spec in TARGETS {
            out.push(ResolvedTarget {
                agent: spec.agent.to_owned(),
                label: spec.label.to_owned(),
                detected: is_detected(home, spec),
                path: home.join(spec.skill_rel_path),
            });
        }
    } else if !validated.is_empty() {
        for id in &validated {
            let spec = spec_for(id);
            out.push(ResolvedTarget {
                agent: spec.agent.to_owned(),
                label: spec.label.to_owned(),
                detected: is_detected(home, spec),
                path: home.join(spec.skill_rel_path),
            });
        }
    } else if dir.is_none() {
        for spec in TARGETS {
            if is_detected(home, spec) {
                out.push(ResolvedTarget {
                    agent: spec.agent.to_owned(),
                    label: spec.label.to_owned(),
                    detected: true,
                    path: home.join(spec.skill_rel_path),
                });
            }
        }
        if out.is_empty() {
            let fallback = spec_for("agents");
            out.push(ResolvedTarget {
                agent: fallback.agent.to_owned(),
                label: fallback.label.to_owned(),
                detected: false,
                path: home.join(fallback.skill_rel_path),
            });
        }
    }

    if let Some(custom_dir) = dir {
        if custom_dir.as_os_str().is_empty() {
            return Err("custom skill directory path must not be empty".to_owned());
        }
        out.push(ResolvedTarget {
            agent: "custom".to_owned(),
            label: "Custom Directory".to_owned(),
            detected: custom_dir.exists(),
            path: custom_dir.join(SKILL_NAME).join("SKILL.md"),
        });
    }
    Ok(out)
}

fn inspect_state(path: &Path) -> Result<&'static str, String> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok("not_installed"),
        Err(err) => Err(format!("stat {}: {err}", path.display())),
        Ok(meta) if meta.file_type().is_symlink() => Ok("symlink"),
        Ok(_) => {
            let existing = fs::read_to_string(path)
                .map_err(|err| format!("read {}: {err}", path.display()))?;
            if existing == SKILL_CONTENT {
                Ok("installed")
            } else if is_managed_skill_content(&existing) {
                Ok("outdated")
            } else {
                Ok("conflict")
            }
        }
    }
}

fn atomic_write_skill(path: &Path, content: &str) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("missing parent directory for {}", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("create directory {}: {err}", parent.display()))?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".SKILL.md.tmp.{}-{seq}", std::process::id()));
    let write_res = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&tmp_path)
            .map_err(|err| format!("create temp file {}: {err}", tmp_path.display()))?;
        file.write_all(content.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|err| format!("write {}: {err}", tmp_path.display()))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("install {}: {err}", path.display()));
    }
    Ok(())
}

fn prune_empty_skill_dir(skill_file: &Path) {
    if let Some(skill_dir) = skill_file.parent() {
        let is_empty = fs::read_dir(skill_dir)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if is_empty {
            let _ = fs::remove_dir(skill_dir);
        }
    }
}

pub fn run_skill_command(cmd: &SkillCommand) -> Result<Value, (String, String)> {
    if matches!(cmd, SkillCommand::Show) {
        return Ok(json!({
            "name": SKILL_NAME,
            "content": SKILL_CONTENT,
            "bytes": SKILL_CONTENT.len(),
        }));
    }
    let home = dirs::home_dir().ok_or_else(|| {
        (
            "home_unavailable".to_owned(),
            "could not determine user home directory".to_owned(),
        )
    })?;
    run_skill_command_with_home(cmd, &home)
}

pub fn run_skill_command_with_home(
    cmd: &SkillCommand,
    home: &Path,
) -> Result<Value, (String, String)> {
    match cmd {
        SkillCommand::Show => Ok(json!({
            "name": SKILL_NAME,
            "content": SKILL_CONTENT,
            "bytes": SKILL_CONTENT.len(),
        })),
        SkillCommand::Status { agents } => {
            let targets = resolve_status_targets(home, agents)
                .map_err(|msg| ("usage".to_owned(), msg))?;
            let mut entries = Vec::with_capacity(targets.len());
            for target in targets {
                let state = inspect_state(&target.path)
                    .map_err(|msg| ("io_error".to_owned(), msg))?;
                entries.push(json!({
                    "agent": target.agent,
                    "label": target.label,
                    "detected": target.detected,
                    "path": target.path.to_string_lossy(),
                    "state": state,
                }));
            }
            Ok(json!({
                "name": SKILL_NAME,
                "targets": entries,
            }))
        }
        SkillCommand::Install {
            agents,
            all,
            dir,
            dry_run,
            force,
        } => {
            let targets = resolve_mutation_targets(home, agents, *all, dir.as_deref())
                .map_err(|msg| ("usage".to_owned(), msg))?;
            let mut results = Vec::with_capacity(targets.len());
            for target in targets {
                let state = inspect_state(&target.path)
                    .map_err(|msg| ("io_error".to_owned(), msg))?;
                let action = match state {
                    "installed" => "unchanged",
                    "symlink" if !*force => "skipped_symlink",
                    "conflict" if !*force => "skipped_conflict",
                    "not_installed" => {
                        if *dry_run {
                            "would_install"
                        } else {
                            atomic_write_skill(&target.path, SKILL_CONTENT)
                                .map_err(|msg| ("io_error".to_owned(), msg))?;
                            "installed"
                        }
                    }
                    "outdated" | "symlink" | "conflict" => {
                        if *dry_run {
                            "would_update"
                        } else {
                            atomic_write_skill(&target.path, SKILL_CONTENT)
                                .map_err(|msg| ("io_error".to_owned(), msg))?;
                            "updated"
                        }
                    }
                    _ => unreachable!(),
                };
                results.push(json!({
                    "agent": target.agent,
                    "label": target.label,
                    "detected": target.detected,
                    "path": target.path.to_string_lossy(),
                    "action": action,
                }));
            }
            Ok(json!({
                "name": SKILL_NAME,
                "dryRun": dry_run,
                "results": results,
            }))
        }
        SkillCommand::Uninstall {
            agents,
            all,
            dir,
            dry_run,
            force,
        } => {
            let targets = resolve_mutation_targets(home, agents, *all, dir.as_deref())
                .map_err(|msg| ("usage".to_owned(), msg))?;
            let mut results = Vec::with_capacity(targets.len());
            for target in targets {
                let state = inspect_state(&target.path)
                    .map_err(|msg| ("io_error".to_owned(), msg))?;
                let action = match state {
                    "not_installed" => "not_installed",
                    "symlink" if !*force => "skipped_symlink",
                    "conflict" if !*force => "skipped_conflict",
                    "installed" | "outdated" | "symlink" | "conflict" => {
                        if *dry_run {
                            "would_remove"
                        } else {
                            fs::remove_file(&target.path).map_err(|err| {
                                (
                                    "io_error".to_owned(),
                                    format!("remove {}: {err}", target.path.display()),
                                )
                            })?;
                            prune_empty_skill_dir(&target.path);
                            "removed"
                        }
                    }
                    _ => unreachable!(),
                };
                results.push(json!({
                    "agent": target.agent,
                    "label": target.label,
                    "detected": target.detected,
                    "path": target.path.to_string_lossy(),
                    "action": action,
                }));
            }
            Ok(json!({
                "name": SKILL_NAME,
                "dryRun": dry_run,
                "results": results,
            }))
        }
    }
}

pub fn print_skill_result(cmd: &SkillCommand, result: Value, as_json: bool) {
    if as_json {
        println!("{}", json!({ "id": Value::Null, "ok": true, "result": result }));
        return;
    }
    match cmd {
        SkillCommand::Show => print!("{SKILL_CONTENT}"),
        SkillCommand::Status { .. } => {
            if let Some(items) = result.get("targets").and_then(Value::as_array) {
                for item in items {
                    let agent = item.get("agent").and_then(Value::as_str).unwrap_or("");
                    let state = item.get("state").and_then(Value::as_str).unwrap_or("");
                    let detected = item
                        .get("detected")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let path = item.get("path").and_then(Value::as_str).unwrap_or("");
                    let marker = if detected { "detected" } else { "absent" };
                    println!("{agent:<9}  {marker:<8}  {state:<13}  {path}");
                }
            }
        }
        SkillCommand::Install { dry_run, .. } | SkillCommand::Uninstall { dry_run, .. } => {
            let prefix = if *dry_run { "[dry-run] " } else { "" };
            if let Some(items) = result.get("results").and_then(Value::as_array) {
                for item in items {
                    let agent = item.get("agent").and_then(Value::as_str).unwrap_or("");
                    let action = item.get("action").and_then(Value::as_str).unwrap_or("");
                    let path = item.get("path").and_then(Value::as_str).unwrap_or("");
                    println!("{prefix}{agent:<9}  {action:<16}  {path}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    use serde_json::Value;

    use super::{
        SKILL_CONTENT, SKILL_NAME, SkillCommand, is_managed_skill_content,
        run_skill_command_with_home, validate_agent_names,
    };

    #[test]
    fn embedded_skill_has_valid_frontmatter_no_orca_and_no_em_dashes() {
        assert!(SKILL_CONTENT.starts_with("---\nname: terux-cli\n"));
        assert!(is_managed_skill_content(SKILL_CONTENT));
        assert!(!is_managed_skill_content("name: terux-cli"));
        assert!(!is_managed_skill_content("---\nname: other-skill\n---\n"));
        assert!(!SKILL_CONTENT.contains('\u{2014}'));
        assert!(!SKILL_CONTENT.to_ascii_lowercase().contains("orca"));
        assert_eq!(SKILL_NAME, "terux-cli");
    }

    #[test]
    fn validates_agent_names_and_rejects_unknown_agents() {
        let ok = validate_agent_names(&["Claude".into(), "claude".into(), "CODEX".into()]).unwrap();
        assert_eq!(ok, vec!["claude", "codex"]);
        assert!(validate_agent_names(&["unknown-agent".into()]).is_err());
    }

    #[test]
    fn status_detects_installed_agent_roots_only() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join(".claude")).unwrap();
        fs::create_dir_all(tmp.path().join(".opencode")).unwrap();

        let val = run_skill_command_with_home(
            &SkillCommand::Status { agents: Vec::new() },
            tmp.path(),
        )
        .unwrap();
        let targets = val["targets"].as_array().unwrap();
        let by_agent = |name: &str| -> &Value {
            targets
                .iter()
                .find(|entry| entry["agent"] == name)
                .unwrap()
        };
        assert_eq!(by_agent("claude")["detected"], true);
        assert_eq!(by_agent("opencode")["detected"], true);
        assert_eq!(by_agent("codex")["detected"], false);
        assert_eq!(by_agent("claude")["state"], "not_installed");
    }

    #[test]
    fn install_dry_run_and_idempotent_install_update_and_conflict_guards() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join(".claude")).unwrap();
        let claude_skill = tmp.path().join(".claude/skills/terux-cli/SKILL.md");

        // Dry run does not write
        let dry = run_skill_command_with_home(
            &SkillCommand::Install {
                agents: Vec::new(),
                all: false,
                dir: None,
                dry_run: true,
                force: false,
            },
            tmp.path(),
        )
        .unwrap();
        assert_eq!(dry["results"][0]["agent"], "claude");
        assert_eq!(dry["results"][0]["action"], "would_install");
        assert!(!claude_skill.exists());

        // Real install installs only detected agent root
        let installed = run_skill_command_with_home(
            &SkillCommand::Install {
                agents: Vec::new(),
                all: false,
                dir: None,
                dry_run: false,
                force: false,
            },
            tmp.path(),
        )
        .unwrap();
        assert_eq!(installed["results"].as_array().unwrap().len(), 1);
        assert_eq!(installed["results"][0]["action"], "installed");
        assert_eq!(fs::read_to_string(&claude_skill).unwrap(), SKILL_CONTENT);

        // Second run is unchanged
        let second = run_skill_command_with_home(
            &SkillCommand::Install {
                agents: vec!["claude".into()],
                all: false,
                dir: None,
                dry_run: false,
                force: false,
            },
            tmp.path(),
        )
        .unwrap();
        assert_eq!(second["results"][0]["action"], "unchanged");

        // Outdated managed file updates cleanly
        fs::write(&claude_skill, "---\nname: terux-cli\n---\nold\n").unwrap();
        let updated = run_skill_command_with_home(
            &SkillCommand::Install {
                agents: vec!["claude".into()],
                all: false,
                dir: None,
                dry_run: false,
                force: false,
            },
            tmp.path(),
        )
        .unwrap();
        assert_eq!(updated["results"][0]["action"], "updated");
        assert_eq!(fs::read_to_string(&claude_skill).unwrap(), SKILL_CONTENT);

        // Unmanaged conflicting file is skipped without --force
        fs::write(&claude_skill, "# Custom user skill").unwrap();
        let skipped = run_skill_command_with_home(
            &SkillCommand::Install {
                agents: vec!["claude".into()],
                all: false,
                dir: None,
                dry_run: false,
                force: false,
            },
            tmp.path(),
        )
        .unwrap();
        assert_eq!(skipped["results"][0]["action"], "skipped_conflict");
        assert_eq!(
            fs::read_to_string(&claude_skill).unwrap(),
            "# Custom user skill"
        );

        let forced = run_skill_command_with_home(
            &SkillCommand::Install {
                agents: vec!["claude".into()],
                all: false,
                dir: None,
                dry_run: false,
                force: true,
            },
            tmp.path(),
        )
        .unwrap();
        assert_eq!(forced["results"][0]["action"], "updated");
        assert_eq!(fs::read_to_string(&claude_skill).unwrap(), SKILL_CONTENT);
    }

    #[cfg(unix)]
    #[test]
    fn install_and_uninstall_preserve_symlinks_without_force() {
        let tmp = tempfile::tempdir().unwrap();
        let link_dir = tmp.path().join(".codex/skills/terux-cli");
        fs::create_dir_all(&link_dir).unwrap();
        let target_file = tmp.path().join("external.md");
        fs::write(&target_file, "external").unwrap();
        let link_path = link_dir.join("SKILL.md");
        symlink(&target_file, &link_path).unwrap();

        let install_res = run_skill_command_with_home(
            &SkillCommand::Install {
                agents: vec!["codex".into()],
                all: false,
                dir: None,
                dry_run: false,
                force: false,
            },
            tmp.path(),
        )
        .unwrap();
        assert_eq!(install_res["results"][0]["action"], "skipped_symlink");
        assert_eq!(fs::read_to_string(&target_file).unwrap(), "external");

        let uninstall_res = run_skill_command_with_home(
            &SkillCommand::Uninstall {
                agents: vec!["codex".into()],
                all: false,
                dir: None,
                dry_run: false,
                force: false,
            },
            tmp.path(),
        )
        .unwrap();
        assert_eq!(uninstall_res["results"][0]["action"], "skipped_symlink");
        assert!(fs::symlink_metadata(&link_path).unwrap().file_type().is_symlink());
    }

    #[test]
    fn custom_dir_install_and_uninstall_prunes_empty_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let custom = tmp.path().join("custom-skills");
        let skill_dir = custom.join("terux-cli");
        let skill_file = skill_dir.join("SKILL.md");

        let inst = run_skill_command_with_home(
            &SkillCommand::Install {
                agents: Vec::new(),
                all: false,
                dir: Some(custom.clone()),
                dry_run: false,
                force: false,
            },
            tmp.path(),
        )
        .unwrap();
        assert_eq!(inst["results"][0]["agent"], "custom");
        assert_eq!(inst["results"][0]["action"], "installed");
        assert!(skill_file.is_file());

        let uninst = run_skill_command_with_home(
            &SkillCommand::Uninstall {
                agents: Vec::new(),
                all: false,
                dir: Some(custom),
                dry_run: false,
                force: false,
            },
            tmp.path(),
        )
        .unwrap();
        assert_eq!(uninst["results"][0]["action"], "removed");
        assert!(!skill_dir.exists());
    }
}
