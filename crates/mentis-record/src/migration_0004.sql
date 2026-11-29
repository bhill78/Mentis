CREATE VIRTUAL TABLE entry_fts USING fts5(
  ref UNINDEXED, family UNINDEXED, kind UNINDEXED, conversation UNINDEXED, title, text,
  tokenize = 'unicode61 remove_diacritics 2'
);
CREATE VIRTUAL TABLE entry_fts_trigram USING fts5(
  ref UNINDEXED, family UNINDEXED, kind UNINDEXED, conversation UNINDEXED, title, text,
  tokenize = 'trigram case_sensitive 0'
);
CREATE INDEX IF NOT EXISTS idx_entry_link_relation ON entry(link_relation, seq);
INSERT INTO entry_fts(rowid, ref, family, kind, conversation, title, text)
SELECT e.seq, e.id, e.family, COALESCE(e.def_name, ''),
 (SELECT h.link_to FROM entry h WHERE h.link_from=e.id
   AND h.link_relation IN ('in-conversation','topic-of') ORDER BY h.seq LIMIT 1),
 CASE WHEN json_valid(e.body) THEN COALESCE(json_extract(e.body,'$.name'),
   json_extract(e.body,'$.alias'),json_extract(e.body,'$.title'),json_extract(e.body,'$.label'),'') ELSE '' END,
 COALESCE((SELECT group_concat(CAST(j.atom AS TEXT),' ') FROM json_tree(
   CASE WHEN json_valid(e.body) THEN e.body ELSE '{}' END) j WHERE j.type='text'),'')
FROM entry e;
INSERT INTO entry_fts_trigram(rowid, ref, family, kind, conversation, title, text)
SELECT e.seq, e.id, e.family, COALESCE(e.def_name, ''),
 (SELECT h.link_to FROM entry h WHERE h.link_from=e.id
   AND h.link_relation IN ('in-conversation','topic-of') ORDER BY h.seq LIMIT 1),
 CASE WHEN json_valid(e.body) THEN COALESCE(json_extract(e.body,'$.name'),
   json_extract(e.body,'$.alias'),json_extract(e.body,'$.title'),json_extract(e.body,'$.label'),'') ELSE '' END,
 COALESCE((SELECT group_concat(CAST(j.atom AS TEXT),' ') FROM json_tree(
   CASE WHEN json_valid(e.body) THEN e.body ELSE '{}' END) j WHERE j.type='text'),'')
FROM entry e;
CREATE TRIGGER entry_fts_insert AFTER INSERT ON entry BEGIN
  INSERT INTO entry_fts(rowid,ref,family,kind,conversation,title,text) VALUES (
    NEW.seq,NEW.id,NEW.family,COALESCE(NEW.def_name,''),NULL,
    CASE WHEN json_valid(NEW.body) THEN COALESCE(json_extract(NEW.body,'$.name'),json_extract(NEW.body,'$.alias'),json_extract(NEW.body,'$.title'),json_extract(NEW.body,'$.label'),'') ELSE '' END,
    COALESCE((SELECT group_concat(CAST(j.atom AS TEXT),' ') FROM json_tree(CASE WHEN json_valid(NEW.body) THEN NEW.body ELSE '{}' END) j WHERE j.type='text'),''));
  INSERT INTO entry_fts_trigram(rowid,ref,family,kind,conversation,title,text) VALUES (
    NEW.seq,NEW.id,NEW.family,COALESCE(NEW.def_name,''),NULL,
    CASE WHEN json_valid(NEW.body) THEN COALESCE(json_extract(NEW.body,'$.name'),json_extract(NEW.body,'$.alias'),json_extract(NEW.body,'$.title'),json_extract(NEW.body,'$.label'),'') ELSE '' END,
    COALESCE((SELECT group_concat(CAST(j.atom AS TEXT),' ') FROM json_tree(CASE WHEN json_valid(NEW.body) THEN NEW.body ELSE '{}' END) j WHERE j.type='text'),''));
  UPDATE entry_fts SET conversation=NEW.link_to WHERE NEW.link_relation IN ('in-conversation','topic-of') AND ref=NEW.link_from;
  UPDATE entry_fts_trigram SET conversation=NEW.link_to WHERE NEW.link_relation IN ('in-conversation','topic-of') AND ref=NEW.link_from;
  UPDATE entry_fts SET title=(SELECT title FROM entry_fts WHERE ref=NEW.link_from),text=(SELECT text FROM entry_fts WHERE ref=NEW.link_from)
    WHERE NEW.link_relation=(SELECT json_extract(body,'$.relation') FROM entry WHERE family='definition' AND json_extract(body,'$.substrate_role')='supersedes' ORDER BY seq LIMIT 1) AND ref=NEW.link_to;
  UPDATE entry_fts_trigram SET title=(SELECT title FROM entry_fts_trigram WHERE ref=NEW.link_from),text=(SELECT text FROM entry_fts_trigram WHERE ref=NEW.link_from)
    WHERE NEW.link_relation=(SELECT json_extract(body,'$.relation') FROM entry WHERE family='definition' AND json_extract(body,'$.substrate_role')='supersedes' ORDER BY seq LIMIT 1) AND ref=NEW.link_to;
END;
CREATE TRIGGER entry_fts_erasure AFTER UPDATE OF body ON entry BEGIN
  UPDATE entry_fts SET
    title=CASE WHEN json_extract(NEW.body,'$.erased') IS NOT NULL THEN '' WHEN json_valid(NEW.body) THEN COALESCE(json_extract(NEW.body,'$.name'),json_extract(NEW.body,'$.alias'),json_extract(NEW.body,'$.title'),json_extract(NEW.body,'$.label'),'') ELSE '' END,
    text=CASE WHEN json_extract(NEW.body,'$.erased') IS NOT NULL THEN '' ELSE COALESCE((SELECT group_concat(CAST(j.atom AS TEXT),' ') FROM json_tree(CASE WHEN json_valid(NEW.body) THEN NEW.body ELSE '{}' END) j WHERE j.type='text'),'') END WHERE rowid=NEW.seq;
  UPDATE entry_fts_trigram SET
    title=CASE WHEN json_extract(NEW.body,'$.erased') IS NOT NULL THEN '' WHEN json_valid(NEW.body) THEN COALESCE(json_extract(NEW.body,'$.name'),json_extract(NEW.body,'$.alias'),json_extract(NEW.body,'$.title'),json_extract(NEW.body,'$.label'),'') ELSE '' END,
    text=CASE WHEN json_extract(NEW.body,'$.erased') IS NOT NULL THEN '' ELSE COALESCE((SELECT group_concat(CAST(j.atom AS TEXT),' ') FROM json_tree(CASE WHEN json_valid(NEW.body) THEN NEW.body ELSE '{}' END) j WHERE j.type='text'),'') END WHERE rowid=NEW.seq;
END;
