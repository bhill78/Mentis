CREATE TABLE corpus (
  one INTEGER PRIMARY KEY CHECK (one = 1), corpus_id TEXT NOT NULL,
  label TEXT NOT NULL DEFAULT '', created_at REAL NOT NULL, chained_from_first INTEGER
);
CREATE TABLE entry (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, family TEXT NOT NULL,
  def_name TEXT, def_version INTEGER, body TEXT NOT NULL, attributed_to TEXT NOT NULL,
  written_by TEXT, recorded_at REAL NOT NULL, origin TEXT, link_from TEXT, link_to TEXT,
  link_relation TEXT, link_relation_version INTEGER, prev_hash TEXT, hash TEXT,
  CHECK (instr(id, '/') = 0)
);
CREATE TABLE delivery (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, execution TEXT NOT NULL,
  conversation TEXT, participant TEXT, runtime TEXT, mechanism TEXT NOT NULL, at REAL NOT NULL,
  material TEXT NOT NULL, behavioural_sources TEXT NOT NULL, operation_ok INTEGER NOT NULL,
  prev_hash TEXT, hash TEXT
);
CREATE TABLE operational (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, at REAL NOT NULL,
  actor TEXT NOT NULL, act TEXT NOT NULL, conversation TEXT, turn TEXT, execution TEXT,
  runtime TEXT, because TEXT, caused_by TEXT, about TEXT NOT NULL, detail TEXT NOT NULL,
  prev_hash TEXT, hash TEXT, CHECK (instr(id, '/') = 0)
);
CREATE TABLE scratch (
  id TEXT PRIMARY KEY, owner TEXT NOT NULL, context TEXT NOT NULL,
  created_at REAL NOT NULL, touched_at REAL NOT NULL
);
CREATE TABLE scratch_message (
  scratch TEXT NOT NULL REFERENCES scratch(id) ON DELETE CASCADE, n INTEGER NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('owner','mentis')), parts TEXT NOT NULL, at REAL NOT NULL,
  status TEXT NOT NULL DEFAULT 'done' CHECK (status IN ('pending','done','failed','interrupted')),
  provenance TEXT, PRIMARY KEY (scratch, n)
);
CREATE TABLE scratch_setting (one INTEGER PRIMARY KEY CHECK (one = 1), retain_days INTEGER);
CREATE TABLE schema_migration (
  seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, from_version INTEGER NOT NULL,
  to_version INTEGER NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('additive','appended-data','breaking')),
  min_reader INTEGER NOT NULL, checksum TEXT NOT NULL, applied_by TEXT NOT NULL,
  applied_at REAL NOT NULL, upgrade_id TEXT NOT NULL, operational_ref TEXT NOT NULL
);
CREATE TABLE erasure (
  seq INTEGER PRIMARY KEY AUTOINCREMENT, deletion TEXT NOT NULL,
  tbl TEXT NOT NULL CHECK (tbl IN ('entry','operational','delivery')), row_id TEXT NOT NULL,
  row_hash TEXT NOT NULL, residual TEXT NOT NULL, UNIQUE (tbl, row_id)
);
CREATE TABLE ref_index (
  src TEXT NOT NULL, src_conversation TEXT, target TEXT NOT NULL, kind TEXT NOT NULL,
  UNIQUE (src, target, kind)
);
CREATE TABLE ref_index_mark (
  one INTEGER PRIMARY KEY CHECK (one = 1), entry_seq INTEGER NOT NULL,
  op_seq INTEGER NOT NULL, delivery_seq INTEGER NOT NULL
);

CREATE INDEX idx_entry_family ON entry(family);
CREATE INDEX idx_entry_definition ON entry(def_name, def_version);
CREATE INDEX idx_entry_link_to ON entry(link_to, link_relation);
CREATE INDEX idx_entry_link_from ON entry(link_from, link_relation);
CREATE INDEX idx_delivery_execution ON delivery(execution);
CREATE INDEX idx_delivery_participant ON delivery(participant);
CREATE INDEX idx_operational_turn ON operational(turn);
CREATE INDEX idx_operational_actor ON operational(actor, seq);
CREATE INDEX idx_operational_conversation ON operational(conversation, seq);
CREATE INDEX idx_operational_execution ON operational(execution);
CREATE INDEX idx_operational_caused_by ON operational(caused_by);
CREATE INDEX idx_operational_act ON operational(act, seq);
CREATE INDEX idx_entry_admission_source ON entry(json_extract(body, '$.source'))
  WHERE family = 'admission' AND def_name = 'admission';
CREATE INDEX idx_erasure_deletion ON erasure(deletion);
CREATE INDEX idx_ref_index_target ON ref_index(target);
CREATE INDEX idx_ref_index_src ON ref_index(src);

CREATE TRIGGER entry_no_replace BEFORE INSERT ON entry
WHEN EXISTS (SELECT 1 FROM entry WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'entry is append-only'); END;
CREATE TRIGGER delivery_no_replace BEFORE INSERT ON delivery
WHEN EXISTS (SELECT 1 FROM delivery WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'delivery is append-only'); END;
CREATE TRIGGER operational_no_replace BEFORE INSERT ON operational
WHEN EXISTS (SELECT 1 FROM operational WHERE id = NEW.id)
BEGIN SELECT RAISE(ABORT, 'operational history is append-only'); END;
CREATE TRIGGER entry_no_delete BEFORE DELETE ON entry
BEGIN SELECT RAISE(ABORT, 'entry is append-only'); END;
CREATE TRIGGER delivery_no_delete BEFORE DELETE ON delivery
BEGIN SELECT RAISE(ABORT, 'delivery is append-only'); END;
CREATE TRIGGER operational_no_delete BEFORE DELETE ON operational
BEGIN SELECT RAISE(ABORT, 'operational history is append-only'); END;
CREATE TRIGGER corpus_no_update BEFORE UPDATE ON corpus
BEGIN SELECT RAISE(ABORT, 'corpus identity is immutable'); END;
CREATE TRIGGER corpus_no_delete BEFORE DELETE ON corpus
BEGIN SELECT RAISE(ABORT, 'corpus identity is immutable'); END;
CREATE TRIGGER schema_migration_no_replace BEFORE INSERT ON schema_migration
WHEN EXISTS (SELECT 1 FROM schema_migration WHERE id = NEW.id OR seq = NEW.seq)
BEGIN SELECT RAISE(ABORT, 'schema_migration is append-only'); END;
CREATE TRIGGER schema_migration_no_update BEFORE UPDATE ON schema_migration
BEGIN SELECT RAISE(ABORT, 'schema_migration is append-only'); END;
CREATE TRIGGER schema_migration_no_delete BEFORE DELETE ON schema_migration
BEGIN SELECT RAISE(ABORT, 'schema_migration is append-only'); END;
CREATE TRIGGER erasure_no_update BEFORE UPDATE ON erasure
BEGIN SELECT RAISE(ABORT, 'erasure is append-only'); END;
CREATE TRIGGER erasure_no_delete BEFORE DELETE ON erasure
BEGIN SELECT RAISE(ABORT, 'erasure is append-only'); END;
CREATE TRIGGER erasure_no_replace BEFORE INSERT ON erasure
WHEN EXISTS (SELECT 1 FROM erasure WHERE tbl = NEW.tbl AND row_id = NEW.row_id)
BEGIN SELECT RAISE(ABORT, 'erasure is append-only'); END;
CREATE TRIGGER erasure_attested BEFORE INSERT ON erasure
WHEN NOT EXISTS (SELECT 1 FROM operational WHERE id = NEW.deletion AND act = 'conversation-deleted')
 OR (NEW.tbl = 'entry' AND NOT EXISTS (SELECT 1 FROM entry
      WHERE id = NEW.row_id AND COALESCE(hash, '') = NEW.row_hash))
 OR (NEW.tbl = 'operational' AND NOT EXISTS (SELECT 1 FROM operational
      WHERE id = NEW.row_id AND COALESCE(hash, '') = NEW.row_hash))
 OR (NEW.tbl = 'delivery' AND NOT EXISTS (SELECT 1 FROM delivery
      WHERE id = NEW.row_id AND COALESCE(hash, '') = NEW.row_hash))
BEGIN SELECT RAISE(ABORT, 'an erasure names an existing row and its deletion act'); END;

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

CREATE VIRTUAL TABLE entry_fts USING fts5(
  ref UNINDEXED, family UNINDEXED, kind UNINDEXED, conversation UNINDEXED, title, text,
  tokenize = 'unicode61 remove_diacritics 2'
);
CREATE VIRTUAL TABLE entry_fts_trigram USING fts5(
  ref UNINDEXED, family UNINDEXED, kind UNINDEXED, conversation UNINDEXED, title, text,
  tokenize = 'trigram case_sensitive 0'
);
CREATE TRIGGER entry_fts_insert AFTER INSERT ON entry BEGIN
    INSERT INTO entry_fts(rowid, ref, family, kind, conversation, title, text)
    VALUES (
        NEW.seq, NEW.id, NEW.family, COALESCE(NEW.def_name, ''), NULL,
        CASE WHEN json_valid(NEW.body) THEN COALESCE(
            json_extract(NEW.body, '$.name'),
            json_extract(NEW.body, '$.alias'),
            json_extract(NEW.body, '$.title'),
            json_extract(NEW.body, '$.label'), '') ELSE '' END,
        COALESCE((SELECT group_concat(CAST(j.atom AS TEXT), ' ')
                  FROM json_tree(CASE WHEN json_valid(NEW.body)
                                      THEN NEW.body ELSE '{}' END) j
                  WHERE j.type = 'text'), '')
    );
    INSERT INTO entry_fts_trigram(rowid, ref, family, kind, conversation, title, text)
    VALUES (
        NEW.seq, NEW.id, NEW.family, COALESCE(NEW.def_name, ''), NULL,
        CASE WHEN json_valid(NEW.body) THEN COALESCE(
            json_extract(NEW.body, '$.name'),
            json_extract(NEW.body, '$.alias'),
            json_extract(NEW.body, '$.title'),
            json_extract(NEW.body, '$.label'), '') ELSE '' END,
        COALESCE((SELECT group_concat(CAST(j.atom AS TEXT), ' ')
                  FROM json_tree(CASE WHEN json_valid(NEW.body)
                                      THEN NEW.body ELSE '{}' END) j
                  WHERE j.type = 'text'), '')
    );
    UPDATE entry_fts SET conversation = NEW.link_to
     WHERE rowid = (SELECT seq FROM entry WHERE id = NEW.link_from)
       AND NEW.link_relation IN ('in-conversation', 'topic-of');
    UPDATE entry_fts_trigram SET conversation = NEW.link_to
     WHERE rowid = (SELECT seq FROM entry WHERE id = NEW.link_from)
       AND NEW.link_relation IN ('in-conversation', 'topic-of');
    UPDATE entry_fts SET
        title = (SELECT title FROM entry_fts
                  WHERE rowid = (SELECT seq FROM entry WHERE id = NEW.link_from)),
        text = (SELECT text FROM entry_fts
                 WHERE rowid = (SELECT seq FROM entry WHERE id = NEW.link_from))
     WHERE rowid = (SELECT seq FROM entry WHERE id = NEW.link_to)
       AND NEW.link_relation = (
            SELECT json_extract(body, '$.relation') FROM entry
             WHERE family = 'definition'
               AND json_extract(body, '$.substrate_role') = 'supersedes'
             ORDER BY seq LIMIT 1);
    UPDATE entry_fts_trigram SET
        title = (SELECT title FROM entry_fts_trigram
                  WHERE rowid = (SELECT seq FROM entry WHERE id = NEW.link_from)),
        text = (SELECT text FROM entry_fts_trigram
                 WHERE rowid = (SELECT seq FROM entry WHERE id = NEW.link_from))
     WHERE rowid = (SELECT seq FROM entry WHERE id = NEW.link_to)
       AND NEW.link_relation = (
            SELECT json_extract(body, '$.relation') FROM entry
             WHERE family = 'definition'
               AND json_extract(body, '$.substrate_role') = 'supersedes'
             ORDER BY seq LIMIT 1);
END;
CREATE TRIGGER entry_fts_erasure AFTER UPDATE OF body ON entry BEGIN
  UPDATE entry_fts SET
    title = CASE WHEN json_extract(NEW.body, '$.erased') IS NOT NULL THEN ''
      WHEN json_valid(NEW.body) THEN COALESCE(json_extract(NEW.body, '$.name'),
      json_extract(NEW.body, '$.alias'), json_extract(NEW.body, '$.title'),
      json_extract(NEW.body, '$.label'), '') ELSE '' END,
    text = CASE WHEN json_extract(NEW.body, '$.erased') IS NOT NULL THEN '' ELSE
      COALESCE((SELECT group_concat(CAST(j.atom AS TEXT), ' ')
      FROM json_tree(CASE WHEN json_valid(NEW.body) THEN NEW.body ELSE '{}' END) j
      WHERE j.type = 'text'), '') END WHERE rowid = NEW.seq;
  UPDATE entry_fts_trigram SET
    title = CASE WHEN json_extract(NEW.body, '$.erased') IS NOT NULL THEN ''
      WHEN json_valid(NEW.body) THEN COALESCE(json_extract(NEW.body, '$.name'),
      json_extract(NEW.body, '$.alias'), json_extract(NEW.body, '$.title'),
      json_extract(NEW.body, '$.label'), '') ELSE '' END,
    text = CASE WHEN json_extract(NEW.body, '$.erased') IS NOT NULL THEN '' ELSE
      COALESCE((SELECT group_concat(CAST(j.atom AS TEXT), ' ')
      FROM json_tree(CASE WHEN json_valid(NEW.body) THEN NEW.body ELSE '{}' END) j
      WHERE j.type = 'text'), '') END WHERE rowid = NEW.seq;
END;
CREATE INDEX IF NOT EXISTS idx_entry_vocabulary ON entry(def_name, def_version) WHERE family = 'definition';
