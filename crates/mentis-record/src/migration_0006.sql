DROP TRIGGER entry_fts_insert;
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
INSERT INTO entry_fts(entry_fts) VALUES('optimize');
INSERT INTO entry_fts_trigram(entry_fts_trigram) VALUES('optimize');
CREATE INDEX IF NOT EXISTS idx_entry_vocabulary ON entry(def_name, def_version) WHERE family = 'definition';
