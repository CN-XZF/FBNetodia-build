//! Transfer only local library data into a freshly migrated database.

use std::path::{Path, PathBuf};

use netodia_core::error::{AppError, AppResult};
use sqlx::sqlite::SqliteConnection;
use sqlx::{AssertSqlSafe, Connection};

use super::DbPool;

// Columns absent from older schemas keep the new schema's defaults. Derived counts,
// cached images, radio data and all other tables are deliberately outside this list.
const TABLES: &[(&str, &str)] = &[
    ("folders", "id path is_enabled added_at last_scanned"),
    ("artists", "id name sort_name musicbrainz_id"),
    (
        "albums",
        "id name sort_name artist_id year disc_count is_compilation musicbrainz_id artist_credit \
         label catalog_number barcode media release_type release_country musicbrainz_release_group_id",
    ),
    ("genres", "id name"),
    (
        "tracks",
        "id file_path file_name file_hash title artist album_artist album genre track_number \
         disc_number year comment bpm musicbrainz_track_id musicbrainz_release_id original_year \
         replaygain_track_gain replaygain_track_peak replaygain_album_gain replaygain_album_peak \
         duration_ms file_size codec bitrate channels sample_rate bit_depth play_count skip_count \
         rating is_favorite last_played last_position album_id artist_id genre_id folder_id \
         date_added date_modified sort_key credits release_date original_date track_total disc_total \
         disc_subtitle subtitle isrc initial_key mood work movement movement_number movement_total \
         grouping language copyright musicbrainz_release_track_id",
    ),
    ("album_artists", "album_id artist_id position join_phrase"),
    ("track_artists", "track_id artist_id position join_phrase"),
    ("track_credits", "track_id artist_id role detail position"),
    ("track_genres", "track_id genre_id position"),
    ("playlists", "id name description is_smart smart_criteria created_at updated_at"),
    ("playlist_items", "id playlist_id track_id position added_at"),
];

fn invalid(message: &str) -> AppError {
    AppError::Validation(message.into())
}

/// Attach a WAL-aware, read-only source. All source reads and destination writes use the
/// same `SQLite` transaction, so playlist order and its track references share a snapshot.
pub async fn copy(source: &Path, target: &DbPool) -> AppResult<()> {
    let mut uri =
        url::Url::from_file_path(source).map_err(|()| invalid("Invalid legacy database path"))?;
    uri.query_pairs_mut().append_pair("mode", "ro");
    let mut conn = target.write().acquire().await?;
    sqlx::query("ATTACH DATABASE ? AS legacy").bind(uri.as_str()).execute(&mut *conn).await?;
    let result = copy_snapshot(&mut conn).await;
    let detached = sqlx::query("DETACH DATABASE legacy").execute(&mut *conn).await;
    result?;
    detached?;
    Ok(())
}

async fn copy_snapshot(conn: &mut SqliteConnection) -> AppResult<()> {
    let mut tx = conn.begin().await?;
    let integrity: Vec<String> =
        sqlx::query_scalar("PRAGMA legacy.integrity_check").fetch_all(&mut *tx).await?;
    if integrity != ["ok"] {
        return Err(invalid("The old library failed its integrity check"));
    }
    let migrator = sqlx::migrate!("../../migrations");
    let history: Vec<(i64, bool)> =
        sqlx::query_as("SELECT version, success FROM legacy._sqlx_migrations")
            .fetch_all(&mut *tx)
            .await?;
    if history.is_empty()
        || history.iter().any(|(version, success)| {
            !success || !migrator.iter().any(|migration| migration.version == *version)
        })
    {
        return Err(invalid("Unsupported legacy library schema"));
    }
    for &(table, allowlist) in TABLES {
        let kind: Option<String> = sqlx::query_scalar(
            "SELECT type FROM pragma_table_list WHERE schema = 'legacy' AND name = ?",
        )
        .bind(table)
        .fetch_optional(&mut *tx)
        .await?;
        if kind.is_none()
            && matches!(table, "track_artists" | "album_artists" | "track_credits" | "track_genres")
        {
            continue;
        }
        if kind.as_deref() != Some("table") {
            return Err(invalid("Expected a legacy library table"));
        }
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info(?, 'legacy')")
                .bind(table)
                .fetch_all(&mut *tx)
                .await?;
        let selected = allowlist
            .split_ascii_whitespace()
            .filter(|name| columns.iter().any(|column| column == name))
            .collect::<Vec<_>>()
            .join(", ");
        // The fresh database already contains the canonical unknown artist (ID 1).
        let predicate = if table == "artists" { " WHERE id <> 1" } else { "" };
        let statement = format!(
            "INSERT INTO main.{table} ({selected}) SELECT {selected} FROM legacy.{table}{predicate}"
        );
        sqlx::query(AssertSqlSafe(statement)).execute(&mut *tx).await?;
    }

    let paths: Vec<String> =
        sqlx::query_scalar("SELECT path FROM folders UNION SELECT file_path FROM tracks")
            .fetch_all(&mut *tx)
            .await?;
    if paths.iter().any(|path| !Path::new(path).is_absolute()) {
        return Err(invalid("The old library contains a non-local or relative file reference"));
    }
    // These folders belong to an imported snapshot. Boot must not treat them as
    // half-finished new scans and silently drop unavailable tracks.
    sqlx::query("UPDATE folders SET last_scanned = added_at WHERE last_scanned IS NULL")
        .execute(&mut *tx)
        .await?;
    let broken: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pragma_foreign_key_check")
        .fetch_one(&mut *tx)
        .await?;
    if broken != 0 {
        return Err(invalid("The imported library has broken references"));
    }
    tx.commit().await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct TrackPath {
    id: i64,
    file_path: String,
}

/// A folder with tracks whose original files cannot currently be opened.
#[derive(sqlx::FromRow)]
pub struct LibraryFolder {
    pub id: i64,
    pub path: String,
}

pub async fn verify(db: &DbPool) -> AppResult<()> {
    let integrity: Vec<String> =
        sqlx::query_scalar("PRAGMA integrity_check").fetch_all(db.read()).await?;
    if integrity != ["ok"] {
        return Err(invalid("The staged database failed its integrity check"));
    }
    Ok(())
}

pub async fn folders(db: &DbPool) -> AppResult<Vec<LibraryFolder>> {
    Ok(sqlx::query_as("SELECT id, path FROM folders ORDER BY path").fetch_all(db.read()).await?)
}

async fn track_paths(db: &DbPool, folder: i64) -> AppResult<Vec<TrackPath>> {
    Ok(sqlx::query_as("SELECT id, file_path FROM tracks WHERE folder_id = ?")
        .bind(folder)
        .fetch_all(db.read())
        .await?)
}

pub async fn missing_count(db: &DbPool, folder: i64) -> AppResult<usize> {
    let paths = track_paths(db, folder).await?;
    tokio::task::spawn_blocking(move || {
        paths.iter().filter(|row| !Path::new(&row.file_path).is_file()).count()
    })
    .await
    .map_err(|error| AppError::io("check imported music files", error))
}

/// Move a folder's references together, preserving the playlist track IDs. Require a
/// complete match so a wrong folder choice cannot replace any existing references.
pub async fn relocate(db: &DbPool, folder: &LibraryFolder, replacement: PathBuf) -> AppResult<()> {
    let paths = track_paths(db, folder.id).await?;
    let original = PathBuf::from(&folder.path);
    let (replacement, changes) = tokio::task::spawn_blocking(move || {
        let mut changes = Vec::with_capacity(paths.len());
        for row in paths {
            let suffix = Path::new(&row.file_path)
                .strip_prefix(&original)
                .map_err(|_| invalid("A track is outside its recorded library folder"))?;
            if !suffix.components().all(|part| matches!(part, std::path::Component::Normal(_))) {
                return Err(invalid("A track has an invalid relative path"));
            }
            let candidate = replacement.join(suffix);
            let path = candidate.to_str().filter(|_| candidate.is_file()).ok_or_else(|| {
                invalid("The selected folder does not contain all of the original tracks")
            })?;
            changes.push((row.id, path.to_owned()));
        }
        let replacement = replacement
            .into_os_string()
            .into_string()
            .map_err(|_| invalid("The selected folder path is not valid UTF-8"))?;
        Ok::<_, AppError>((replacement, changes))
    })
    .await
    .map_err(|error| AppError::io("locate imported music files", error))??;

    let mut tx = db.write().begin().await?;
    sqlx::query("UPDATE folders SET path = ? WHERE id = ?")
        .bind(replacement)
        .bind(folder.id)
        .execute(&mut *tx)
        .await?;
    for (id, path) in changes {
        sqlx::query("UPDATE tracks SET file_path = ? WHERE id = ?")
            .bind(path)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
#[path = "tests/legacy_import_tests.rs"]
mod tests;
