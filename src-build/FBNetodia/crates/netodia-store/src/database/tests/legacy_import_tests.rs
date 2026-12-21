use netodia_core::config::Paths;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};

use super::*;

#[tokio::test]
async fn imports_committed_wal_data_and_keeps_playlist_order_and_source() -> AppResult<()> {
    let root = tempfile::tempdir()?;
    let old = Paths::rooted_at(root.path().join("old"));
    let staged = Paths::rooted_at(root.path().join("staged"));
    old.create_dirs()?;
    staged.create_dirs()?;
    let legacy = super::super::init_database(&old).await?;
    let new = super::super::init_database(&staged).await?;
    let folder = root.path().join("music");
    let mut writer = legacy.write().begin().await?;
    sqlx::query("INSERT INTO folders (id,path,added_at) VALUES (1,?,'today')")
        .bind(folder.to_string_lossy().as_ref())
        .execute(&mut *writer)
        .await?;
    for (id, name) in [(1, "a.flac"), (2, "b.flac")] {
        let path = folder.join(name);
        sqlx::query(
            "INSERT INTO tracks (id,file_path,file_name,title,folder_id,date_added,artwork_path)
             VALUES (?,?,?,?,1,'today','old-cache.png')",
        )
        .bind(id)
        .bind(path.to_string_lossy().as_ref())
        .bind(name)
        .bind(name)
        .execute(&mut *writer)
        .await?;
    }
    sqlx::query(
        "INSERT INTO playlists (id,name,created_at,updated_at) VALUES (1,'Test','today','today')",
    )
    .execute(&mut *writer)
    .await?;
    sqlx::query(
        "INSERT INTO playlist_items (playlist_id,track_id,position,added_at)
         VALUES (1,1,1,'today'), (1,2,0,'today')",
    )
    .execute(&mut *writer)
    .await?;
    writer.commit().await?;

    copy(&old.db_path, &new).await?;
    verify(&new).await?;
    let order: Vec<i64> =
        sqlx::query_scalar("SELECT track_id FROM playlist_items ORDER BY position")
            .fetch_all(new.read())
            .await?;
    assert_eq!(order, [2, 1]);
    let imported = folders(&new).await?.pop().ok_or_else(|| {
        netodia_core::error::AppError::Validation("Missing imported folder".into())
    })?;
    assert_eq!(missing_count(&new, imported.id).await?, 2);
    let replacement = root.path().join("relocated");
    std::fs::create_dir(&replacement)?;
    assert!(relocate(&new, &imported, replacement.clone()).await.is_err());
    for name in ["a.flac", "b.flac"] {
        std::fs::write(replacement.join(name), b"fixture")?;
    }
    relocate(&new, &imported, replacement).await?;
    assert_eq!(missing_count(&new, imported.id).await?, 0);
    let old_art: String = sqlx::query_scalar("SELECT artwork_path FROM tracks WHERE id = 1")
        .fetch_one(legacy.read())
        .await?;
    let new_art: Option<String> =
        sqlx::query_scalar("SELECT artwork_path FROM tracks WHERE id = 1")
            .fetch_one(new.read())
            .await?;
    assert_eq!(old_art, "old-cache.png");
    assert_eq!(new_art, None);
    legacy.close().await;
    new.close().await;
    Ok(())
}

#[tokio::test]
async fn corrupt_or_locked_source_leaves_staging_retryable() -> AppResult<()> {
    let root = tempfile::tempdir()?;
    let stage = Paths::rooted_at(root.path().join("stage"));
    let old = Paths::rooted_at(root.path().join("old"));
    stage.create_dirs()?;
    old.create_dirs()?;
    let new = super::super::init_database(&stage).await?;
    std::fs::write(&old.db_path, b"not SQLite")?;
    assert!(copy(&old.db_path, &new).await.is_err());
    std::fs::remove_file(&old.db_path)?;
    let initialized = super::super::init_database(&old).await?;
    initialized.close().await;

    let mut locker = SqliteConnection::connect_with(
        &SqliteConnectOptions::new().filename(&old.db_path).journal_mode(SqliteJournalMode::Delete),
    )
    .await?;
    sqlx::query("BEGIN EXCLUSIVE").execute(&mut locker).await?;
    assert!(copy(&old.db_path, &new).await.is_err());
    sqlx::query("ROLLBACK").execute(&mut locker).await?;
    locker.close().await?;

    copy(&old.db_path, &new).await?;
    assert!(folders(&new).await?.is_empty());
    new.close().await;
    Ok(())
}
