PRAGMA journal_mode=WAL;
PRAGMA synchronous=FULL;
PRAGMA foreign_keys=ON;
PRAGMA trusted_schema=OFF;
PRAGMA secure_delete=ON;
CREATE TABLE IF NOT EXISTS preferences (
    id INTEGER PRIMARY KEY CHECK(id=1),
    quota INTEGER NOT NULL CHECK(quota>0),
    seq INTEGER NOT NULL DEFAULT 0
) STRICT;
INSERT OR IGNORE INTO preferences(id,quota) VALUES(1,53687091200);
CREATE TABLE IF NOT EXISTS recording_choice (
    id INTEGER PRIMARY KEY CHECK(id=1),
    location TEXT,
    reserve INTEGER NOT NULL DEFAULT 8589934592 CHECK(reserve>0),
    revision INTEGER NOT NULL DEFAULT 0,
    managed INTEGER NOT NULL DEFAULT 0 CHECK(managed IN (0,1))
) STRICT;
INSERT OR IGNORE INTO recording_choice(id,location) VALUES(1,'');
CREATE TABLE IF NOT EXISTS recording_drives (
    disk TEXT PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    label TEXT
) STRICT;
CREATE TABLE IF NOT EXISTS cameras (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    brand TEXT NOT NULL,
    method TEXT NOT NULL,
    source TEXT NOT NULL,
    mode TEXT NOT NULL DEFAULT '' CHECK(mode IN ('','events','continuous')),
    continuous INTEGER NOT NULL DEFAULT 0 CHECK(continuous IN (0,1)),
    created INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS clips (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    camera INTEGER NOT NULL REFERENCES cameras(id),
    saved INTEGER NOT NULL,
    origin TEXT NOT NULL CHECK(origin IN ('upload','capture')),
    session INTEGER,
    duration INTEGER NOT NULL CHECK(duration>0),
    frames INTEGER NOT NULL CHECK(frames>0),
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    codec TEXT NOT NULL,
    depth INTEGER NOT NULL,
    bytes INTEGER NOT NULL,
    preview INTEGER NOT NULL,
    name TEXT NOT NULL UNIQUE,
    location TEXT NOT NULL DEFAULT '',
    hash BLOB NOT NULL,
    poster_hash BLOB NOT NULL,
    motion TEXT,
    timing TEXT
) STRICT;
CREATE INDEX IF NOT EXISTS camera_history ON clips(camera,id);
CREATE UNIQUE INDEX IF NOT EXISTS unique_upload ON clips(camera,hash) WHERE origin='upload';
CREATE TABLE IF NOT EXISTS pending (
    name TEXT PRIMARY KEY,
    location TEXT NOT NULL DEFAULT '',
    bytes INTEGER NOT NULL CHECK(bytes>0)
) STRICT;
CREATE TRIGGER IF NOT EXISTS retire_clip AFTER DELETE ON clips
BEGIN
    INSERT INTO pending(name,location,bytes) VALUES(OLD.name,OLD.location,OLD.bytes+OLD.preview);
END;
CREATE TABLE IF NOT EXISTS devices (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    label TEXT NOT NULL UNIQUE COLLATE NOCASE,
    profile TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    camera INTEGER UNIQUE REFERENCES cameras(id) ON DELETE SET NULL
) STRICT;
CREATE TRIGGER IF NOT EXISTS unlink_device AFTER UPDATE OF camera ON devices
WHEN OLD.camera IS NOT NULL AND NEW.camera IS NULL AND OLD.revision=NEW.revision
BEGIN
    UPDATE devices SET revision=revision+1 WHERE id=NEW.id;
END;
CREATE TABLE IF NOT EXISTS alert_identity (
    id INTEGER PRIMARY KEY CHECK(id=1),
    material TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS alert_devices (
    endpoint TEXT PRIMARY KEY,
    record TEXT NOT NULL,
    peer TEXT NOT NULL,
    member TEXT NOT NULL,
    renewed INTEGER NOT NULL
) STRICT;
