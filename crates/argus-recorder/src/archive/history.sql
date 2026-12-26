-- Version zero stored only individual fragments. Never use the projection
-- for playback or verification. Rebuild from the original rows on migration
-- and on rare offline edits that can split a previously connected interval.
CREATE TABLE history_ranges(start INTEGER PRIMARY KEY, end INTEGER NOT NULL CHECK(end > start));

CREATE VIEW merged_fragments AS
WITH edges AS (
    SELECT start, end, max(end) OVER (
        ORDER BY start,end,id,pos ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING
    ) AS prior_end FROM fragments
), islands AS (
    SELECT start, end, sum(CASE WHEN start > prior_end THEN 1 ELSE 0 END)
        OVER (ORDER BY start RANGE UNBOUNDED PRECEDING) AS island FROM edges
)
SELECT min(start), max(end) FROM islands GROUP BY island;

INSERT INTO history_ranges SELECT * FROM merged_fragments;

-- Ranges are disjoint and never touch. Only the immediate predecessor
-- can extend the left edge. The last start at or before NEW.end determines
-- the furthest possible right edge, even when a backfill bridges many gaps.
CREATE TRIGGER history_insert AFTER INSERT ON fragments BEGIN
    INSERT INTO history_ranges VALUES (
        coalesce((SELECT start FROM history_ranges
            WHERE start=(SELECT max(start) FROM history_ranges WHERE start<=NEW.start)
              AND end>=NEW.start), NEW.start),
        max(NEW.end, coalesce((SELECT end FROM history_ranges
            WHERE start<=NEW.end ORDER BY start DESC LIMIT 1), NEW.end))
    ) ON CONFLICT(start) DO UPDATE SET end=excluded.end;
    DELETE FROM history_ranges WHERE start>NEW.start AND start<=NEW.end;
END;

CREATE TRIGGER history_delete AFTER DELETE ON fragments BEGIN
    DELETE FROM history_ranges;
    INSERT INTO history_ranges SELECT * FROM merged_fragments;
END;

CREATE TRIGGER history_update AFTER UPDATE OF start,end,id,pos ON fragments BEGIN
    DELETE FROM history_ranges;
    INSERT INTO history_ranges SELECT * FROM merged_fragments;
END;

-- REPLACE can bypass DELETE triggers when recursive triggers are disabled.
CREATE TRIGGER history_no_replace BEFORE INSERT ON fragments
WHEN EXISTS(SELECT 1 FROM fragments WHERE id=NEW.id AND pos=NEW.pos)
BEGIN
    SELECT RAISE(ABORT, 'duplicate fragment');
END;
PRAGMA user_version=1;
