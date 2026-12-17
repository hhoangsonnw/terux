use std::collections::hash_map::DefaultHasher;
use std::fmt::{Display, Formatter};
use std::hash::{Hash, Hasher};
use std::path::Path;

use serde::{Deserialize, Serialize};
use specta::Type;

const MAX_NAME_CHARS: usize = 80;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub root: String,
    pub added_at: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectsFile {
    pub version: u32,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone_dir: Option<String>,
}

impl Default for ProjectsFile {
    fn default() -> Self {
        Self {
            version: 1,
            projects: Vec::new(),
            clone_dir: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectModelError {
    InvalidRoot,
    InvalidName,
    NotFound(String),
}

impl Display for ProjectModelError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidRoot => write!(f, "invalid project folder path"),
            Self::InvalidName => write!(f, "project name must be 1 to 80 characters"),
            Self::NotFound(id) => write!(f, "project not found: {id}"),
        }
    }
}

impl From<ProjectModelError> for String {
    fn from(value: ProjectModelError) -> Self {
        value.to_string()
    }
}

pub fn validate_name(name: &str) -> Result<String, ProjectModelError> {
    let trimmed = name.trim();
    let count = trimmed.chars().count();
    if count == 0 || count > MAX_NAME_CHARS || trimmed.chars().any(char::is_control) {
        return Err(ProjectModelError::InvalidName);
    }
    Ok(trimmed.to_owned())
}

pub fn project_id_for_root(file: &ProjectsFile, root: &str) -> String {
    let mut hasher = DefaultHasher::new();
    root.hash(&mut hasher);
    let base = format!("p-{:016x}", hasher.finish());
    if file.projects.iter().all(|project| project.id != base) {
        return base;
    }
    let mut suffix = 2u32;
    loop {
        let candidate = format!("{base}-{suffix}");
        if file.projects.iter().all(|project| project.id != candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn default_name(root: &str) -> String {
    let raw = Path::new(root)
        .file_name()
        .and_then(|segment| segment.to_str())
        .map(str::trim)
        .filter(|segment| !segment.is_empty() && !segment.chars().any(char::is_control))
        .unwrap_or("project");
    raw.chars().take(MAX_NAME_CHARS).collect()
}

pub fn add(
    file: &mut ProjectsFile,
    root: &str,
    now: f64,
) -> Result<(Project, bool), ProjectModelError> {
    let trimmed = root.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(ProjectModelError::InvalidRoot);
    }
    if let Some(existing) = file
        .projects
        .iter()
        .find(|project| project.root == trimmed)
        .cloned()
    {
        return Ok((existing, true));
    }
    let project = Project {
        id: project_id_for_root(file, trimmed),
        name: default_name(trimmed),
        root: trimmed.to_owned(),
        added_at: now,
    };
    file.projects.push(project.clone());
    Ok((project, false))
}

pub fn rename(
    file: &mut ProjectsFile,
    id: &str,
    name: &str,
) -> Result<Project, ProjectModelError> {
    let valid = validate_name(name)?;
    let Some(project) = file.projects.iter_mut().find(|project| project.id == id) else {
        return Err(ProjectModelError::NotFound(id.to_owned()));
    };
    project.name = valid;
    Ok(project.clone())
}

pub fn remove(file: &mut ProjectsFile, id: &str) -> bool {
    let before = file.projects.len();
    file.projects.retain(|project| project.id != id);
    file.projects.len() != before
}
