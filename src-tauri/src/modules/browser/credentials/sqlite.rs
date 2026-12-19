use std::path::{Path, PathBuf};

use tempfile::TempDir;

/// Copies an on-disk SQLite DB and its WAL/SHM sidecars into a temp directory
/// so reading from an actively running browser never blocks or hits file locks.
pub fn copy_db_to_temp(db_path: &Path) -> Result<(TempDir, PathBuf), String> {
    let file_name = db_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "invalid sqlite database path".to_owned())?;
    let dir = tempfile::Builder::new()
        .prefix("tetra-cred-db.")
        .tempdir()
        .map_err(|e| format!("failed creating temp db directory: {e}"))?;
    let copy_path = dir.path().join(file_name);
    std::fs::copy(db_path, &copy_path)
        .map_err(|e| format!("could not read browser database: {e}"))?;

    if let Some(parent) = db_path.parent() {
        for suffix in ["-wal", "-shm"] {
            let sidecar_name = format!("{file_name}{suffix}");
            let src = parent.join(&sidecar_name);
            if src.is_file() {
                let _ = std::fs::copy(&src, dir.path().join(&sidecar_name));
            }
        }
    }
    Ok((dir, copy_path))
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::path::Path;
    use std::ptr;

    const SQLITE_OK: c_int = 0;
    const SQLITE_ROW: c_int = 100;
    const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
    #[cfg(test)]
    const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
    #[cfg(test)]
    const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;

    #[repr(C)]
    struct sqlite3 {
        _private: [u8; 0],
    }

    #[repr(C)]
    struct sqlite3_stmt {
        _private: [u8; 0],
    }

    #[link(name = "sqlite3")]
    unsafe extern "C" {
        fn sqlite3_open_v2(
            filename: *const c_char,
            pp_db: *mut *mut sqlite3,
            flags: c_int,
            z_vfs: *const c_char,
        ) -> c_int;
        fn sqlite3_close(db: *mut sqlite3) -> c_int;
        fn sqlite3_prepare_v2(
            db: *mut sqlite3,
            z_sql: *const c_char,
            n_byte: c_int,
            pp_stmt: *mut *mut sqlite3_stmt,
            pz_tail: *mut *const c_char,
        ) -> c_int;
        fn sqlite3_step(stmt: *mut sqlite3_stmt) -> c_int;
        fn sqlite3_finalize(stmt: *mut sqlite3_stmt) -> c_int;
        fn sqlite3_column_text(stmt: *mut sqlite3_stmt, i_col: c_int) -> *const u8;
        fn sqlite3_column_blob(stmt: *mut sqlite3_stmt, i_col: c_int) -> *const c_void;
        fn sqlite3_column_bytes(stmt: *mut sqlite3_stmt, i_col: c_int) -> c_int;
        fn sqlite3_column_int64(stmt: *mut sqlite3_stmt, i_col: c_int) -> i64;
        fn sqlite3_errmsg(db: *mut sqlite3) -> *const c_char;
        #[cfg(test)]
        fn sqlite3_exec(
            db: *mut sqlite3,
            sql: *const c_char,
            callback: *const c_void,
            arg: *mut c_void,
            errmsg: *mut *mut c_char,
        ) -> c_int;
        #[cfg(test)]
        fn sqlite3_free(ptr: *mut c_void);
    }

    pub struct ReadOnlyDb {
        handle: *mut sqlite3,
    }

    pub struct Row<'a> {
        stmt: &'a Stmt,
    }

    struct Stmt {
        handle: *mut sqlite3_stmt,
    }

    impl Drop for ReadOnlyDb {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    sqlite3_close(self.handle);
                }
            }
        }
    }

    impl Drop for Stmt {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    sqlite3_finalize(self.handle);
                }
            }
        }
    }

    fn last_error(db: *mut sqlite3) -> String {
        if db.is_null() {
            return "sqlite error".to_owned();
        }
        unsafe { CStr::from_ptr(sqlite3_errmsg(db)) }
            .to_string_lossy()
            .into_owned()
    }

    impl ReadOnlyDb {
        pub fn open(path: &Path) -> Result<Self, String> {
            let c_path = CString::new(path.to_string_lossy().as_bytes())
                .map_err(|_| "database path contains NUL byte".to_owned())?;
            let mut handle: *mut sqlite3 = ptr::null_mut();
            let rc = unsafe {
                sqlite3_open_v2(
                    c_path.as_ptr(),
                    &mut handle,
                    SQLITE_OPEN_READONLY,
                    ptr::null(),
                )
            };
            if rc != SQLITE_OK {
                let err = last_error(handle);
                if !handle.is_null() {
                    unsafe {
                        sqlite3_close(handle);
                    }
                }
                return Err(format!("could not open sqlite db: {err}"));
            }
            Ok(Self { handle })
        }

        pub fn query_map<T>(
            &self,
            sql: &str,
            mut map: impl FnMut(Row<'_>) -> Option<T>,
        ) -> Result<Vec<T>, String> {
            let c_sql = CString::new(sql).map_err(|_| "sql contains NUL byte".to_owned())?;
            let mut stmt_ptr: *mut sqlite3_stmt = ptr::null_mut();
            let rc = unsafe {
                sqlite3_prepare_v2(self.handle, c_sql.as_ptr(), -1, &mut stmt_ptr, ptr::null_mut())
            };
            if rc != SQLITE_OK || stmt_ptr.is_null() {
                return Err(format!("sqlite prepare failed: {}", last_error(self.handle)));
            }
            let stmt = Stmt { handle: stmt_ptr };
            let mut out = Vec::new();
            loop {
                let step = unsafe { sqlite3_step(stmt.handle) };
                if step == SQLITE_ROW {
                    if let Some(item) = map(Row { stmt: &stmt }) {
                        out.push(item);
                    }
                } else {
                    break;
                }
            }
            Ok(out)
        }
    }

    impl Row<'_> {
        pub fn text(&self, col: usize) -> String {
            let idx = col as c_int;
            unsafe {
                let ptr = sqlite3_column_text(self.stmt.handle, idx);
                if ptr.is_null() {
                    return String::new();
                }
                let len = sqlite3_column_bytes(self.stmt.handle, idx).max(0) as usize;
                let slice = std::slice::from_raw_parts(ptr, len);
                String::from_utf8_lossy(slice).into_owned()
            }
        }

        pub fn blob(&self, col: usize) -> Vec<u8> {
            let idx = col as c_int;
            unsafe {
                let ptr = sqlite3_column_blob(self.stmt.handle, idx);
                let len = sqlite3_column_bytes(self.stmt.handle, idx).max(0) as usize;
                if ptr.is_null() || len == 0 {
                    return Vec::new();
                }
                std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec()
            }
        }

        pub fn int64(&self, col: usize) -> i64 {
            unsafe { sqlite3_column_int64(self.stmt.handle, col as c_int) }
        }
    }

    #[cfg(test)]
    pub(crate) fn exec_test_sql(path: &Path, sql: &str) -> Result<(), String> {
        let c_path = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|_| "invalid test db path".to_owned())?;
        let mut db: *mut sqlite3 = ptr::null_mut();
        let rc = unsafe {
            sqlite3_open_v2(
                c_path.as_ptr(),
                &mut db,
                SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE,
                ptr::null(),
            )
        };
        if rc != SQLITE_OK {
            let err = last_error(db);
            if !db.is_null() {
                unsafe {
                    sqlite3_close(db);
                }
            }
            return Err(err);
        }
        let c_sql = CString::new(sql).map_err(|_| "invalid sql".to_owned())?;
        let mut errmsg: *mut c_char = ptr::null_mut();
        let exec_rc = unsafe {
            sqlite3_exec(db, c_sql.as_ptr(), ptr::null(), ptr::null_mut(), &mut errmsg)
        };
        let err = if !errmsg.is_null() {
            let msg = unsafe { CStr::from_ptr(errmsg) }.to_string_lossy().into_owned();
            unsafe {
                sqlite3_free(errmsg.cast());
            }
            Some(msg)
        } else {
            None
        };
        unsafe {
            sqlite3_close(db);
        }
        if exec_rc != SQLITE_OK {
            return Err(err.unwrap_or_else(|| "sqlite exec failed".to_owned()));
        }
        Ok(())
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::path::Path;

    pub struct ReadOnlyDb;
    pub struct Row<'a> {
        _marker: std::marker::PhantomData<&'a ()>,
    }

    impl ReadOnlyDb {
        pub fn open(_path: &Path) -> Result<Self, String> {
            Err("system browser sqlite reading is currently implemented for macOS".into())
        }

        pub fn query_map<T>(
            &self,
            _sql: &str,
            _map: impl FnMut(Row<'_>) -> Option<T>,
        ) -> Result<Vec<T>, String> {
            Ok(Vec::new())
        }
    }

    impl Row<'_> {
        pub fn text(&self, _col: usize) -> String {
            String::new()
        }

        pub fn blob(&self, _col: usize) -> Vec<u8> {
            Vec::new()
        }

        pub fn int64(&self, _col: usize) -> i64 {
            0
        }
    }
}

pub use imp::ReadOnlyDb;
#[cfg(all(test, target_os = "macos"))]
pub(crate) use imp::exec_test_sql;

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use tempfile::TempDir;

    use super::{ReadOnlyDb, copy_db_to_temp, exec_test_sql};

    #[test]
    fn reads_rows_from_copied_sqlite_database() {
        let dir = TempDir::new().unwrap();
        let db_path = dir.path().join("sample.db");
        exec_test_sql(
            &db_path,
            "CREATE TABLE items(name TEXT, raw BLOB, num INTEGER);
             INSERT INTO items VALUES('hello', X'763130616263', 42);",
        )
        .unwrap();

        let (_tmp, copied) = copy_db_to_temp(&db_path).unwrap();
        let db = ReadOnlyDb::open(&copied).unwrap();
        let rows = db
            .query_map("SELECT name, raw, num FROM items", |row| {
                Some((row.text(0), row.blob(1), row.int64(2)))
            })
            .unwrap();
        assert_eq!(rows, vec![("hello".to_owned(), b"v10abc".to_vec(), 42)]);
    }
}
