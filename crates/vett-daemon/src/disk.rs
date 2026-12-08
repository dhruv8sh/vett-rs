//! The `Disk` port on blocking threads, so walking a large `target/` never stalls the
//! runtime.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use vett_core::error::PortError;
use vett_core::ports::Disk;
use vett_core::services::disk::{self, Sizes};

#[derive(Debug, Clone, Copy, Default)]
pub struct BlockingDisk;

async fn blocking<T: Send + 'static>(
    path: &Path,
    f: impl FnOnce(&Path) -> T + Send + 'static,
) -> Result<T, PortError> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || f(&path))
        .await
        .map_err(|e| PortError::internal(format!("disk task failed: {e}")))
}

#[async_trait]
impl Disk for BlockingDisk {
    async fn dir_size(&self, path: &Path) -> u64 {
        blocking(path, disk::dir_size).await.unwrap_or(0)
    }

    async fn sizes(&self, root: &Path) -> Sizes {
        blocking(root, disk::sizes).await.unwrap_or_default()
    }

    async fn build_dir(&self, root: &Path) -> Option<PathBuf> {
        blocking(root, disk::build_dir).await.ok().flatten()
    }

    async fn remove_dir_all(&self, path: &Path) -> Result<(), PortError> {
        let shown = path.display().to_string();
        blocking(path, |p| std::fs::remove_dir_all(p))
            .await?
            .map_err(|e| PortError::internal(format!("cannot remove {shown}: {e}")))
    }
}
