//! SQLite schema 定义与版本常量。
//!
//! 迁移策略：以 `PRAGMA user_version` 作为唯一版本真相，逐级向前迁移；
//! 旧版 Electron `ref-canvas` 数据库（`user_version = 1`，样本见
//! `crates/refcanvas-core/tests/fixtures/legacy_schema.sql`）通过「重命名旧表 → 建新表 →
//! 动态列映射回填 → 删除旧表」的方式无损升级，保留资产 id 与白板引用关系。

/// 当前 schema 版本（写入 `PRAGMA user_version`）。
pub const CURRENT_USER_VERSION: i64 = 2;

/// 旧版 `ref-canvas` 数据库的最低 `user_version`（基线 schema 版本）。
///
/// 旧仓库 `DATABASE_SCHEMA_VERSION = 23`，其 schema 版本 1..=23 共用同一套基线 DDL
/// （见 `tests/fixtures/legacy_schema.sql`），因此 1..=23 都按同一路径升级。
pub const LEGACY_USER_VERSION: i64 = 1;

/// 旧版 `ref-canvas` 的最高 `user_version`（旧仓库 `DATABASE_SCHEMA_VERSION`）。
pub const LEGACY_MAX_USER_VERSION: i64 = 23;

/// 旧版仓库中的核心表名（用于判断是否为旧库，并决定迁移顺序）。
///
/// 注意：`board_assets` 在 `boards` 之后——删除旧表时必须逆序，先删引用方。
pub const LEGACY_TABLES: [&str; 6] = [
    "assets",
    "tags",
    "asset_tags",
    "boards",
    "board_assets",
    "board_items",
];

/// 全新数据库的建表 DDL（v2）。只存路径与元数据，绝不复制用户源文件。
pub const SCHEMA_V2_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS assets (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    path          TEXT    NOT NULL UNIQUE,
    kind          TEXT    NOT NULL DEFAULT 'Image',
    color_space   TEXT    NOT NULL DEFAULT 'Srgb',
    byte_size     INTEGER NOT NULL DEFAULT 0,
    modified_ms   INTEGER NOT NULL DEFAULT 0,
    width         INTEGER NOT NULL DEFAULT 0,
    height        INTEGER NOT NULL DEFAULT 0,
    fingerprint   TEXT,
    frame_count   INTEGER NOT NULL DEFAULT 1,
    frame_start   INTEGER,
    frame_end     INTEGER,
    padding       INTEGER,
    created_ms    INTEGER NOT NULL DEFAULT 0,
    updated_ms    INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_assets_kind        ON assets(kind);
CREATE INDEX IF NOT EXISTS idx_assets_fingerprint ON assets(fingerprint);
CREATE INDEX IF NOT EXISTS idx_assets_modified    ON assets(modified_ms);

CREATE TABLE IF NOT EXISTS tags (
    id   INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT    NOT NULL UNIQUE
);

CREATE TABLE IF NOT EXISTS asset_tags (
    asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    tag_id   INTEGER NOT NULL REFERENCES tags(id)   ON DELETE CASCADE,
    PRIMARY KEY (asset_id, tag_id)
);

CREATE TABLE IF NOT EXISTS boards (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT    NOT NULL,
    created_ms INTEGER NOT NULL DEFAULT 0,
    updated_ms INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS board_items (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    board_id INTEGER NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
    asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    pos_x    REAL    NOT NULL DEFAULT 0,
    pos_y    REAL    NOT NULL DEFAULT 0,
    rotation REAL    NOT NULL DEFAULT 0,
    scale_x  REAL    NOT NULL DEFAULT 1,
    scale_y  REAL    NOT NULL DEFAULT 1,
    crop_u0  REAL    NOT NULL DEFAULT 0,
    crop_v0  REAL    NOT NULL DEFAULT 0,
    crop_u1  REAL    NOT NULL DEFAULT 1,
    crop_v1  REAL    NOT NULL DEFAULT 1,
    opacity  REAL    NOT NULL DEFAULT 1
);

CREATE INDEX IF NOT EXISTS idx_board_items_board ON board_items(board_id);

-- 图片序列的帧清单：抽屉搓帧与预览直接取路径，不复制任何源文件。
CREATE TABLE IF NOT EXISTS sequence_frames (
    asset_id INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    frame    INTEGER NOT NULL,
    path     TEXT    NOT NULL,
    PRIMARY KEY (asset_id, frame)
);

-- FTS5 全文检索表：rowid 与 assets.id 一一对应，由 Database 写入时同步维护。
CREATE VIRTUAL TABLE IF NOT EXISTS assets_fts USING fts5(
    name,
    path,
    tags
);
"#;
