CREATE INDEX times ON fragments(start90,end90,id,pos);
CREATE INDEX spans ON fragments(end90-start90);

-- Version zero stored only individual fragments. Never use the projection
-- for playback or verification. Rebuild from the original rows on migration
-- and on rare offline edits that can split a previously connected interval.
CREATE TABLE history_ranges(start90 INTEGER PRIMARY KEY CHECK(start90 >= 0),
    end90 INTEGER NOT NULL CHECK(end90 > start90)) STRICT;

CREATE VIEW merged_fragments AS
WITH edges AS (
    SELECT start90, end90, max(end90) OVER (
        ORDER BY start90,end90,id,pos ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING
    ) AS prior_end FROM fragments
), islands AS (
    SELECT start90, end90, sum(CASE WHEN start90 > prior_end THEN 1 ELSE 0 END)
        OVER (ORDER BY start90 RANGE UNBOUNDED PRECEDING) AS island FROM edges
)
SELECT min(start90), max(end90) FROM islands GROUP BY island;

INSERT INTO history_ranges SELECT * FROM merged_fragments;

-- Ranges are disjoint and never touch. Only the immediate predecessor
-- can extend the left edge. The last start at or before NEW.end90 determines
-- the furthest possible right edge, even when a backfill bridges many gaps.
CREATE TRIGGER history_insert AFTER INSERT ON fragments BEGIN
    -- An explicit low ROWID could hide new work behind a completed prefix.
    SELECT RAISE(ABORT,'reused commit ID') WHERE NEW.commit_id<=(
        SELECT seq FROM sqlite_sequence WHERE name='fragments'
    );
    INSERT INTO history_ranges VALUES (
        coalesce((SELECT start90 FROM history_ranges
            WHERE start90=(SELECT max(start90) FROM history_ranges WHERE start90<=NEW.start90)
              AND end90>=NEW.start90), NEW.start90),
        max(NEW.end90, coalesce((SELECT end90 FROM history_ranges
            WHERE start90<=NEW.end90 ORDER BY start90 DESC LIMIT 1), NEW.end90))
    ) ON CONFLICT(start90) DO UPDATE SET end90=excluded.end90;
    DELETE FROM history_ranges WHERE start90>NEW.start90 AND start90<=NEW.end90;
END;

CREATE TRIGGER history_delete AFTER DELETE ON fragments BEGIN
    UPDATE archive_info SET edits=edits+1;
    DELETE FROM history_ranges;
    INSERT INTO history_ranges SELECT * FROM merged_fragments;
END;

CREATE TRIGGER history_update AFTER UPDATE ON fragments BEGIN
    SELECT RAISE(ABORT,'immutable commit ID') WHERE NEW.commit_id<>OLD.commit_id;
    UPDATE archive_info SET edits=edits+1;
    DELETE FROM history_ranges;
    INSERT INTO history_ranges SELECT * FROM merged_fragments;
END;

-- REPLACE can bypass DELETE triggers when recursive triggers are disabled.
CREATE TRIGGER history_no_replace BEFORE INSERT ON fragments
WHEN EXISTS(SELECT 1 FROM fragments WHERE (id=NEW.id AND pos=NEW.pos) OR commit_id=NEW.commit_id)
BEGIN
    SELECT RAISE(ABORT, 'duplicate fragment');
END;
