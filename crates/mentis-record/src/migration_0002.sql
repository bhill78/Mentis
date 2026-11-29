CREATE TABLE erasure (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, deletion TEXT NOT NULL,
  tbl TEXT NOT NULL CHECK (tbl IN ('entry','operational','delivery')), row_id TEXT NOT NULL,
  row_hash TEXT NOT NULL, residual TEXT NOT NULL, UNIQUE (tbl, row_id)
);
CREATE INDEX idx_erasure_deletion ON erasure(deletion);
CREATE TRIGGER erasure_no_update BEFORE UPDATE ON erasure
BEGIN SELECT RAISE(ABORT, 'erasure is append-only'); END;
CREATE TRIGGER erasure_no_delete BEFORE DELETE ON erasure
BEGIN SELECT RAISE(ABORT, 'erasure is append-only'); END;
CREATE TRIGGER erasure_no_replace BEFORE INSERT ON erasure
WHEN EXISTS (SELECT 1 FROM erasure WHERE tbl = NEW.tbl AND row_id = NEW.row_id)
BEGIN SELECT RAISE(ABORT, 'erasure is append-only'); END;
CREATE TRIGGER erasure_attested BEFORE INSERT ON erasure
WHEN NOT EXISTS (SELECT 1 FROM operational WHERE id = NEW.deletion AND act = 'conversation-deleted')
 OR (NEW.tbl = 'entry' AND NOT EXISTS (SELECT 1 FROM entry WHERE id = NEW.row_id AND COALESCE(hash, '') = NEW.row_hash))
 OR (NEW.tbl = 'operational' AND NOT EXISTS (SELECT 1 FROM operational WHERE id = NEW.row_id AND COALESCE(hash, '') = NEW.row_hash))
 OR (NEW.tbl = 'delivery' AND NOT EXISTS (SELECT 1 FROM delivery WHERE id = NEW.row_id AND COALESCE(hash, '') = NEW.row_hash))
BEGIN SELECT RAISE(ABORT, 'an erasure names an existing row and its deletion act'); END;

DROP TRIGGER entry_no_update;
DROP TRIGGER operational_no_update;
DROP TRIGGER delivery_no_update;
CREATE TRIGGER entry_no_update BEFORE UPDATE ON entry
WHEN NOT (NEW.seq IS OLD.seq AND NEW.id IS OLD.id AND NEW.family IS OLD.family
 AND NEW.def_name IS OLD.def_name AND NEW.def_version IS OLD.def_version
 AND NEW.attributed_to IS OLD.attributed_to AND NEW.written_by IS OLD.written_by
 AND NEW.recorded_at IS OLD.recorded_at AND NEW.origin IS OLD.origin
 AND NEW.link_from IS OLD.link_from AND NEW.link_to IS OLD.link_to
 AND NEW.link_relation IS OLD.link_relation AND NEW.link_relation_version IS OLD.link_relation_version
 AND NEW.prev_hash IS OLD.prev_hash AND NEW.hash IS OLD.hash AND NEW.body IS NOT OLD.body
 AND EXISTS (SELECT 1 FROM erasure x WHERE x.tbl = 'entry' AND x.row_id = OLD.id
   AND x.row_hash = COALESCE(OLD.hash, '') AND NEW.body = '{"erased":"' || x.deletion || '"}'))
BEGIN SELECT RAISE(ABORT, 'entry is append-only'); END;
CREATE TRIGGER operational_no_update BEFORE UPDATE ON operational
WHEN NOT (NEW.seq IS OLD.seq AND NEW.id IS OLD.id AND NEW.at IS OLD.at
 AND NEW.actor IS OLD.actor AND NEW.act IS OLD.act AND NEW.conversation IS OLD.conversation
 AND NEW.turn IS OLD.turn AND NEW.execution IS OLD.execution AND NEW.runtime IS OLD.runtime
 AND NEW.caused_by IS OLD.caused_by AND NEW.about IS OLD.about AND NEW.prev_hash IS OLD.prev_hash
 AND NEW.hash IS OLD.hash AND NEW.because IS NULL AND NEW.detail IS NOT OLD.detail
 AND EXISTS (SELECT 1 FROM erasure x WHERE x.tbl = 'operational' AND x.row_id = OLD.id
   AND x.row_hash = COALESCE(OLD.hash, '') AND NEW.detail = '{"erased":"' || x.deletion || '"}'))
BEGIN SELECT RAISE(ABORT, 'operational history is append-only'); END;
CREATE TRIGGER delivery_no_update BEFORE UPDATE ON delivery
WHEN NOT (NEW.seq IS OLD.seq AND NEW.id IS OLD.id AND NEW.execution IS OLD.execution
 AND NEW.conversation IS OLD.conversation AND NEW.participant IS OLD.participant
 AND NEW.runtime IS OLD.runtime AND NEW.mechanism IS OLD.mechanism AND NEW.at IS OLD.at
 AND NEW.behavioural_sources IS OLD.behavioural_sources AND NEW.operation_ok IS OLD.operation_ok
 AND NEW.prev_hash IS OLD.prev_hash AND NEW.hash IS OLD.hash AND NEW.material IS NOT OLD.material
 AND EXISTS (SELECT 1 FROM erasure x WHERE x.tbl = 'delivery' AND x.row_id = OLD.id
   AND x.row_hash = COALESCE(OLD.hash, '') AND NEW.material = '{"erased":"' || x.deletion || '"}'))
BEGIN SELECT RAISE(ABORT, 'delivery is append-only'); END;

CREATE TABLE ref_index (
  src TEXT NOT NULL, src_conversation TEXT, target TEXT NOT NULL, kind TEXT NOT NULL,
  UNIQUE (src, target, kind)
);
CREATE INDEX idx_ref_index_target ON ref_index(target);
CREATE INDEX idx_ref_index_src ON ref_index(src);
CREATE TABLE ref_index_mark (
  one INTEGER PRIMARY KEY CHECK (one = 1), entry_seq INTEGER NOT NULL,
  op_seq INTEGER NOT NULL, delivery_seq INTEGER NOT NULL
);
