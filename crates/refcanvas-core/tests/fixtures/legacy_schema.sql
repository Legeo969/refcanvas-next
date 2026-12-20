-- RefCanvas Next —— 旧版 Electron `ref-canvas` 数据库兼容样本（M2-T1）
--
-- 来源：https://github.com/Legeo969/ref-canvas（branch main）
--       src/main/persistence/repositories/migration-repository.ts
--       `BaselineSchemaApplier.apply()`（schema version 1 基线）与
--       `DATABASE_SCHEMA_VERSION = 23`（当前旧库 user_version）。
-- 说明：表结构逐字取自旧仓库基线 DDL；FTS5 的 tokenizer 参数在此处写成等价的
--       `unicode61`，其余列名、约束、索引、触发器均与旧仓库一致。
--       示例数据按旧仓库字段语义构造（TEXT uuid 主键、path_key 唯一键、
--       ISO-8601 文本时间戳、kind 取值为 image/video/audio/pdf/model3d/dcc/font/generic）。
--
-- 用途：作为 `crates/refcanvas-core/src/db` 无损升级迁移的回归样本。

PRAGMA user_version = 23;

CREATE TABLE IF NOT EXISTS assets (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL,
  kind TEXT NOT NULL,
  path TEXT NOT NULL,
  path_key TEXT NOT NULL UNIQUE,
  extension TEXT NOT NULL,
  size INTEGER NOT NULL,
  mtime_ms REAL NOT NULL,
  fingerprint TEXT NOT NULL,
  link_state TEXT NOT NULL DEFAULT 'online',
  notes TEXT NOT NULL DEFAULT '',
  width INTEGER,
  height INTEGER,
  duration REAL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
ALTER TABLE assets ADD COLUMN content_hash TEXT;
ALTER TABLE assets ADD COLUMN lifecycle TEXT NOT NULL DEFAULT 'active';
ALTER TABLE assets ADD COLUMN deleted_at TEXT;
ALTER TABLE assets ADD COLUMN trash_path TEXT;
ALTER TABLE assets ADD COLUMN favorite INTEGER NOT NULL DEFAULT 0;
ALTER TABLE assets ADD COLUMN rating INTEGER NOT NULL DEFAULT 0;
ALTER TABLE assets ADD COLUMN color_label TEXT NOT NULL DEFAULT 'none';
ALTER TABLE assets ADD COLUMN visual_hash TEXT;
ALTER TABLE assets ADD COLUMN color_signature TEXT;
ALTER TABLE assets ADD COLUMN dominant_r INTEGER;
ALTER TABLE assets ADD COLUMN dominant_g INTEGER;
ALTER TABLE assets ADD COLUMN dominant_b INTEGER;

CREATE VIRTUAL TABLE IF NOT EXISTS assets_fts USING fts5(
  title, path, notes, content='assets', content_rowid='rowid',
  tokenize='unicode61'
);
CREATE TRIGGER IF NOT EXISTS assets_ai AFTER INSERT ON assets BEGIN
  INSERT INTO assets_fts(rowid, title, path, notes)
  VALUES (new.rowid, new.title, new.path, new.notes);
END;
CREATE TRIGGER IF NOT EXISTS assets_ad AFTER DELETE ON assets BEGIN
  INSERT INTO assets_fts(assets_fts, rowid, title, path, notes)
  VALUES ('delete', old.rowid, old.title, old.path, old.notes);
END;
CREATE TRIGGER IF NOT EXISTS assets_au AFTER UPDATE ON assets BEGIN
  INSERT INTO assets_fts(assets_fts, rowid, title, path, notes)
  VALUES ('delete', old.rowid, old.title, old.path, old.notes);
  INSERT INTO assets_fts(rowid, title, path, notes)
  VALUES (new.rowid, new.title, new.path, new.notes);
END;

CREATE TABLE IF NOT EXISTS tags (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, color TEXT
);
CREATE TABLE IF NOT EXISTS tag_groups (
  id TEXT PRIMARY KEY,
  title TEXT NOT NULL UNIQUE COLLATE NOCASE,
  sort_order INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS asset_tags (
  asset_id TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
  PRIMARY KEY (asset_id, tag_id)
);
CREATE TABLE IF NOT EXISTS collections (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS collection_assets (
  collection_id TEXT NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
  asset_id TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  PRIMARY KEY (collection_id, asset_id)
);
CREATE TABLE IF NOT EXISTS watch_roots (
  id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE, created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS boards (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, document_json TEXT NOT NULL,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS board_assets (
  board_id TEXT NOT NULL REFERENCES boards(id) ON DELETE CASCADE,
  asset_id TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  PRIMARY KEY (board_id, asset_id)
);
CREATE TABLE IF NOT EXISTS asset_annotations (
  id TEXT PRIMARY KEY,
  asset_id TEXT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
  x REAL NOT NULL CHECK (x >= 0 AND x <= 1),
  y REAL NOT NULL CHECK (y >= 0 AND y <= 1),
  text TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS asset_annotations_fts USING fts5(
  text, content='asset_annotations', content_rowid='rowid',
  tokenize='unicode61'
);
CREATE TRIGGER IF NOT EXISTS asset_annotations_ai
  AFTER INSERT ON asset_annotations BEGIN
    INSERT INTO asset_annotations_fts(rowid, text)
    VALUES (new.rowid, new.text);
  END;
CREATE TRIGGER IF NOT EXISTS asset_annotations_ad
  AFTER DELETE ON asset_annotations BEGIN
    INSERT INTO asset_annotations_fts(asset_annotations_fts, rowid, text)
    VALUES ('delete', old.rowid, old.text);
  END;
CREATE TRIGGER IF NOT EXISTS asset_annotations_au
  AFTER UPDATE ON asset_annotations BEGIN
    INSERT INTO asset_annotations_fts(asset_annotations_fts, rowid, text)
    VALUES ('delete', old.rowid, old.text);
    INSERT INTO asset_annotations_fts(rowid, text)
    VALUES (new.rowid, new.text);
  END;
CREATE TABLE IF NOT EXISTS saved_views (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, search_json TEXT NOT NULL,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS settings (
  key TEXT PRIMARY KEY, value_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS file_operations (
  id TEXT PRIMARY KEY, asset_id TEXT NOT NULL, operation TEXT NOT NULL,
  source_path TEXT NOT NULL, target_path TEXT NOT NULL,
  state TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS assets_lifecycle_created
  ON assets(lifecycle, created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS assets_fingerprint ON assets(fingerprint, size);
CREATE INDEX IF NOT EXISTS assets_content_hash ON assets(content_hash, size);
CREATE INDEX IF NOT EXISTS assets_visual_hash ON assets(visual_hash);
CREATE INDEX IF NOT EXISTS assets_dominant_color
  ON assets(dominant_r, dominant_g, dominant_b);
CREATE INDEX IF NOT EXISTS asset_tags_asset ON asset_tags(asset_id);

-- ---- 示例数据（真实旧库字段语义）----
INSERT INTO assets (id, title, kind, path, path_key, extension, size, mtime_ms, fingerprint,
                    link_state, notes, width, height, duration, created_at, updated_at)
VALUES
  ('8f14e45f-ceea-467a-9d3b-1a2b3c4d5e6f', 'portrait_001.png', 'image',
   'D:\legacy\refs\portrait_001.png', 'd:\legacy\refs\portrait_001.png', 'png',
   512000, 1690000100000, 'legacy-fp-portrait', 'online', '', 2048, 1536, NULL,
   '2023-07-22T04:26:40.000Z', '2023-07-22T04:28:20.000Z'),
  ('c9f0f895-fb98-4e98-a8e5-2c3d4e5f6a7b', 'shot_0001.exr', 'image',
   'D:\legacy\refs\shot_0001.exr', 'd:\legacy\refs\shot_0001.exr', 'exr',
   8388608, 1690000300000, 'legacy-fp-shot', 'online', '', 3840, 2160, NULL,
   '2023-07-22T04:31:40.000Z', '2023-07-22T04:32:10.000Z'),
  ('b5d4045c-3e5a-4f7c-9b8d-3e4f5a6b7c8d', 'take_01.mp4', 'video',
   'D:\legacy\refs\take_01.mp4', 'd:\legacy\refs\take_01.mp4', 'mp4',
   10485760, 1690000500000, 'legacy-fp-take', 'online', '', 1920, 1080, 12.5,
   '2023-07-22T04:35:00.000Z', '2023-07-22T04:36:00.000Z'),
  ('d3f1a2b3-c4d5-4e6f-8a9b-4f5e6d7c8b9a', 'storyboard.pdf', 'pdf',
   'D:\legacy\refs\storyboard.pdf', 'd:\legacy\refs\storyboard.pdf', 'pdf',
   262144, 1690000700000, 'legacy-fp-pdf', 'online', '', 1240, 1754, NULL,
   '2023-07-22T04:38:20.000Z', '2023-07-22T04:39:00.000Z');

INSERT INTO tags (id, name, color) VALUES
  ('11111111-1111-4111-8111-111111111111', 'portrait', '#ff8800'),
  ('22222222-2222-4222-8222-222222222222', 'lighting', '#00aaff');

INSERT INTO asset_tags (asset_id, tag_id) VALUES
  ('8f14e45f-ceea-467a-9d3b-1a2b3c4d5e6f', '11111111-1111-4111-8111-111111111111'),
  ('c9f0f895-fb98-4e98-a8e5-2c3d4e5f6a7b', '22222222-2222-4222-8222-222222222222');

INSERT INTO collections (id, title, created_at) VALUES
  ('33333333-3333-4333-8333-333333333333', '参考合集', '2023-07-22T04:00:00.000Z');
INSERT INTO collection_assets (collection_id, asset_id) VALUES
  ('33333333-3333-4333-8333-333333333333', '8f14e45f-ceea-467a-9d3b-1a2b3c4d5e6f');

INSERT INTO boards (id, title, document_json, created_at, updated_at) VALUES
  ('44444444-4444-4444-8444-444444444444', 'Legacy Board', '{"version":1,"items":[]}',
   '2023-07-22T04:40:00.000Z', '2023-07-22T04:45:00.000Z');

INSERT INTO board_assets (board_id, asset_id) VALUES
  ('44444444-4444-4444-8444-444444444444', '8f14e45f-ceea-467a-9d3b-1a2b3c4d5e6f'),
  ('44444444-4444-4444-8444-444444444444', 'c9f0f895-fb98-4e98-a8e5-2c3d4e5f6a7b');

INSERT INTO settings (key, value_json) VALUES ('theme', '"dark"');
