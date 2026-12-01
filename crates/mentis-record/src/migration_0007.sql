CREATE TABLE recall_entry (
    seq INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    length INTEGER
);
CREATE TABLE recall_length (
    kind TEXT NOT NULL,
    length INTEGER NOT NULL,
    entries INTEGER NOT NULL,
    PRIMARY KEY (kind, length)
) WITHOUT ROWID;
CREATE VIRTUAL TABLE recall_words USING fts5(
    words, tokenize = 'trigram case_sensitive 1'
);
CREATE INDEX idx_recall_entry_unmeasured ON recall_entry(kind, seq) WHERE length IS NULL;
INSERT INTO recall_words(rowid, words) SELECT e.seq, lower(replace(replace(json_extract(e.body, '$.text') || ' ' || CASE WHEN json_type(e.body, '$.limits') IS NOT 'text' THEN '' WHEN trim(json_extract(e.body, '$.limits'), char(9,10,11,12,13,28,29,30,31,32,133,160,5760,8192,8193,8194,8195,8196,8197,8198,8199,8200,8201,8202,8232,8233,8239,8287,12288)) = '' THEN '' ELSE json_extract(e.body, '$.limits') END, char(304), 'i' || char(775)), char(8490), 'k')) FROM entry e WHERE e.family = 'entry' AND e.link_relation IS NULL AND e.def_name IS NOT NULL AND CASE WHEN NOT json_valid(e.body) OR instr(e.body, '\u0000') > 0 THEN 0 WHEN json_type(e.body, '$.text') IS NOT 'text' THEN 0 ELSE trim(json_extract(e.body, '$.text'), char(9,10,11,12,13,28,29,30,31,32,133,160,5760,8192,8193,8194,8195,8196,8197,8198,8199,8200,8201,8202,8232,8233,8239,8287,12288)) <> '' END ORDER BY e.seq;
INSERT INTO recall_entry(seq, kind, length) SELECT e.seq, e.def_name, length(w.words) FROM recall_words w CROSS JOIN entry e ON e.seq = w.rowid;
INSERT INTO recall_entry(seq, kind, length) SELECT e.seq, e.def_name, NULL FROM entry e WHERE e.family = 'entry' AND e.link_relation IS NULL AND e.def_name IS NOT NULL AND (NOT json_valid(e.body) OR instr(e.body, '\u0000') > 0);
INSERT INTO recall_length(kind, length, entries) SELECT kind, length, COUNT(*) FROM recall_entry WHERE length IS NOT NULL GROUP BY kind, length;
INSERT INTO recall_words(recall_words) VALUES('optimize');
CREATE TRIGGER recall_insert AFTER INSERT ON entry WHEN NEW.family = 'entry' AND NEW.link_relation IS NULL AND NEW.def_name IS NOT NULL BEGIN
    INSERT INTO recall_words(rowid, words) SELECT NEW.seq, lower(replace(replace(json_extract(NEW.body, '$.text') || ' ' || CASE WHEN json_type(NEW.body, '$.limits') IS NOT 'text' THEN '' WHEN trim(json_extract(NEW.body, '$.limits'), char(9,10,11,12,13,28,29,30,31,32,133,160,5760,8192,8193,8194,8195,8196,8197,8198,8199,8200,8201,8202,8232,8233,8239,8287,12288)) = '' THEN '' ELSE json_extract(NEW.body, '$.limits') END, char(304), 'i' || char(775)), char(8490), 'k'))
     WHERE CASE WHEN NOT json_valid(NEW.body) OR instr(NEW.body, '\u0000') > 0 THEN 0 WHEN json_type(NEW.body, '$.text') IS NOT 'text' THEN 0 ELSE trim(json_extract(NEW.body, '$.text'), char(9,10,11,12,13,28,29,30,31,32,133,160,5760,8192,8193,8194,8195,8196,8197,8198,8199,8200,8201,8202,8232,8233,8239,8287,12288)) <> '' END;
    INSERT INTO recall_entry(seq, kind, length)
    SELECT NEW.seq, NEW.def_name, length(words) FROM recall_words
     WHERE rowid = NEW.seq;
    INSERT INTO recall_entry(seq, kind, length)
    SELECT NEW.seq, NEW.def_name, NULL
     WHERE (NOT json_valid(NEW.body) OR instr(NEW.body, '\u0000') > 0);
    INSERT INTO recall_length(kind, length, entries)
    SELECT kind, length, 1 FROM recall_entry
     WHERE seq = NEW.seq AND length IS NOT NULL
    ON CONFLICT(kind, length) DO UPDATE SET entries = entries + 1;
END;
CREATE TRIGGER recall_erasure AFTER UPDATE OF body ON entry
WHEN EXISTS (SELECT 1 FROM recall_entry WHERE seq = NEW.seq) BEGIN
    UPDATE recall_length SET entries = entries - 1
     WHERE (kind, length) = (
            SELECT kind, length FROM recall_entry WHERE seq = NEW.seq);
    DELETE FROM recall_length
     WHERE (kind, length) = (
            SELECT kind, length FROM recall_entry WHERE seq = NEW.seq)
       AND entries <= 0;
    DELETE FROM recall_words WHERE rowid = NEW.seq;
    DELETE FROM recall_entry WHERE seq = NEW.seq;
    INSERT INTO recall_words(recall_words) VALUES('optimize');
END;
