-- Separate from the recorder index. The cursor is a shortcut across a
-- completed prefix, never evidence for an individual selection.
CREATE TABLE progress(
    id INTEGER PRIMARY KEY CHECK(id=1),
    epoch BLOB NOT NULL CHECK(length(epoch)=16),
    edits INTEGER NOT NULL CHECK(edits>=0),
    through INTEGER NOT NULL CHECK(through>=0)
) STRICT;

CREATE TABLE completed(
    commit_id INTEGER PRIMARY KEY CHECK(commit_id>0),
    id INTEGER NOT NULL, init INTEGER NOT NULL, pos INTEGER NOT NULL,
    len INTEGER NOT NULL, crc INTEGER NOT NULL,
    start90 INTEGER NOT NULL, end90 INTEGER NOT NULL,
    first90 INTEGER NOT NULL CHECK(first90>=start90 AND first90<end90),
    second90 INTEGER CHECK(second90>first90 AND second90<end90),
    source TEXT NOT NULL CHECK(source IN ('live','replay'))
) STRICT;

-- An offline operator can discard a receipt to repeat the whole batch.
-- Replacements must pass the normal delivery and acknowledgement checks.
CREATE TRIGGER immutable_receipt BEFORE UPDATE ON completed BEGIN
    SELECT RAISE(ABORT, 'immutable receipt');
END;
CREATE TRIGGER duplicate_receipt BEFORE INSERT ON completed
WHEN EXISTS(SELECT 1 FROM completed WHERE commit_id=NEW.commit_id)
BEGIN
    SELECT RAISE(ABORT, 'duplicate receipt');
END;
CREATE TRIGGER rewind AFTER DELETE ON completed BEGIN
    -- Earlier receipts may belong to files since retired from the archive.
    UPDATE progress SET through=0 WHERE through>=OLD.commit_id;
END;
