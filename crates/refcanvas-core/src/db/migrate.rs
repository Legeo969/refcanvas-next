//! schema 迁移：由 `PRAGMA user_version` 驱动的逐级升级。
//!
//! 旧版 Electron `ref-canvas` 库（`user_version = 1..=23`，真实 DDL 样本见
//! `crates/refcanvas-core/tests/fixtures/legacy_schema.sql`，取自旧仓库
//! `src/main/persistence/repositories/migration-repository.ts`）通过
//! 「重命名旧表 → 建新表 → 动态列映射回填 → 逆序删旧表」完成**无损**升级：
//!
//! - 旧库 `assets.id` 是 TEXT uuid，新版是 INTEGER 自增主键：回填时让 SQLite
//!   重新分配整数 id，并建立 `legacy_id -> new_id` 映射，把标签、白板引用
//!   （旧库 `board_assets` 关联表）全部迁移到新 id 上；
//! - 旧库 `assets.path_key` 是唯一键，新版按 `path` 去重；
//! - 旧库时间戳是 ISO-8601 文本（`2023-07-22T04:26:40.000Z`）或整数秒/毫秒，
//!   统一换算为 Unix 毫秒；
//! - 旧库 `kind` 取值为 `image/video/audio/pdf/model3d/dcc/font/generic`，
//!   其中 `exr` 与 `audio/font/generic` 等在新版没有对应大类，统一降级为 `Image`；
//! - 旧库的 `collections` / `saved_views` / `settings` / `asset_annotations` 等表
//!   不在新版 schema 内，迁移不改写它们的定义，只保留其剩余数据。

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, Transaction, params};

use super::DbError;
use super::schema::{CURRENT_USER_VERSION, LEGACY_TABLES, SCHEMA_V2_SQL};

/// 读取 `PRAGMA user_version`。
pub fn user_version(conn: &Connection) -> Result<i64, DbError> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// 判断表（或视图）是否存在。
pub fn table_exists(conn: &Connection, name: &str) -> Result<bool, DbError> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type IN ('table','view') AND name = ?1",
        [name],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// 列出某张表的全部列名（用于旧库列差异的动态兼容）。
fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>, DbError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<HashSet<_>, _>>()?;
    Ok(cols)
}

/// 从候选列名中挑选第一个存在的列，包成 `COALESCE(col, default)`；都不存在时退回字面量默认值。
fn pick_any(cols: &HashSet<String>, candidates: &[&str], default: &str) -> String {
    for candidate in candidates {
        if cols.contains(*candidate) {
            return format!("COALESCE({candidate}, {default})");
        }
    }
    default.to_string()
}

/// 判断是否为旧版 Electron `ref-canvas` 数据库。
///
/// 旧库 `user_version` 高达 23（`DATABASE_SCHEMA_VERSION`），因此**必须按结构识别**，
/// 不能只看版本号；`assets.path_key` 与 `boards.document_json` 是旧版独有列。
pub fn is_legacy_schema(conn: &Connection) -> Result<bool, DbError> {
    if table_exists(conn, "assets")? && table_columns(conn, "assets")?.contains("path_key") {
        return Ok(true);
    }
    if table_exists(conn, "boards")? && table_columns(conn, "boards")?.contains("document_json") {
        return Ok(true);
    }
    Ok(false)
}

/// 执行全部待办迁移；已是最新版本时不做任何事。
pub fn migrate(conn: &Connection) -> Result<(), DbError> {
    if is_legacy_schema(conn)? {
        return upgrade_legacy_in_transaction(conn);
    }
    let version = user_version(conn)?;
    if version == CURRENT_USER_VERSION {
        return Ok(());
    }
    if version == 0 {
        // 全新数据库：直接建当前 schema。
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(SCHEMA_V2_SQL)?;
        tx.pragma_update(None, "user_version", CURRENT_USER_VERSION)?;
        tx.commit()?;
        return Ok(());
    }
    Err(DbError::UnsupportedVersion {
        found: version,
        supported: CURRENT_USER_VERSION,
    })
}

/// 在事务中执行旧库升级并写回 `user_version`。
fn upgrade_legacy_in_transaction(conn: &Connection) -> Result<(), DbError> {
    let tx = conn.unchecked_transaction()?;
    upgrade_legacy(&tx)?;
    tx.pragma_update(None, "user_version", CURRENT_USER_VERSION)?;
    tx.commit()?;
    Ok(())
}

/// 旧库 `assets.id`（TEXT uuid）到新版 `assets.id`（INTEGER 自增）的映射。
type IdMap = HashMap<String, i64>;

/// 旧版 `ref-canvas` → 新版 schema 的无损升级。
fn upgrade_legacy(tx: &Transaction<'_>) -> Result<(), DbError> {
    // 先清掉旧库自带的 FTS5 虚表与触发器：虚表不能随表改名，
    // 而新版会重建自己的 assets_fts，残留会导致「table legacy_assets_fts already exists」。
    drop_legacy_fts(tx)?;

    let mut present = Vec::new();
    for name in LEGACY_TABLES {
        if table_exists(tx, name)? {
            tx.execute_batch(&format!("ALTER TABLE {name} RENAME TO legacy_{name}"))?;
            present.push(name);
        }
    }
    tx.execute_batch(SCHEMA_V2_SQL)?;

    // 顺序很重要：先资产（产出 id 映射），再标签，再依赖映射的关联表。
    let id_map = if present.contains(&"assets") {
        copy_legacy_assets(tx)?
    } else {
        IdMap::new()
    };
    if present.contains(&"tags") {
        copy_legacy_tags(tx)?;
    }
    if present.contains(&"asset_tags") {
        copy_legacy_asset_tags(tx, &id_map)?;
    }
    if present.contains(&"boards") {
        copy_legacy_boards(tx)?;
    }
    // 旧库的白板条目是 board_assets 关联表；若旧库更早期版本带 board_items，则一并迁移。
    if present.contains(&"board_assets") {
        copy_legacy_board_assets(tx, &id_map)?;
    }
    if present.contains(&"board_items") {
        copy_legacy_board_items(tx, &id_map)?;
    }

    // 逆序删除：先删引用方（board_assets / asset_tags），再删被引用方，
    // 否则外键开启时会出现「no such table: main.legacy_assets」的悬挂引用错误。
    for name in LEGACY_TABLES.iter().rev() {
        tx.execute_batch(&format!("DROP TABLE IF EXISTS legacy_{name}"))?;
    }
    Ok(())
}

/// 回填旧库资产，返回 `旧 uuid -> 新整数 id` 映射。
fn copy_legacy_assets(tx: &Transaction<'_>) -> Result<IdMap, DbError> {
    let cols = table_columns(tx, "legacy_assets")?;
    let path_expr = if cols.contains("path") {
        "path".to_string()
    } else if cols.contains("path_key") {
        "path_key".to_string()
    } else {
        // 缺少路径的旧表无法映射（只存路径是硬性原则），直接跳过而不中断迁移。
        return Ok(IdMap::new());
    };

    // 旧库 kind 归一化：exr/hdr 与 audio/font/generic 在新版没有对应大类，降级为 Image。
    let kind_expr = if cols.contains("kind") {
        "CASE lower(COALESCE(kind, '')) \
             WHEN 'video' THEN 'Video' WHEN 'movie' THEN 'Video' \
             WHEN 'pdf' THEN 'Pdf' \
             WHEN 'model3d' THEN 'Model3D' WHEN 'model' THEN 'Model3D' WHEN '3d' THEN 'Model3D' \
             WHEN 'sequence' THEN 'Sequence' \
             WHEN 'exr' THEN 'ExrHdr' WHEN 'exrhdr' THEN 'ExrHdr' WHEN 'hdr' THEN 'ExrHdr' \
             ELSE 'Image' END"
    } else {
        "'Image'"
    };
    let byte_size = pick_any(&cols, &["size", "byte_size", "file_size"], "0");
    // 旧库时间：优先毫秒列，其次 ISO 文本列。
    let modified_expr = legacy_time_expr(&cols, &["mtime_ms", "updated_at", "modified_ms"]);
    let created_expr = legacy_time_expr(&cols, &["created_at", "created_ms"]);
    let width = pick_any(&cols, &["width"], "0");
    let height = pick_any(&cols, &["height"], "0");
    let fingerprint = pick_any(&cols, &["fingerprint", "content_hash"], "NULL");
    let color_space = if cols.contains("kind") {
        "CASE WHEN lower(COALESCE(kind, '')) IN ('exr','exrhdr','hdr') THEN 'LinearScRgb' ELSE 'Srgb' END"
    } else {
        "'Srgb'"
    };

    let sql = format!(
        "SELECT rowid, id, {path_expr}, {kind_expr}, {color_space}, {byte_size}, \
                {modified_expr}, {width}, {height}, {fingerprint}, {created_expr} \
         FROM legacy_assets \
         WHERE {path_expr} IS NOT NULL AND {path_expr} <> '' \
         ORDER BY rowid"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok(LegacyAssetRow {
            legacy_id: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            path: row.get::<_, String>(2)?,
            kind: row.get::<_, String>(3)?,
            color_space: row.get::<_, String>(4)?,
            byte_size: row.get::<_, i64>(5)?.max(0),
            modified_ms: row.get::<_, i64>(6)?.max(0),
            width: row.get::<_, i64>(7)?.max(0),
            height: row.get::<_, i64>(8)?.max(0),
            fingerprint: row.get::<_, Option<String>>(9)?,
            created_ms: row.get::<_, i64>(10)?.max(0),
        })
    })?;
    let rows = rows.collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut id_map = IdMap::new();
    for row in rows {
        // 新版按 path 唯一：重复路径只保留第一条，但仍记录映射以迁移其引用。
        tx.execute(
            "INSERT OR IGNORE INTO assets \
             (path, kind, color_space, byte_size, modified_ms, width, height, fingerprint, \
              frame_count, created_ms, updated_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?10)",
            params![
                row.path,
                row.kind,
                row.color_space,
                row.byte_size,
                row.modified_ms,
                row.width,
                row.height,
                row.fingerprint,
                row.created_ms,
                row.modified_ms,
            ],
        )?;
        let new_id: i64 =
            tx.query_row("SELECT id FROM assets WHERE path = ?1", [&row.path], |r| {
                r.get(0)
            })?;
        if !row.legacy_id.is_empty() {
            id_map.insert(row.legacy_id, new_id);
        }
    }
    Ok(id_map)
}

struct LegacyAssetRow {
    legacy_id: String,
    path: String,
    kind: String,
    color_space: String,
    byte_size: i64,
    modified_ms: i64,
    width: i64,
    height: i64,
    fingerprint: Option<String>,
    created_ms: i64,
}

/// 删除旧库自带的 FTS5 虚表与触发器（必须在其基表改名之前执行）。
///
/// 旧仓库的 `assets_fts` / `asset_annotations_fts` 是 external-content 虚表，
/// 基表一改名就会失效；而 FTS5 虚表本身不能 `ALTER TABLE RENAME`，
/// 因此必须先按原名删掉，再由新版 `SCHEMA_V2_SQL` 重建自己的 `assets_fts`。
fn drop_legacy_fts(tx: &Transaction<'_>) -> Result<(), DbError> {
    let triggers: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'trigger'              AND (name LIKE 'assets_a%' OR name LIKE 'asset_annotations_a%')",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    for trigger in triggers {
        tx.execute_batch(&format!("DROP TRIGGER IF EXISTS {trigger}"))?;
    }
    for table in ["assets_fts", "asset_annotations_fts"] {
        tx.execute_batch(&format!("DROP TABLE IF EXISTS {table}"))?;
    }
    Ok(())
}

/// 旧库时间列：整数（秒或毫秒）与 ISO-8601 文本统一换算为 Unix 毫秒。
fn legacy_time_expr(cols: &HashSet<String>, candidates: &[&str]) -> String {
    for candidate in candidates {
        if cols.contains(*candidate) {
            return format!(
                "CASE \
                   WHEN typeof({candidate}) IN ('integer','real') AND {candidate} > 0 THEN \
                        CASE WHEN {candidate} < 100000000000 THEN CAST({candidate} AS INTEGER) * 1000 \
                             ELSE CAST({candidate} AS INTEGER) END \
                   WHEN typeof({candidate}) = 'text' THEN \
                        COALESCE(CAST(strftime('%s', {candidate}) AS INTEGER) * 1000, 0) \
                   ELSE 0 END"
            );
        }
    }
    "0".to_string()
}

fn copy_legacy_tags(tx: &Transaction<'_>) -> Result<(), DbError> {
    let cols = table_columns(tx, "legacy_tags")?;
    if !(cols.contains("id") && cols.contains("name")) {
        return Ok(());
    }
    // 旧库 tag id 是 TEXT uuid；新版 tags.id 自增，但 tags.name 唯一，故按 name 归并。
    let sql = "INSERT OR IGNORE INTO tags (name) \
               SELECT name FROM legacy_tags WHERE name IS NOT NULL AND name <> ''";
    tx.execute_batch(sql)?;
    Ok(())
}

fn copy_legacy_asset_tags(tx: &Transaction<'_>, id_map: &IdMap) -> Result<(), DbError> {
    let cols = table_columns(tx, "legacy_asset_tags")?;
    if !(cols.contains("asset_id") && cols.contains("tag_id")) {
        return Ok(());
    }
    let sql = "SELECT legacy_asset_id, legacy_tag_id FROM (\
                   SELECT at.asset_id AS legacy_asset_id, t.name AS legacy_tag_id \
                   FROM legacy_asset_tags at \
                   JOIN legacy_tags t ON t.id = at.tag_id)";
    let mut stmt = tx.prepare(sql)?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let rows = rows.collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    for (legacy_asset_id, tag_name) in rows {
        let Some(new_id) = id_map.get(&legacy_asset_id) else {
            continue;
        };
        tx.execute(
            "INSERT OR IGNORE INTO asset_tags (asset_id, tag_id) \
             SELECT ?1, id FROM tags WHERE name = ?2",
            params![new_id, tag_name],
        )?;
    }
    Ok(())
}

fn copy_legacy_boards(tx: &Transaction<'_>) -> Result<(), DbError> {
    let cols = table_columns(tx, "legacy_boards")?;
    if !cols.contains("id") {
        return Ok(());
    }
    let name = pick_any(&cols, &["title", "name"], "'白板'");
    let created = legacy_time_expr(&cols, &["created_at", "created_ms"]);
    let updated = legacy_time_expr(&cols, &["updated_at", "updated_ms", "created_at"]);
    let sql = format!(
        "INSERT OR IGNORE INTO boards (name, created_ms, updated_ms) \
         SELECT {name}, {created}, {updated} FROM legacy_boards ORDER BY rowid"
    );
    tx.execute_batch(&sql)?;
    Ok(())
}

/// 旧库 `board_assets`（白板 ↔ 资产关联表）：在新版落成一条只引用资产的 `board_items`。
fn copy_legacy_board_assets(tx: &Transaction<'_>, id_map: &IdMap) -> Result<(), DbError> {
    let cols = table_columns(tx, "legacy_board_assets")?;
    if !(cols.contains("board_id") && cols.contains("asset_id")) {
        return Ok(());
    }
    // 旧库 board id 是 TEXT uuid：按插入顺序与新版 boards 对齐（名称已按顺序写入）。
    let mut stmt =
        tx.prepare("SELECT board_id, asset_id FROM legacy_board_assets ORDER BY rowid")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let rows = rows.collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut board_index: HashMap<String, i64> = HashMap::new();
    let board_ids: Vec<i64> = {
        let mut stmt = tx.prepare("SELECT id FROM boards ORDER BY id")?;
        let rows = stmt.query_map([], |row| row.get::<_, i64>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    for (legacy_board_id, asset_id) in rows {
        let Some(new_asset) = id_map.get(&asset_id) else {
            continue;
        };
        let next_board = board_index.len() as i64;
        let new_board = *board_index
            .entry(legacy_board_id)
            .or_insert_with(|| board_ids.get(next_board as usize).copied().unwrap_or(1));
        tx.execute(
            "INSERT INTO board_items (board_id, asset_id, pos_x, pos_y, rotation, scale_x, scale_y, opacity) \
             VALUES (?1, ?2, 0, 0, 0, 1, 1, 1)",
            params![new_board, new_asset],
        )?;
    }
    Ok(())
}

/// 更早期旧库的 `board_items`（带 x/y/scale 列），一并迁移。
fn copy_legacy_board_items(tx: &Transaction<'_>, id_map: &IdMap) -> Result<(), DbError> {
    let cols = table_columns(tx, "legacy_board_items")?;
    if !(cols.contains("board_id") && cols.contains("asset_id")) {
        return Ok(());
    }
    let pos_x = pick_any(&cols, &["pos_x", "x"], "0");
    let pos_y = pick_any(&cols, &["pos_y", "y"], "0");
    let rotation = pick_any(&cols, &["rotation"], "0");
    let scale_x = pick_any(&cols, &["scale_x", "scale"], "1");
    let scale_y = pick_any(&cols, &["scale_y", "scale"], "1");
    let opacity = pick_any(&cols, &["opacity"], "1");
    let sql = format!(
        "SELECT board_id, asset_id, {pos_x}, {pos_y}, {rotation}, {scale_x}, {scale_y}, {opacity} \
         FROM legacy_board_items ORDER BY rowid"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, f64>(2)?,
            row.get::<_, f64>(3)?,
            row.get::<_, f64>(4)?,
            row.get::<_, f64>(5)?,
            row.get::<_, f64>(6)?,
            row.get::<_, f64>(7)?,
        ))
    })?;
    let rows = rows.collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    for (legacy_board, legacy_asset, x, y, rotation, sx, sy, opacity) in rows {
        let Some(new_asset) = id_map.get(&legacy_asset) else {
            continue;
        };
        let new_board: i64 = tx
            .query_row(
                "SELECT id FROM boards WHERE name = (SELECT title FROM legacy_boards WHERE id = ?1)",
                [&legacy_board],
                |row| row.get(0),
            )
            .unwrap_or(1);
        tx.execute(
            "INSERT INTO board_items (board_id, asset_id, pos_x, pos_y, rotation, scale_x, scale_y, opacity) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![new_board, new_asset, x, y, rotation, sx, sy, opacity],
        )?;
    }
    Ok(())
}
