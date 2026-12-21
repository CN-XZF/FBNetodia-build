use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use netodia_core::config::Paths;
use netodia_core::error::AppResult;

const MAX_ENTRIES: usize = 10;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchHistory {
    pub queries: Vec<String>,
}

/// Serialize disk commits while synchronous readers see the last successful snapshot.
pub struct SearchHistoryState {
    inner: Arc<Mutex<SearchHistory>>,
    writer: Arc<tokio::sync::Mutex<()>>,
    path: PathBuf,
}

impl SearchHistoryState {
    /// Load from disk (or return empty) and return the managed handle.
    pub async fn init(paths: &Paths) -> Self {
        let path = paths.search_history_path.clone();
        let history: SearchHistory =
            netodia_core::utils::atomic_file::load_json_or_default(&path).await.unwrap_or_default();
        Self { inner: Arc::new(Mutex::new(history)), writer: Arc::default(), path }
    }

    pub fn get(&self) -> Vec<String> {
        self.inner.lock().queries.clone()
    }

    pub async fn add(&self, query: &str) -> AppResult<Vec<String>> {
        self.update(|history| add_query(history, query)).await
    }

    pub async fn remove(&self, query: &str) -> AppResult<Vec<String>> {
        self.update(|history| history.queries.retain(|s| s != query)).await
    }

    pub async fn clear(&self) -> AppResult<Vec<String>> {
        self.update(|history| history.queries.clear()).await
    }

    async fn update(&self, edit: impl FnOnce(&mut SearchHistory)) -> AppResult<Vec<String>> {
        let writer = self.writer.clone().lock_owned().await;
        let mut snapshot = self.inner.lock().clone();
        edit(&mut snapshot);
        let path = self.path.clone();
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || {
            // Keep the permit even if the caller drops the awaiting future.
            let _writer = writer;
            netodia_core::utils::atomic_file::write_json_sync(&path, &snapshot)?;
            let queries = snapshot.queries.clone();
            *inner.lock() = snapshot;
            Ok(queries)
        })
        .await
        .map_err(netodia_core::error::AppError::io_source)?
    }
}

pub fn add_query(history: &mut SearchHistory, query: &str) {
    let trimmed = query.trim().to_owned();
    if trimmed.is_empty() {
        return;
    }
    history.queries.retain(|s| s != &trimmed);
    history.queries.insert(0, trimmed);
    history.queries.truncate(MAX_ENTRIES);
}

#[cfg(test)]
#[path = "tests/search_history_tests.rs"]
mod tests;
