//! The Microsoft Store version. Windows puts new files of a packaged app into a
//! private folder but changes existing ones in place, which could separate the
//! files of one database. This version therefore has its own folder and copies
//! the data of a normal installation once.
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::error::{AppError, Result};

/// The data folder of the Store version, `None` in every other build.
pub fn data_directory() -> Option<PathBuf> {
    let packages = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Packages");
    Some(packages.join(family_name()?).join("LocalState"))
}

#[cfg(not(windows))]
fn family_name() -> Option<String> {
    None
}

#[cfg(windows)]
fn family_name() -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;

    // Names have at most 64 characters, and a zero follows.
    let mut name = [0; 65];
    let mut length = name.len() as u32;
    // SAFETY: the pointers are valid and `length` is the size of the buffer.
    let result = unsafe { GetCurrentPackageFamilyName(&mut length, name.as_mut_ptr()) };
    (result == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&name[..length as usize - 1]))
}

/// Copies the database of a normal installation unless there is one already.
pub fn import(from: &Path, to: &Path) -> Result<()> {
    if to.exists() || !from.exists() {
        return Ok(());
    }
    // An interrupted copy must not look like a complete one.
    let part = to.with_extension("import");
    let failed = |error: &dyn std::fmt::Display| {
        AppError::new(crate::error::Category::LocalPersistence, format!("Could not copy the saved data: {error}"))
    };
    if part.exists() {
        std::fs::remove_file(&part).map_err(|error| failed(&error))?;
    }
    let copy = || {
        let database = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        database.busy_timeout(Duration::from_secs(5))?;
        // Includes changes that are still in the write-ahead log.
        database.execute("VACUUM INTO ?1", [part.to_string_lossy()])
    };
    copy().map_err(|error| failed(&error))?;
    std::fs::rename(&part, to).map_err(|error| failed(&error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Database;

    #[test]
    fn saved_data_is_copied_once() {
        let directory = tempfile::tempdir().unwrap();
        let (from, to) = (directory.path().join("from.db"), directory.path().join("to.db"));
        import(&from, &to).unwrap();
        assert!(!to.exists(), "there is nothing to copy");

        // Still open, so the change is only in the write-ahead log.
        let original = Database::open(&from).unwrap();
        original.set_setting("key", "first").unwrap();
        std::fs::write(to.with_extension("import"), "interrupted").unwrap();
        import(&from, &to).unwrap();
        assert_eq!(Database::open(&to).unwrap().setting("key").unwrap().as_deref(), Some("first"));

        original.set_setting("key", "second").unwrap();
        import(&from, &to).unwrap();
        assert_eq!(Database::open(&to).unwrap().setting("key").unwrap().as_deref(), Some("first"));
    }
}
