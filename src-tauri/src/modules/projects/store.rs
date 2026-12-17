use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;

use super::model::ProjectsFile;

const MAX_PROJECTS_BYTES: usize = 1024 * 1024;
const UNREADABLE_ERROR: &str = "projects.json is unreadable";

pub fn load(path: &Path) -> Result<ProjectsFile, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(ProjectsFile::default()),
        Err(_) => return Err(UNREADABLE_ERROR.to_owned()),
    };

    let mut bytes = Vec::new();
    file.take(MAX_PROJECTS_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE_ERROR.to_owned())?;
    if bytes.len() > MAX_PROJECTS_BYTES {
        return Err(UNREADABLE_ERROR.to_owned());
    }
    serde_json::from_slice(&bytes).map_err(|_| UNREADABLE_ERROR.to_owned())
}

pub fn save(path: &Path, file: &ProjectsFile) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(file).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_PROJECTS_BYTES {
        return Err("projects.json exceeds 1 MiB limit".to_owned());
    }
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .ok_or_else(|| "invalid projects store path".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;

    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    tmp.write_all(&bytes).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.error.to_string())?;
    #[cfg(unix)]
    if let Ok(dir) = OpenOptions::new().read(true).open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}
