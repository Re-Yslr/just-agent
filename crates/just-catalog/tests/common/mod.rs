#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

use just_catalog::{Catalog, StubConnector, Workspace};
use just_store::SqliteStore;

/// 仓库内只读夹具路径。
pub fn fixture(relative: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fixtures")
        .join("catalog")
        .join(relative)
}

/// 递归复制目录（保留隐藏目录 .agents / .pi）。
pub fn copy_dir_all(source: &Path, destination: &Path) -> std::io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// 把夹具库复制到临时目录，返回新的技能库路径。
pub fn temp_library(root: &Path, fixture_subdir: &str) -> PathBuf {
    let library = root.join("library");
    copy_dir_all(&fixture(fixture_subdir), &library).unwrap();
    library
}

/// 打开临时 SQLite 数据库。
pub fn new_store(root: &Path) -> SqliteStore {
    SqliteStore::open(root.join("catalog.sqlite")).unwrap()
}

/// 建立工作区并确保目录存在。
pub fn new_workspace(store: &SqliteStore, path: &Path, name: &str, trusted: bool) -> Workspace {
    fs::create_dir_all(path).unwrap();
    store.create_workspace(path.to_string_lossy().as_ref(), name, trusted).unwrap()
}

/// 使用默认 stub 连接器的目录服务。
pub fn default_catalog(store: SqliteStore, library: PathBuf) -> Catalog {
    Catalog::with_dependencies(
        store,
        library,
        std::sync::Arc::new(StubConnector::new()),
        std::sync::Arc::new(just_catalog::MapSecrets::default()),
    )
}
