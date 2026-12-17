use super::icon_tables::{FILE_EXTENSIONS, FILE_NAMES, FOLDER_NAMES};
use super::EntryKind;

fn with_lowercase<R>(s: &str, f: impl FnOnce(&str) -> R) -> R {
    if s.is_ascii() && s.len() <= 128 {
        let mut buf = [0u8; 128];
        for (dst, src) in buf.iter_mut().zip(s.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        // Lowercasing ASCII bytes preserves valid UTF-8.
        let lower = std::str::from_utf8(&buf[..s.len()]).expect("ascii lowercase");
        f(lower)
    } else {
        f(&s.to_lowercase())
    }
}

fn lookup<V: Copy>(table: &[(&'static str, V)], key: &str) -> Option<V> {
    table
        .binary_search_by(|(k, _)| (*k).cmp(key))
        .ok()
        .map(|idx| table[idx].1)
}

/// Resolves a filename to its canonical Catppuccin SVG icon slug (without `.svg`).
/// Matches `web/src/core/file-icons/iconEngine.ts` (`fileIconUrl`) semantics.
pub fn resolve_file_icon(name: &str) -> &'static str {
    with_lowercase(name, |lower| {
        if let Some(slug) = lookup(FILE_NAMES, lower) {
            return slug;
        }
        for (dot, _) in lower.match_indices('.') {
            if dot + 1 < lower.len() {
                if let Some(slug) = lookup(FILE_EXTENSIONS, &lower[dot + 1..]) {
                    return slug;
                }
            }
        }
        "file"
    })
}

/// Resolves a folder name to `(closed_slug, open_slug)` without `.svg`.
/// Matches `web/src/core/file-icons/iconEngine.ts` (`folderIconUrl`) semantics.
pub fn resolve_folder_icon(name: &str) -> (&'static str, &'static str) {
    with_lowercase(name, |lower| match lookup(FOLDER_NAMES, lower) {
        Some((closed, open)) => (closed.unwrap_or("folder"), open.unwrap_or("folder-open")),
        None => ("folder", "folder-open"),
    })
}

/// Resolves `(icon, icon_open)` slugs for an Explorer entry.
pub fn resolve_entry_icons(name: &str, kind: EntryKind) -> (&'static str, Option<&'static str>) {
    match kind {
        EntryKind::Dir => {
            let (closed, open) = resolve_folder_icon(name);
            (closed, Some(open))
        }
        EntryKind::File | EntryKind::Symlink => (resolve_file_icon(name), None),
    }
}
