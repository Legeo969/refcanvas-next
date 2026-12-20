//! SQLite 数据层：只存路径与元数据，绝不复制用户源文件。
//!
//! - 连接固定开启 `WAL` + `foreign_keys = ON` + `synchronous = NORMAL`；
//! - 全文检索走 `FTS5`（`assets_fts`，`rowid` 与 `assets.id` 一一对应）；
//! - 版本由 `PRAGMA user_version` 驱动，旧版 Electron `ref-canvas` 库可无损升级
//!   （见 [`migrate`] 与 `crates/refcanvas-core/tests/fixtures/legacy_schema.sql`）。

pub mod migrate;
pub mod models;
pub mod schema;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, params};
use thiserror::Error;

use crate::contract::AssetId;

pub use models::{
    AssetRecord, BoardItemRecord, BoardRecord, NewAsset, asset_kind_from_str, asset_kind_to_str,
    color_space_from_str, color_space_to_str, path_from_db, path_to_db,
};
pub use schema::CURRENT_USER_VERSION;

/// 数据层错误。
#[derive(Debug, Error)]
pub enum DbError {
    /// 底层 SQLite 错误。
    #[error("SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// 数据库版本高于当前程序支持的版本。
    #[error("数据库版本不受支持: user_version={found}（本程序最高支持 {supported}）")]
    UnsupportedVersion {
        /// 库中记录的版本。
        found: i64,
        /// 本程序支持的最高版本。
        supported: i64,
    },
}

/// 资产查询列（顺序与 [`row_to_asset`] 严格一致）。
const ASSET_COLUMNS: &str = "id, path, kind, color_space, byte_size, modified_ms, width, height, \
                             fingerprint, frame_count, frame_start, frame_end, padding";

const UPSERT_ASSET_SQL: &str = "INSERT INTO assets \
    (path, kind, color_space, byte_size, modified_ms, width, height, fingerprint, \
     frame_count, frame_start, frame_end, padding, created_ms, updated_ms) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14) \
    ON CONFLICT(path) DO UPDATE SET \
     kind = excluded.kind, \
     color_space = excluded.color_space, \
     byte_size = excluded.byte_size, \
     modified_ms = excluded.modified_ms, \
     width = excluded.width, \
     height = excluded.height, \
     fingerprint = COALESCE(excluded.fingerprint, assets.fingerprint), \
     frame_count = excluded.frame_count, \
     frame_start = excluded.frame_start, \
     frame_end = excluded.frame_end, \
     padding = excluded.padding, \
     updated_ms = excluded.updated_ms";

/// 当前 Unix 毫秒时间戳。
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_millis() as u64)
        .unwrap_or(0)
}

/// 本地索引数据库句柄（非 `Sync`，由单个线程独占使用）。
pub struct Database {
    conn: Connection,
    path: Option<PathBuf>,
}

impl Database {
    /// 打开（或创建）磁盘数据库并完成迁移。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(&path)?;
        Self::init(conn, Some(path))
    }

    /// 打开内存数据库（单元测试与临时索引）。
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn, None)
    }

    fn init(conn: Connection, path: Option<PathBuf>) -> Result<Self, DbError> {
        apply_pragmas(&conn)?;
        migrate::migrate(&conn)?;
        rebuild_fts(&conn)?;
        Ok(Self { conn, path })
    }

    /// 数据库文件路径（内存库为 `None`）。
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 底层连接（仅供本 crate 内部与测试使用）。
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// 当前 `PRAGMA user_version`。
    pub fn schema_version(&self) -> Result<i64, DbError> {
        migrate::user_version(&self.conn)
    }

    /// 写入（或按路径更新）一条资产并返回完整记录。
    pub fn upsert_asset(&self, new: &NewAsset) -> Result<AssetRecord, DbError> {
        let id = upsert_one(&self.conn, new, now_ms())?;
        self.record_by_id(id)?
            .ok_or(DbError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    }

    /// 单事务批量写入资产（扫描大目录时使用）。
    pub fn upsert_assets(&self, batch: &[NewAsset]) -> Result<Vec<AssetId>, DbError> {
        let now = now_ms();
        let tx = self.conn.unchecked_transaction()?;
        let mut ids = Vec::with_capacity(batch.len());
        for asset in batch {
            ids.push(upsert_one(&tx, asset, now)?);
        }
        tx.commit()?;
        Ok(ids)
    }

    /// 按路径查询资产。
    pub fn asset_by_path(&self, path: &Path) -> Result<Option<AssetRecord>, DbError> {
        let sql = format!("SELECT {ASSET_COLUMNS} FROM assets WHERE path = ?1");
        let record = self
            .conn
            .query_row(&sql, [path_to_db(path)], row_to_asset)
            .optional()?;
        self.attach_tags(record)
    }

    /// 按标识查询资产。
    pub fn asset_by_id(&self, id: AssetId) -> Result<Option<AssetRecord>, DbError> {
        self.record_by_id(id)
    }

    /// 查询某个根目录下的全部资产（含子目录）。
    pub fn assets_under(&self, root: &Path) -> Result<Vec<AssetRecord>, DbError> {
        let pattern = format!("{}%", escape_like(&path_to_db(root)));
        let sql = format!(
            "SELECT {ASSET_COLUMNS} FROM assets WHERE path LIKE ?1 ESCAPE '\\' ORDER BY path"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([pattern], row_to_asset)?;
        let mut records = Vec::new();
        for row in rows {
            let record = row?;
            if record.path.starts_with(root) {
                records.push(record);
            }
        }
        self.attach_tags_many(&mut records)?;
        Ok(records)
    }

    /// 查询全部资产（按路径排序）。
    pub fn all_assets(&self) -> Result<Vec<AssetRecord>, DbError> {
        let sql = format!("SELECT {ASSET_COLUMNS} FROM assets ORDER BY path");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_asset)?;
        let mut records = Vec::new();
        for row in rows {
            records.push(row?);
        }
        self.attach_tags_many(&mut records)?;
        Ok(records)
    }

    /// 资产总数。
    pub fn count_assets(&self) -> Result<usize, DbError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))?;
        Ok(count as usize)
    }

    /// 删除一条资产（同时清理全文索引与标签关系）。
    pub fn delete_asset(&self, id: AssetId) -> Result<bool, DbError> {
        let removed = self
            .conn
            .execute("DELETE FROM assets WHERE id = ?1", [id.0 as i64])?;
        self.conn
            .execute("DELETE FROM assets_fts WHERE rowid = ?1", [id.0 as i64])?;
        Ok(removed > 0)
    }

    /// 覆盖设置某资产的标签集合。
    pub fn set_tags(&self, id: AssetId, tags: &[String]) -> Result<(), DbError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM asset_tags WHERE asset_id = ?1", [id.0 as i64])?;
        for tag in tags {
            let tag = tag.trim();
            if tag.is_empty() {
                continue;
            }
            tx.execute("INSERT OR IGNORE INTO tags (name) VALUES (?1)", [tag])?;
            tx.execute(
                "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id) \
                 SELECT ?1, id FROM tags WHERE name = ?2",
                params![id.0 as i64, tag],
            )?;
        }
        tx.commit()?;
        let path: Option<String> = self
            .conn
            .query_row(
                "SELECT path FROM assets WHERE id = ?1",
                [id.0 as i64],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(path) = path {
            write_fts(&self.conn, id, Path::new(&path), &self.tags_for(id)?)?;
        }
        Ok(())
    }

    /// 查询某资产的标签（按名称排序）。
    pub fn tags_for(&self, id: AssetId) -> Result<Vec<String>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT t.name FROM asset_tags at JOIN tags t ON t.id = at.tag_id \
             WHERE at.asset_id = ?1 ORDER BY t.name",
        )?;
        let rows = stmt.query_map([id.0 as i64], |row| row.get::<_, String>(0))?;
        let mut tags = Vec::new();
        for row in rows {
            tags.push(row?);
        }
        Ok(tags)
    }

    /// FTS5 全文检索（按名称 / 路径 / 标签），返回命中的资产标识。
    pub fn search(&self, query: &str) -> Result<Vec<AssetId>, DbError> {
        let Some(expression) = fts_expression(query) else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(
            "SELECT rowid FROM assets_fts WHERE assets_fts MATCH ?1 ORDER BY rowid LIMIT 512",
        )?;
        let rows = stmt.query_map([expression], |row| row.get::<_, i64>(0))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(AssetId(row? as u64));
        }
        Ok(ids)
    }

    /// 新建白板并返回其标识。
    pub fn create_board(&self, name: &str) -> Result<i64, DbError> {
        let now = now_ms() as i64;
        self.conn.execute(
            "INSERT INTO boards (name, created_ms, updated_ms) VALUES (?1, ?2, ?2)",
            params![name, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// 列出全部白板。
    pub fn boards(&self) -> Result<Vec<BoardRecord>, DbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, created_ms, updated_ms FROM boards ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok(BoardRecord {
                id: row.get(0)?,
                name: row.get(1)?,
                created_ms: row.get::<_, i64>(2)?.max(0) as u64,
                updated_ms: row.get::<_, i64>(3)?.max(0) as u64,
            })
        })?;
        let mut boards = Vec::new();
        for row in rows {
            boards.push(row?);
        }
        Ok(boards)
    }

    /// 在白板上追加一个条目（只引用资产，不复制文件）。
    pub fn add_board_item(
        &self,
        board_id: i64,
        asset: AssetId,
        position: [f32; 2],
        rotation: f32,
        scale: [f32; 2],
        opacity: f32,
    ) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO board_items \
             (board_id, asset_id, pos_x, pos_y, rotation, scale_x, scale_y, opacity) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                board_id,
                asset.0 as i64,
                position[0],
                position[1],
                rotation,
                scale[0],
                scale[1],
                opacity
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// 列出白板上的全部条目。
    pub fn board_items(&self, board_id: i64) -> Result<Vec<BoardItemRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, board_id, asset_id, pos_x, pos_y, rotation, scale_x, scale_y, opacity \
             FROM board_items WHERE board_id = ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([board_id], |row| {
            Ok(BoardItemRecord {
                id: row.get(0)?,
                board_id: row.get(1)?,
                asset_id: AssetId(row.get::<_, i64>(2)?.max(0) as u64),
                position: [row.get(3)?, row.get(4)?],
                rotation: row.get(5)?,
                scale: [row.get(6)?, row.get(7)?],
                opacity: row.get(8)?,
            })
        })?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    /// 覆盖写入某序列资产的帧清单（帧编号 -> 磁盘路径）。
    pub fn set_sequence_frames(
        &self,
        id: AssetId,
        frames: &[(u32, PathBuf)],
    ) -> Result<(), DbError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM sequence_frames WHERE asset_id = ?1",
            [id.0 as i64],
        )?;
        for (frame, path) in frames {
            tx.execute(
                "INSERT OR REPLACE INTO sequence_frames (asset_id, frame, path)                  VALUES (?1, ?2, ?3)",
                params![id.0 as i64, *frame as i64, path_to_db(path)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 读取某序列资产的帧清单（按帧编号升序）。
    pub fn sequence_frames(&self, id: AssetId) -> Result<Vec<(u32, PathBuf)>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT frame, path FROM sequence_frames WHERE asset_id = ?1 ORDER BY frame",
        )?;
        let rows = stmt.query_map([id.0 as i64], |row| {
            Ok((
                row.get::<_, i64>(0)?.max(0) as u32,
                path_from_db(&row.get::<_, String>(1)?),
            ))
        })?;
        let mut frames = Vec::new();
        for row in rows {
            frames.push(row?);
        }
        Ok(frames)
    }

    fn record_by_id(&self, id: AssetId) -> Result<Option<AssetRecord>, DbError> {
        let sql = format!("SELECT {ASSET_COLUMNS} FROM assets WHERE id = ?1");
        let record = self
            .conn
            .query_row(&sql, [id.0 as i64], row_to_asset)
            .optional()?;
        self.attach_tags(record)
    }

    fn attach_tags(&self, record: Option<AssetRecord>) -> Result<Option<AssetRecord>, DbError> {
        match record {
            Some(mut record) => {
                record.tags = self.tags_for(record.id)?;
                Ok(Some(record))
            }
            None => Ok(None),
        }
    }

    fn attach_tags_many(&self, records: &mut [AssetRecord]) -> Result<(), DbError> {
        if records.is_empty() {
            return Ok(());
        }
        let mut stmt = self.conn.prepare(
            "SELECT at.asset_id, t.name FROM asset_tags at JOIN tags t ON t.id = at.tag_id \
             ORDER BY t.name",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut map: HashMap<i64, Vec<String>> = HashMap::new();
        for row in rows {
            let (asset_id, tag) = row?;
            map.entry(asset_id).or_default().push(tag);
        }
        for record in records.iter_mut() {
            if let Some(tags) = map.get(&(record.id.0 as i64)) {
                record.tags = tags.clone();
            }
        }
        Ok(())
    }
}

/// 应用连接级 pragma：WAL、外键、NORMAL 同步与忙等待。
fn apply_pragmas(conn: &Connection) -> Result<(), DbError> {
    // 内存库不支持 WAL，SQLite 会自动回退到 `memory` 日志模式，这里只取回结果忽略。
    let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
    Ok(())
}

fn upsert_one(conn: &Connection, new: &NewAsset, now: u64) -> Result<AssetId, DbError> {
    let path = path_to_db(&new.path);
    conn.execute(
        UPSERT_ASSET_SQL,
        params![
            path,
            asset_kind_to_str(new.kind),
            color_space_to_str(new.color_space),
            new.byte_size as i64,
            new.modified_ms as i64,
            new.width as i64,
            new.height as i64,
            new.fingerprint,
            new.frame_count as i64,
            new.frame_start.map(i64::from),
            new.frame_end.map(i64::from),
            new.padding.map(i64::from),
            now as i64,
            now as i64,
        ],
    )?;
    let id: i64 = conn.query_row("SELECT id FROM assets WHERE path = ?1", [&path], |row| {
        row.get(0)
    })?;
    let id = AssetId(id as u64);
    write_fts(conn, id, &new.path, &[])?;
    Ok(id)
}

fn row_to_asset(row: &Row<'_>) -> rusqlite::Result<AssetRecord> {
    let kind: String = row.get(2)?;
    let color_space: String = row.get(3)?;
    Ok(AssetRecord {
        id: AssetId(row.get::<_, i64>(0)?.max(0) as u64),
        path: path_from_db(&row.get::<_, String>(1)?),
        kind: asset_kind_from_str(&kind),
        color_space: color_space_from_str(&color_space),
        byte_size: row.get::<_, i64>(4)?.max(0) as u64,
        modified_ms: row.get::<_, i64>(5)?.max(0) as u64,
        width: row.get::<_, i64>(6)?.max(0) as u32,
        height: row.get::<_, i64>(7)?.max(0) as u32,
        fingerprint: row.get(8)?,
        frame_count: row.get::<_, i64>(9)?.max(1) as u32,
        frame_start: row.get::<_, Option<i64>>(10)?.map(|v| v.max(0) as u32),
        frame_end: row.get::<_, Option<i64>>(11)?.map(|v| v.max(0) as u32),
        padding: row.get::<_, Option<i64>>(12)?.map(|v| v.max(0) as u32),
        tags: Vec::new(),
    })
}

/// 写入（或覆盖）某资产的 FTS 行。
fn write_fts(conn: &Connection, id: AssetId, path: &Path, tags: &[String]) -> Result<(), DbError> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    conn.execute("DELETE FROM assets_fts WHERE rowid = ?1", [id.0 as i64])?;
    conn.execute(
        "INSERT INTO assets_fts (rowid, name, path, tags) VALUES (?1, ?2, ?3, ?4)",
        params![id.0 as i64, name, path_to_db(path), tags.join(" ")],
    )?;
    Ok(())
}

/// 全量重建 FTS 索引（打开库与迁移后调用，保证索引与主表一致）。
fn rebuild_fts(conn: &Connection) -> Result<(), DbError> {
    conn.execute("DELETE FROM assets_fts", [])?;
    let mut stmt = conn.prepare("SELECT id, path FROM assets")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut entries = Vec::new();
    for row in rows {
        entries.push(row?);
    }
    for (id, path) in entries {
        write_fts(conn, AssetId(id as u64), Path::new(&path), &[])?;
    }
    Ok(())
}

/// 转义 `LIKE` 通配符。
fn escape_like(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '%' | '_' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

/// 把用户输入转成 FTS5 前缀查询表达式；空查询返回 `None`。
fn fts_expression(query: &str) -> Option<String> {
    let cleaned: String = query
        .chars()
        .filter(|ch| *ch != '"' && !ch.is_control())
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.is_empty() {
        return None;
    }
    Some(format!("\"{cleaned}\"*"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::schema::{CURRENT_USER_VERSION, LEGACY_MAX_USER_VERSION};
    use crate::domain::AssetKind;

    /// 旧版 Electron `ref-canvas` 数据库兼容样本（DDL + 示例数据）。
    const LEGACY_FIXTURE: &str = include_str!("../../tests/fixtures/legacy_schema.sql");

    fn sample_asset(path: &str) -> NewAsset {
        let mut asset = NewAsset::from_path(path, AssetKind::Image);
        asset.byte_size = 2048;
        asset.modified_ms = 1_700_000_000_000;
        asset.width = 1920;
        asset.height = 1080;
        asset.fingerprint = Some("deadbeef".to_string());
        asset
    }

    fn temp_db_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("refcanvas-core-db-tests");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join(name);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", file.display()));
        }
        file
    }

    /// 旧库样本里的路径使用 Windows 反斜杠，这里按同样形式拼出来做精确匹配。
    fn legacy_path(name: &str) -> PathBuf {
        PathBuf::from(r"D:\legacy\refs").join(name)
    }

    fn cleanup_db_file(file: &Path) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", file.display()));
        }
    }

    #[test]
    fn db_open_in_memory_applies_pragmas_and_version() {
        let db = Database::open_in_memory().expect("open memory db");
        assert_eq!(db.schema_version().expect("version"), CURRENT_USER_VERSION);
        let foreign_keys: i64 = db
            .conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .expect("foreign_keys pragma");
        assert_eq!(foreign_keys, 1);
        let synchronous: i64 = db
            .conn
            .query_row("PRAGMA synchronous", [], |row| row.get(0))
            .expect("synchronous pragma");
        assert_eq!(synchronous, 1, "synchronous=NORMAL 应映射为 1");
        assert!(db.path().is_none());
    }

    #[test]
    fn db_file_uses_wal_journal_mode() {
        let file = temp_db_file("wal-check.sqlite");
        let db = Database::open(&file).expect("open file db");
        let mode: String = db
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal_mode");
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        assert_eq!(db.path(), Some(file.as_path()));
        drop(db);
        cleanup_db_file(&file);
    }

    #[test]
    fn db_upsert_asset_roundtrips_and_updates_in_place() {
        let db = Database::open_in_memory().expect("open memory db");
        let asset = sample_asset("D:/refs/shot_0001.png");
        let first = db.upsert_asset(&asset).expect("upsert");
        assert_eq!(first.kind, AssetKind::Image);
        assert_eq!(first.byte_size, 2048);
        assert_eq!((first.width, first.height), (1920, 1080));
        assert_eq!(first.fingerprint.as_deref(), Some("deadbeef"));

        let mut updated = asset.clone();
        updated.byte_size = 4096;
        updated.width = 3840;
        let second = db.upsert_asset(&updated).expect("second upsert");
        assert_eq!(second.id, first.id, "同一路径必须原地更新");
        assert_eq!(second.byte_size, 4096);
        assert_eq!(second.width, 3840);
        assert_eq!(db.count_assets().expect("count"), 1);
        assert_eq!(
            db.asset_by_path(Path::new("D:/refs/shot_0001.png"))
                .expect("by path")
                .map(|record| record.id),
            Some(first.id)
        );
    }

    #[test]
    fn db_upsert_batch_keeps_all_rows() {
        let db = Database::open_in_memory().expect("open memory db");
        let batch: Vec<NewAsset> = (0..25)
            .map(|idx| sample_asset(&format!("D:/refs/batch_{idx:04}.png")))
            .collect();
        let ids = db.upsert_assets(&batch).expect("batch upsert");
        assert_eq!(ids.len(), 25);
        assert_eq!(db.count_assets().expect("count"), 25);
        let under = db.assets_under(Path::new("D:/refs")).expect("assets_under");
        assert_eq!(under.len(), 25);
    }

    #[test]
    fn db_tags_and_full_text_search_roundtrip() {
        let db = Database::open_in_memory().expect("open memory db");
        let record = db
            .upsert_asset(&sample_asset("D:/refs/cyberpunk_neon_street.png"))
            .expect("upsert");
        db.set_tags(record.id, &["角色".to_string(), "neon".to_string()])
            .expect("set tags");
        assert_eq!(
            db.tags_for(record.id).expect("tags"),
            vec!["neon".to_string(), "角色".to_string()]
        );

        let by_name = db.search("cyberpunk").expect("fts search");
        assert_eq!(by_name, vec![record.id]);

        let by_tag = db.search("neon").expect("fts search by tag");
        assert!(by_tag.contains(&record.id));

        assert!(db.search("   ").expect("empty search").is_empty());
        assert!(db.search("不存在的词").expect("miss").is_empty());

        let record_after = db.asset_by_id(record.id).expect("by id").expect("record");
        assert_eq!(record_after.tags.len(), 2);
    }

    #[test]
    fn db_delete_asset_cleans_index_and_tags() {
        let db = Database::open_in_memory().expect("open memory db");
        let record = db
            .upsert_asset(&sample_asset("D:/refs/remove_me.png"))
            .expect("upsert");
        db.set_tags(record.id, &["temp".to_string()])
            .expect("set tags");
        assert!(db.delete_asset(record.id).expect("delete"));
        assert_eq!(db.count_assets().expect("count"), 0);
        assert!(db.search("remove_me").expect("search").is_empty());
        assert!(db.tags_for(record.id).expect("tags").is_empty());
    }

    #[test]
    fn db_boards_and_items_roundtrip() {
        let db = Database::open_in_memory().expect("open memory db");
        let asset = db
            .upsert_asset(&sample_asset("D:/refs/board_ref.png"))
            .expect("upsert");
        let board_id = db.create_board("参考板").expect("create board");
        db.add_board_item(board_id, asset.id, [120.5, -64.0], 0.5, [1.5, 1.5], 0.75)
            .expect("add item");

        let boards = db.boards().expect("boards");
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0].name, "参考板");

        let items = db.board_items(board_id).expect("items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].asset_id, asset.id);
        assert_eq!(items[0].position, [120.5, -64.0]);
        assert_eq!(items[0].scale, [1.5, 1.5]);

        // 外键级联：删除资产后白板条目一并消失。
        assert!(db.delete_asset(asset.id).expect("delete asset"));
        assert!(db.board_items(board_id).expect("items").is_empty());
    }

    #[test]
    fn db_legacy_schema_fixture_upgrades_without_loss() {
        let file = temp_db_file("legacy-upgrade.sqlite");

        // 1. 用旧版 ref-canvas 的真实基线 DDL 建库并写入旧数据。
        {
            let conn = Connection::open(&file).expect("open legacy db");
            conn.execute_batch(LEGACY_FIXTURE)
                .expect("apply legacy fixture");
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .expect("legacy version");
            assert_eq!(
                version, LEGACY_MAX_USER_VERSION,
                "旧库 user_version 应为旧仓库的 DATABASE_SCHEMA_VERSION"
            );
        }

        // 2. 用新版程序打开，应自动无损升级（TEXT uuid 主键 -> INTEGER 自增）。
        let db = Database::open(&file).expect("open upgraded db");
        assert_eq!(db.schema_version().expect("version"), CURRENT_USER_VERSION);
        assert_eq!(db.count_assets().expect("count"), 4, "4 条旧资产全部迁移");

        let image = db
            .asset_by_path(legacy_path("portrait_001.png").as_path())
            .expect("query legacy asset")
            .expect("legacy asset migrated");
        assert_eq!(image.kind, AssetKind::Image);
        assert_eq!(image.byte_size, 512_000, "旧列 size -> byte_size");
        assert_eq!((image.width, image.height), (2048, 1536));
        assert_eq!(image.fingerprint.as_deref(), Some("legacy-fp-portrait"));
        assert_eq!(
            image.modified_ms, 1_690_000_100_000,
            "旧 mtime_ms（毫秒）应原样保留"
        );
        assert_eq!(
            image.tags,
            vec!["portrait".to_string()],
            "旧 asset_tags（TEXT tag id）应映射到新 id"
        );

        let exr = db
            .asset_by_path(legacy_path("shot_0001.exr").as_path())
            .expect("query legacy exr")
            .expect("legacy exr migrated");
        assert_eq!(
            exr.kind,
            AssetKind::Image,
            "旧仓库把 .exr 也归为 image 大类，迁移后保持同一大类"
        );
        assert_eq!(exr.tags, vec!["lighting".to_string()]);

        let video = db
            .asset_by_path(legacy_path("take_01.mp4").as_path())
            .expect("query legacy video")
            .expect("legacy video migrated");
        assert_eq!(video.kind, AssetKind::Video);

        let pdf = db
            .asset_by_path(legacy_path("storyboard.pdf").as_path())
            .expect("query legacy pdf")
            .expect("legacy pdf migrated");
        assert_eq!(pdf.kind, AssetKind::Pdf);

        // 白板与条目引用关系保留（旧库是 board_assets 关联表）。
        let boards = db.boards().expect("boards");
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0].name, "Legacy Board", "旧列 title -> name");
        assert_eq!(
            boards[0].created_ms, 1_690_000_800_000,
            "ISO-8601 文本时间应换算为 Unix 毫秒"
        );
        let items = db.board_items(boards[0].id).expect("items");
        assert_eq!(items.len(), 2, "board_assets 两行应落成两条条目");
        let referenced: Vec<AssetId> = items.iter().map(|item| item.asset_id).collect();
        assert!(referenced.contains(&image.id));
        assert!(referenced.contains(&exr.id));

        // 全文索引在升级后重建可用。
        let hits = db.search("portrait").expect("search after upgrade");
        assert_eq!(hits, vec![image.id]);

        // 再次打开保持幂等，不会重复迁移。
        drop(db);
        let db = Database::open(&file).expect("reopen upgraded db");
        assert_eq!(db.schema_version().expect("version"), CURRENT_USER_VERSION);
        assert_eq!(db.count_assets().expect("count"), 4);
        assert_eq!(
            db.boards().expect("boards").len(),
            1,
            "重复打开不得重复插入白板"
        );
        drop(db);
        cleanup_db_file(&file);
    }

    #[test]
    fn db_rejects_future_user_version() {
        let file = temp_db_file("future-version.sqlite");
        {
            let conn = Connection::open(&file).expect("open");
            conn.execute_batch("PRAGMA user_version = 99;")
                .expect("set version");
        }
        let err = match Database::open(&file) {
            Ok(_) => panic!("must reject future version"),
            Err(err) => err,
        };
        assert!(matches!(err, DbError::UnsupportedVersion { found: 99, .. }));
        cleanup_db_file(&file);
    }

    #[test]
    fn db_fts_expression_escapes_quotes_and_controls() {
        assert_eq!(
            fts_expression("shot_0001").as_deref(),
            Some("\"shot_0001\"*")
        );
        assert_eq!(fts_expression("  ").as_deref(), None);
        assert_eq!(
            fts_expression("a\"b\nc").as_deref(),
            Some("\"abc\"*"),
            "引号与控制字符必须被剔除，避免 FTS5 语法错误"
        );
    }
}
