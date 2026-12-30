//! Phase 5: migrate legacy application data after the product rename.
//!
//! The desktop app identifier changed from `com.agentswarm.app` (and, before
//! that, `com.miragenty.app`) to `com.codeagentcli.desktop`. Tauri derives
//! `app_data_dir()` from the identifier, so an existing installation would
//! silently look at an empty directory and appear to have lost its missions,
//! config, and logs.
//!
//! On first launch we copy a legacy data directory into the new one if (and
//! only if) the new directory does not already contain a database. Existing
//! files in the new directory are never overwritten, which keeps a fresh
//! install safe if the user had already started using it before an upgrade.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Identifiers used by earlier releases, newest first.
pub const LEGACY_IDENTIFIERS: &[&str] = &["com.agentswarm.app", "com.miragenty.app"];

/// Database filename created by [`crate::db::Database::open`].
const DB_FILENAME: &str = "agent_swarm.db";

/// Marker written into the migrated-to directory once a legacy copy succeeds.
const MIGRATION_MARKER: &str = ".data-migrated-from";

/// Migrates from any known legacy sibling directory of `new_data_dir`.
///
/// Returns the source directory when a copy was performed.
pub fn migrate_from_legacy_identifiers(new_data_dir: &Path) -> io::Result<Option<PathBuf>> {
    let legacy_dirs = candidate_legacy_dirs(new_data_dir);
    migrate_legacy_data_dir(new_data_dir, &legacy_dirs)
}

/// Sibling directories that earlier identifiers would have used on this platform.
pub fn candidate_legacy_dirs(new_data_dir: &Path) -> Vec<PathBuf> {
    match new_data_dir.parent() {
        Some(parent) => LEGACY_IDENTIFIERS
            .iter()
            .map(|id| parent.join(id))
            .collect(),
        None => Vec::new(),
    }
}

/// Copies the first usable legacy data directory into `new_data_dir`.
///
/// A legacy directory is usable only when it contains `agent_swarm.db`.
/// Migrations are skipped if `new_data_dir` already has a database, or if an
/// earlier migration marker is already present.
pub fn migrate_legacy_data_dir(
    new_data_dir: &Path,
    legacy_dirs: &[PathBuf],
) -> io::Result<Option<PathBuf>> {
    if new_data_dir.join(DB_FILENAME).exists()
        || new_data_dir.join(MIGRATION_MARKER).exists()
    {
        return Ok(None);
    }

    let Some(source) = legacy_dirs
        .iter()
        .find(|dir| dir != &new_data_dir && dir.join(DB_FILENAME).is_file())
    else {
        return Ok(None);
    };

    fs::create_dir_all(new_data_dir)?;
    copy_dir_recursive(source, new_data_dir)?;

    let source_label = source
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| source.display().to_string());
    fs::write(
        new_data_dir.join(MIGRATION_MARKER),
        format!("migrated-from={source_label}\n"),
    )?;

    Ok(Some(source.clone()))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());

        // Skip symlinks: copying them could either duplicate external trees or
        // produce dangling links in the new data directory.
        if file_type.is_symlink() {
            continue;
        }
        if src_path.file_name().is_some_and(|n| n == MIGRATION_MARKER) {
            continue;
        }
        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if file_type.is_file() {
            if dst_path.exists() {
                // Never overwrite anything the new install already created.
                continue;
            }
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    #[test]
    fn migrates_legacy_database_and_nested_files_when_new_dir_is_empty() {
        let root = tempdir().unwrap();
        let new_dir = root.path().join("com.codeagentcli.desktop");
        let legacy = root.path().join("com.agentswarm.app");
        write(&legacy.join(DB_FILENAME), "legacy-db");
        write(&legacy.join("config.json"), "{\"theme\":\"dark\"}");
        write(&legacy.join("logs").join("app.log"), "hello");

        let source = migrate_from_legacy_identifiers(&new_dir).unwrap();
        assert_eq!(source, Some(legacy));
        assert_eq!(
            fs::read_to_string(new_dir.join(DB_FILENAME)).unwrap(),
            "legacy-db"
        );
        assert_eq!(
            fs::read_to_string(new_dir.join("config.json")).unwrap(),
            "{\"theme\":\"dark\"}"
        );
        assert_eq!(
            fs::read_to_string(new_dir.join("logs").join("app.log")).unwrap(),
            "hello"
        );
        assert!(new_dir.join(MIGRATION_MARKER).exists());
    }

    #[test]
    fn prefers_newest_legacy_identifier() {
        let root = tempdir().unwrap();
        let new_dir = root.path().join("com.codeagentcli.desktop");
        let agentswarm = root.path().join("com.agentswarm.app");
        let miragenty = root.path().join("com.miragenty.app");
        write(&agentswarm.join(DB_FILENAME), "agentswarm-db");
        write(&miragenty.join(DB_FILENAME), "miragenty-db");

        let source = migrate_from_legacy_identifiers(&new_dir).unwrap();
        assert_eq!(source, Some(agentswarm));
        assert_eq!(
            fs::read_to_string(new_dir.join(DB_FILENAME)).unwrap(),
            "agentswarm-db"
        );
    }

    #[test]
    fn does_not_touch_existing_new_database() {
        let root = tempdir().unwrap();
        let new_dir = root.path().join("com.codeagentcli.desktop");
        let legacy = root.path().join("com.agentswarm.app");
        write(&new_dir.join(DB_FILENAME), "new-db");
        write(&legacy.join(DB_FILENAME), "legacy-db");
        write(&legacy.join("config.json"), "legacy-config");

        let source = migrate_from_legacy_identifiers(&new_dir).unwrap();
        assert!(source.is_none());
        assert_eq!(
            fs::read_to_string(new_dir.join(DB_FILENAME)).unwrap(),
            "new-db"
        );
        assert!(!new_dir.join("config.json").exists());
    }

    #[test]
    fn merges_missing_files_without_overwriting_existing_ones() {
        let root = tempdir().unwrap();
        let new_dir = root.path().join("com.codeagentcli.desktop");
        let legacy = root.path().join("com.agentswarm.app");
        write(&new_dir.join("config.json"), "new-config");
        write(&legacy.join(DB_FILENAME), "legacy-db");
        write(&legacy.join("config.json"), "legacy-config");

        let source = migrate_legacy_data_dir(&new_dir, &[legacy]).unwrap();
        assert!(source.is_some());
        assert_eq!(
            fs::read_to_string(new_dir.join(DB_FILENAME)).unwrap(),
            "legacy-db"
        );
        assert_eq!(
            fs::read_to_string(new_dir.join("config.json")).unwrap(),
            "new-config"
        );
    }

    #[test]
    fn skips_directories_without_a_database() {
        let root = tempdir().unwrap();
        let new_dir = root.path().join("com.codeagentcli.desktop");
        let legacy = root.path().join("com.agentswarm.app");
        write(&legacy.join("config.json"), "legacy-config");

        let source = migrate_from_legacy_identifiers(&new_dir).unwrap();
        assert!(source.is_none());
        assert!(!new_dir.join("config.json").exists());
    }

    #[test]
    fn never_migrates_twice_using_marker() {
        let root = tempdir().unwrap();
        let new_dir = root.path().join("com.codeagentcli.desktop");
        let legacy = root.path().join("com.agentswarm.app");
        write(&legacy.join(DB_FILENAME), "legacy-db");
        write(&new_dir.join(MIGRATION_MARKER), "migrated-from=old\n");

        let source = migrate_from_legacy_identifiers(&new_dir).unwrap();
        assert!(source.is_none());
    }
}
