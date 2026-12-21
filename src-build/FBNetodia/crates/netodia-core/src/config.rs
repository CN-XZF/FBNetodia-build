use std::path::{Path, PathBuf};

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone)]
pub struct Paths {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub settings_path: PathBuf,
    pub view_state_path: PathBuf,
    pub queue_path: PathBuf,
    pub search_history_path: PathBuf,
    pub artwork_dir: PathBuf,
    pub artists_dir: PathBuf,
    /// Sheets `library::lyrics` fetched, and markers for the tracks it asked about and got
    /// nothing for.
    ///
    /// Its own directory rather than a table: nothing else in the tree names these files, so the
    /// filesystem is the whole index and the retention sweep needs no reference set, which is the
    /// half of the artwork store that costs the most to get right.
    pub lyrics_dir: PathBuf,
    /// Pre-migration copies of [`Self::db_path`], written by
    /// `database::backup`. Its own directory so the retention sweep runs
    /// somewhere the live database and its `-wal`/`-shm` sidecars aren't.
    pub backups_dir: PathBuf,
    /// The rolling log files `services::platform::logging` writes and the crash reports
    /// `services::platform::crash_report` drops beside them. One directory rather than
    /// two, so "Open log folder" shows a reporter everything at once — the two
    /// naming schemes don't overlap and each sweep is gated on its own.
    pub logs_dir: PathBuf,
}

/// The folder an installed `FBNetodia` owns under the platform's data directory.
const DATA_DIR_NAME: &str = "FengBroMusic";

/// Its sibling for a build run out of the source tree.
///
/// A migration is applied on the first boot that carries it and is not reversible, so a
/// branch-local one leaves the *installed* Netodia unable to open its own database until that
/// branch ships. Separate roots is the only fix that doesn't ask the developer to remember
/// anything: a dev build has its own database, settings, queue and artwork store, and the
/// single-instance claim keys on the root, so the two can run side by side.
const DEV_DATA_DIR_NAME: &str = "FengBroMusic-dev";

/// Overrides the whole choice above, for the cases the build shape can't answer: pointing a dev
/// build at real data to reproduce something, or an installed one at a copy.
///
/// Normalized before anything reads it, because `single_instance` hashes the root *as spelled* and
/// two spellings of one directory are two writers on one database: absolute, since a relative value
/// moves with the working directory a `.desktop` and a terminal launch disagree about, and
/// component-collected, since `absolute` keeps a trailing separator on purpose. `..` and symlinks
/// survive both, `canonicalize` being the only answer and not worth the disk touch.
pub const DATA_DIR_ENV: &str = "FENGBROMUSIC_DATA_DIR";

pub const IMPORTED_PROFILE: &str = "imported-library-v1";

/// Known former profiles. Discovery reads these roots only after the player is launched.
pub fn legacy_roots() -> impl Iterator<Item = PathBuf> {
    let names = if crate::utils::exe::is_dev_build() {
        ["FBNetodia-dev", "Netodia-dev"]
    } else {
        ["FBNetodia", "Netodia"]
    };
    dirs::data_dir().into_iter().flat_map(move |base| names.map(|name| base.join(name)))
}

fn validate_root(root: &Path) -> AppResult<()> {
    // Resolve existing ancestors so a symlink or a '..' suffix cannot aim an override
    // at the former player's profile. Compare both installed and development roots.
    let root = canonical_with_missing_tail(root)?;
    let defaults = dirs::data_dir().into_iter().flat_map(|base| {
        ["FBNetodia", "FBNetodia-dev", "Netodia", "Netodia-dev"].map(|name| base.join(name))
    });
    let legacy_override =
        std::env::var_os("NETODIA_DATA_DIR").filter(|value| !value.is_empty()).map(PathBuf::from);
    for old in defaults.chain(legacy_override) {
        let old = canonical_with_missing_tail(&std::path::absolute(old)?)?;
        let overlaps = if cfg!(windows) {
            let root = PathBuf::from(root.to_string_lossy().to_lowercase());
            let old = PathBuf::from(old.to_string_lossy().to_lowercase());
            root.starts_with(&old) || old.starts_with(&root)
        } else {
            root.starts_with(&old) || old.starts_with(&root)
        };
        if overlaps {
            return Err(AppError::Settings(
                "The data directory overlaps a legacy player profile".into(),
            ));
        }
    }
    Ok(())
}

fn canonical_with_missing_tail(path: &Path) -> std::io::Result<PathBuf> {
    if path.components().any(|part| matches!(part, std::path::Component::ParentDir)) {
        return path.canonicalize();
    }
    let mut parts = Vec::new();
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(mut resolved) => {
                resolved.extend(parts.into_iter().rev());
                return Ok(resolved.components().collect());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(part) = ancestor.file_name() {
                    parts.push(part);
                }
            }
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::NotFound))
}

impl Paths {
    /// Resolves every path Netodia owns under the user's data directory,
    /// creating the directories it names.
    pub fn resolve() -> AppResult<Self> {
        let root = Self::data_root()?;
        validate_root(&root)?;
        let preliminary = Self::rooted_at(root);
        for path in [
            &preliminary.db_path,
            &preliminary.settings_path,
            &preliminary.view_state_path,
            &preliminary.queue_path,
            &preliminary.search_history_path,
            &preliminary.artwork_dir,
            &preliminary.artists_dir,
            &preliminary.lyrics_dir,
            &preliminary.backups_dir,
            &preliminary.logs_dir,
        ] {
            validate_root(path)?;
        }
        let imported = preliminary.clone().with_imported_library();
        validate_root(&imported.db_path)?;
        validate_root(&imported.settings_path)?;
        preliminary.create_dirs()?;
        #[cfg(windows)]
        let canonical = dunce::canonicalize(preliminary.data_dir)?;
        #[cfg(not(windows))]
        let canonical = preliminary.data_dir.canonicalize()?;
        Ok(Self::rooted_at(canonical))
    }

    /// The root [`resolve`](Self::resolve) hands to [`rooted_at`](Self::rooted_at).
    fn data_root() -> AppResult<PathBuf> {
        Self::data_root_for(crate::utils::exe::is_dev_build())
    }

    /// The half a test can drive, with the one answer it cannot steer passed in: a test binary
    /// carries `debug_assertions`, so [`is_dev_build`](crate::utils::exe::is_dev_build) is pinned to
    /// `true` there and the installed branch below would otherwise never run.
    ///
    /// The environment read stays here rather than being lifted with it, so a test still proves
    /// [`DATA_DIR_ENV`] is the variable actually consulted rather than only the mapping.
    fn data_root_for(is_dev: bool) -> AppResult<PathBuf> {
        if let Some(root) = std::env::var_os(DATA_DIR_ENV).filter(|root| !root.is_empty()) {
            return Ok(std::path::absolute(root)?.components().collect());
        }
        let name = if is_dev { DEV_DATA_DIR_NAME } else { DATA_DIR_NAME };
        Ok(dirs::data_dir()
            .ok_or_else(|| AppError::Settings("could not resolve user data directory".into()))?
            .join(name))
    }

    /// Derives every path Netodia owns from `data_dir`, touching no disk —
    /// [`create_dirs`](Self::create_dirs) is the half that does.
    ///
    /// Split out so a test can root the tree in a `TempDir` directly. Steering
    /// `dirs::data_dir()` through `XDG_DATA_HOME` instead is a process-global
    /// mutation, which an integration test can only reach through `unsafe`.
    #[must_use]
    pub fn rooted_at(data_dir: PathBuf) -> Self {
        Self {
            db_path: data_dir.join("netodia.db"),
            settings_path: data_dir.join("settings.json"),
            view_state_path: data_dir.join("views.json"),
            queue_path: data_dir.join("queue.json"),
            search_history_path: data_dir.join("search_history.json"),
            artwork_dir: data_dir.join("artwork"),
            artists_dir: data_dir.join("artists"),
            lyrics_dir: data_dir.join("lyrics"),
            backups_dir: data_dir.join("backups"),
            logs_dir: data_dir.join("logs"),
            data_dir,
        }
    }

    /// Use the database and settings published by the first-run import. The application
    /// root still owns the instance lock, caches, logs and all other state.
    #[must_use]
    pub fn with_imported_library(mut self) -> Self {
        let profile = self.data_dir.join(IMPORTED_PROFILE);
        // Earlier imports kept queue.json in the root. Preserve that layout
        // unless the import published a validated queue in its own directory.
        let queue = profile.join("queue.json");
        if queue.is_file() {
            self.queue_path = queue;
        }
        self.db_path = profile.join("netodia.db");
        self.settings_path = profile.join("settings.json");
        self
    }

    /// Creates the data directory and every subdirectory under it.
    pub fn create_dirs(&self) -> AppResult<()> {
        for dir in [
            &self.data_dir,
            &self.artwork_dir,
            &self.artists_dir,
            &self.lyrics_dir,
            &self.backups_dir,
            &self.logs_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "tests/config_tests.rs"]
mod tests;
