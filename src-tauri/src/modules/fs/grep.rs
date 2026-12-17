use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use globset::{Glob, GlobSet, GlobSetBuilder};
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::sinks::UTF8;
use grep_searcher::{BinaryDetection, SearcherBuilder};
use ignore::{WalkBuilder, WalkState};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use super::file::{FileWrittenEvent, write_atomic};
use super::index::FileIndexState;
use super::mutate::{authorize_mutation_entry, note_changed, resolve_authorized_root};
use super::read_policy::readable;
use super::supersede::Supersede;
use super::{FILE_MUTATIONS, blocking, display_path, to_canon};
use crate::modules::workspace::{WorkspaceEnv, WorkspaceRegistry, resolve_path};

const FILE_SIZE_CAP: u64 = 5 * 1024 * 1024;
const DEFAULT_MAX_RESULTS: usize = 200;
const HARD_MAX_RESULTS: usize = 2000;

/// Supersession key for the command palette's live content search: each new
/// query cancels the previous walk on its worker threads.
const INTERACTIVE_KEY: &str = "grep-interactive";
/// Walker threads per search. The default is one per core, which for a burst of
/// keystrokes spawned a dozen threads per query.
const WALK_THREADS: usize = 4;

#[derive(Serialize, specta::Type)]
pub struct GrepHit {
    pub path: String,
    pub rel: String,
    pub line: u64,
    pub text: String,
}

#[derive(Serialize, specta::Type)]
pub struct GrepResponse {
    pub hits: Vec<GrepHit>,
    pub truncated: bool,
    pub files_scanned: usize,
    /// Stopped early because a newer query replaced this one.
    pub cancelled: bool,
}

fn build_globset(patterns: &[String]) -> Result<Option<GlobSet>, String> {
    if patterns.is_empty() {
        return Ok(None);
    }
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        let g = Glob::new(p).map_err(|e| format!("bad glob {p:?}: {e}"))?;
        b.add(g);
    }
    let set = b.build().map_err(|e| format!("globset build: {e}"))?;
    Ok(Some(set))
}

fn escape_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn search_tree(
    root_path: &Path,
    root_display: &str,
    workspace: &WorkspaceEnv,
    matcher: &RegexMatcher,
    globs: &Option<GlobSet>,
    cap: usize,
    cancel: &(dyn Fn() -> bool + Sync),
) -> GrepResponse {
    let walker = WalkBuilder::new(root_path)
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .ignore(true)
        .parents(true)
        .follow_links(false)
        .threads(WALK_THREADS)
        .build_parallel();

    let hits: Arc<Mutex<Vec<GrepHit>>> = Arc::new(Mutex::new(Vec::new()));
    let scanned = Arc::new(AtomicUsize::new(0));
    let truncated = Arc::new(AtomicBool::new(false));

    walker.run(|| {
        let matcher = matcher.clone();
        let globs = globs.clone();
        let hits = hits.clone();
        let scanned = scanned.clone();
        let truncated = truncated.clone();
        let root_path = root_path.to_path_buf();
        let root_display = root_display.to_string();
        let workspace = workspace.clone();

        Box::new(move |dent_res| {
            if truncated.load(Ordering::Relaxed) || cancel() {
                return WalkState::Quit;
            }
            let dent = match dent_res {
                Ok(d) => d,
                Err(_) => return WalkState::Continue,
            };
            if !dent.file_type().map(|t| t.is_file()).unwrap_or(false) {
                return WalkState::Continue;
            }
            let path = dent.path();
            let rel = match path.strip_prefix(&root_path) {
                Ok(r) => to_canon(r),
                Err(_) => return WalkState::Continue,
            };
            if let Some(set) = globs.as_ref() {
                if !set.is_match(&rel) {
                    return WalkState::Continue;
                }
            }
            if let Ok(meta) = std::fs::metadata(path) {
                if meta.len() > FILE_SIZE_CAP {
                    return WalkState::Continue;
                }
            }

            scanned.fetch_add(1, Ordering::Relaxed);

            let abs = display_path(path, &root_path, &root_display, &workspace);
            let rel_clone = rel.clone();
            let mut searcher = SearcherBuilder::new()
                .binary_detection(BinaryDetection::quit(b'\x00'))
                .line_number(true)
                .build();

            let _ = searcher.search_path(
                &matcher,
                path,
                UTF8(|line_num, text| {
                    let line_text = text.trim_end_matches('\n').to_string();
                    let mut guard = hits.lock().unwrap();
                    if guard.len() >= cap {
                        truncated.store(true, Ordering::Relaxed);
                        return Ok(false);
                    }
                    guard.push(GrepHit {
                        path: abs.clone(),
                        rel: rel_clone.clone(),
                        line: line_num,
                        text: line_text,
                    });
                    Ok(true)
                }),
            );

            WalkState::Continue
        })
    });

    let final_hits = Arc::try_unwrap(hits)
        .map(|m| m.into_inner().unwrap())
        .unwrap_or_default();

    GrepResponse {
        hits: final_hits,
        truncated: truncated.load(Ordering::Relaxed),
        files_scanned: scanned.load(Ordering::Relaxed),
        cancelled: cancel(),
    }
}

#[tauri::command]
#[specta::specta]
pub async fn fs_grep(
    pattern: String,
    root: String,
    glob: Option<Vec<String>>,
    case_insensitive: Option<bool>,
    max_results: Option<usize>,
    workspace: Option<WorkspaceEnv>,
) -> Result<GrepResponse, String> {
    blocking(move || {
        run_grep(
            pattern,
            root,
            glob,
            case_insensitive,
            max_results,
            workspace,
        )
    })
    .await
}

pub fn run_grep(
    pattern: String,
    root: String,
    glob: Option<Vec<String>>,
    case_insensitive: Option<bool>,
    max_results: Option<usize>,
    workspace: Option<WorkspaceEnv>,
) -> Result<GrepResponse, String> {
    if pattern.is_empty() {
        return Err("empty pattern".into());
    }
    let workspace = WorkspaceEnv::from_option(workspace);
    let root_path = resolve_path(&root, &workspace);
    if !root_path.is_dir() {
        return Err(format!("not a directory: {root}"));
    }
    let cap = max_results
        .unwrap_or(DEFAULT_MAX_RESULTS)
        .clamp(1, HARD_MAX_RESULTS);

    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(case_insensitive.unwrap_or(false))
        .line_terminator(Some(b'\n'))
        .build(&pattern)
        .map_err(|e| format!("bad regex: {e}"))?;

    let globs = build_globset(glob.as_deref().unwrap_or(&[]))?;

    Ok(search_tree(
        &root_path,
        &root,
        &workspace,
        &matcher,
        &globs,
        cap,
        &|| false,
    ))
}

/// Interactive content search for the command palette. Treats the query as a
/// literal (smart-case), and self-cancels when a newer query arrives. The
/// generation is bumped when the command is dispatched, so the previous walk
/// stops even though it is still occupying a blocking thread.
#[tauri::command]
#[specta::specta]
pub async fn fs_grep_interactive(
    supersede: State<'_, Supersede>,
    pattern: String,
    root: String,
    max_results: Option<usize>,
    workspace: Option<WorkspaceEnv>,
) -> Result<GrepResponse, String> {
    let ticket = supersede.begin(INTERACTIVE_KEY);
    blocking(move || {
        run_grep_interactive(pattern, root, max_results, workspace, &|| {
            ticket.is_superseded()
        })
    })
    .await
}

pub fn run_grep_interactive(
    pattern: String,
    root: String,
    max_results: Option<usize>,
    workspace: Option<WorkspaceEnv>,
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<GrepResponse, String> {
    if pattern.trim().is_empty() {
        return Err("empty pattern".into());
    }
    let workspace = WorkspaceEnv::from_option(workspace);
    let root_path = resolve_path(&root, &workspace);
    if !root_path.is_dir() {
        return Err(format!("not a directory: {root}"));
    }
    let cap = max_results
        .unwrap_or(DEFAULT_MAX_RESULTS)
        .clamp(1, HARD_MAX_RESULTS);

    let matcher = RegexMatcherBuilder::new()
        .case_smart(true)
        .line_terminator(Some(b'\n'))
        .build(&escape_literal(&pattern))
        .map_err(|e| format!("bad pattern: {e}"))?;

    Ok(search_tree(
        &root_path, &root, &workspace, &matcher, &None, cap, cancel,
    ))
}

#[derive(Serialize, specta::Type)]
pub struct GlobHit {
    pub path: String,
    pub rel: String,
}

#[derive(Serialize, specta::Type)]
pub struct GlobResponse {
    pub hits: Vec<GlobHit>,
    pub truncated: bool,
}

#[tauri::command]
#[specta::specta]
pub async fn fs_glob(
    pattern: String,
    root: String,
    max_results: Option<usize>,
    workspace: Option<WorkspaceEnv>,
) -> Result<GlobResponse, String> {
    blocking(move || run_glob(pattern, root, max_results, workspace)).await
}

pub fn run_glob(
    pattern: String,
    root: String,
    max_results: Option<usize>,
    workspace: Option<WorkspaceEnv>,
) -> Result<GlobResponse, String> {
    if pattern.is_empty() {
        return Err("empty pattern".into());
    }
    let workspace = WorkspaceEnv::from_option(workspace);
    let root_path = resolve_path(&root, &workspace);
    if !root_path.is_dir() {
        return Err(format!("not a directory: {root}"));
    }
    let cap = max_results.unwrap_or(500).clamp(1, HARD_MAX_RESULTS);

    let glob = Glob::new(&pattern).map_err(|e| format!("bad glob: {e}"))?;
    let mut gb = GlobSetBuilder::new();
    gb.add(glob);
    let set = gb.build().map_err(|e| format!("globset build: {e}"))?;

    let walker = WalkBuilder::new(&root_path)
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .ignore(true)
        .parents(true)
        .follow_links(false)
        .build();

    let mut hits: Vec<GlobHit> = Vec::new();
    let mut truncated = false;
    for dent in walker.flatten() {
        if hits.len() >= cap {
            truncated = true;
            break;
        }
        if !dent.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = dent.path();
        let rel = match path.strip_prefix(&root_path) {
            Ok(r) => to_canon(r),
            Err(_) => continue,
        };
        if !set.is_match(&rel) {
            continue;
        }
        hits.push(GlobHit {
            path: display_path(path, &root_path, &root, &workspace),
            rel,
        });
    }

    Ok(GlobResponse { hits, truncated })
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceFileSummary {
    pub path: String,
    pub rel: String,
    pub matches: usize,
    pub preview: String,
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceReport {
    pub files: Vec<ReplaceFileSummary>,
    pub total_matches: usize,
    pub files_changed: usize,
    pub applied: bool,
    pub truncated: bool,
}

fn single_line_preview(content: &str, start: usize, end: usize) -> String {
    let line_start = content[..start].rfind('\n').map_or(0, |idx| idx + 1);
    let line_end = content[end..]
        .find('\n')
        .map_or(content.len(), |offset| end + offset);
    let trimmed = content[line_start..line_end].trim();
    let mut out = String::new();
    for (idx, ch) in trimmed.chars().enumerate() {
        if idx >= 160 {
            out.push_str("...");
            break;
        }
        out.push(ch);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn replace_in_files_sync(
    root_path: &Path,
    root_display: &str,
    workspace: &WorkspaceEnv,
    query: &str,
    replacement: &str,
    is_regex: bool,
    case_sensitive: bool,
    glob: &[String],
    dry_run: bool,
    mut on_written: impl FnMut(&Path, &str),
) -> Result<ReplaceReport, String> {
    if query.is_empty() {
        return Err("empty query".into());
    }
    let pattern = if is_regex {
        query.to_string()
    } else {
        escape_literal(query)
    };
    let regex = regex::RegexBuilder::new(&pattern)
        .case_insensitive(!case_sensitive)
        .multi_line(true)
        .build()
        .map_err(|e| format!("bad pattern: {e}"))?;
    let globs = build_globset(glob)?;

    let walker = WalkBuilder::new(root_path)
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .ignore(true)
        .parents(true)
        .follow_links(false)
        .build();

    let mut files = Vec::new();
    let mut total_matches = 0usize;
    let mut files_changed = 0usize;
    let mut truncated = false;

    for dent_res in walker {
        let Ok(dent) = dent_res else { continue };
        if !dent.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = dent.path();
        let Ok(rel_path) = path.strip_prefix(root_path) else {
            continue;
        };
        let rel = to_canon(rel_path);
        if let Some(set) = globs.as_ref() {
            if !set.is_match(&rel) {
                continue;
            }
        }
        if readable(path).is_err() {
            continue;
        }
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if meta.len() > FILE_SIZE_CAP {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(content) = String::from_utf8(bytes) else {
            continue;
        };
        let mut iter = regex.find_iter(&content);
        let Some(first) = iter.next() else {
            continue;
        };
        let count = 1 + iter.count();
        let preview = single_line_preview(&content, first.start(), first.end());
        let abs = display_path(path, root_path, root_display, workspace);

        if !dry_run {
            authorize_mutation_entry(path, root_path)?;
            let updated = if is_regex {
                regex.replace_all(&content, replacement)
            } else {
                regex.replace_all(&content, regex::NoExpand(replacement))
            };
            let _lock = FILE_MUTATIONS
                .lock()
                .map_err(|_| "file mutation lock poisoned".to_string())?;
            write_atomic(path, updated.as_bytes()).map_err(|e| format!("{rel}: {e}"))?;
            on_written(path, &abs);
            files_changed += 1;
        }

        total_matches += count;
        if files.len() < HARD_MAX_RESULTS {
            files.push(ReplaceFileSummary {
                path: abs,
                rel,
                matches: count,
                preview,
            });
        } else {
            truncated = true;
        }
    }

    Ok(ReplaceReport {
        files,
        total_matches,
        files_changed,
        applied: !dry_run,
        truncated,
    })
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
#[specta::specta]
pub async fn fs_replace_in_files(
    app: AppHandle,
    root: String,
    query: String,
    replacement: String,
    is_regex: Option<bool>,
    case_sensitive: Option<bool>,
    glob: Option<Vec<String>>,
    dry_run: Option<bool>,
    workspace: Option<WorkspaceEnv>,
) -> Result<ReplaceReport, String> {
    blocking(move || {
        let workspace = WorkspaceEnv::from_option(workspace);
        let registry = app.state::<WorkspaceRegistry>();
        let authorized_root = resolve_authorized_root(&root, &workspace, &registry)?;
        let index = app.state::<FileIndexState>();
        let mut written_paths = Vec::new();
        let report = replace_in_files_sync(
            &authorized_root,
            &root,
            &workspace,
            &query,
            &replacement,
            is_regex.unwrap_or(false),
            case_sensitive.unwrap_or(false),
            glob.as_deref().unwrap_or(&[]),
            dry_run.unwrap_or(true),
            |path, abs| {
                note_changed(&index, path);
                written_paths.push(abs.to_string());
            },
        )?;
        for abs in written_paths {
            let _ = app.emit(
                "fs:file-written",
                FileWrittenEvent {
                    path: abs,
                    source: Some("replace".to_owned()),
                },
            );
        }
        Ok(report)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_literal_escapes_regex_meta() {
        assert_eq!(escape_literal("a.b(c)"), "a\\.b\\(c\\)");
        assert_eq!(escape_literal("plain text"), "plain text");
    }

    #[test]
    fn search_tree_respects_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello\nfind me here\n").unwrap();
        let matcher = RegexMatcherBuilder::new().build("find").unwrap();
        let ws = WorkspaceEnv::from_option(None);
        let root_display = dir.path().to_string_lossy().to_string();

        let live = search_tree(
            dir.path(),
            &root_display,
            &ws,
            &matcher,
            &None,
            100,
            &|| false,
        );
        assert_eq!(live.hits.len(), 1, "uncancelled search finds the match");

        let stopped = search_tree(
            dir.path(),
            &root_display,
            &ws,
            &matcher,
            &None,
            100,
            &|| true,
        );
        assert!(stopped.hits.is_empty(), "cancelled search yields nothing");
    }

    #[test]
    fn a_walk_stops_soon_after_it_is_superseded_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..400 {
            std::fs::write(dir.path().join(format!("f{i}.txt")), "needle\n").unwrap();
        }
        let matcher = RegexMatcherBuilder::new().build("needle").unwrap();
        let ws = WorkspaceEnv::from_option(None);
        let root_display = dir.path().to_string_lossy().to_string();
        let polls = AtomicUsize::new(0);
        let cancel = || polls.fetch_add(1, Ordering::SeqCst) >= 20;

        let out = search_tree(
            dir.path(),
            &root_display,
            &ws,
            &matcher,
            &None,
            2000,
            &cancel,
        );
        assert!(out.cancelled);
        assert!(
            out.files_scanned < 100,
            "kept scanning after cancellation: {}",
            out.files_scanned
        );
    }

    #[test]
    fn interactive_search_reports_not_cancelled_when_it_runs_to_completion() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "Find Me\n").unwrap();
        let out = run_grep_interactive(
            "find me".into(),
            dir.path().to_string_lossy().into_owned(),
            None,
            None,
            &|| false,
        )
        .unwrap();
        assert!(!out.cancelled);
        assert_eq!(
            out.hits.len(),
            1,
            "smart-case: lowercase query matches any case"
        );
    }

    #[test]
    fn replace_in_files_previews_applies_filters_and_skips_protected_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let src = root.join("src");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(
            src.join("a.ts"),
            "const oldName = 1;\nexport { oldName };\n",
        )
        .unwrap();
        std::fs::write(src.join("b.txt"), "oldName stays when filtered by *.ts\n").unwrap();
        std::fs::write(root.join(".env"), "API_KEY=oldName\n").unwrap();
        std::fs::write(src.join("bin.ts"), b"\x00oldName\x00binary").unwrap();

        let ws = WorkspaceEnv::from_option(None);
        let root_str = root.to_string_lossy().into_owned();
        let dry = replace_in_files_sync(
            &root,
            &root_str,
            &ws,
            "oldName",
            "newName",
            false,
            true,
            &["**/*.ts".to_string()],
            true,
            |_, _| panic!("dry run must not write"),
        )
        .unwrap();
        assert!(!dry.applied);
        assert_eq!(dry.total_matches, 2);
        assert_eq!(dry.files.len(), 1);
        assert_eq!(dry.files[0].rel, "src/a.ts");
        assert!(
            std::fs::read_to_string(src.join("a.ts"))
                .unwrap()
                .contains("oldName")
        );

        let mut written = Vec::new();
        let applied = replace_in_files_sync(
            &root,
            &root_str,
            &ws,
            "old(Name)",
            "fresh$1",
            true,
            true,
            &["**/*.ts".to_string()],
            false,
            |_, abs| written.push(abs.to_string()),
        )
        .unwrap();
        assert!(applied.applied);
        assert_eq!(applied.files_changed, 1);
        assert_eq!(written.len(), 1);
        assert_eq!(
            std::fs::read_to_string(src.join("a.ts")).unwrap(),
            "const freshName = 1;\nexport { freshName };\n"
        );
        assert!(
            std::fs::read_to_string(src.join("b.txt"))
                .unwrap()
                .contains("oldName")
        );
        assert_eq!(
            std::fs::read_to_string(root.join(".env")).unwrap(),
            "API_KEY=oldName\n"
        );
    }

    #[test]
    fn replace_in_files_rejects_unauthorized_root() {
        let dir = tempfile::tempdir().unwrap();
        let registry = WorkspaceRegistry::default();
        let err = resolve_authorized_root(
            &dir.path().to_string_lossy(),
            &WorkspaceEnv::Local,
            &registry,
        )
        .unwrap_err();
        assert!(err.contains("not authorized"));
    }
}
