use tempfile::tempdir;

use super::model::{ProjectModelError, ProjectsFile, add, remove, rename};
use super::store::{load, save};

#[test]
fn model_add_dedupes_renames_and_removes() {
    let mut file = ProjectsFile::default();
    let (first, existed) = add(&mut file, "/tmp/demo-app", 10.0).unwrap();
    assert!(!existed);
    assert_eq!(first.name, "demo-app");
    assert!(first.id.starts_with("p-"));
    assert_eq!(first.id.len(), 18);

    let (dup, existed) = add(&mut file, "/tmp/demo-app", 20.0).unwrap();
    assert!(existed);
    assert_eq!(dup, first);
    assert_eq!(file.projects.len(), 1);

    assert_eq!(rename(&mut file, &first.id, ""), Err(ProjectModelError::InvalidName));
    assert_eq!(
        rename(&mut file, &first.id, "bad\nname"),
        Err(ProjectModelError::InvalidName)
    );
    assert_eq!(
        rename(&mut file, &first.id, &"x".repeat(81)),
        Err(ProjectModelError::InvalidName)
    );
    let renamed = rename(&mut file, &first.id, "  My App  ").unwrap();
    assert_eq!(renamed.name, "My App");

    assert!(!remove(&mut file, "missing"));
    assert!(remove(&mut file, &first.id));
    assert!(file.projects.is_empty());
}

#[test]
fn store_round_trips_defaults_when_missing_and_preserves_corrupt_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("projects.json");

    let empty = load(&path).unwrap();
    assert_eq!(empty, ProjectsFile::default());

    let mut file = ProjectsFile {
        clone_dir: Some("/tmp/Projects".into()),
        ..ProjectsFile::default()
    };
    add(&mut file, "/tmp/repo", 100.0).unwrap();
    save(&path, &file).unwrap();

    let reloaded = load(&path).unwrap();
    assert_eq!(reloaded, file);

    std::fs::write(&path, "{not valid json").unwrap();
    let err = load(&path).unwrap_err();
    assert_eq!(err, "projects.json is unreadable");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not valid json");
}
