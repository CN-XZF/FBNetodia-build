//! First-run import, before the player opens the live `SQLite` connection.

use std::path::Path;

use netodia_app::services::settings::{self, SettingsData};
use netodia_core::config::{IMPORTED_PROFILE, Paths, legacy_roots};
use netodia_core::error::{AppError, AppResult};
use netodia_store::database::{self, DbPool, legacy_import};
use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use tokio::runtime::Runtime;

const SKIPPED: &str = "legacy-import-skipped-v1";

pub fn prepare(paths: Paths, runtime: &Runtime, owns_instance: bool) -> AppResult<Option<Paths>> {
    if paths.data_dir.join(IMPORTED_PROFILE).try_exists()? {
        return Ok(Some(paths.with_imported_library()));
    }
    if !is_fresh(&paths)? {
        return Ok(Some(paths));
    }
    let Some(source) = legacy_roots().find(|root| root.join("netodia.db").is_file()) else {
        return Ok(Some(paths));
    };
    if !owns_instance {
        return Err(AppError::Settings("Could not reserve the new profile for import".into()));
    }
    let chinese = SettingsData::default().locale == "zh_CN";
    let choose = if chinese {
        format!(
            "检测到旧版资料：{}\n\n是否导入本地音乐、歌单和兼容设置？网易云音乐需要重新登录。选择「否」可全新开始，选择「取消」可稍后决定。",
            source.display()
        )
    } else {
        format!(
            "Found an older library at {}.\n\nImport local music, playlists and compatible settings? Sign in to NetEase Cloud Music again. Choose No to start fresh or Cancel to decide later.",
            source.display()
        )
    };
    match choose_import(&choose, MessageLevel::Info) {
        MessageDialogResult::Yes => {}
        MessageDialogResult::No => {
            mark_skipped(&paths)?;
            return Ok(Some(paths));
        }
        _ => return Ok(None),
    }

    loop {
        match stage_and_activate(&paths, &source, runtime, chinese) {
            Ok(true) => return Ok(Some(paths.with_imported_library())),
            Ok(false) => return Ok(None),
            Err(error) => {
                log::warn!("Legacy library import failed: {error}");
                let retry = if chinese {
                    "未能导入旧版资料。请检查旧版资料是否可读，或关闭旧版后重试。选择「否」可全新开始，选择「取消」可稍后重试。"
                } else {
                    "The library could not be imported. Check that the old library is readable, or close the old player and retry. Choose No to start fresh or Cancel to try later."
                };
                match choose_import(retry, MessageLevel::Warning) {
                    MessageDialogResult::Yes => {}
                    MessageDialogResult::No => {
                        mark_skipped(&paths)?;
                        return Ok(Some(paths));
                    }
                    _ => return Ok(None),
                }
            }
        }
    }
}

fn choose_import(text: &str, level: MessageLevel) -> MessageDialogResult {
    MessageDialog::new()
        .set_title("Feng Bro Music")
        .set_level(level)
        .set_description(text)
        .set_buttons(MessageButtons::YesNoCancel)
        .show()
}

fn is_fresh(paths: &Paths) -> AppResult<bool> {
    for path in [
        paths.db_path.clone(),
        paths.settings_path.clone(),
        paths.view_state_path.clone(),
        paths.queue_path.clone(),
        paths.data_dir.join(IMPORTED_PROFILE),
        paths.data_dir.join(SKIPPED),
    ] {
        if path.try_exists()? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn mark_skipped(paths: &Paths) -> AppResult<()> {
    std::fs::File::create_new(paths.data_dir.join(SKIPPED))?.sync_all()?;
    Ok(())
}

fn confirm(text: &str, level: MessageLevel) -> bool {
    MessageDialog::new()
        .set_title("Feng Bro Music")
        .set_level(level)
        .set_description(text)
        .set_buttons(MessageButtons::YesNo)
        .show()
        == MessageDialogResult::Yes
}

fn stage_and_activate(
    paths: &Paths,
    source: &Path,
    runtime: &Runtime,
    chinese: bool,
) -> AppResult<bool> {
    let stage = tempfile::Builder::new().prefix(".legacy-import-").tempdir_in(&paths.data_dir)?;
    let staged = Paths::rooted_at(stage.path().join("profile"));
    staged.create_dirs()?;
    let db = runtime.block_on(database::init_database(&staged))?;
    let result = fill_staging(&staged, source, runtime, &db, chinese);
    runtime.block_on(db.close());
    if !result? {
        return Ok(false);
    }
    publish(paths, &staged)
}

fn publish(paths: &Paths, staged: &Paths) -> AppResult<bool> {
    if !is_fresh(paths)? {
        return Err(AppError::Settings("A new library already exists".into()));
    }
    // The sibling rename publishes the database and settings together. The instance
    // listener remains owned by main throughout this function.
    std::fs::rename(&staged.data_dir, paths.data_dir.join(IMPORTED_PROFILE))?;
    Ok(true)
}

fn fill_staging(
    staged: &Paths,
    source: &Path,
    runtime: &Runtime,
    db: &DbPool,
    chinese: bool,
) -> AppResult<bool> {
    runtime.block_on(legacy_import::copy(&source.join("netodia.db"), db))?;
    let missing = resolve_missing_files(runtime, db, chinese)?;
    let finish = if chinese {
        format!(
            "仍有 {missing} 首曲目找不到原文件。保留这些曲目引用并完成导入？选择「否」将放弃本次导入。"
        )
    } else {
        format!(
            "{missing} tracks still have missing files. Keep their references and finish importing? Choose No to discard this import."
        )
    };
    if missing > 0 && !confirm(&finish, MessageLevel::Warning) {
        return Ok(false);
    }
    runtime.block_on(legacy_import::verify(db))?;
    let legacy = Paths::rooted_at(source.to_path_buf());
    runtime.block_on(netodia_app::library::queue::import_legacy_queue(db, &legacy, staged))?;
    let old = settings::read_settings(&legacy)?;
    settings::mutate_settings(staged, |new| {
        new.volume = old.volume;
        new.ui_scale_percent = old.ui_scale_percent;
        if netodia_core::entities::locale::SUPPORTED_LOCALES.contains(&old.locale.as_str()) {
            new.locale = old.locale;
        }
        new.playback.gapless_playback = old.playback.gapless_playback;
        new.playback.cloud_quality = old.playback.cloud_quality;
        new.playback.cloud_highest_source = old.playback.cloud_highest_source;
        // A startup reconcile may remove missing tracks, taking their playlist entries with them.
        new.library.folder_watching_enabled = missing == 0 && old.library.folder_watching_enabled;
    })?;
    Ok(true)
}

fn resolve_missing_files(runtime: &Runtime, db: &DbPool, chinese: bool) -> AppResult<usize> {
    let mut unresolved = 0;
    for folder in runtime.block_on(legacy_import::folders(db))? {
        let missing = runtime.block_on(legacy_import::missing_count(db, folder.id))?;
        if missing > 0 && !relink_folder(runtime, db, &folder, missing, chinese) {
            unresolved += missing;
        }
    }
    Ok(unresolved)
}

fn relink_folder(
    runtime: &Runtime,
    db: &DbPool,
    folder: &legacy_import::LibraryFolder,
    missing: usize,
    chinese: bool,
) -> bool {
    let mut prompt = if chinese {
        format!("{} 中有 {missing} 首曲目找不到文件。现在重新定位此音乐文件夹？", folder.path)
    } else {
        format!("{missing} tracks are missing from {}. Locate this music folder now?", folder.path)
    };
    while confirm(&prompt, MessageLevel::Warning) {
        let title = if chinese { "重新定位音乐文件夹" } else { "Locate music folder" };
        let Some(replacement) = rfd::FileDialog::new().set_title(title).pick_folder() else {
            break;
        };
        match runtime.block_on(legacy_import::relocate(db, folder, replacement)) {
            Ok(()) => return true,
            Err(error) => log::warn!("Could not relocate imported tracks: {error}"),
        }
        prompt = if chinese {
            "无法匹配文件夹中的全部曲目。是否选择另一个文件夹？".into()
        } else {
            "Could not match all tracks in this folder. Choose another folder?".into()
        };
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_or_existing_data_blocks_import() -> AppResult<()> {
        let dir = tempfile::tempdir()?;
        let paths = Paths::rooted_at(dir.path().to_path_buf());
        assert!(is_fresh(&paths)?);
        mark_skipped(&paths)?;
        assert!(!is_fresh(&paths)?);
        std::fs::remove_file(dir.path().join(SKIPPED))?;
        std::fs::write(&paths.settings_path, b"new settings")?;
        assert!(!is_fresh(&paths)?);
        Ok(())
    }

    #[test]
    fn staging_is_inactive_until_published_and_cannot_be_republished() -> AppResult<()> {
        let root = tempfile::tempdir()?;
        let paths = Paths::rooted_at(root.path().to_path_buf());
        {
            let interrupted = tempfile::tempdir_in(root.path())?;
            std::fs::write(interrupted.path().join("netodia.db"), b"interrupted")?;
            assert!(is_fresh(&paths)?);
        }

        let stage = tempfile::tempdir_in(root.path())?;
        let staged = Paths::rooted_at(stage.path().join("profile"));
        std::fs::create_dir(&staged.data_dir)?;
        std::fs::write(&staged.db_path, b"new database")?;
        std::fs::write(&staged.settings_path, b"new settings")?;
        assert!(publish(&paths, &staged)?);
        assert!(!is_fresh(&paths)?);
        assert!(publish(&paths, &staged).is_err());
        let active = paths.with_imported_library();
        assert_eq!(std::fs::read(active.db_path)?, b"new database");
        assert_eq!(std::fs::read(active.settings_path)?, b"new settings");
        Ok(())
    }

    #[test]
    fn publish_keeps_existing_profile() -> AppResult<()> {
        let root = tempfile::tempdir()?;
        let paths = Paths::rooted_at(root.path().to_path_buf());
        let stage = Paths::rooted_at(root.path().join("staged"));
        std::fs::write(&paths.db_path, b"existing database")?;
        assert!(publish(&paths, &stage).is_err());
        assert_eq!(std::fs::read(paths.db_path)?, b"existing database");
        Ok(())
    }
}
