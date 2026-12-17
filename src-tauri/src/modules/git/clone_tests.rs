use std::sync::atomic::AtomicBool;

use super::clone::{
    CloneProgress, clone_repo, parse_progress, validate_clone_url, validate_folder_name,
};
use super::review::change_totals;
use super::testutil::{TestRepo, scratch};

#[test]
fn validates_clone_urls() {
    for valid in [
        "https://github.com/a/b.git",
        "http://example.com/repo.git",
        "git@github.com:a/b.git",
        "ssh://git@host/a/b",
        "git://host/a/b.git",
        "  https://github.com/a/b.git  ",
    ] {
        assert!(validate_clone_url(valid).is_ok(), "expected valid: {valid}");
    }

    for invalid in [
        "",
        "   ",
        "file:///tmp/x",
        "ext::sh -c x",
        "fd::1",
        "-u/x",
        "--upload-pack=evil",
        "/tmp/repo",
        "https://a b",
        "https://",
        "git@host::bad",
        &format!("https://example.com/{}", "a".repeat(2040)),
    ] {
        assert!(
            validate_clone_url(invalid).is_err(),
            "expected invalid: {invalid}"
        );
    }
}

#[test]
fn validates_folder_names() {
    assert_eq!(validate_folder_name("  my-repo  ").unwrap(), "my-repo");
    assert_eq!(validate_folder_name("app.v2_test").unwrap(), "app.v2_test");

    for invalid in [
        "",
        "   ",
        ".",
        "..",
        "a/b",
        r"a\b",
        "bad\0name",
        "bad\nname",
        &"x".repeat(256),
    ] {
        assert!(
            validate_folder_name(invalid).is_err(),
            "expected invalid: {invalid}"
        );
    }
}

#[test]
fn parses_git_clone_progress_lines() {
    assert_eq!(
        parse_progress("Receiving objects:  45% (450/1000), 1.20 MiB | 2.00 MiB/s"),
        Some(CloneProgress {
            phase: "Receiving objects".into(),
            percent: Some(45),
        })
    );
    assert_eq!(
        parse_progress("Resolving deltas: 100% (10/10), done."),
        Some(CloneProgress {
            phase: "Resolving deltas".into(),
            percent: Some(100),
        })
    );
    assert_eq!(
        parse_progress("remote: Counting objects: 12% (3/25)"),
        Some(CloneProgress {
            phase: "Counting objects".into(),
            percent: Some(12),
        })
    );
    assert_eq!(
        parse_progress("Cloning into '/tmp/demo'..."),
        Some(CloneProgress {
            phase: "Cloning repository".into(),
            percent: None,
        })
    );
    assert_eq!(parse_progress("fatal: repository not found"), None);
}

#[test]
fn clones_local_fixture_refuses_existing_target_and_cleans_up_failures() {
    let repo = TestRepo::new();
    let (_tmp, scratch_dir) = scratch();
    let dest = scratch_dir.join("cloned-repo");
    let cancel = AtomicBool::new(false);
    let url = format!("file://{}", repo.root.display());
    let mut updates = Vec::new();

    clone_repo(&url, &dest, true, &cancel, |p| updates.push(p)).unwrap();
    assert!(dest.join(".git").exists());
    assert!(dest.join("README.md").exists());

    let existing_err = clone_repo(&url, &dest, true, &cancel, |_| {}).unwrap_err();
    assert!(existing_err.to_string().contains("already exists"));

    let missing_dest = scratch_dir.join("missing-repo");
    let missing_url = format!("file://{}", scratch_dir.join("does-not-exist").display());
    let err = clone_repo(&missing_url, &missing_dest, true, &cancel, |_| {}).unwrap_err();
    assert!(!err.to_string().is_empty());
    assert!(!missing_dest.exists());

    let cancelled = AtomicBool::new(true);
    let cancel_dest = scratch_dir.join("cancelled-repo");
    let cancel_err = clone_repo(&url, &cancel_dest, true, &cancelled, |_| {}).unwrap_err();
    assert!(cancel_err.to_string().contains("Clone cancelled"));
    assert!(!cancel_dest.exists());
}

#[test]
fn change_totals_counts_tracked_edits_and_untracked_files() {
    let repo = TestRepo::new();
    repo.write("README.md", "# updated line 1\n# added line 2\n");
    repo.write("new_file.txt", "hello\nworld\n");

    let totals = change_totals(&repo.registry, &repo.path()).unwrap();
    assert_eq!(totals.files, 2);
    assert!(totals.added > 0);
    assert!(totals.removed > 0);
}
