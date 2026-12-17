use std::path::Path;

use serde::Serialize;
use sha2::{Digest, Sha256};
use terax_markdown::HastNode;

use super::fs::blocking;
use super::fs::file::{read_file_sync, ReadResult};
use crate::modules::workspace::{resolve_path, WorkspaceEnv};

#[derive(Serialize, specta::Type)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MarkdownReadResult {
    Ready {
        digest: String,
        tree: HastNode,
        size: u64,
        mtime: u64,
    },
    Binary {
        size: u64,
    },
    TooLarge {
        size: u64,
        limit: u64,
    },
}

fn read_markdown_sync(path: &Path, force: bool) -> Result<MarkdownReadResult, String> {
    match read_file_sync(path, force)? {
        ReadResult::Text {
            content,
            size,
            mtime,
        } => {
            let digest = format!("{:x}", Sha256::digest(content.as_bytes()));
            let tree = terax_markdown::parse_markdown(&content);
            Ok(MarkdownReadResult::Ready {
                digest,
                tree,
                size,
                mtime,
            })
        }
        ReadResult::Binary { size } => Ok(MarkdownReadResult::Binary { size }),
        ReadResult::TooLarge { size, limit } => Ok(MarkdownReadResult::TooLarge { size, limit }),
    }
}

#[tauri::command]
#[specta::specta]
pub async fn fs_read_markdown(
    path: String,
    workspace: Option<WorkspaceEnv>,
    force: Option<bool>,
) -> Result<MarkdownReadResult, String> {
    blocking(move || {
        let workspace = WorkspaceEnv::from_option(workspace);
        read_markdown_sync(&resolve_path(&path, &workspace), force.unwrap_or(false))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn reads_and_parses_markdown_with_sha256_digest() {
        let mut file = NamedTempFile::new().expect("create temp markdown file");
        let content = "# Heading\n\n- [x] Done\n";
        file.write_all(content.as_bytes()).expect("write markdown");

        let result = read_markdown_sync(file.path(), false).expect("read markdown");
        match result {
            MarkdownReadResult::Ready {
                digest, tree, size, ..
            } => {
                assert_eq!(size, content.len() as u64);
                assert_eq!(digest, format!("{:x}", Sha256::digest(content.as_bytes())));
                assert_eq!(tree, terax_markdown::parse_markdown(content));
            }
            other => panic!(
                "expected ready markdown result, got {}",
                match other {
                    MarkdownReadResult::Binary { .. } => "binary",
                    MarkdownReadResult::TooLarge { .. } => "toolarge",
                    MarkdownReadResult::Ready { .. } => unreachable!(),
                }
            ),
        }
    }

    #[test]
    fn sniffs_binary_file_and_reports_missing_file_error() {
        let mut bin = NamedTempFile::new().expect("create temp binary file");
        bin.write_all(b"\x00\x01\x02binary").expect("write bytes");
        let bin_result = read_markdown_sync(bin.path(), false).expect("sniff binary");
        assert!(matches!(bin_result, MarkdownReadResult::Binary { size: 9 }));

        let missing = bin.path().with_extension("missing.md");
        assert!(read_markdown_sync(&missing, false).is_err());
    }
}
